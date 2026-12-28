//! Mises à jour d'HectorLLM par les versions publiées sur GitHub (GitHub Releases).
//!
//! Le serveur local fait le travail réseau (`/api/update` : dernière version, archive
//! téléchargée, empreinte SHA-256 vérifiée, dossier décompressé) ; le client affiche l'état,
//! et le remplacement des fichiers se fait application fermée
//! (`HectorLLM.exe --apply-update`, crate `app`). Seule une version installée (dossier avec
//! `HectorLLM.exe`, `node.exe` et `server\`) est remplacée sur place. Une copie compilée
//! depuis les sources ne l'est jamais : la version publiée s'installe à côté, dans
//! `release\HectorLLM` du dépôt, et c'est elle qui s'ouvre.
//!
//! Un seul geste, « Installer » (carte de la barre latérale ou réglages) : téléchargement,
//! attente de ce qui travaille encore, compte à rebours, redémarrage. `UpdateStore::stage`
//! dit où en est ce parcours ; la coquille exécute le plan rendu par `UpdateStore::take_plan`.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::api::{Api, ApiResult};
use crate::prefs::Prefs;
use crate::task::Task;

/// Version de l'application (celle de l'espace de travail Cargo).
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Préférence locale « Rechercher les mises à jour automatiquement » (vrai par défaut).
pub const AUTO_PREF: &str = "update.auto";
/// Dernière recherche automatique (millisecondes) : au plus une toutes les 12 heures.
pub const LAST_CHECK_PREF: &str = "update.lastCheck";
/// Version trouvée et pas encore installée : proposée de nouveau dès le lancement suivant.
pub const PENDING_PREF: &str = "update.pending";
const AUTO_INTERVAL_MS: i64 = 12 * 3600 * 1000;
/// Compte à rebours avant le redémarrage, repris à zéro par une frappe (secondes).
const COUNTDOWN: f64 = 5.0;
/// Ancienneté au plus de l'état du serveur pour décider de redémarrer (secondes).
const FRESH: f64 = 2.0;

/// Argument de l'exécutable chargé de remplacer les fichiers, application fermée.
pub const APPLY_ARG: &str = "--apply-update";
/// Argument de l'application rouverte après un remplacement : `ok`, ou la raison de l'échec.
pub const RESULT_ARG: &str = "--update-result";

/// « v1.2.3 » → (1, 2, 3) ; les pré-versions sont ramenées à leur base, comme côté serveur.
fn parse_version(v: &str) -> Option<(u32, u32, u32)> {
    let mut parts = v.trim().trim_start_matches('v').splitn(3, '.');
    let (major, minor) = (parts.next()?.parse().ok()?, parts.next()?.parse().ok()?);
    let patch: String = parts.next()?.chars().take_while(char::is_ascii_digit).collect();
    Some((major, minor, patch.parse().ok()?))
}

/// `a` est-elle une version plus récente que `b` ? (illisible : non)
pub fn newer(a: &str, b: &str) -> bool {
    matches!((parse_version(a), parse_version(b)), (Some(a), Some(b)) if a > b)
}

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

/// Ce que la fermeture de l'application interromprait.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Activity {
    /// Sessions d'Hector Code dont un tour est en cours.
    pub sessions: u64,
    /// Réponses du chat en cours d'écriture.
    pub chats: u64,
    /// Commandes en cours : tâches de fond et terminaux.
    pub commands: u64,
    /// Serveurs d'aperçu lancés par Hector Code, par leur nom. Ils ne finissent pas d'eux-mêmes.
    pub servers: Vec<String>,
    /// Message écrit et pas encore envoyé (connu du client seul).
    pub unsent: bool,
}

impl Activity {
    pub fn is_idle(&self) -> bool {
        *self == Activity::default()
    }

    /// Ce que la mise à jour attend, en une phrase.
    pub fn reason(&self) -> String {
        let wait = |n: u64, one: &str, many: &str| if n > 1 { format!("{n} {many}") } else { one.to_owned() };
        if self.sessions > 0 {
            format!("Elle s’installera quand {}.", wait(self.sessions, "la session en cours aura fini", "sessions en cours auront fini"))
        } else if self.chats > 0 {
            "Elle s’installera quand la réponse en cours sera écrite.".to_owned()
        } else if self.commands > 0 {
            format!("Elle s’installera quand {}.", wait(self.commands, "la commande en cours aura fini", "commandes en cours auront fini"))
        } else if let [name] = self.servers.as_slice() {
            format!("Elle s’installera quand le serveur « {name} », lancé par Hector Code, sera arrêté.")
        } else if !self.servers.is_empty() {
            format!("Elle s’installera quand {} serveurs lancés par Hector Code seront arrêtés : {}.", self.servers.len(), self.servers.join(", "))
        } else {
            "Elle s’installera quand votre message sera envoyé : non envoyé, il serait perdu.".to_owned()
        }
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
    /// Ce qui travaille encore sur le serveur.
    pub activity: Activity,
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
        let running = |k: &str| v.pointer(&format!("/activity/{k}")).and_then(Value::as_u64).unwrap_or(0);
        let servers = v.pointer("/activity/servers").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect();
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
            activity: Activity { sessions: running("sessions"), chats: running("chats"), commands: running("commands"), servers, unsent: false },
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

/// Remplacement à lancer par la coquille, application fermée.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    /// Version décompressée à installer ; `None` : la copie installée est déjà la dernière,
    /// il suffit de l'ouvrir.
    pub staged: Option<PathBuf>,
    /// Dossier d'installation.
    pub install: PathBuf,
}

/// Où en est la mise à jour, pour la carte de la barre latérale et les réglages.
#[derive(Clone, Debug, PartialEq)]
pub enum Stage {
    /// Rien à proposer (à jour, jamais cherché, recherche en échec).
    None,
    /// Une version plus récente est publiée et peut s'installer d'ici.
    Available,
    /// Copie des sources : la version installée à côté est déjà la dernière.
    Open,
    /// Une version plus récente est publiée, mais cette copie n'a nulle part où l'installer.
    Unsupported,
    Downloading(Option<f32>),
    Verifying,
    Extracting,
    /// Prête : attend la fin de ce qui travaille.
    Waiting(Activity),
    /// Prête : redémarrage dans ce nombre de secondes.
    Countdown(u32),
    /// Le plan est parti : l'application se ferme.
    Restarting,
    Failed(String),
}

/// Appel en cours au serveur local.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Call {
    Status,
    Check,
    Download,
}

/// Ce que l'application sait des mises à jour, partagé entre la recherche au démarrage
/// (coquille), la carte de la barre latérale et l'onglet « Mises à jour » des réglages. Les
/// appels partent sur un fil de travail ; l'état est relu régulièrement pendant un
/// téléchargement et avant un redémarrage.
#[derive(Default)]
pub struct UpdateStore {
    pub status: Option<Status>,
    /// Dernière erreur de dialogue avec le serveur local.
    pub error: Option<String>,
    /// Où installer. La coquille le dit au lancement ; nulle part par défaut, pour qu'un test
    /// ne touche jamais à une vraie installation.
    place: Install,
    /// Copie des sources : version déjà installée à côté.
    installed: Option<String>,
    task: Option<(Call, Task<ApiResult<Status>>)>,
    /// « Installer » demandé : le parcours va jusqu'au redémarrage.
    wanted: bool,
    /// « Installer maintenant » : sans attendre ce qui travaille.
    forced: bool,
    /// Rien à télécharger au moment du clic : redémarrage aussitôt, sans compte à rebours.
    quick: bool,
    leaving: bool,
    plan: Option<Plan>,
    failed: Option<String>,
    /// Version dont la carte est masquée jusqu'au prochain lancement.
    hidden: Option<String>,
    /// Message non envoyé dans la saisie du Chat, dans celle d'Hector Code.
    unsent: [bool; 2],
    /// Début du compte à rebours, et secondes qui restent.
    countdown: Option<f64>,
    remaining: u32,
    /// Heure (egui) du dernier état reçu.
    seen: f64,
    next_poll: f64,
}

impl UpdateStore {
    pub fn busy(&self) -> bool {
        self.task.is_some()
    }

    pub fn set_place(&mut self, place: Install) {
        self.installed = match &place {
            Install::Source(Some(dir)) => installed_version(dir),
            _ => None,
        };
        self.place = place;
    }

    pub fn place(&self) -> &Install {
        &self.place
    }

    /// Un message est-il écrit et pas encore envoyé ? Dit à chaque image par le mode affiché.
    pub fn set_unsent(&mut self, code: bool, unsent: bool) {
        self.unsent[usize::from(code)] = unsent;
    }

    /// Dernière version publiée, si elle est plus récente que l'application.
    pub fn latest(&self) -> Option<&Release> {
        self.status.as_ref().filter(|s| s.available)?.latest.as_ref()
    }

    /// La carte de cette version a-t-elle été masquée (« Plus tard ») ?
    pub fn is_hidden(&self) -> bool {
        self.latest().is_some_and(|l| self.hidden.as_deref() == Some(l.version.as_str()))
    }

    fn activity(&self) -> Activity {
        Activity { unsent: self.unsent.contains(&true), ..self.status.as_ref().map(|s| s.activity.clone()).unwrap_or_default() }
    }

    /// Copie des sources dont la version installée à côté est au moins la dernière publiée.
    fn installed_is_latest(&self) -> bool {
        match (&self.installed, self.latest()) {
            (Some(v), Some(l)) => !newer(&l.version, v),
            _ => false,
        }
    }

    /// Plus rien à télécharger ?
    fn ready(&self) -> bool {
        self.installed_is_latest() || self.status.as_ref().is_some_and(|s| s.state == DownloadState::Ready && s.staged.is_some())
    }

    pub fn stage(&self) -> Stage {
        if self.leaving {
            return Stage::Restarting;
        }
        if let Some(e) = &self.failed {
            return Stage::Failed(e.clone());
        }
        let Some(s) = self.status.as_ref().filter(|_| self.latest().is_some()) else { return Stage::None };
        if self.place.target().is_none() {
            return Stage::Unsupported;
        }
        match s.state {
            DownloadState::Downloading => return Stage::Downloading(s.progress()),
            DownloadState::Verifying => return Stage::Verifying,
            DownloadState::Extracting => return Stage::Extracting,
            _ => {}
        }
        if !self.wanted {
            return if self.installed_is_latest() { Stage::Open } else { Stage::Available };
        }
        match self.activity() {
            a if a.is_idle() => Stage::Countdown(self.remaining),
            a => Stage::Waiting(a),
        }
    }

    fn spawn(&mut self, ctx: &egui::Context, api: &Api, call: Call) {
        let api = api.clone();
        let f = match call {
            Call::Status => status,
            Call::Check => check,
            Call::Download => download,
        };
        self.task = Some((call, Task::spawn(ctx, move || f(&api))));
    }

    /// Recherche de la dernière version publiée.
    pub fn check(&mut self, ctx: &egui::Context, api: &Api) {
        if self.task.is_none() {
            self.failed = None;
            self.spawn(ctx, api, Call::Check);
        }
    }

    /// Relit l'état sans rien demander à GitHub (ouverture de l'onglet).
    pub fn refresh(&mut self, ctx: &egui::Context, api: &Api) {
        if self.task.is_none() {
            self.spawn(ctx, api, Call::Status);
        }
    }

    /// « Installer » : télécharge s'il le faut, puis va jusqu'au redémarrage.
    pub fn install(&mut self, ctx: &egui::Context, api: &Api) {
        self.wanted = true;
        self.forced = false;
        self.failed = None;
        self.hidden = None;
        self.reset_countdown();
        self.quick = self.ready();
        if self.quick {
            return;
        }
        // Affiché tout de suite. Une lecture d'état en vol est abandonnée : sa réponse, plus
        // ancienne que cette demande, dirait que rien ne se télécharge.
        if let Some(s) = self.status.as_mut() {
            (s.state, s.received, s.total, s.download_error) = (DownloadState::Downloading, 0, 0, None);
        }
        self.spawn(ctx, api, Call::Download);
    }

    /// « Installer maintenant » : sans attendre ce qui travaille.
    pub fn install_now(&mut self) {
        self.forced = true;
    }

    /// « Plus tard » : rien ne s'installe, la carte se masque jusqu'au prochain lancement.
    /// Un téléchargement commencé se termine et servira la fois suivante.
    pub fn later(&mut self) {
        self.wanted = false;
        self.forced = false;
        self.failed = None;
        self.reset_countdown();
        self.hidden = self.latest().map(|l| l.version.clone());
    }

    /// L'installation n'a pas pu se faire : dit à l'utilisateur, qui peut réessayer.
    pub fn fail(&mut self, message: impl Into<String>) {
        self.wanted = false;
        self.forced = false;
        self.leaving = false;
        self.reset_countdown();
        self.failed = Some(message.into());
    }

    fn reset_countdown(&mut self) {
        self.countdown = None;
        self.remaining = COUNTDOWN as u32;
    }

    /// Plan à exécuter, donné une seule fois : à la coquille de fermer l'application.
    pub fn take_plan(&mut self) -> Option<Plan> {
        self.plan.take()
    }

    /// À chaque image : résultat reçu, état relu quand il le faut, pas suivant du parcours.
    pub fn poll(&mut self, ctx: &egui::Context, api: &Api) {
        let (now, typed) = ctx.input(|i| {
            let typed = i.events.iter().any(|e| matches!(e, egui::Event::Text(_) | egui::Event::Paste(_) | egui::Event::Ime(_) | egui::Event::Key { pressed: true, .. }));
            (i.time, typed)
        });
        if let Some((call, task)) = self.task.as_mut() {
            let call = *call;
            if let Some(result) = task.take() {
                self.task = None;
                self.receive(call, result, now);
            }
        }
        self.advance(now, typed);
        let downloading = self.status.as_ref().is_some_and(|s| s.state.busy() || s.checking);
        let watching = self.wanted && !self.leaving;
        if !(downloading || watching) {
            return;
        }
        if self.task.is_none() && now >= self.next_poll {
            self.next_poll = now + if downloading { 0.4 } else { 1.0 };
            self.spawn(ctx, api, Call::Status);
        }
        ctx.request_repaint_after(std::time::Duration::from_millis(if downloading { 120 } else { 250 }));
    }

    fn receive(&mut self, call: Call, result: ApiResult<Status>, now: f64) {
        match result {
            Ok(s) => {
                self.error = None;
                self.seen = now;
                self.status = Some(s);
            }
            // Le téléchargement n'a pas commencé : l'état affiché d'avance était faux.
            Err(e) if call == Call::Download => {
                if let Some(s) = self.status.as_mut() {
                    s.state = DownloadState::Idle;
                }
                self.fail(e.message);
            }
            Err(e) => self.error = Some(e.message),
        }
    }

    /// Pas suivant du parcours demandé : échec du téléchargement, attente, compte à rebours,
    /// puis plan. `typed` : une touche vient d'être frappée, le compte repart.
    fn advance(&mut self, now: f64, typed: bool) {
        if !self.wanted || self.leaving {
            return;
        }
        if !self.ready() {
            self.reset_countdown();
            if let Some(s) = self.status.as_ref().filter(|s| s.state == DownloadState::Error) {
                let message = s.download_error.clone().unwrap_or_else(|| "Le téléchargement a échoué.".to_owned());
                self.fail(message);
            }
            return;
        }
        if !self.forced {
            if !self.activity().is_idle() {
                self.quick = false;
                self.reset_countdown();
                return;
            }
            let wait = if self.quick { 0.0 } else { COUNTDOWN };
            let since = *self.countdown.get_or_insert(now);
            let since = if typed { now } else { since };
            self.countdown = Some(since);
            self.remaining = (wait - (now - since)).ceil().max(1.0) as u32;
            // L'état doit être récent : une session a pu démarrer depuis la dernière lecture.
            if now - since < wait || now - self.seen > FRESH {
                return;
            }
        }
        let Some(install) = self.place.target().map(Path::to_path_buf) else { return };
        let staged = if self.installed_is_latest() { None } else { self.status.as_ref().and_then(|s| s.staged.clone()) };
        self.leaving = true;
        self.plan = Some(Plan { staged, install });
    }
}

/// Recherche automatique due ? `launch` : l'application vient de s'ouvrir, une version déjà
/// trouvée et pas installée est alors proposée de nouveau sans attendre les 12 heures.
pub fn auto_check_due(prefs: &Prefs, now_ms: i64, launch: bool) -> bool {
    if prefs.bool(AUTO_PREF) == Some(false) {
        return false;
    }
    if launch && prefs.str(PENDING_PREF).is_some_and(|v| newer(v, VERSION)) {
        return true;
    }
    let last = prefs.get(LAST_CHECK_PREF).and_then(Value::as_i64).unwrap_or(0);
    now_ms - last >= AUTO_INTERVAL_MS
}

/// Où une mise à jour s'installe.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Install {
    /// Version installée : dossier de l'exécutable, avec `node.exe` et `server\`, remplacé
    /// sur place.
    Packaged(PathBuf),
    /// Copie compilée depuis les sources, jamais remplacée : la version publiée va dans ce
    /// dossier (`release\HectorLLM` du dépôt). `None` : dépôt introuvable.
    Source(Option<PathBuf>),
}

impl Default for Install {
    fn default() -> Self {
        Install::Source(None)
    }
}

impl Install {
    pub fn target(&self) -> Option<&Path> {
        match self {
            Install::Packaged(dir) => Some(dir),
            Install::Source(dir) => dir.as_deref(),
        }
    }
}

/// Le dossier d'un exécutable est-il celui d'une version installée ?
pub fn packaged_dir(dir: &Path) -> bool {
    dir.join("node.exe").is_file() && dir.join("server").join("index.js").is_file() && dir.join("server").join("app.js").is_file()
}

/// Version d'une copie installée et complète (celle de son serveur).
pub fn installed_version(dir: &Path) -> Option<String> {
    if !packaged_dir(dir) || !dir.join("HectorLLM.exe").is_file() {
        return None;
    }
    let text = std::fs::read_to_string(dir.join("server").join("package.json")).ok()?;
    serde_json::from_str::<Value>(&text).ok()?.get("version")?.as_str().map(str::to_owned)
}

/// Dossier d'installation des versions publiées pour une copie compilée dans un dépôt
/// (`client\target\<profil>\`) : là où `client/scripts/package.ps1` les prépare.
fn beside_sources(exe_dir: &Path) -> Option<PathBuf> {
    let root = exe_dir.ancestors().take(7).find(|d| d.join("client").join("Cargo.toml").is_file() && d.join("server").join("index.js").is_file())?;
    Some(root.join("release").join("HectorLLM"))
}

/// Installation de l'application en cours d'exécution.
pub fn install() -> Install {
    match std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf)) {
        Some(dir) if packaged_dir(&dir) => Install::Packaged(dir),
        Some(dir) => Install::Source(beside_sources(&dir)),
        None => Install::Source(None),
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
        assert!(auto_check_due(&p, now, false), "jamais vérifié");
        p.set(LAST_CHECK_PREF, now);
        assert!(!auto_check_due(&p, now + 3600 * 1000, false), "il y a une heure");
        assert!(auto_check_due(&p, now + 13 * 3600 * 1000, false), "il y a treize heures");
        // Version trouvée au lancement précédent et pas installée : proposée dès l'ouverture.
        p.set(PENDING_PREF, "99.0.0");
        assert!(auto_check_due(&p, now + 3600 * 1000, true) && !auto_check_due(&p, now + 3600 * 1000, false));
        p.set(PENDING_PREF, VERSION);
        assert!(!auto_check_due(&p, now + 3600 * 1000, true), "installée depuis");
        p.set(PENDING_PREF, "99.0.0");
        p.set(AUTO_PREF, false);
        assert!(!auto_check_due(&p, now + 13 * 3600 * 1000, true), "recherche désactivée");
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

    /// Version 99.0.0 publiée, dans l'état de téléchargement donné.
    fn published(state: &str, activity: Value) -> Status {
        Status::from_json(&json!({
            "available": true, "latest": { "version": "99.0.0" }, "activity": activity,
            "download": { "state": state, "received": 1, "total": 2, "error": (state == "error").then_some("Réseau coupé."), "dir": (state == "ready").then_some("C:\\maj\\HectorLLM") }
        }))
    }

    fn store(place: Install, s: Status) -> UpdateStore {
        let mut u = UpdateStore { status: Some(s), ..Default::default() };
        u.set_place(place);
        u
    }

    fn installed() -> Install {
        Install::Packaged(PathBuf::from("C:\\Hector"))
    }

    #[test]
    fn versions_are_compared_by_number() {
        assert!(newer("0.10.0", "0.9.3") && newer("v1.0.0", "0.9.9") && newer("0.2.3-beta.1", "0.2.2"));
        assert!(!newer("0.2.2", "0.2.2") && !newer("0.2.1", "0.2.2") && !newer("bientôt", "0.2.2") && !newer("0.2", "0.1.0"));
    }

    #[test]
    fn one_click_goes_to_the_restart_after_a_countdown() {
        let mut u = store(installed(), published("idle", json!({})));
        assert_eq!(u.stage(), Stage::Available);
        u.wanted = true;
        u.receive(Call::Status, Ok(published("downloading", json!({}))), 1.0);
        u.advance(1.0, false);
        assert_eq!(u.stage(), Stage::Downloading(Some(0.5)));
        u.receive(Call::Status, Ok(published("ready", json!({}))), 10.0);
        u.advance(10.0, false);
        assert_eq!(u.stage(), Stage::Countdown(5));
        // Une frappe relance le compte.
        u.advance(14.0, true);
        assert_eq!(u.stage(), Stage::Countdown(5));
        u.advance(18.5, false);
        assert_eq!(u.stage(), Stage::Countdown(1));
        // Compte écoulé, mais état trop ancien : il faut d'abord le relire.
        u.advance(19.5, false);
        assert!(u.take_plan().is_none());
        u.receive(Call::Status, Ok(published("ready", json!({}))), 19.6);
        u.advance(19.7, false);
        assert_eq!(u.stage(), Stage::Restarting);
        assert_eq!(u.take_plan(), Some(Plan { staged: Some(PathBuf::from("C:\\maj\\HectorLLM")), install: PathBuf::from("C:\\Hector") }));
        assert!(u.take_plan().is_none(), "donné une seule fois");

        // Déjà téléchargée au moment du clic : dès que l'état est relu, sans compte à rebours.
        let mut u = store(installed(), published("ready", json!({})));
        (u.wanted, u.quick) = (true, true);
        u.advance(50.0, false);
        assert!(u.take_plan().is_none(), "état trop ancien");
        u.receive(Call::Status, Ok(published("ready", json!({}))), 50.3);
        u.advance(50.3, false);
        assert!(u.take_plan().is_some());
    }

    #[test]
    fn work_in_progress_holds_the_restart_until_forced() {
        let mut u = store(installed(), published("ready", json!({ "sessions": 2 })));
        u.wanted = true;
        u.advance(1.0, false);
        let Stage::Waiting(a) = u.stage() else { panic!("{:?}", u.stage()) };
        assert_eq!(a.reason(), "Elle s’installera quand 2 sessions en cours auront fini.");
        // Une session démarre pendant le compte à rebours : il s'arrête.
        u.receive(Call::Status, Ok(published("ready", json!({}))), 2.0);
        u.advance(2.0, false);
        u.receive(Call::Status, Ok(published("ready", json!({ "commands": 1 }))), 6.9);
        u.advance(7.1, false);
        assert!(matches!(u.stage(), Stage::Waiting(_)) && u.take_plan().is_none());
        // Un message non envoyé serait perdu.
        u.receive(Call::Status, Ok(published("ready", json!({}))), 8.0);
        u.set_unsent(true, true);
        u.advance(20.0, false);
        assert!(matches!(u.stage(), Stage::Waiting(Activity { unsent: true, .. })) && u.take_plan().is_none());
        u.install_now();
        u.advance(20.1, false);
        assert!(u.take_plan().is_some());
    }

    #[test]
    fn a_preview_server_holds_the_restart_and_is_named() {
        let mut u = store(installed(), published("ready", json!({ "servers": ["ComfyUI"] })));
        u.wanted = true;
        u.advance(1.0, false);
        let Stage::Waiting(a) = u.stage() else { panic!("{:?}", u.stage()) };
        assert_eq!(a.reason(), "Elle s’installera quand le serveur « ComfyUI », lancé par Hector Code, sera arrêté.");
        u.receive(Call::Status, Ok(published("ready", json!({ "servers": ["web", "api"] }))), 30.0);
        u.advance(30.0, false);
        let Stage::Waiting(a) = u.stage() else { panic!("{:?}", u.stage()) };
        assert_eq!(a.reason(), "Elle s’installera quand 2 serveurs lancés par Hector Code seront arrêtés : web, api.");
        assert!(u.take_plan().is_none());
        // Arrêtés : le compte à rebours part. Un serveur qui n'en dit rien n'en a pas.
        u.receive(Call::Status, Ok(published("ready", json!({}))), 40.0);
        u.advance(40.0, false);
        assert_eq!(u.stage(), Stage::Countdown(5));
    }

    #[test]
    fn a_failure_is_said_and_later_hides_the_card() {
        let mut u = store(installed(), published("idle", json!({})));
        u.wanted = true;
        u.receive(Call::Status, Ok(published("error", json!({}))), 1.0);
        u.advance(1.0, false);
        assert_eq!(u.stage(), Stage::Failed("Réseau coupé.".into()));
        u.later();
        assert_eq!(u.stage(), Stage::Available);
        assert!(u.is_hidden());
    }

    #[test]
    fn a_source_build_installs_beside_or_opens_the_installed_copy() {
        let repo = std::env::temp_dir().join(format!("hector-depot-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&repo);
        let exe_dir = repo.join("client").join("target").join("release");
        std::fs::create_dir_all(&exe_dir).unwrap();
        std::fs::create_dir_all(repo.join("server")).unwrap();
        assert_eq!(beside_sources(&exe_dir), None, "pas un dépôt d'HectorLLM");
        std::fs::write(repo.join("client").join("Cargo.toml"), "").unwrap();
        std::fs::write(repo.join("server").join("index.js"), "").unwrap();
        let dir = beside_sources(&exe_dir).unwrap();
        assert_eq!(dir, repo.join("release").join("HectorLLM"));

        let offered = |dir: &Path| store(Install::Source(Some(dir.to_path_buf())), published("idle", json!({}))).stage();
        assert_eq!(offered(&dir), Stage::Available);
        std::fs::create_dir_all(dir.join("server")).unwrap();
        for f in ["HectorLLM.exe", "node.exe", "server/index.js", "server/app.js"] {
            std::fs::write(dir.join(f), "").unwrap();
        }
        std::fs::write(dir.join("server").join("package.json"), r#"{ "version": "98.0.0" }"#).unwrap();
        assert_eq!(offered(&dir), Stage::Available, "copie installée plus ancienne");
        std::fs::write(dir.join("server").join("package.json"), r#"{ "version": "99.0.0" }"#).unwrap();
        assert_eq!(offered(&dir), Stage::Open, "déjà installée : rien à télécharger");
        let mut u = store(Install::Source(Some(dir.clone())), published("idle", json!({})));
        u.wanted = true;
        u.install_now();
        u.advance(1.0, false);
        assert_eq!(u.take_plan(), Some(Plan { staged: None, install: dir }));
        assert_eq!(store(Install::default(), published("idle", json!({}))).stage(), Stage::Unsupported);
        let _ = std::fs::remove_dir_all(&repo);
    }
}
