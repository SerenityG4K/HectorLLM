//! Mises à jour d'HectorLLM par les versions publiées sur GitHub (GitHub Releases).
//!
//! Le serveur local fait le travail réseau (`/api/update` : dernière version, archive
//! téléchargée, empreinte SHA-256 vérifiée, dossier décompressé) ; le client affiche l'état,
//! et le remplacement des fichiers se fait application fermée
//! (`HectorLLM.exe --apply-update`, crate `app`). Seule une version installée (dossier avec
//! `HectorLLM.exe`, `node.exe` et `server\`) se met à jour d'elle-même : une version
//! compilée depuis les sources (développement) est seulement prévenue.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::api::{Api, ApiResult};
use crate::prefs::Prefs;

/// Version de l'application (celle de l'espace de travail Cargo).
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Préférence locale « Rechercher les mises à jour au démarrage » (vrai par défaut).
pub const AUTO_PREF: &str = "update.auto";
/// Dernière recherche automatique (millisecondes) : au plus une toutes les 12 heures.
pub const LAST_CHECK_PREF: &str = "update.lastCheck";
const AUTO_INTERVAL_MS: i64 = 12 * 3600 * 1000;

/// Argument de l'exécutable chargé de remplacer les fichiers, application fermée.
pub const APPLY_ARG: &str = "--apply-update";

/// Étape du téléchargement d'une mise à jour.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DownloadState {
    #[default]
    Idle,
    Downloading,
    Verifying,
    Extracting,
    /// Décompressée, prête à remplacer l'application.
    Ready,
    Error,
}

impl DownloadState {
    fn from_id(id: &str) -> Self {
        match id {
            "downloading" => Self::Downloading,
            "verifying" => Self::Verifying,
            "extracting" => Self::Extracting,
            "ready" => Self::Ready,
            "error" => Self::Error,
            _ => Self::Idle,
        }
    }

    /// Téléchargement, vérification ou décompression en cours.
    pub fn busy(self) -> bool {
        matches!(self, Self::Downloading | Self::Verifying | Self::Extracting)
    }
}

/// Dernière version publiée.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Release {
    pub version: String,
    pub name: String,
    /// Notes de version (Markdown).
    pub notes: String,
    /// Page de la version sur GitHub.
    pub url: String,
    pub published_at: Option<String>,
    pub size: u64,
}

/// État des mises à jour (`GET /api/update`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Status {
    pub repo: String,
    pub current: String,
    pub checking: bool,
    pub checked_at: Option<i64>,
    pub error: Option<String>,
    pub latest: Option<Release>,
    /// Une version plus récente que celle de l'application est publiée.
    pub available: bool,
    pub state: DownloadState,
    pub received: u64,
    pub total: u64,
    pub download_error: Option<String>,
    /// Dossier de la version décompressée (`…\updates\<version>\HectorLLM`).
    pub staged: Option<PathBuf>,
}

impl Status {
    pub fn from_json(v: &Value) -> Self {
        let s = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).map(str::to_owned);
        let latest = v.get("latest").filter(|l| l.is_object()).map(|l| Release {
            version: s(l, "version").unwrap_or_default(),
            name: s(l, "name").unwrap_or_default(),
            notes: s(l, "notes").unwrap_or_default(),
            url: s(l, "url").unwrap_or_default(),
            published_at: s(l, "publishedAt"),
            size: l.pointer("/asset/size").and_then(Value::as_u64).unwrap_or(0),
        });
        let d = v.get("download").cloned().unwrap_or(Value::Null);
        Status {
            repo: s(v, "repo").unwrap_or_default(),
            current: s(v, "current").unwrap_or_else(|| VERSION.to_owned()),
            checking: v.get("checking").and_then(Value::as_bool).unwrap_or(false),
            checked_at: v.get("checkedAt").and_then(Value::as_i64),
            error: s(v, "error"),
            latest,
            available: v.get("available").and_then(Value::as_bool).unwrap_or(false),
            state: DownloadState::from_id(d.get("state").and_then(Value::as_str).unwrap_or("idle")),
            received: d.get("received").and_then(Value::as_u64).unwrap_or(0),
            total: d.get("total").and_then(Value::as_u64).unwrap_or(0),
            download_error: s(&d, "error"),
            staged: s(&d, "dir").map(PathBuf::from),
        }
    }

    /// Avancement du téléchargement (0 → 1), s'il a une taille connue.
    pub fn progress(&self) -> Option<f32> {
        (self.total > 0).then(|| (self.received as f32 / self.total as f32).clamp(0.0, 1.0))
    }
}

/// État courant, sans rien demander à GitHub.
pub fn status(api: &Api) -> ApiResult<Status> {
    api.get("/api/update").map(|v| Status::from_json(&v))
}

/// Recherche de la dernière version publiée (bloquant : sur un fil de travail).
pub fn check(api: &Api) -> ApiResult<Status> {
    api.post("/api/update/check", &json!({ "current": VERSION })).map(|v| Status::from_json(&v))
}

/// Lance le téléchargement de la mise à jour (le serveur le fait en tâche de fond).
pub fn download(api: &Api) -> ApiResult<Status> {
    api.post("/api/update/download", &json!({})).map(|v| Status::from_json(&v))
}

/// Ce que l'application sait des mises à jour, partagé entre la recherche au démarrage
/// (coquille) et l'onglet « Mises à jour » des réglages. Les appels partent sur un fil de
/// travail ; pendant un téléchargement, l'état est relu toutes les 400 ms.
#[derive(Default)]
pub struct UpdateStore {
    pub status: Option<Status>,
    /// Dernière erreur de dialogue avec le serveur local.
    pub error: Option<String>,
    task: Option<crate::task::Task<ApiResult<Status>>>,
    /// La recherche en cours a été lancée au démarrage (pas par l'utilisateur).
    automatic: bool,
    /// Une recherche automatique a trouvé une version (la coquille le dit une fois).
    pub announce: Option<String>,
    next_poll: f64,
}

impl UpdateStore {
    pub fn busy(&self) -> bool {
        self.task.is_some()
    }

    fn spawn(&mut self, ctx: &egui::Context, api: &Api, f: fn(&Api) -> ApiResult<Status>) {
        if self.task.is_some() {
            return;
        }
        let api = api.clone();
        self.task = Some(crate::task::Task::spawn(ctx, move || f(&api)));
    }

    /// Recherche de la dernière version (`automatic` : au démarrage, annoncée si trouvée).
    pub fn check(&mut self, ctx: &egui::Context, api: &Api, automatic: bool) {
        self.automatic = automatic;
        self.spawn(ctx, api, check);
    }

    pub fn download(&mut self, ctx: &egui::Context, api: &Api) {
        self.automatic = false;
        self.spawn(ctx, api, download);
    }

    /// Relit l'état sans rien demander à GitHub (ouverture de l'onglet).
    pub fn refresh(&mut self, ctx: &egui::Context, api: &Api) {
        self.automatic = false;
        self.spawn(ctx, api, status);
    }

    /// À chaque image : résultat reçu, et relecture régulière pendant un téléchargement.
    pub fn poll(&mut self, ctx: &egui::Context, api: &Api) {
        if let Some(r) = crate::task::poll(&mut self.task) {
            match r {
                Ok(s) => {
                    if self.automatic && s.available && s.error.is_none() {
                        self.announce = s.latest.as_ref().map(|l| l.version.clone());
                    }
                    self.error = None;
                    self.status = Some(s);
                }
                Err(e) => self.error = Some(e.message),
            }
            self.automatic = false;
        }
        let busy = self.status.as_ref().is_some_and(|s| s.state.busy() || s.checking);
        if busy && self.task.is_none() {
            let now = ctx.input(|i| i.time);
            if now >= self.next_poll {
                self.next_poll = now + 0.4;
                self.spawn(ctx, api, status);
            } else {
                ctx.request_repaint_after(std::time::Duration::from_millis(120));
            }
        }
    }
}

/// Recherche automatique due (préférence active, dernière il y a plus de 12 heures) ?
pub fn auto_check_due(prefs: &Prefs, now_ms: i64) -> bool {
    if prefs.bool(AUTO_PREF) == Some(false) {
        return false;
    }
    let last = prefs.get(LAST_CHECK_PREF).and_then(Value::as_i64).unwrap_or(0);
    now_ms - last >= AUTO_INTERVAL_MS
}

/// Où l'application est installée.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Install {
    /// Version installée : dossier de l'exécutable, avec `node.exe` et `server\`. Elle se
    /// met à jour d'elle-même.
    Packaged(PathBuf),
    /// Compilée depuis les sources : prévenue seulement (les sources ne sont jamais
    /// remplacées).
    Development,
}

/// Le dossier d'un exécutable est-il celui d'une version installée ?
pub fn packaged_dir(dir: &Path) -> bool {
    dir.join("node.exe").is_file() && dir.join("server").join("index.js").is_file() && dir.join("server").join("app.js").is_file()
}

/// Installation de l'application en cours d'exécution.
pub fn install() -> Install {
    match std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf)) {
        Some(dir) if packaged_dir(&dir) => Install::Packaged(dir),
        _ => Install::Development,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_reads_the_server_answer() {
        let v = json!({
            "repo": "exemple/HectorLLM", "current": "0.1.0", "checking": false, "checkedAt": 1_000, "error": null,
            "latest": { "version": "0.2.0", "name": "HectorLLM 0.2.0", "notes": "## Nouveautés", "url": "https://github.com/exemple/HectorLLM/releases/tag/v0.2.0", "asset": { "name": "HectorLLM-0.2.0-windows-x64.zip", "size": 1000 } },
            "available": true,
            "download": { "state": "downloading", "received": 250, "total": 1000, "error": null, "dir": null }
        });
        let s = Status::from_json(&v);
        assert!(s.available && s.state.busy());
        assert_eq!(s.latest.as_ref().map(|l| (l.version.as_str(), l.size)), Some(("0.2.0", 1000)));
        assert_eq!(s.progress(), Some(0.25));
        let ready = Status::from_json(&json!({ "download": { "state": "ready", "dir": "C:\\data\\updates\\0.2.0\\HectorLLM" } }));
        assert_eq!(ready.state, DownloadState::Ready);
        assert_eq!(ready.staged.as_deref(), Some(Path::new("C:\\data\\updates\\0.2.0\\HectorLLM")));
        assert_eq!(Status::from_json(&json!({})).current, VERSION);
    }

    #[test]
    fn automatic_checks_are_spaced_and_can_be_turned_off() {
        let now = 1_766_000_000_000i64;
        let mut p = Prefs::in_memory();
        assert!(auto_check_due(&p, now), "jamais vérifié");
        p.set(LAST_CHECK_PREF, now);
        assert!(!auto_check_due(&p, now + 3600 * 1000), "il y a une heure");
        assert!(auto_check_due(&p, now + 13 * 3600 * 1000), "il y a treize heures");
        p.set(AUTO_PREF, false);
        assert!(!auto_check_due(&p, now + 13 * 3600 * 1000), "recherche désactivée");
    }

    #[test]
    fn a_packaged_folder_is_recognised() {
        let dir = std::env::temp_dir().join(format!("hector-install-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("server")).unwrap();
        assert!(!packaged_dir(&dir));
        std::fs::write(dir.join("node.exe"), b"").unwrap();
        std::fs::write(dir.join("server").join("index.js"), b"").unwrap();
        std::fs::write(dir.join("server").join("app.js"), b"").unwrap();
        assert!(packaged_dir(&dir));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
