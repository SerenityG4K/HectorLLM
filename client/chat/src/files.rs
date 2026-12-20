//! Fichiers joints au chat, côté client. Le modèle du chat ne lit jamais un disque : le client,
//! qui peut tourner sur une autre machine que le serveur, lit le fichier ici et en envoie les
//! octets (`POST /api/chat/uploads?name=…`). Le serveur en extrait le texte (PDF, Word, Excel,
//! PowerPoint, OpenDocument, code…) et renvoie ce qu'il en a tiré, affiché dans la puce du
//! fichier avant l'envoi. Les images, elles, restent jointes en data URL pour les modèles de
//! vision. Les mentions « @ » d'un fichier ou d'un dossier passent par le même chemin : le
//! fichier est envoyé, le dossier est listé ici.

use std::path::Path;
use std::time::Duration;

use hector_core::Api;
use hector_core::api::enc;
use hector_core::mentions::{self, Mention, MentionKind, Prepared};
use serde_json::{Value, json};

use crate::images;
use crate::model::{Attachment, human_size};

/// Taille maximale d'un fichier joint (comme le serveur).
pub const MAX_UPLOAD_BYTES: u64 = 100 * 1024 * 1024;
/// Délai d'inactivité de l'envoi : le serveur extrait le texte avant de répondre (un long PDF
/// prend quelques secondes).
const UPLOAD_IDLE: Duration = Duration::from_secs(300);

/// Fichier que le client prépare lui-même en image (redimensionnée, data URL).
pub fn is_image_path(p: &Path) -> bool {
    p.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).is_some_and(|e| matches!(e.as_str(), "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp"))
}

fn file_name(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "fichier".into())
}

/// Envoie les octets d'un fichier de cette machine au serveur (fil de travail).
pub fn upload(api: &Api, path: &Path) -> Result<Attachment, String> {
    let name = file_name(path);
    let meta = std::fs::metadata(path).map_err(|e| format!("{name} : fichier introuvable ({e})."))?;
    if meta.is_dir() {
        return Err(format!("{name} est un dossier."));
    }
    if meta.len() > MAX_UPLOAD_BYTES {
        return Err(format!("{name} : fichier trop volumineux ({}, {} au plus).", human_size(meta.len()), human_size(MAX_UPLOAD_BYTES)));
    }
    let bytes = std::fs::read(path).map_err(|e| format!("{name} : lecture impossible ({e})."))?;
    upload_bytes(api, &name, &bytes)
}

/// Envoie des octets déjà lus (fichier déposé, tests).
pub fn upload_bytes(api: &Api, name: &str, bytes: &[u8]) -> Result<Attachment, String> {
    let v = api.post_bytes(&format!("/api/chat/uploads?name={}", enc(name)), "application/octet-stream", bytes, UPLOAD_IDLE).map_err(|e| format!("{name} : {}", e.message))?;
    Attachment::from_upload(&v).ok_or_else(|| format!("{name} : réponse inattendue du serveur."))
}

/// Pièce jointe d'un fichier choisi ou déposé : image préparée ici, sinon fichier envoyé.
/// Une image que le client ne sait pas décoder part comme fichier (le serveur essaie).
pub fn attach(api: &Api, path: &Path) -> Result<Attachment, String> {
    if is_image_path(path) {
        if let Ok(a) = images::load_attachment(path) {
            return Ok(a);
        }
    }
    upload(api, path)
}

/// Retire un fichier encore en attente sur le serveur (l'utilisateur l'a enlevé).
pub fn discard(api: &Api, a: &Attachment) {
    if a.upload.is_empty() {
        return;
    }
    let _ = api.delete(&format!("/api/chat/uploads/{}", enc(&a.upload)));
}

/// Mentions prêtes à partir dans le chat : captures des fenêtres, fichiers mentionnés envoyés
/// (« attached »), dossiers listés ici (« listing »).
#[derive(Debug, Default)]
pub struct ChatPrepared {
    pub prepared: Prepared,
    /// Fichiers mentionnés, joints au message.
    pub files: Vec<Attachment>,
}

/// Faut-il préparer sur un fil de travail (capture, envoi ou lecture d'un dossier) ?
pub fn needs_work(list: &[Mention]) -> bool {
    mentions::needs_capture(list) || list.iter().any(|m| matches!(m.kind, MentionKind::File | MentionKind::Folder))
}

/// Prépare les mentions d'un message du chat (bloquant : captures, envois, listes).
pub fn prepare(api: &Api, list: &[Mention]) -> ChatPrepared {
    let mut prepared = mentions::prepare(list);
    let mut files = Vec::new();
    for (m, body) in list.iter().zip(prepared.mentions.iter_mut()) {
        match m.kind {
            MentionKind::File => {
                if let Ok(a) = attach(api, Path::new(&m.value)) {
                    files.push(a);
                    body["attached"] = json!(true);
                }
            }
            MentionKind::Folder => {
                if let Ok(listing) = mentions::folder_listing(Path::new(&m.value)) {
                    body["listing"] = Value::String(listing);
                }
            }
            _ => {}
        }
    }
    ChatPrepared { prepared, files }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn images_are_prepared_here_other_files_are_sent() {
        assert!(is_image_path(Path::new("C:\\a\\Photo.JPG")));
        assert!(!is_image_path(Path::new("rapport.pdf")));
        assert!(!is_image_path(Path::new("scan.tiff")), "le serveur convertit les autres formats");
    }

    #[test]
    fn mentions_of_files_and_folders_need_a_worker() {
        assert!(needs_work(&[Mention::new(MentionKind::File, "C:\\a.txt", "a.txt")]));
        assert!(needs_work(&[Mention::new(MentionKind::Folder, "C:\\d", "d")]));
        assert!(!needs_work(&[Mention::new(MentionKind::Session, "s1", "Refonte")]));
    }

    #[test]
    fn folder_mentions_carry_their_listing_and_missing_files_stay_unattached() {
        let dir = std::env::temp_dir().join(format!("hector-chat-files-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("sous")).unwrap();
        std::fs::write(dir.join("b.txt"), "x").unwrap();
        // Serveur injoignable : le fichier n'est pas joint, la mention part sans « attached ».
        let api = Api::local(9);
        let list = [Mention::new(MentionKind::Folder, dir.to_string_lossy(), "d"), Mention::new(MentionKind::File, dir.join("b.txt").to_string_lossy(), "b.txt")];
        let out = prepare(&api, &list);
        assert_eq!(out.prepared.mentions[0]["listing"], json!("sous/\nb.txt"));
        assert!(out.prepared.mentions[1].get("attached").is_none());
        assert!(out.files.is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
