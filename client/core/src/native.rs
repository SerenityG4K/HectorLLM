//! Ponts vers le système (anciennement le preload d'Electron) : choix d'un dossier
//! ou de fichiers, affichage d'un fichier dans l'explorateur, ouverture avec
//! l'application par défaut. Les dialogues tournent sur des fils de travail.

use std::path::{Path, PathBuf};

use crate::task::Task;

/// Sélecteur de dossier natif.
pub fn pick_directory(ctx: &egui::Context, title: &str, start: Option<PathBuf>) -> Task<Option<PathBuf>> {
    let title = title.to_owned();
    Task::spawn(ctx, move || {
        let mut d = rfd::FileDialog::new().set_title(&title);
        let start = start.filter(|p| p.is_absolute() && p.is_dir()).or_else(home_dir);
        if let Some(dir) = start {
            d = d.set_directory(dir);
        }
        d.pick_folder()
    })
}

/// Sélecteur de fichiers quelconques.
pub fn pick_files(ctx: &egui::Context, title: &str, filters: &[(&str, &[&str])]) -> Task<Vec<PathBuf>> {
    let title = title.to_owned();
    let filters: Vec<(String, Vec<String>)> = filters.iter().map(|(n, e)| ((*n).to_owned(), e.iter().map(|s| (*s).to_owned()).collect())).collect();
    Task::spawn(ctx, move || {
        let mut d = rfd::FileDialog::new().set_title(&title);
        for (name, exts) in &filters {
            d = d.add_filter(name, exts);
        }
        d.pick_files().unwrap_or_default()
    })
}

/// Enregistre `bytes` dans un fichier choisi par l'utilisateur (dialogue natif
/// « Enregistrer sous », ouvert sur le dossier Téléchargements). `Ok(None)` : annulé.
pub fn save_file(ctx: &egui::Context, title: &str, file_name: &str, filter: (&str, &[&str]), bytes: Vec<u8>) -> Task<Result<Option<PathBuf>, String>> {
    let (title, file_name) = (title.to_owned(), file_name.to_owned());
    let (filter_name, exts): (String, Vec<String>) = (filter.0.to_owned(), filter.1.iter().map(|s| (*s).to_owned()).collect());
    Task::spawn(ctx, move || save_dialog(&title, &file_name, (&filter_name, &exts), &bytes))
}

/// Comme [`save_file`], sur le fil de travail qui l'appelle (bloquant).
pub fn save_dialog(title: &str, file_name: &str, filter: (&str, &[String]), bytes: &[u8]) -> Result<Option<PathBuf>, String> {
    let mut d = rfd::FileDialog::new().set_title(title).set_file_name(file_name).add_filter(filter.0, filter.1);
    if let Some(dir) = home_dir().map(|h| h.join("Downloads")).filter(|p| p.is_dir()).or_else(home_dir) {
        d = d.set_directory(dir);
    }
    let Some(path) = d.save_file() else { return Ok(None) };
    std::fs::write(&path, bytes).map_err(|e| e.to_string())?;
    Ok(Some(path))
}

/// Chemin absolu existant (les ponts n'acceptent rien d'autre).
fn existing_absolute(p: &Path) -> bool {
    p.as_os_str().len() < 4096 && p.is_absolute() && p.exists()
}

/// Montre un fichier ou un dossier dans l'explorateur.
pub fn reveal(path: &Path) -> Result<(), String> {
    if !existing_absolute(path) {
        return Err("Chemin introuvable.".into());
    }
    opener::reveal(path).map_err(|e| e.to_string())
}

/// Ouvre un fichier avec l'application par défaut (éditeur de code…).
pub fn open_path(path: &Path) -> Result<(), String> {
    if !existing_absolute(path) {
        return Err("Chemin introuvable.".into());
    }
    opener::open(path).map_err(|e| e.to_string())
}

/// Dossier personnel de l'utilisateur.
pub fn home_dir() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(PathBuf::from)
}
