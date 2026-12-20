//! Fichiers joints au chat contre le vrai serveur (scénario `demo+files`) :
//!  - des fichiers déposés sur la fenêtre (Word, Excel 97-2003, Markdown, audio) partent au
//!    serveur, qui en extrait le texte ; chaque puce dit ce qu'il en a tiré. Un dossier déposé
//!    est refusé (puce en erreur, que l'on retire) ;
//!  - un fichier mentionné avec « @ » est cherché sur cette machine et part avec le message
//!    (le serveur ne lit jamais de chemin : il peut tourner sur un autre ordinateur) ;
//!  - à l'envoi, le modèle reçoit le texte extrait de chaque fichier ; la bulle propose les
//!    fichiers au téléchargement depuis la discussion.
//!
//! `HECTOR_CAPTURE=<dossier> cargo test -p hectorllm --test ui_files`

mod support;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use egui::Key;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use hector_core::JsonExt;
use hectorllm::HectorApp;
use serde_json::Value;
use support::*;

const SIZE: egui::Vec2 = egui::vec2(1280.0, 820.0);

/// Fichier déposé sur la fenêtre (comme depuis l'explorateur).
#[derive(Debug)]
struct Dropped(PathBuf);

impl egui::DroppedFile for Dropped {
    fn path(&self) -> &Path {
        &self.0
    }

    fn bytes(&self) -> Result<Vec<u8>, String> {
        std::fs::read(&self.0).map_err(|e| e.to_string())
    }
}

/// Supprime les fichiers jetables à la fin du test.
struct Cleanup(PathBuf);

impl Drop for Cleanup {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn label_exists(h: &Harness<'_, HectorApp>, label: &str) -> bool {
    h.query_all_by_label(label).next().is_some()
}

fn click(h: &mut Harness<'_, HectorApp>, label: &str) {
    h.query_all_by_label(label).next().unwrap_or_else(|| panic!("« {label} » introuvable")).scroll_to_me();
    for _ in 0..3 {
        h.step();
    }
    h.query_all_by_label(label).next().unwrap().click();
    h.step();
}

fn until_server(h: &mut Harness<'_, HectorApp>, what: &str, ok: impl Fn() -> Option<Value>) -> Value {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if let Some(v) = ok() {
            for _ in 0..6 {
                h.step();
            }
            return v;
        }
        assert!(Instant::now() < deadline, "délai dépassé : {what}");
        h.step();
        std::thread::sleep(Duration::from_millis(30));
    }
}

/// Survol puis dépôt de fichiers sur la fenêtre.
fn drop_files(h: &mut Harness<'_, HectorApp>, paths: &[PathBuf]) {
    h.input_mut().hovered_files = paths.iter().map(|p| egui::HoveredFile { path: Some(p.clone()), mime: String::new() }).collect();
    h.step();
    h.step();
    capture(h, "files-00-survol");
    h.input_mut().hovered_files.clear();
    for p in paths {
        h.input_mut().dropped_files.push(Arc::new(Dropped(p.clone())));
    }
    h.step();
}

#[test]
fn chat_files_reach_the_model() {
    let _gpu = gpu();
    let base = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("files_chat_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let _cleanup = Cleanup(base.clone());
    let dir = base.join("Pièces jointes");
    std::fs::create_dir_all(dir.join("un dossier")).unwrap();

    let server = FixtureServer::start("files", "demo+files");
    let api = server.api();
    for name in ["rapport.docx", "ancien.xls"] {
        std::fs::write(dir.join(name), api.get_bytes(&format!("/fixture/files/{name}")).expect("document de test")).unwrap();
    }
    std::fs::write(dir.join("notes.md"), "# Notes\n\nLe mot secret est girafe.\n").unwrap();
    std::fs::write(dir.join("musique.mp3"), [0xff, 0xfb, 0x90, 0x00, 0x00, 0x01, 0x02, 0x03]).unwrap();
    std::fs::write(dir.join("autre.txt"), "Contenu du fichier mentionné : zèbre.\n").unwrap();

    let mut h = harness(&server, SIZE);
    settle(&mut h, "mode Chat", |h| label_exists(h, "Nouvelle discussion") && label_exists(h, "Votre message"));
    click(&mut h, "Nouvelle discussion");
    h.step();

    // --- Dépôt : documents lus par le serveur, dossier refusé ------------------------------
    let names = ["rapport.docx", "ancien.xls", "notes.md", "musique.mp3"];
    let mut paths: Vec<PathBuf> = names.iter().map(|n| dir.join(n)).collect();
    paths.push(dir.join("un dossier"));
    drop_files(&mut h, &paths);
    settle(&mut h, "fichiers lus par le serveur", |h| names.iter().all(|n| label_exists(h, &format!("Retirer {n}"))) && label_exists(h, "Retirer un dossier"));
    capture(&mut h, "files-01-puces");
    click(&mut h, "Retirer un dossier");
    settle(&mut h, "dossier retiré", |h| !label_exists(h, "un dossier"));

    // --- Mention « @ » d'un fichier de cette machine -----------------------------------------
    h.get_by_label("Votre message").focus();
    h.step();
    h.get_by_label("Votre message").type_text(&format!("Résume ces fichiers et @\"{}\\aut", dir.display()));
    h.step();
    settle(&mut h, "fichier proposé", |h| label_exists(h, "Mentions") && label_exists(h, "Fichier : autre.txt"));
    capture(&mut h, "files-02-mention");
    h.key_press(Key::Enter);
    let value = |h: &Harness<'_, HectorApp>| h.get_by_label("Votre message").value().unwrap_or_default();
    let token = format!("@\"{}\" ", dir.join("autre.txt").display());
    settle(&mut h, "fichier mentionné", |h| value(h) == format!("Résume ces fichiers et {token}") && !label_exists(h, "Mentions"));

    // --- Envoi : texte extrait transmis au modèle, fichiers rangés dans la discussion ----------
    h.key_press(Key::Enter);
    let find = || -> Option<Value> {
        for c in api.get("/api/conversations").ok()?.as_array()? {
            let full = api.get(&format!("/api/conversations/{}", c.str_of("id"))).ok()?;
            let msgs = full.arr_of("messages");
            let Some(i) = msgs.iter().position(|m| m.str_of("role") == "user" && m.str_of("content").starts_with("Résume ces fichiers")) else { continue };
            let done = msgs.get(i + 1).is_some_and(|a| a.str_of("role") == "assistant" && !a.str_of("content").is_empty());
            return done.then(|| msgs[i].clone());
        }
        None
    };
    let user = until_server(&mut h, "message enregistré et réponse reçue", find);
    let mut saved: Vec<(String, String)> = user.arr_of("attachments").iter().map(|a| (a.str_of("name").to_owned(), a.str_of("path").to_owned())).collect();
    saved.sort();
    assert_eq!(
        saved,
        [("ancien.xls", "uploads/ancien.xls"), ("autre.txt", "uploads/autre.txt"), ("musique.mp3", "uploads/musique.mp3"), ("notes.md", "uploads/notes.md"), ("rapport.docx", "uploads/rapport.docx")].map(|(a, b)| (a.to_owned(), b.to_owned())),
        "{user}"
    );
    assert!(user.arr_of("attachments").iter().all(|a| a.str_of("kind") == "file" && a.get("dataUrl").is_none()), "{user}");
    let mention = &user.arr_of("mentions")[0];
    assert_eq!((mention.str_of("kind"), mention.bool_of("attached")), ("file", true), "le fichier mentionné est parti avec le message");

    let last = api.get("/fixture/files/last").expect("requête du modèle");
    let sent = last.arr_of("messages").iter().rev().find(|m| m.str_of("role") == "user").map(|m| m.str_of("content").to_owned()).unwrap_or_default();
    assert!(sent.starts_with("Résume ces fichiers et @\""), "{sent}");
    for needle in [
        "<attachments>",
        "<attached_file name=\"rapport.docx\" path=\"uploads/rapport.docx\" format=\"docx\"",
        "# Rapport annuel",
        "<attached_file name=\"ancien.xls\"",
        "## Sheet: Données",
        "Le mot secret est girafe.",
        "zèbre",
        "audio file",
        "<mentioned_file name=\"autre.txt\">\n[Attached to this message",
    ] {
        assert!(sent.contains(needle), "« {needle} » absent de ce que le modèle a reçu :\n{sent}");
    }

    // La bulle garde le texte tapé et propose les fichiers au téléchargement.
    settle(&mut h, "fichiers téléchargeables", |h| names.iter().all(|n| label_exists(h, &format!("Télécharger {n}"))) && label_exists(h, "Télécharger autre.txt"));
    h.get_by_label("Télécharger rapport.docx").scroll_to_me();
    for _ in 0..4 {
        h.step();
    }
    capture(&mut h, "files-03-envoye");
    let dl = api.get_bytes("/api/artifacts/{conv}?path=uploads%2Fnotes.md".replace("{conv}", &conversation_of(&api, &user)).as_str()).expect("téléchargement");
    assert_eq!(String::from_utf8_lossy(&dl), "# Notes\n\nLe mot secret est girafe.\n");
    assert_no_panic(&h);
}

/// Discussion d'un message.
fn conversation_of(api: &hector_core::Api, message: &Value) -> String {
    let id = message.str_of("id");
    for c in api.get("/api/conversations").unwrap().as_array().unwrap() {
        let full = api.get(&format!("/api/conversations/{}", c.str_of("id"))).unwrap();
        if full.arr_of("messages").iter().any(|m| m.str_of("id") == id) {
            return c.str_of("id").to_owned();
        }
    }
    panic!("discussion introuvable")
}
