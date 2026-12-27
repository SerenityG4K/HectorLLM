//! Git d'une session (panneau « Git » du mode Code) : état du dépôt, diffs, historique,
//! branches, et les opérations que l'utilisateur demande. Le serveur exécute git et fait foi
//! (`server/utils/code/git.js`, contrat `docs/contrat-git.md`) ; ce module tient, par session,
//! ce qui a été lu et la file des opérations.
//!
//! - **Une opération à la fois** : elles partent dans l'ordre où elles sont demandées. Cocher un
//!   fichier se voit tout de suite, sans attendre git ; l'état rendu par le serveur remplace
//!   l'affichage quand la file est vide.
//! - **Pas de surveillance** : l'état est relu quand la vue le demande ([`GitStore::refresh`] :
//!   session ouverte, fin d'un tour, retour à la fenêtre…) et après chaque opération.

use std::collections::{HashMap, VecDeque};
use std::time::Duration;

use hector_core::Inbox;
use hector_core::api::{Api, ApiError, Cancel, Flow, StreamOptions, enc};
use serde_json::{Value, json};

use crate::format::split_reasoning;
use crate::store::Loadable;

/// Un commit peut lancer les vérifications du dépôt, un envoi peut être long (le serveur
/// arrête git au bout de dix minutes).
const CHANGE_TIMEOUT: Duration = Duration::from_secs(11 * 60);
/// Silence maximal du flux de rédaction (le serveur envoie un battement toutes les 15 s).
const IDLE: Duration = Duration::from_secs(120);
/// Commits lus à la fois.
const LOG_PAGE: usize = 50;

fn text(v: &Value, key: &str) -> Option<String> {
    v.get(key).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned)
}

fn count(v: &Value, key: &str) -> usize {
    v.get(key).and_then(Value::as_u64).unwrap_or(0) as usize
}

fn flag(v: &Value, key: &str) -> bool {
    v.get(key).and_then(Value::as_bool).unwrap_or(false)
}

fn list<T>(v: &Value, key: &str, f: impl Fn(&Value) -> Option<T>) -> Vec<T> {
    v.get(key).and_then(Value::as_array).map(|a| a.iter().filter_map(f).collect()).unwrap_or_default()
}

/// Part d'un fichier déjà dans le prochain commit (la case cochée).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Staged {
    #[default]
    None,
    /// Une partie seulement : modifié de nouveau après avoir été coché.
    Partial,
    All,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FileStatus {
    #[default]
    Modified,
    /// Nouveau (jamais commité).
    New,
    Deleted,
    Renamed,
    Conflict,
}

impl FileStatus {
    fn from_id(id: &str) -> Self {
        match id {
            "added" | "untracked" | "copied" => FileStatus::New,
            "deleted" => FileStatus::Deleted,
            "renamed" => FileStatus::Renamed,
            "conflict" => FileStatus::Conflict,
            _ => FileStatus::Modified,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            FileStatus::Modified => "Modifié",
            FileStatus::New => "Nouveau",
            FileStatus::Deleted => "Supprimé",
            FileStatus::Renamed => "Renommé",
            FileStatus::Conflict => "En conflit",
        }
    }
}

/// Fichier modifié, dans l'arbre de travail ou dans un commit.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GitFile {
    /// Chemin relatif au dépôt, avec des « / ».
    pub path: String,
    pub old_path: Option<String>,
    pub status: FileStatus,
    pub staged: Staged,
    pub added: usize,
    pub removed: usize,
    pub binary: bool,
    /// Son nom annonce des secrets (`.env`, clé privée…).
    pub secret: bool,
    pub submodule: bool,
    /// Dossier nouveau, montré en un seul élément.
    pub folder: bool,
}

impl GitFile {
    fn from_value(v: &Value) -> Option<GitFile> {
        Some(GitFile {
            path: text(v, "path")?,
            old_path: text(v, "oldPath"),
            status: FileStatus::from_id(v.get("status").and_then(Value::as_str).unwrap_or_default()),
            staged: match v.get("staged").and_then(Value::as_str) {
                Some("all") => Staged::All,
                Some("partial") => Staged::Partial,
                _ => Staged::None,
            },
            added: count(v, "added"),
            removed: count(v, "removed"),
            binary: flag(v, "binary"),
            secret: flag(v, "secret"),
            submodule: flag(v, "submodule"),
            folder: flag(v, "folder"),
        })
    }

    /// Nom du fichier.
    pub fn name(&self) -> &str {
        self.path.rsplit('/').next().unwrap_or(&self.path)
    }

    /// Dossier qui le contient (vide à la racine du dépôt).
    pub fn dir(&self) -> &str {
        self.path.rsplit_once('/').map_or("", |(d, _)| d)
    }
}

/// Fusion, rebasage ou report commencé et pas terminé.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Operation {
    pub kind: String,
    /// Message de commit que git propose.
    pub message: String,
}

impl Operation {
    /// Avec son article : « la fusion », « le rebasage ».
    pub fn label(&self) -> &'static str {
        match self.kind.as_str() {
            "merge" => "la fusion",
            "rebase" => "le rebasage",
            "cherry-pick" => "le report de commit",
            _ => "l’annulation de commit",
        }
    }

    pub fn is_merge(&self) -> bool {
        self.kind == "merge"
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GitStatus {
    /// Git est installé.
    pub available: bool,
    pub is_repo: bool,
    /// Dossier que git refuse de lire.
    pub error: Option<GitFail>,
    pub root: String,
    /// Branche ouverte (None : HEAD détaché).
    pub branch: Option<String>,
    /// Dernier commit, abrégé (None : aucun commit).
    pub head: Option<String>,
    pub head_subject: String,
    pub upstream: Option<String>,
    pub ahead: usize,
    pub behind: usize,
    pub operation: Option<Operation>,
    pub total: usize,
    pub conflicts: usize,
    pub staged_count: usize,
    pub files: Vec<GitFile>,
    pub remotes: Vec<String>,
    /// Nom et adresse qui signent les commits.
    pub identity: Option<(String, String)>,
    pub main_branch: Option<String>,
    /// Page du dépôt distant.
    pub web: Option<String>,
    /// Page de création d'une demande de fusion pour cette branche.
    pub pull_request: Option<String>,
    /// Fichiers et dépôts distants lus (panneau), et non la seule branche (pastille).
    pub full: bool,
}

impl GitStatus {
    pub fn from_value(v: &Value) -> GitStatus {
        let identity = v.get("identity").and_then(|i| Some((text(i, "name")?, text(i, "email")?)));
        let head = v.get("head");
        GitStatus {
            available: flag(v, "available"),
            is_repo: flag(v, "isRepo"),
            error: v.get("error").filter(|e| e.is_object()).map(|e| GitFail { code: text(e, "code").unwrap_or_default(), message: text(e, "message").unwrap_or_default(), detail: text(e, "detail").unwrap_or_default() }),
            root: text(v, "root").unwrap_or_default(),
            branch: text(v, "branch"),
            head: head.and_then(|h| text(h, "short")),
            head_subject: head.and_then(|h| text(h, "subject")).unwrap_or_default(),
            upstream: text(v, "upstream"),
            ahead: count(v, "ahead"),
            behind: count(v, "behind"),
            operation: v.get("operation").and_then(|o| Some(Operation { kind: text(o, "kind")?, message: text(o, "message").unwrap_or_default() })),
            total: count(v, "total"),
            conflicts: count(v, "conflicts"),
            staged_count: count(v, "stagedCount"),
            files: list(v, "files", GitFile::from_value),
            remotes: list(v, "remotes", |r| text(r, "name")),
            identity,
            main_branch: text(v, "mainBranch"),
            web: text(v, "web"),
            pull_request: text(v, "pullRequest"),
            full: v.get("files").is_some_and(Value::is_array),
        }
    }

    /// Nom à montrer : la branche, sinon le commit ouvert.
    pub fn place(&self) -> String {
        match (&self.branch, &self.head) {
            (Some(b), _) => b.clone(),
            (None, Some(h)) => format!("commit {h}"),
            (None, None) => "aucune branche".into(),
        }
    }

    /// Case « tout » : état commun des fichiers.
    pub fn staged_all(&self) -> Staged {
        if self.total == 0 || self.staged_count == 0 {
            return Staged::None;
        }
        if self.staged_count >= self.total && self.files.iter().all(|f| f.staged == Staged::All) { Staged::All } else { Staged::Partial }
    }
}

/// Échec d'une opération : message lisible, et réponse de git telle quelle.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GitFail {
    pub code: String,
    pub message: String,
    pub detail: String,
}

impl From<ApiError> for GitFail {
    fn from(e: ApiError) -> Self {
        let data = e.data.unwrap_or(Value::Null);
        GitFail { code: text(&data, "code").unwrap_or_default(), message: e.message, detail: text(&data, "detail").unwrap_or_default() }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Commit {
    pub hash: String,
    pub short: String,
    pub author: String,
    pub at: i64,
    pub refs: Vec<String>,
    pub subject: String,
    /// Déjà sur un dépôt distant.
    pub pushed: bool,
    pub merge: bool,
}

impl Commit {
    fn from_value(v: &Value) -> Option<Commit> {
        Some(Commit {
            hash: text(v, "hash")?,
            short: text(v, "short")?,
            author: text(v, "author").unwrap_or_default(),
            at: v.get("at").and_then(Value::as_i64).unwrap_or_default(),
            refs: list(v, "refs", |r| r.as_str().map(str::to_owned)),
            subject: text(v, "subject").unwrap_or_default(),
            pushed: flag(v, "pushed"),
            merge: flag(v, "merge"),
        })
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CommitDetail {
    pub message: String,
    pub files: Vec<GitFile>,
    pub total: usize,
    pub web: Option<String>,
}

impl CommitDetail {
    fn from_value(v: &Value) -> CommitDetail {
        CommitDetail { message: text(v, "message").unwrap_or_default(), files: list(v, "files", GitFile::from_value), total: count(v, "total"), web: text(v, "web") }
    }

    /// Corps du message, sans sa première ligne.
    pub fn body(&self) -> &str {
        self.message.split_once('\n').map_or("", |(_, b)| b.trim())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Branch {
    pub name: String,
    pub remote: bool,
    pub current: bool,
    pub at: i64,
    pub subject: String,
    /// Ouverte dans un autre dossier de travail.
    pub elsewhere: Option<String>,
}

impl Branch {
    fn from_value(v: &Value) -> Option<Branch> {
        Some(Branch {
            name: text(v, "name")?,
            remote: flag(v, "remote"),
            current: flag(v, "current"),
            at: v.get("at").and_then(Value::as_i64).unwrap_or_default(),
            subject: text(v, "subject").unwrap_or_default(),
            elsewhere: text(v, "elsewhere"),
        })
    }
}

/// Réunir deux branches qui ont divergé.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PullHow {
    Merge,
    Rebase,
}

/// Opération demandée par l'utilisateur.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GitOp {
    Init,
    /// Cocher (`on`) ou décocher des fichiers ; tous si `paths` est vide.
    Stage { paths: Vec<String>, on: bool },
    /// Abandonner les modifications ; toutes si `paths` est vide.
    Discard { paths: Vec<String> },
    Commit { message: String, all: bool, push: bool },
    Identity { name: String, email: String },
    Remote { url: String },
    Switch { branch: String, create: bool },
    Fetch,
    Pull { how: Option<PullHow> },
    Push,
    Abort,
    Continue,
}

impl GitOp {
    fn is_index(&self) -> bool {
        matches!(self, GitOp::Stage { .. })
    }

    /// Ce qui se passe, pendant l'attente.
    pub fn progress(&self) -> &'static str {
        match self {
            GitOp::Init => "Création du dépôt…",
            GitOp::Stage { .. } => "Mise à jour…",
            GitOp::Discard { .. } => "Abandon des modifications…",
            GitOp::Commit { .. } => "Commit en cours…",
            GitOp::Identity { .. } | GitOp::Remote { .. } => "Enregistrement…",
            GitOp::Switch { .. } => "Changement de branche…",
            GitOp::Fetch => "Lecture du dépôt distant…",
            GitOp::Pull { .. } => "Récupération des commits…",
            GitOp::Push => "Envoi des commits…",
            GitOp::Abort => "Abandon en cours…",
            GitOp::Continue => "Reprise en cours…",
        }
    }

    fn request(&self) -> (&'static str, Value) {
        let which = |paths: &Vec<String>| if paths.is_empty() { json!({ "all": true }) } else { json!({ "paths": paths }) };
        match self {
            GitOp::Init => ("init", json!({})),
            GitOp::Stage { paths, on: true } => ("stage", which(paths)),
            GitOp::Stage { paths, on: false } => ("unstage", which(paths)),
            GitOp::Discard { paths } => ("discard", which(paths)),
            GitOp::Commit { message, all, .. } => ("commit", json!({ "message": message, "all": all })),
            GitOp::Identity { name, email } => ("identity", json!({ "name": name, "email": email })),
            GitOp::Remote { url } => ("remote", json!({ "url": url })),
            GitOp::Switch { branch, create } => ("switch", json!({ "branch": branch, "create": create })),
            GitOp::Fetch => ("fetch", json!({})),
            GitOp::Pull { how } => ("pull", json!({ "how": how.map(|h| if h == PullHow::Merge { "merge" } else { "rebase" }) })),
            GitOp::Push => ("push", json!({})),
            GitOp::Abort => ("abort", json!({})),
            GitOp::Continue => ("continue", json!({})),
        }
    }

    /// Ce qui a été fait, à dire à l'utilisateur (rien si l'écran le montre déjà).
    fn done(&self, r: &Value) -> Option<String> {
        match self {
            GitOp::Commit { .. } => Some(format!("Commit {} créé", text(r, "short").unwrap_or_default())),
            GitOp::Push => Some(format!("Commits envoyés vers {}", text(r, "to").unwrap_or_default())),
            GitOp::Pull { .. } => Some(match count(r, "commits") {
                _ if !flag(r, "changed") => "Vous avez déjà les derniers commits".into(),
                1 => "1 commit récupéré".into(),
                n => format!("{n} commits récupérés"),
            }),
            _ => None,
        }
    }
}

/// Clé d'un diff : chemin, et commit (None : modifications en cours).
type DiffKey = (String, Option<String>);

/// Rédaction du message par le modèle.
struct Writing {
    seq: u64,
    raw: String,
    /// Message tapé avant (rendu si la rédaction échoue).
    before: String,
    cancel: Cancel,
}

/// Git d'une session.
#[derive(Default)]
pub struct Repo {
    pub status: Option<GitStatus>,
    /// Message de commit en cours de rédaction.
    pub message: String,
    /// Dernier échec, jusqu'à la prochaine opération ou sa fermeture.
    pub fail: Option<GitFail>,
    pub commits: Vec<Commit>,
    pub more_commits: bool,
    pub log_loading: bool,
    pub log_error: Option<String>,
    log_loaded: bool,
    pub details: HashMap<String, Loadable<CommitDetail>>,
    pub branches: Loadable<Vec<Branch>>,
    /// Diffs lus, avec l'état du dépôt (`rev`) dont ils datent.
    diffs: HashMap<DiffKey, (u64, Loadable<Value>)>,
    /// États du dépôt reçus.
    rev: u64,
    loading: bool,
    /// Le dernier échec vient d'une lecture : la prochaine réussie l'efface.
    read_failed: bool,
    /// Relire quand la lecture en cours finit (vrai : tout).
    again: Option<bool>,
    queue: VecDeque<GitOp>,
    current: Option<GitOp>,
    writing: Option<Writing>,
    /// Opérations finies : un état lu avant elles est périmé.
    epoch: u64,
}

impl Repo {
    /// Opération en cours ou en attente, hors cases cochées.
    pub fn busy(&self) -> Option<&GitOp> {
        self.current.iter().chain(&self.queue).find(|o| !o.is_index())
    }

    pub fn loading(&self) -> bool {
        self.loading
    }

    pub fn writing(&self) -> bool {
        self.writing.is_some()
    }

    /// Le modèle réfléchit encore : aucun mot du message n'est arrivé.
    pub fn thinking(&self) -> bool {
        self.writing.is_some() && self.message.is_empty()
    }

    pub fn log_loaded(&self) -> bool {
        self.log_loaded
    }

    pub fn diff(&self, path: &str, commit: Option<&str>) -> Option<&Loadable<Value>> {
        self.diffs.get(&(path.to_owned(), commit.map(str::to_owned))).map(|(_, d)| d)
    }

    /// Coche ou décoche à l'écran, avant la réponse du serveur.
    fn mark(&mut self, paths: &[String], on: bool) {
        let Some(s) = self.status.as_mut() else { return };
        let to = if on { Staged::All } else { Staged::None };
        for f in s.files.iter_mut().filter(|f| paths.is_empty() || paths.contains(&f.path)) {
            f.staged = to;
        }
        s.staged_count = if paths.is_empty() { if on { s.total } else { 0 } } else { s.files.iter().filter(|f| f.staged != Staged::None).count() };
    }

    fn apply_status(&mut self, next: GitStatus) {
        // Une lecture légère ne fait pas disparaître la liste du panneau quand rien n'a changé.
        if let Some(old) = &self.status
            && old.full
            && !next.full
            && next.is_repo
            && (&old.branch, &old.head, old.total, old.staged_count) == (&next.branch, &next.head, next.total, next.staged_count)
        {
            return;
        }
        let moved = self.status.as_ref().is_none_or(|s| s.head != next.head || s.branch != next.branch || s.upstream != next.upstream || s.ahead != next.ahead);
        if moved {
            self.log_loaded = false;
            self.branches.value = None;
        }
        // Message proposé par git pour une fusion.
        if let Some(op) = &next.operation
            && self.message.trim().is_empty()
            && self.status.as_ref().and_then(|s| s.operation.as_ref()) != Some(op)
        {
            self.message = op.message.clone();
        }
        // Diffs des fichiers toujours modifiés : gardés à l'écran le temps d'être relus.
        if next.full {
            self.rev += 1;
            self.diffs.retain(|(p, c), _| c.is_some() || next.files.iter().any(|f| &f.path == p));
        }
        self.status = Some(next);
    }
}

enum Msg {
    Status { session: String, epoch: u64, result: Result<GitStatus, GitFail> },
    Done { session: String, result: Result<(Value, GitStatus), GitFail> },
    Diff { session: String, key: DiffKey, result: Result<Value, String> },
    Log { session: String, skip: usize, result: Result<(Vec<Commit>, bool), String> },
    Detail { session: String, hash: String, result: Result<CommitDetail, String> },
    Branches { session: String, result: Result<Vec<Branch>, String> },
    Token { session: String, seq: u64, text: String },
    Written { session: String, seq: u64, result: Result<String, String> },
}

/// Git de toutes les sessions ouvertes depuis le lancement.
pub struct GitStore {
    api: Api,
    inbox: Inbox<Msg>,
    repos: HashMap<String, Repo>,
    /// Opérations finies, à annoncer.
    done: Vec<String>,
    seq: u64,
}

fn route(session: &str, tail: &str) -> String {
    format!("/api/code/git/{}/{tail}", enc(session))
}

impl GitStore {
    pub fn new(api: Api, ctx: &egui::Context) -> Self {
        GitStore { api, inbox: Inbox::new(ctx), repos: HashMap::new(), done: Vec::new(), seq: 0 }
    }

    pub fn repo(&self, session: &str) -> Option<&Repo> {
        self.repos.get(session)
    }

    pub fn repo_mut(&mut self, session: &str) -> &mut Repo {
        self.repos.entry(session.to_owned()).or_default()
    }

    /// Opérations finies depuis le dernier appel (« Commit abc créé »), à annoncer.
    pub fn take_done(&mut self) -> Vec<String> {
        std::mem::take(&mut self.done)
    }

    /// Relit l'état du dépôt ; `full` : fichiers et dépôts distants (panneau ouvert).
    pub fn refresh(&mut self, session: &str, full: bool) {
        let r = self.repos.entry(session.to_owned()).or_default();
        // L'opération en cours rendra elle-même l'état du dépôt.
        if r.current.is_some() {
            return;
        }
        if r.loading {
            r.again = Some(full || r.again == Some(true));
            return;
        }
        r.loading = true;
        let (api, s, epoch) = (self.api.clone(), session.to_owned(), r.epoch);
        self.inbox.sender().spawn(move |out| {
            let path = route(&s, if full { "status" } else { "status?stats=0" });
            let result = api.get(&path).map(|v| GitStatus::from_value(&v)).map_err(GitFail::from);
            out.send(Msg::Status { session: s, epoch, result });
        });
    }

    /// Lance une opération, ou la met à la suite de celles en cours.
    pub fn run(&mut self, session: &str, op: GitOp) {
        let r = self.repos.entry(session.to_owned()).or_default();
        if let GitOp::Stage { paths, on } = &op {
            r.mark(paths, *on);
        } else {
            r.fail = None;
        }
        r.queue.push_back(op);
        self.pump(session);
    }

    fn pump(&mut self, session: &str) {
        let Some(r) = self.repos.get_mut(session) else { return };
        if r.current.is_some() {
            return;
        }
        let Some(op) = r.queue.pop_front() else { return };
        let (tail, body) = op.request();
        r.current = Some(op);
        let (api, s) = (self.api.clone(), session.to_owned());
        self.inbox.sender().spawn(move |out| {
            let bytes = serde_json::to_vec(&body).unwrap_or_default();
            let result = api
                .post_bytes(&route(&s, tail), "application/json", &bytes, CHANGE_TIMEOUT)
                .map(|v| (v.get("result").cloned().unwrap_or_default(), GitStatus::from_value(v.get("status").unwrap_or(&Value::Null))))
                .map_err(GitFail::from);
            out.send(Msg::Done { session: s, result });
        });
    }

    /// Demande le diff d'un fichier, s'il n'est pas déjà lu pour l'état actuel du dépôt (celui
    /// d'un commit ne change jamais).
    pub fn load_diff(&mut self, session: &str, path: &str, commit: Option<&str>) {
        let key = (path.to_owned(), commit.map(str::to_owned));
        let r = self.repo_mut(session);
        let now = r.rev;
        let (rev, d) = r.diffs.entry(key.clone()).or_default();
        if d.loading || ((d.value.is_some() || d.error.is_some()) && (*rev == now || commit.is_some())) {
            return;
        }
        *rev = now;
        d.loading = true;
        let (api, s) = (self.api.clone(), session.to_owned());
        self.inbox.sender().spawn(move |out| {
            let commit = key.1.as_deref().map(|c| format!("&commit={}", enc(c))).unwrap_or_default();
            let result = api.get(&route(&s, &format!("diff?path={}{commit}", enc(&key.0)))).map_err(|e| e.message);
            out.send(Msg::Diff { session: s, key, result });
        });
    }

    /// Lit l'historique ; `more` : la suite.
    pub fn load_log(&mut self, session: &str, more: bool) {
        let r = self.repo_mut(session);
        if r.log_loading || (r.log_loaded && !more) {
            return;
        }
        r.log_loading = true;
        r.log_error = None;
        let skip = if more { r.commits.len() } else { 0 };
        let (api, s) = (self.api.clone(), session.to_owned());
        self.inbox.sender().spawn(move |out| {
            let result = api.get(&route(&s, &format!("log?skip={skip}&limit={LOG_PAGE}"))).map(|v| (list(&v, "commits", Commit::from_value), flag(&v, "more"))).map_err(|e| e.message);
            out.send(Msg::Log { session: s, skip, result });
        });
    }

    pub fn load_detail(&mut self, session: &str, hash: &str) {
        let d = self.repo_mut(session).details.entry(hash.to_owned()).or_default();
        if d.loading || d.value.is_some() {
            return;
        }
        d.loading = true;
        d.error = None;
        let (api, s, hash) = (self.api.clone(), session.to_owned(), hash.to_owned());
        self.inbox.sender().spawn(move |out| {
            let result = api.get(&route(&s, &format!("commits/{}", enc(&hash)))).map(|v| CommitDetail::from_value(&v)).map_err(|e| e.message);
            out.send(Msg::Detail { session: s, hash, result });
        });
    }

    pub fn load_branches(&mut self, session: &str) {
        let b = &mut self.repo_mut(session).branches;
        if b.loading {
            return;
        }
        b.loading = true;
        b.error = None;
        let (api, s) = (self.api.clone(), session.to_owned());
        self.inbox.sender().spawn(move |out| {
            let result = api.get(&route(&s, "branches")).map(|v| list(&v, "branches", Branch::from_value)).map_err(|e| e.message);
            out.send(Msg::Branches { session: s, result });
        });
    }

    /// Fait rédiger le message de commit par le modèle de la session.
    pub fn write_message(&mut self, session: &str) {
        self.seq += 1;
        let seq = self.seq;
        let r = self.repos.entry(session.to_owned()).or_default();
        if r.writing.is_some() {
            return;
        }
        r.fail = None;
        let cancel = Cancel::new();
        r.writing = Some(Writing { seq, raw: String::new(), before: std::mem::take(&mut r.message), cancel: cancel.clone() });
        let (api, s) = (self.api.clone(), session.to_owned());
        self.inbox.sender().spawn(move |out| {
            let opts = StreamOptions { cancel: Some(cancel.clone()), idle_timeout: Some(IDLE) };
            let mut end = None;
            let r = api.stream("POST", &route(&s, "message"), Some(&json!({})), &opts, |ev| {
                let v = ev.json();
                match v.get("type").and_then(Value::as_str) {
                    Some("token") => {
                        out.send(Msg::Token { session: s.clone(), seq, text: text(&v, "text").unwrap_or_default() });
                    }
                    Some("done") => {
                        end = Some(Ok(text(&v, "message").unwrap_or_default()));
                        return Flow::Stop;
                    }
                    Some("error") => {
                        end = Some(Err(text(&v, "message").unwrap_or_else(|| "La rédaction a échoué.".into())));
                        return Flow::Stop;
                    }
                    _ => {}
                }
                Flow::Continue
            });
            let result = end.unwrap_or_else(|| {
                Err(match r {
                    // Arrêtée par l'utilisateur : rien à dire.
                    _ if cancel.is_cancelled() => String::new(),
                    Err(e) => e.message,
                    Ok(_) => "Le flux s’est interrompu avant la fin du message.".into(),
                })
            });
            out.send(Msg::Written { session: s, seq, result });
        });
    }

    /// Arrête la rédaction ; le message tapé avant revient.
    pub fn stop_writing(&mut self, session: &str) {
        if let Some(w) = self.repos.get(session).and_then(|r| r.writing.as_ref()) {
            w.cancel.cancel();
        }
    }

    /// Applique les réponses arrivées ; vrai si quelque chose a changé.
    pub fn poll(&mut self) -> bool {
        let msgs = self.inbox.drain();
        let any = !msgs.is_empty();
        for m in msgs {
            self.apply(m);
        }
        any
    }

    fn apply(&mut self, m: Msg) {
        match m {
            Msg::Status { session, epoch, result } => {
                let Some(r) = self.repos.get_mut(&session) else { return };
                r.loading = false;
                // Une opération est passée entre-temps : cet état est périmé.
                if r.epoch == epoch && r.current.is_none() {
                    match result {
                        Ok(s) => {
                            if std::mem::take(&mut r.read_failed) {
                                r.fail = None;
                            }
                            r.apply_status(s);
                        }
                        Err(e) => {
                            r.fail = Some(e);
                            r.read_failed = true;
                        }
                    }
                }
                if let Some(full) = r.again.take() {
                    self.refresh(&session, full);
                }
            }
            Msg::Done { session, result } => self.finish(&session, result),
            Msg::Diff { session, key, result } => {
                let Some((_, d)) = self.repos.get_mut(&session).and_then(|r| r.diffs.get_mut(&key)) else { return };
                d.loading = false;
                match result {
                    Ok(v) => *d = Loadable { value: Some(v), ..Default::default() },
                    Err(e) => d.error = Some(e),
                }
            }
            Msg::Log { session, skip, result } => {
                let Some(r) = self.repos.get_mut(&session) else { return };
                r.log_loading = false;
                // Lu même en échec : l'erreur propose de réessayer, sans boucle.
                r.log_loaded = true;
                match result {
                    Ok((list, more)) => {
                        r.commits.truncate(skip);
                        r.commits.extend(list);
                        r.more_commits = more;
                    }
                    Err(e) => r.log_error = Some(e),
                }
            }
            Msg::Detail { session, hash, result } => {
                let Some(d) = self.repos.get_mut(&session).and_then(|r| r.details.get_mut(&hash)) else { return };
                d.loading = false;
                match result {
                    Ok(v) => d.value = Some(v),
                    Err(e) => d.error = Some(e),
                }
            }
            Msg::Branches { session, result } => {
                let Some(r) = self.repos.get_mut(&session) else { return };
                r.branches.loading = false;
                match result {
                    Ok(v) => r.branches.value = Some(v),
                    Err(e) => r.branches.error = Some(e),
                }
            }
            Msg::Token { session, seq, text } => {
                let Some(r) = self.repos.get_mut(&session) else { return };
                if let Some(w) = r.writing.as_mut().filter(|w| w.seq == seq) {
                    w.raw.push_str(&text);
                    r.message = split_reasoning(&w.raw, true).answer.trim_start().to_owned();
                }
            }
            Msg::Written { session, seq, result } => {
                let Some(r) = self.repos.get_mut(&session) else { return };
                let Some(w) = r.writing.take_if(|w| w.seq == seq) else { return };
                match result {
                    Ok(m) => r.message = m,
                    Err(e) => {
                        r.message = w.before;
                        if !e.is_empty() {
                            r.fail = Some(GitFail { message: e, ..Default::default() });
                        }
                    }
                }
            }
        }
    }

    fn finish(&mut self, session: &str, result: Result<(Value, GitStatus), GitFail>) {
        let Some(r) = self.repos.get_mut(session) else { return };
        let Some(op) = r.current.take() else { return };
        r.epoch += 1;
        match result {
            Ok((value, status)) => {
                if r.queue.is_empty() {
                    r.apply_status(status);
                }
                self.done.extend(op.done(&value));
                if let GitOp::Commit { message, push, .. } = op {
                    if r.message == message {
                        r.message.clear();
                    }
                    if push {
                        r.queue.push_front(GitOp::Push);
                    }
                }
                self.pump(session);
            }
            Err(e) => {
                // La suite dépendait de cette opération.
                r.queue.clear();
                r.fail = Some(e);
                r.read_failed = false;
                self.refresh(session, true);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> GitStore {
        GitStore::new(Api::local(9), &egui::Context::default())
    }

    fn status(files: Value) -> GitStatus {
        let n = files.as_array().map_or(0, Vec::len);
        let staged = files.as_array().map_or(0, |a| a.iter().filter(|f| f["staged"] != "none").count());
        GitStatus::from_value(&json!({ "available": true, "isRepo": true, "branch": "main", "head": { "short": "abc1234", "subject": "S" }, "total": n, "stagedCount": staged, "files": files }))
    }

    fn two() -> GitStatus {
        status(json!([{ "path": "src/a.rs", "status": "modified", "staged": "none", "added": 3 }, { "path": "b.txt", "status": "untracked", "staged": "none" }]))
    }

    #[test]
    fn reads_the_status() {
        let s = two();
        assert!(s.full && s.is_repo);
        assert_eq!((s.files[0].name(), s.files[0].dir(), s.files[0].added), ("a.rs", "src", 3));
        assert_eq!((s.files[1].status, s.files[1].dir()), (FileStatus::New, ""));
        assert_eq!(s.staged_all(), Staged::None);
        assert_eq!(s.place(), "main");
        let light = GitStatus::from_value(&json!({ "available": true, "isRepo": true, "branch": null, "head": { "short": "abc" } }));
        assert!(!light.full);
        assert_eq!(light.place(), "commit abc");
    }

    #[test]
    fn checking_files_shows_at_once_and_waits_its_turn() {
        let mut g = store();
        g.repo_mut("s").apply_status(two());
        g.run("s", GitOp::Stage { paths: vec!["b.txt".into()], on: true });
        g.run("s", GitOp::Stage { paths: vec!["src/a.rs".into()], on: true });
        let r = g.repo("s").unwrap();
        assert_eq!(r.status.as_ref().unwrap().staged_all(), Staged::All);
        assert_eq!(r.queue.len(), 1, "une opération à la fois");
        assert!(r.busy().is_none(), "cocher ne bloque pas le panneau");
        // La réponse de la première ne défait pas la seconde, encore en attente.
        let first = status(json!([{ "path": "src/a.rs", "status": "modified", "staged": "none" }, { "path": "b.txt", "status": "untracked", "staged": "all" }]));
        g.finish("s", Ok((Value::Null, first)));
        assert_eq!(g.repo("s").unwrap().status.as_ref().unwrap().staged_count, 2);
    }

    #[test]
    fn commit_then_push_and_failures_keep_the_message() {
        let mut g = store();
        g.repo_mut("s").apply_status(two());
        g.repo_mut("s").message = "Titre".into();
        g.run("s", GitOp::Commit { message: "Titre".into(), all: true, push: true });
        assert!(g.repo("s").unwrap().busy().is_some());
        g.finish("s", Ok((json!({ "short": "def5678" }), status(json!([])))));
        let r = g.repo("s").unwrap();
        assert_eq!((r.message.as_str(), r.current.as_ref()), ("", Some(&GitOp::Push)));
        assert_eq!(g.take_done(), ["Commit def5678 créé"]);
        g.finish("s", Err(GitFail { code: "behind".into(), message: "En retard".into(), detail: String::new() }));
        assert_eq!(g.repo("s").unwrap().fail.as_ref().unwrap().code, "behind");

        g.repo_mut("s").message = "Autre".into();
        g.run("s", GitOp::Commit { message: "Autre".into(), all: true, push: true });
        assert!(g.repo("s").unwrap().fail.is_none(), "nouvelle tentative : l'ancien échec s'efface");
        g.finish("s", Err(GitFail { code: "failed".into(), ..Default::default() }));
        let r = g.repo("s").unwrap();
        assert_eq!(r.message, "Autre");
        assert!(r.queue.is_empty() && r.current.is_none(), "pas d'envoi après un commit refusé");
    }

    #[test]
    fn a_stale_status_is_ignored() {
        let mut g = store();
        g.repo_mut("s").apply_status(two());
        let epoch = g.repo("s").unwrap().epoch;
        g.run("s", GitOp::Commit { message: "x".into(), all: true, push: false });
        g.finish("s", Ok((Value::Null, status(json!([])))));
        g.apply(Msg::Status { session: "s".into(), epoch, result: Ok(two()) });
        assert_eq!(g.repo("s").unwrap().status.as_ref().unwrap().total, 0);
    }

    #[test]
    fn the_written_message_replaces_the_draft_unless_it_fails() {
        let mut g = store();
        g.repo_mut("s").message = "brouillon".into();
        g.write_message("s");
        assert!(g.repo("s").unwrap().thinking());
        g.apply(Msg::Token { session: "s".into(), seq: 1, text: "<think>voyons</think>\nCorrige".into() });
        assert_eq!(g.repo("s").unwrap().message, "Corrige");
        g.apply(Msg::Written { session: "s".into(), seq: 1, result: Err("Contexte dépassé".into()) });
        let r = g.repo("s").unwrap();
        assert_eq!((r.message.as_str(), r.fail.as_ref().unwrap().message.as_str()), ("brouillon", "Contexte dépassé"));
        g.write_message("s");
        g.apply(Msg::Written { session: "s".into(), seq: 2, result: Ok("Corrige le parseur".into()) });
        assert_eq!(g.repo("s").unwrap().message, "Corrige le parseur");
    }

    #[test]
    fn a_merge_offers_its_message_once() {
        let mut g = store();
        let mut s = two();
        s.operation = Some(Operation { kind: "merge".into(), message: "Merge branch 'x'".into() });
        g.repo_mut("s").apply_status(s.clone());
        assert_eq!(g.repo("s").unwrap().message, "Merge branch 'x'");
        g.repo_mut("s").message.clear();
        g.repo_mut("s").apply_status(s);
        assert_eq!(g.repo("s").unwrap().message, "");
    }
}
