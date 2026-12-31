//! Magasin du mode Code (portage de la logique d'état de `useCode.js`, sans React) :
//! sessions, session active (état REST + flux SSE réduit par [`crate::reducer`]),
//! envoi des tours, file d'attente, demandes en attente.
//!
//! Source de vérité = le serveur. Le tour d'Hector est détaché de l'interface :
//! changer de session ou de mode ferme seulement l'abonnement, le travail continue.
//! Chaque action réseau part sur un fil de travail ; [`CodeStore::poll`], appelé à
//! chaque image, intègre les résultats et les événements du flux (regroupés par image).

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use hector_core::api::{Api, ApiError, Cancel};
use hector_core::prefs::Prefs;
use hector_core::reasoning::Pick;
use hector_core::task::{Inbox, Outbox};
use hector_core::util::{now_ms, uid};
use regex::Regex;
use serde_json::{Value, json};

use crate::agent::{Agent, agent_for};
use crate::api::*;
use crate::catalog::ModelCatalog;
use crate::event::{CodeEvent, EventKind};
use crate::reducer::{Action, CodeState, SessionPatch, SessionSnapshot, SnapshotOptions};
use crate::stream::{Connection, StreamMsg, SubscribeOptions, run_subscription};
use crate::tasks::{BackgroundTask, CronJob, PushNote, TaskDetail, WorktreeInfo};
use crate::threads::{AgentSummary, AgentThread};
use crate::types::*;

/// Clé des préférences : session active mémorisée.
pub const ACTIVE_KEY: &str = "hector.code.activeSession";
/// Préfixe des préférences : historique des saisies d'une session.
pub const HISTORY_PREFIX: &str = "hector.code.history.";
const HISTORY_MAX: usize = 100;
const CACHE_MAX: usize = 8;
/// Rafraîchissement de la liste quand d'autres sessions travaillent en arrière-plan : leurs
/// pastilles (travaille, attend une action, a fini) suivent à 2 s près.
const OTHERS_BUSY_REFRESH: Duration = Duration::from_secs(2);
/// Rafraîchissement de la liste au repos : sessions créées ou relancées ailleurs
/// (orchestrateur MCP, tâche planifiée, autre fenêtre) visibles sans action de l'utilisateur.
const IDLE_REFRESH: Duration = Duration::from_secs(5);

// ---------------------------------------------------------------------------
// Tickets et résultats

static TICKETS: AtomicU64 = AtomicU64::new(1);

/// Identifiant d'une action asynchrone : son résultat revient dans un [`Outcome`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Ticket(pub u64);

pub(crate) fn next_ticket() -> Ticket {
    Ticket(TICKETS.fetch_add(1, Ordering::Relaxed))
}

/// Issue d'un envoi ([`CodeStore::send`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SendResult {
    /// Tour ouvert.
    Started { turn_id: String },
    /// Commande d'information (/help, /status…) : réponse en encart, aucun tour.
    Done,
    /// Mis en file (tour en cours) : partira à la fin du tour.
    Queued,
    /// Commande gérée par l'interface (`/model`, `/mode`, `/new`…) : à exécuter par la vue.
    Client { action: String, args: String },
    /// Échec (message aussi affiché dans [`CodeStore::error`] sauf « rien à envoyer »).
    Failed(String),
    /// Rien à envoyer (texte vide sans image).
    Empty,
}

impl SendResult {
    /// L'envoi a abouti (au sens de l'ancien `{ ok: true }`).
    pub fn is_ok(&self) -> bool {
        !matches!(self, Self::Failed(_) | Self::Empty)
    }
}

/// Résultat d'une action, à relever par la vue avec [`CodeStore::take_outcomes`].
#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    Sent { ticket: Ticket, result: SendResult },
    /// Réponse à une demande (faux : déjà résolue, expirée ou erreur ; l'état est relu).
    Responded { ticket: Ticket, request_id: String, ok: bool },
    SessionCreated { ticket: Ticket, result: Result<SessionInfo, String> },
    SessionDeleted { ticket: Ticket, session_id: String, ok: bool },
    /// [`CodeStore::delete_sessions`] : sessions supprimées et celles que le serveur a
    /// refusées (l'erreur est dans [`CodeStore::error`]).
    SessionsDeleted { ticket: Ticket, deleted: Vec<String>, failed: Vec<String> },
    ModeChanged { ticket: Ticket, mode: PermissionMode, ok: bool },
    /// `set_model` ou `set_claude_model`.
    ModelChanged { ticket: Ticket, ok: bool },
    /// [`CodeStore::set_reasoning`] : niveau ou conservation du raisonnement enregistré.
    ReasoningChanged { ticket: Ticket, ok: bool },
    DirAdded { ticket: Ticket, result: Result<(), String> },
    Rewound { ticket: Ticket, result: Result<RewindReport, String> },
    MemorySaved { ticket: Ticket, result: Result<MemoryFile, String> },
    ShellKilled { ticket: Ticket, result: Result<(), String> },
    /// [`CodeStore::stop_task`] : arrêt demandé (la liste suit par l'événement `tasks`).
    TaskStopped { ticket: Ticket, task_id: String, result: Result<(), String> },
    ClaudeLogin { ticket: Ticket, result: Result<Value, String> },
    /// [`CodeStore::load_catalog`] terminé : fournisseurs et modèles à jour.
    CatalogReady { ticket: Ticket },
}

impl Outcome {
    /// Ticket de l'action dont c'est le résultat.
    pub fn ticket(&self) -> Ticket {
        match self {
            Self::Sent { ticket, .. }
            | Self::Responded { ticket, .. }
            | Self::SessionCreated { ticket, .. }
            | Self::SessionDeleted { ticket, .. }
            | Self::SessionsDeleted { ticket, .. }
            | Self::ModeChanged { ticket, .. }
            | Self::ModelChanged { ticket, .. }
            | Self::ReasoningChanged { ticket, .. }
            | Self::DirAdded { ticket, .. }
            | Self::Rewound { ticket, .. }
            | Self::MemorySaved { ticket, .. }
            | Self::ShellKilled { ticket, .. }
            | Self::TaskStopped { ticket, .. }
            | Self::ClaudeLogin { ticket, .. }
            | Self::CatalogReady { ticket } => *ticket,
        }
    }
}

/// Donnée chargée à la demande.
#[derive(Clone, Debug, PartialEq)]
pub struct Loadable<T> {
    pub value: Option<T>,
    pub loading: bool,
    pub error: Option<String>,
}

impl<T> Default for Loadable<T> {
    fn default() -> Self {
        Loadable { value: None, loading: false, error: None }
    }
}

/// Saisie mise en file pendant un tour.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueuedPrompt {
    pub id: String,
    pub text: String,
    /// Images (data URL et fichier d'origine).
    pub images: Vec<Attachment>,
    /// Mentions « @ » (corps envoyés au serveur, `hector_core::mentions`).
    pub mentions: Vec<Value>,
}

/// Texte à remettre dans la zone de saisie (file rendue, tour en échec…).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Draft {
    pub text: String,
    pub images: Vec<Attachment>,
    /// Mentions « @ » de la saisie rendue (corps envoyés au serveur).
    pub mentions: Vec<Value>,
    /// Change à chaque nouveau brouillon.
    pub nonce: u64,
}

/// Résultats de la recherche « @ ».
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct FileSearch {
    pub query: String,
    pub files: Vec<String>,
    pub loading: bool,
}

// ---------------------------------------------------------------------------
// Commandes

/// Commandes traitées par l'interface (le serveur les classe « client »).
pub const CLIENT_COMMANDS: [&str; 11] = ["new", "model", "effort", "mode", "resume", "rewind", "export", "add-dir", "config", "btw", "git"];

const FALLBACK_COMMANDS: [(&str, &str, &str); 25] = [
    ("help", "Afficher l’aide et la liste des commandes", ""),
    ("init", "Analyser le projet et créer HECTOR.md", ""),
    ("review", "Relire les modifications en cours", ""),
    ("security-review", "Revue de sécurité des modifications en cours", ""),
    ("compact", "Compacter le contexte de la session", "[consignes]"),
    ("btw", "Poser une question à côté, sans interrompre le tour ni l’ajouter à la conversation", "<question>"),
    ("clear", "Vider l’historique et le contexte de la session", ""),
    ("new", "Nouvelle session dans le même dossier", ""),
    ("model", "Changer de modèle pour cette session", "[modèle]"),
    ("effort", "Niveau de raisonnement du modèle pour cette session", "[niveau]"),
    ("mode", "Changer de mode de permission", "[normal|accept|plan|bypass]"),
    ("permissions", "Afficher les règles de permission", ""),
    ("cost", "Consommation de tokens de la session", ""),
    ("context", "Occupation de la fenêtre de contexte", ""),
    ("status", "État de la session", ""),
    ("todos", "Liste des tâches en cours", ""),
    ("memory", "Fichiers de mémoire HECTOR.md", ""),
    ("bashes", "Commandes en arrière-plan", ""),
    ("agents", "Sous-agents disponibles", ""),
    ("add-dir", "Ajouter un dossier de travail", "[chemin]"),
    ("git", "Ouvrir le panneau Git : modifications, commits, branches", ""),
    ("rewind", "Revenir à un message précédent (code et/ou conversation)", ""),
    ("resume", "Reprendre une autre session", ""),
    ("export", "Exporter la transcription en Markdown", ""),
    ("config", "Ouvrir les réglages d’Hector Code", ""),
];

/// Liste de secours si `/api/code/commands` ne répond pas (mêmes commandes intégrées).
pub fn fallback_commands() -> Vec<SlashCommand> {
    FALLBACK_COMMANDS
        .iter()
        .map(|(n, d, h)| SlashCommand { name: (*n).into(), description: (*d).into(), argument_hint: (*h).into(), source: "builtin".into() })
        .collect()
}

/// Liste du serveur nettoyée (noms sans « / », dédoublonnés) ; les commandes client
/// existent toujours, même si le serveur ne les liste pas.
pub fn normalize_commands(list: Vec<SlashCommand>) -> Vec<SlashCommand> {
    let mut out: Vec<SlashCommand> = Vec::new();
    let mut seen = HashSet::new();
    for c in list {
        let name = c.name.trim_start_matches('/').trim().to_owned();
        if name.is_empty() || !seen.insert(name.clone()) {
            continue;
        }
        out.push(SlashCommand { name, source: if c.source.is_empty() { "builtin".into() } else { c.source }, ..c });
    }
    for c in fallback_commands() {
        if CLIENT_COMMANDS.contains(&c.name.as_str()) && !seen.contains(&c.name) {
            out.push(c);
        }
    }
    if out.is_empty() { fallback_commands() } else { out }
}

static CLIENT_COMMAND_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^/([A-Za-z0-9_:.-]+)(?:\s+([\s\S]*))?$").expect("CLIENT_COMMAND_RE"));

/// « /mode plan » → `("mode", "plan")` ; None si ce n'est pas une commande client.
pub fn parse_client_command(text: &str) -> Option<(String, String)> {
    let c = CLIENT_COMMAND_RE.captures(text.trim())?;
    let action = c[1].to_lowercase();
    CLIENT_COMMANDS.contains(&action.as_str()).then(|| (action, c.get(2).map_or("", |m| m.as_str()).trim().to_owned()))
}

/// Demande ordinaire (ni « / », ni « ! », ni « # »).
pub fn is_plain_prompt(text: &str) -> bool {
    !matches!(text.trim_start().chars().next(), Some('/' | '!' | '#'))
}

// ---------------------------------------------------------------------------
// Utilitaires

/// Comparaison de chemins tolérante (casse et séparateurs sous Windows).
pub fn path_key(p: &str) -> String {
    let mut s = String::new();
    let mut prev_sep = false;
    for c in p.trim().chars() {
        let sep = c == '/' || c == '\\';
        if sep {
            if !prev_sep {
                s.push('/');
            }
        } else {
            s.push(c);
        }
        prev_sep = sep;
    }
    if s.chars().count() > 1 && s.ends_with('/') {
        s.pop();
    }
    s.to_lowercase()
}

/// Épinglées d'abord, puis les plus récentes (miroir du serveur).
pub fn sort_sessions(list: &mut [SessionInfo]) {
    list.sort_by(|a, b| b.pinned.cmp(&a.pinned).then(b.updated_at.cmp(&a.updated_at)));
}

/// Session utilisée le plus récemment (épinglée ou non).
fn most_recent(list: &[SessionInfo]) -> Option<&SessionInfo> {
    let mut best: Option<&SessionInfo> = None;
    for s in list.iter().filter(|s| !s.id.is_empty()) {
        if best.is_none_or(|b| s.updated_at > b.updated_at) {
            best = Some(s);
        }
    }
    best
}

static BASH_INPUT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<bash-input>([\s\S]*?)</bash-input>").expect("BASH_INPUT"));

/// Saisies passées reconstituées depuis la transcription (autre appareil, préférences vidées…).
pub fn history_from_messages(messages: &[Message]) -> Vec<String> {
    let mut out = Vec::new();
    for m in messages {
        // Tours autonomes (notifications de tâches, tâches planifiées) : rien de tapé.
        if m.role != Role::User || m.optimistic || matches!(m.kind, MessageKind::Notification | MessageKind::Scheduled | MessageKind::Orchestrator) {
            continue;
        }
        if m.kind == MessageKind::Bash {
            if let Some(c) = BASH_INPUT.captures(&m.content).map(|c| c[1].to_owned()).filter(|c| !c.is_empty()) {
                out.push(format!("!{}", c.trim()));
            }
            continue;
        }
        let t = m.shown_text().trim();
        if t.is_empty() {
            continue;
        }
        out.push(if m.kind == MessageKind::Memory && !t.starts_with('#') { format!("#{t}") } else { t.to_owned() });
    }
    let cut = out.len().saturating_sub(HISTORY_MAX);
    out.split_off(cut)
}

fn err_text(e: &ApiError) -> String {
    e.message.clone()
}

// ---------------------------------------------------------------------------
// Messages des fils de travail

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fallback {
    SameRoot,
    Recent,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PostOrigin {
    Send(Ticket),
    Flush,
    /// « Envoyer maintenant » : coupe le tour en cours ; `at` : place de la saisie dans la file.
    Push { at: usize },
}

enum PrefOp {
    Set(String, Value),
    Remove(String),
    PushHistory { sid: String, text: String, fallback: Vec<String> },
}

enum Msg {
    Info(Result<CodeInfo, ApiError>),
    Sessions { quiet: bool, boot: bool, result: Result<Vec<SessionInfo>, ApiError> },
    RecentDirs(Vec<String>),
    Commands(Result<Vec<SlashCommand>, ApiError>),
    Loaded { generation: u64, id: String, result: Result<SessionSnapshot, ApiError> },
    Stream { generation: u64, msg: StreamMsg },
    Reload { req: u64, id: String, epoch: u64, result: Result<SessionSnapshot, ApiError> },
    Posted { sid: String, origin: PostOrigin, user_message_id: String, plain: bool, text: String, images: Vec<Attachment>, mentions: Vec<Value>, result: Result<TurnAccepted, ApiError> },
    Responded { ticket: Ticket, request_id: String, result: Result<(), ApiError> },
    Interrupted(Result<bool, ApiError>),
    ModeSet { ticket: Ticket, sid: String, mode: PermissionMode, prev: PermissionMode, result: Result<Option<SessionInfo>, ApiError> },
    ModelSet { ticket: Ticket, sid: String, patch: SessionPatch, result: Result<Option<SessionInfo>, ApiError> },
    ReasoningSet { ticket: Ticket, sid: String, pick: Pick, prev: Option<String>, result: Result<Option<SessionInfo>, ApiError> },
    DirsSet { ticket: Ticket, sid: String, silent: bool, dir: String, dirs: Vec<String>, result: Result<Option<SessionInfo>, ApiError> },
    Rewound { ticket: Ticket, sid: String, result: Result<RewindReport, ApiError>, snapshot: Option<Result<SessionSnapshot, ApiError>> },
    Files { req: u64, query: String, result: Result<Vec<String>, ApiError> },
    Changes { req: u64, result: Result<Vec<FileChange>, ApiError> },
    Memory { req: u64, result: Result<Vec<MemoryFile>, ApiError> },
    MemorySaved { ticket: Ticket, result: Result<MemoryFile, ApiError> },
    ShellKilled { ticket: Ticket, sid: String, reload: bool, result: Result<(), ApiError> },
    TaskStopped { ticket: Ticket, task_id: String, result: Result<(), ApiError> },
    TaskDetail { req: u64, task_id: String, result: Result<TaskDetail, ApiError> },
    AgentList { req: u64, result: Result<Vec<AgentSummary>, ApiError> },
    AgentThread { req: u64, agent_id: String, result: Result<AgentThread, ApiError> },
    Created { ticket: Ticket, result: Result<Option<SessionInfo>, ApiError> },
    Deleted { ticket: Ticket, id: String, result: Result<(), ApiError> },
    DeletedMany { ticket: Ticket, results: Vec<(String, Result<(), ApiError>)> },
    Renamed(Result<Option<SessionInfo>, ApiError>),
    Pinned { id: String, pinned: bool, result: Result<Option<SessionInfo>, ApiError> },
    ClaudeStatus { req: u64, result: Result<ClaudeCodeStatus, ApiError> },
    ClaudeLogin { ticket: Ticket, result: Result<Value, ApiError> },
    Fs { req: u64, result: Result<FsListing, ApiError> },
}

// ---------------------------------------------------------------------------
// Magasin

/// État et actions du mode Code. Voir la documentation du crate pour l'usage.
pub struct CodeStore {
    api: CodeApi,
    ctx: egui::Context,
    inbox: Inbox<Msg>,
    subscribe: SubscribeOptions,

    info: Option<CodeInfo>,
    sessions: Vec<SessionInfo>,
    sessions_loaded: bool,
    booted: bool,
    stored_id: Option<String>,
    active_id: Option<String>,
    state: CodeState,
    cache: Vec<CodeState>,
    commands: Vec<SlashCommand>,
    recent_dirs: Vec<String>,
    error: Option<String>,
    queue: Vec<QueuedPrompt>,
    draft: Option<Draft>,
    draft_nonce: u64,
    sending: usize,
    /// Messages (identifiants) envoyés à la place du tour en cours, dont le tour n'a pas
    /// encore commencé : la fin de celui qu'ils coupent laisse la file en place.
    cutting: Vec<String>,
    connection: Connection,
    outcomes: Vec<Outcome>,

    // Abonnement de la session active.
    generation: u64,
    sub_cancel: Option<Cancel>,
    need_snapshot: bool,
    // Relecture REST demandée par le réducteur.
    seen_reload_nonce: u64,
    reload_req: u64,
    restored_drafts: HashSet<String>,
    // Historique des saisies (préférences).
    pref_ops: Vec<PrefOp>,
    history_cache: HashMap<String, Vec<String>>,
    // Requêtes « dernière seulement ».
    files_req: u64,
    changes_req: u64,
    memory_req: u64,
    claude_req: u64,
    fs_req: u64,
    task_detail_req: u64,
    /// Notifications de bureau pas encore montrées par la vue.
    push_queue: Vec<PushNote>,
    pub file_search: FileSearch,
    pub changes: Loadable<Vec<FileChange>>,
    pub memory: Loadable<Vec<MemoryFile>>,
    pub claude_status: Loadable<ClaudeCodeStatus>,
    pub fs: Loadable<FsListing>,
    /// Détail de la tâche demandée par [`CodeStore::load_task_detail`] (sortie, résultat) ;
    /// l'identifiant de la tâche est dans [`CodeStore::task_detail_id`].
    pub task_detail: Loadable<TaskDetail>,
    task_detail_id: Option<String>,
    /// Échanges entre agents : sous-agents de la session ([`CodeStore::load_agents`]) et fil
    /// de celui qui est affiché ([`CodeStore::load_agent_thread`]).
    pub agents: Loadable<Vec<AgentSummary>>,
    agents_req: u64,
    pub agent_thread: Loadable<AgentThread>,
    agent_thread_id: Option<String>,
    agent_thread_req: u64,
    catalog: ModelCatalog,
    catalog_tickets: HashSet<Ticket>,
    // Rafraîchissements de la liste.
    /// Dernière relecture périodique de la liste.
    listed_at: Option<Instant>,
    focused: Option<bool>,
    sessions_refreshing: bool,
    /// Sessions qui ont fini un tour pendant que l'utilisateur était ailleurs (pastille
    /// bleue), jusqu'à ce qu'il les ouvre.
    finished: HashSet<String>,
    /// Demandes en attente déjà vues, et celles qui restent à signaler ([`CodeStore::take_waits`]).
    waits: Waits,
    wait_queue: Vec<WaitNote>,
}

/// Demande qui attend l'utilisateur dans une session (ouverte ou non).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WaitNote {
    pub session_id: String,
    pub title: String,
    pub kind: PendingKind,
}

/// Demandes en attente par session : genre, et identifiant quand il est connu (session ouverte ;
/// la liste des sessions ne donne que le genre).
type Waits = HashMap<String, (PendingKind, Option<String>)>;

impl Drop for CodeStore {
    fn drop(&mut self) {
        if let Some(c) = self.sub_cancel.take() {
            c.cancel();
        }
    }
}

impl CodeStore {
    /// Magasin branché sur le serveur ; lit la session active mémorisée dans `prefs`
    /// et lance les premiers chargements (infos, sessions, dossiers récents).
    pub fn new(api: Api, ctx: &egui::Context, prefs: &Prefs) -> Self {
        Self::with_options(api, ctx, prefs, SubscribeOptions::default())
    }

    /// Comme [`CodeStore::new`], avec des délais d'abonnement choisis (tests).
    pub fn with_options(api: Api, ctx: &egui::Context, prefs: &Prefs, subscribe: SubscribeOptions) -> Self {
        let stored_id = prefs.str(ACTIVE_KEY).filter(|s| !s.is_empty()).map(str::to_owned);
        let mut store = CodeStore {
            catalog: ModelCatalog::new(api.clone(), ctx),
            api: CodeApi::new(api),
            ctx: ctx.clone(),
            inbox: Inbox::new(ctx),
            subscribe,
            info: None,
            sessions: Vec::new(),
            sessions_loaded: false,
            booted: false,
            state: CodeState::new(stored_id.clone()),
            active_id: stored_id.clone(),
            stored_id,
            cache: Vec::new(),
            commands: fallback_commands(),
            recent_dirs: Vec::new(),
            error: None,
            queue: Vec::new(),
            draft: None,
            draft_nonce: 0,
            sending: 0,
            cutting: Vec::new(),
            connection: Connection::Closed,
            outcomes: Vec::new(),
            generation: 0,
            sub_cancel: None,
            need_snapshot: false,
            seen_reload_nonce: 0,
            reload_req: 0,
            restored_drafts: HashSet::new(),
            pref_ops: Vec::new(),
            history_cache: HashMap::new(),
            files_req: 0,
            changes_req: 0,
            memory_req: 0,
            claude_req: 0,
            fs_req: 0,
            task_detail_req: 0,
            push_queue: Vec::new(),
            file_search: FileSearch::default(),
            changes: Loadable::default(),
            memory: Loadable::default(),
            claude_status: Loadable::default(),
            fs: Loadable::default(),
            task_detail: Loadable::default(),
            task_detail_id: None,
            agents: Loadable::default(),
            agents_req: 0,
            agent_thread: Loadable::default(),
            agent_thread_id: None,
            agent_thread_req: 0,
            catalog_tickets: HashSet::new(),
            listed_at: None,
            focused: None,
            sessions_refreshing: false,
            finished: HashSet::new(),
            waits: Waits::new(),
            wait_queue: Vec::new(),
        };
        store.spawn(|api| Msg::Info(api.info()));
        store.spawn_sessions(false, true);
        store.refresh_recent_dirs();
        store
    }

    fn outbox(&self) -> Outbox<Msg> {
        self.inbox.sender()
    }

    fn spawn(&self, f: impl FnOnce(CodeApi) -> Msg + Send + 'static) {
        let api = self.api.clone();
        self.outbox().spawn(move |out| {
            out.send(f(api));
        });
    }

    fn spawn_sessions(&mut self, quiet: bool, boot: bool) {
        self.sessions_refreshing = true;
        self.spawn(move |api| Msg::Sessions { quiet, boot, result: api.list_sessions() });
    }

    // --- Lecture ------------------------------------------------------------------

    /// Infos du serveur (`/info`), None avant la réponse.
    pub fn info(&self) -> Option<&CodeInfo> {
        self.info.as_ref()
    }

    /// Sessions qui ont fini un tour pendant que l'utilisateur était ailleurs, pas encore
    /// rouvertes (pastille bleue de la barre latérale).
    pub fn finished(&self) -> &HashSet<String> {
        &self.finished
    }

    /// Sessions (épinglées d'abord), la session active à jour (occupée, demande en
    /// attente, titre, mode vivants) : la seule recopiée, la liste étant relue à chaque image.
    pub fn sessions(&self) -> Vec<Cow<'_, SessionInfo>> {
        let busy = self.busy();
        let waiting = self.pending().map(|p| p.kind);
        let live = self.state.session.as_ref().filter(|_| self.state.session_id == self.active_id);
        self.sessions
            .iter()
            .map(|s| {
                if Some(&s.id) != self.active_id.as_ref() {
                    return Cow::Borrowed(s);
                }
                let mut s = s.clone();
                s.busy = busy;
                if self.state.session_id == self.active_id {
                    s.waiting = waiting;
                }
                if let Some(l) = live {
                    if !l.title.is_empty() {
                        s.title = l.title.clone();
                    }
                    s.mode = l.mode;
                }
                Cow::Owned(s)
            })
            .collect()
    }

    pub fn sessions_loaded(&self) -> bool {
        self.sessions_loaded
    }

    /// Session mémorisée validée contre la liste (avant : aucune requête de session).
    pub fn booted(&self) -> bool {
        self.booted
    }

    pub fn active_id(&self) -> Option<&str> {
        self.active_id.as_deref()
    }

    /// Métadonnées de la session active (état vivant, sinon la liste).
    pub fn session(&self) -> Option<&SessionInfo> {
        let id = self.active_id.as_deref()?;
        match &self.state.session {
            Some(s) if s.id == id => Some(s),
            _ => self.sessions.iter().find(|s| s.id == id),
        }
    }

    /// Agent de la session active (libellés « Hector » / « Claude Code »).
    pub fn agent(&self) -> Agent {
        agent_for(self.session())
    }

    /// État de la session active : transcription (`messages`), demande en attente
    /// (`pending`), tâches (`todos`), usage, shells, encarts…
    pub fn state(&self) -> &CodeState {
        &self.state
    }

    pub fn messages(&self) -> &[Message] {
        &self.state.messages
    }

    pub fn pending(&self) -> Option<&PendingRequest> {
        self.state.pending.as_ref()
    }

    /// Chargement de la session active en cours (rien à afficher encore).
    pub fn loading(&self) -> bool {
        self.active_id.is_some() && !self.state.loaded
    }

    /// Un tour est en cours.
    pub fn running(&self) -> bool {
        self.state.running
    }

    /// Appels d'outils finis dans la réponse en cours (chacun a pu changer des fichiers).
    pub fn finished_tools(&self) -> usize {
        let blocks = self.state.messages.last().map(|m| m.blocks.as_slice()).unwrap_or_default();
        blocks.iter().filter(|b| matches!(b, Block::Tool(t) if !matches!(t.status, ToolStatus::Running | ToolStatus::Waiting))).count()
    }

    /// Un envoi est en vol.
    pub fn sending(&self) -> bool {
        self.sending > 0
    }

    /// Tour en cours ou envoi en vol (bouton « Arrêter », file d'attente).
    pub fn busy(&self) -> bool {
        self.running() || self.sending()
    }

    /// Jetons occupés dans le contexte.
    pub fn token_count(&self) -> i64 {
        let u = self.state.usage.as_ref();
        u.and_then(|u| u.total_tokens.or(u.prompt_tokens)).or_else(|| self.session().map(|s| s.token_count)).unwrap_or(0)
    }

    pub fn context_length(&self) -> Option<i64> {
        self.state.context_length
    }

    /// Fenêtre que demande la session ouverte, pour prévenir quand celle du modèle est trop petite.
    pub fn context_need(&self) -> Option<&ContextNeed> {
        self.state.context_need.as_ref()
    }

    /// Fenêtre de contexte relue pour la session ouverte (`None` : inconnue pour l'instant).
    pub fn set_context_length(&mut self, length: Option<i64>) {
        self.state.context_length = length;
    }

    /// État de la connexion au flux de la session active.
    pub fn connection(&self) -> Connection {
        self.connection
    }

    /// Commandes « / » (intégrées, personnalisées, client).
    pub fn commands(&self) -> &[SlashCommand] {
        &self.commands
    }

    /// Dossiers récents (réglages `code.recentDirs`).
    pub fn recent_dirs(&self) -> &[String] {
        &self.recent_dirs
    }

    pub fn queue(&self) -> &[QueuedPrompt] {
        &self.queue
    }

    /// Brouillon en attente, sans le consommer.
    pub fn draft(&self) -> Option<&Draft> {
        self.draft.as_ref()
    }

    /// Brouillon à remettre dans la zone de saisie (consommé).
    pub fn take_draft(&mut self) -> Option<Draft> {
        self.draft.take()
    }

    /// Historique des saisies de la session active (flèches haut/bas).
    pub fn history(&self) -> Vec<String> {
        match self.active_id.as_ref().and_then(|id| self.history_cache.get(id)) {
            Some(list) if !list.is_empty() => list.clone(),
            _ => history_from_messages(&self.state.messages),
        }
    }

    /// Erreur à afficher (bandeau).
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn set_error(&mut self, message: impl Into<String>) {
        self.error = Some(message.into());
    }

    pub fn clear_error(&mut self) {
        self.error = None;
    }

    /// Résultats des actions arrivés depuis le dernier appel.
    pub fn take_outcomes(&mut self) -> Vec<Outcome> {
        std::mem::take(&mut self.outcomes)
    }

    /// Catalogue des fournisseurs et modèles.
    pub fn catalog(&self) -> &ModelCatalog {
        &self.catalog
    }

    /// Catalogue (actions). Le ticket de `load_all` revient en [`Outcome::CatalogReady`].
    pub fn catalog_mut(&mut self) -> &mut ModelCatalog {
        &mut self.catalog
    }

    /// Lance `catalog.load_all(force)` ; résultat en [`Outcome::CatalogReady`].
    pub fn load_catalog(&mut self, force: bool) -> Ticket {
        let t = self.catalog.load_all(force);
        self.catalog_tickets.insert(t);
        t
    }

    /// Tâches en arrière-plan de la session active, la plus récente d'abord.
    pub fn tasks(&self) -> &[BackgroundTask] {
        &self.state.tasks
    }

    /// Nombre de tâches en arrière-plan en cours.
    pub fn running_tasks(&self) -> usize {
        crate::tasks::running_count(&self.state.tasks)
    }

    /// Worktree isolé où travaille la session active.
    pub fn worktree(&self) -> Option<&WorktreeInfo> {
        self.state.worktree.as_ref()
    }

    /// Tâches planifiées de la session active.
    pub fn crons(&self) -> &[CronJob] {
        &self.state.crons
    }

    /// Notifications de bureau arrivées depuis le dernier appel (à montrer une fois).
    pub fn take_pushes(&mut self) -> Vec<PushNote> {
        std::mem::take(&mut self.push_queue)
    }

    /// Demandes apparues depuis le dernier appel, dans toutes les sessions (à signaler une fois).
    pub fn take_waits(&mut self) -> Vec<WaitNote> {
        std::mem::take(&mut self.wait_queue)
    }

    /// Une demande attend-elle encore l'utilisateur dans cette session ?
    pub fn is_waiting(&self, session_id: &str) -> bool {
        self.waits.contains_key(session_id)
    }

    /// Relève les demandes en attente : la session ouverte par son flux, les autres par la liste.
    fn note_waits(&mut self) {
        let live = self.active_id.is_some() && self.state.session_id == self.active_id;
        let pending = self.state.pending.as_ref().filter(|_| live).map(|p| (p.kind, p.request_id.clone()));
        let active = self.active_id.clone().filter(|_| live);
        let mut now = Waits::new();
        for s in &mut self.sessions {
            if active.as_ref() == Some(&s.id) {
                // Liste tenue à jour : une demande à laquelle on vient de répondre ne doit pas
                // ressortir en ouvrant une autre session.
                s.waiting = pending.as_ref().map(|(k, _)| *k);
            } else if let Some(kind) = s.waiting {
                now.insert(s.id.clone(), (kind, None));
            }
        }
        if let (Some(id), Some((kind, request))) = (active, pending) {
            now.insert(id, (kind, Some(request)));
        }
        if now.is_empty() && self.waits.is_empty() {
            return;
        }
        let (waits, fresh) = waits_after(&self.waits, now);
        self.waits = waits;
        for id in fresh {
            let kind = self.waits[&id].0;
            let live_title = self.state.session.as_ref().filter(|s| s.id == id).map(|s| s.title.clone());
            let title = live_title.filter(|t| !t.is_empty()).or_else(|| self.sessions.iter().find(|s| s.id == id).map(|s| s.title.clone())).unwrap_or_default();
            self.wait_queue.push(WaitNote { session_id: id, title, kind });
        }
    }

    /// Tâche dont [`CodeStore::task_detail`] porte le détail.
    pub fn task_detail_id(&self) -> Option<&str> {
        self.task_detail_id.as_deref()
    }

    /// Mode courant de la session active (état vivant, sinon liste des sessions).
    pub fn current_mode(&self) -> PermissionMode {
        let sid = self.active_id.as_deref();
        if self.state.session_id.as_deref() == sid {
            if let Some(s) = &self.state.session {
                return s.mode;
            }
        }
        self.sessions.iter().find(|s| Some(s.id.as_str()) == sid).map(|s| s.mode).unwrap_or_default()
    }

    // --- Image ---------------------------------------------------------------------

    /// À appeler à chaque image AVANT de dessiner : intègre les réponses des fils de
    /// travail et les événements du flux, écrit les préférences.
    pub fn poll(&mut self, prefs: &mut Prefs) {
        let mut batch: Vec<CodeEvent> = Vec::new();
        for msg in self.inbox.drain() {
            match msg {
                Msg::Stream { generation, msg: StreamMsg::Event(ev) } => {
                    if generation == self.generation {
                        let mut ev = *ev;
                        if ev.session_id.is_none() {
                            ev.session_id = self.active_id.clone();
                        }
                        ev.received_at = Some(now_ms());
                        if matches!(ev.kind, EventKind::Notice { .. }) && ev.seq.is_none() {
                            ev.local_id = Some(format!("notice-{}", uid()));
                        }
                        batch.push(ev);
                    }
                }
                other => {
                    self.flush_events(&mut batch);
                    self.handle(other);
                }
            }
        }
        self.flush_events(&mut batch);
        if self.catalog.poll() {
            for t in self.catalog.take_completed() {
                if self.catalog_tickets.remove(&t) {
                    self.outcomes.push(Outcome::CatalogReady { ticket: t });
                }
            }
        }
        self.apply_prefs(prefs);
        self.after_change();
        self.note_waits();
        self.background_refresh();
    }

    fn apply_prefs(&mut self, prefs: &mut Prefs) {
        for op in self.pref_ops.drain(..) {
            match op {
                PrefOp::Set(k, v) => prefs.set(&k, v),
                PrefOp::Remove(k) => prefs.remove(&k),
                PrefOp::PushHistory { sid, text, fallback } => {
                    let key = format!("{HISTORY_PREFIX}{sid}");
                    let mut list: Vec<String> = prefs.get(&key).and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default();
                    if list.is_empty() {
                        list = fallback;
                    }
                    if list.last() != Some(&text) {
                        list.push(text);
                    }
                    let cut = list.len().saturating_sub(HISTORY_MAX);
                    let list = list.split_off(cut);
                    prefs.set(&key, json!(list));
                    self.history_cache.insert(sid, list);
                }
            }
        }
        if let Some(id) = self.active_id.clone() {
            if !self.history_cache.contains_key(&id) {
                let list = prefs.get(&format!("{HISTORY_PREFIX}{id}")).and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default();
                self.history_cache.insert(id, list);
            }
        }
    }

    /// Effets des changements d'état : relecture demandée par le réducteur, saisie à restaurer.
    fn after_change(&mut self) {
        let nonce = self.state.reload_nonce;
        if nonce != self.seen_reload_nonce {
            self.seen_reload_nonce = nonce;
            if let (true, Some(id)) = (nonce != 0, self.state.session_id.clone()) {
                self.reload_req += 1;
                let (req, epoch) = (self.reload_req, self.state.epoch);
                self.spawn(move |api| Msg::Reload { req, epoch, result: api.get_session(&id), id });
            }
        }
        // Demande d'un tour en échec jamais enregistrée par le serveur : remise dans la
        // zone de saisie (une seule fois par tour et par session).
        if let (Some(r), Some(sid)) = (self.state.restore_draft.clone(), self.state.session_id.clone()) {
            if self.active_id.as_deref() == Some(&sid) {
                let key = format!("{sid}:{}", r.key.clone().unwrap_or_else(|| r.id.to_string()));
                if self.restored_drafts.insert(key) {
                    self.set_draft(r.text, r.images);
                }
            }
        }
    }

    fn background_refresh(&mut self) {
        // Liste relue périodiquement : plus souvent quand d'autres sessions travaillent (leur
        // indicateur reste à jour), et au repos pour voir les sessions créées ou relancées
        // ailleurs (orchestrateur MCP, tâche planifiée).
        let others_busy = self.sessions.iter().any(|s| s.busy && Some(&s.id) != self.active_id.as_ref());
        let period = if others_busy { OTHERS_BUSY_REFRESH } else { IDLE_REFRESH };
        let since = *self.listed_at.get_or_insert_with(Instant::now);
        let elapsed = since.elapsed();
        if elapsed >= period {
            if !self.sessions_refreshing {
                self.spawn_sessions(true, false);
            }
            self.listed_at = Some(Instant::now());
            self.ctx.request_repaint_after(period);
        } else {
            self.ctx.request_repaint_after(period - elapsed);
        }
        // Fenêtre qui reprend le focus : liste relue.
        let focused = self.ctx.input(|i| i.focused);
        if self.focused == Some(false) && focused && !self.sessions_refreshing {
            self.spawn_sessions(true, false);
        }
        self.focused = Some(focused);
    }

    fn flush_events(&mut self, batch: &mut Vec<CodeEvent>) {
        if batch.is_empty() {
            return;
        }
        let events = std::mem::take(batch);
        let running_before = self.state.running;
        let pushes_before = self.state.push_total;
        self.state.reduce(Action::Events(events.clone()));
        // Notifications de bureau nouvelles (ni rejouées ni en double) : file de la vue.
        let added = self.state.push_total.saturating_sub(pushes_before) as usize;
        if added > 0 {
            let list = &self.state.pushes;
            self.push_queue.extend(list[list.len().saturating_sub(added)..].iter().cloned());
        }
        self.after_events(&events, running_before);
    }

    fn after_events(&mut self, events: &[CodeEvent], running_before: bool) {
        for ev in events {
            let Some(sid) = ev.session_id.clone() else { continue };
            match &ev.kind {
                EventKind::TurnStart { user_message, .. } => {
                    let id = user_message.as_ref().and_then(|u| u.get("id")).and_then(Value::as_str);
                    self.cutting.retain(|c| Some(c.as_str()) != id);
                    self.patch_listed(&sid, |s| {
                        s.busy = true;
                        s.updated_at = now_ms();
                    });
                }
                EventKind::Title(Some(t)) => {
                    let t = t.clone();
                    self.patch_listed(&sid, |s| s.title = t);
                }
                EventKind::Mode(Some(m)) => {
                    if let Some(mode) = PermissionMode::parse(m) {
                        self.patch_listed(&sid, |s| s.mode = mode);
                    }
                }
                EventKind::Idle => {
                    self.patch_listed(&sid, |s| s.busy = false);
                    self.cutting.clear();
                    // Fin de tour manquée (coupure) : la file revient dans la zone de saisie.
                    if running_before {
                        self.restore_queue_to_draft();
                    }
                }
                EventKind::TurnEnd { status, .. } => {
                    self.patch_listed(&sid, |s| {
                        s.busy = false;
                        s.updated_at = now_ms();
                    });
                    // La file part si le tour s'est bien terminé, sinon elle revient dans la
                    // zone de saisie (interruption, erreur). Coupé par « Envoyer maintenant » :
                    // le reste de la file attend la fin du tour de ce message.
                    if !self.cutting.is_empty() {
                        continue;
                    }
                    if status.as_deref() == Some("completed") {
                        self.flush_queue(&sid);
                    } else {
                        self.restore_queue_to_draft();
                    }
                }
                _ => {}
            }
        }
    }

    fn handle(&mut self, msg: Msg) {
        match msg {
            Msg::Stream { generation, msg } => {
                if generation == self.generation {
                    self.handle_stream(msg);
                }
            }
            Msg::Info(r) => {
                if let Ok(i) = r {
                    self.info = Some(i);
                }
            }
            Msg::Sessions { quiet, boot, result } => {
                self.sessions_refreshing = false;
                self.sessions_loaded = true;
                let list = match result {
                    Ok(mut list) => {
                        sort_sessions(&mut list);
                        self.finished = finished_after(&self.sessions, &list, self.active_id.as_deref(), &self.finished);
                        self.sessions = list;
                        true
                    }
                    Err(e) => {
                        if !quiet {
                            self.error = Some(err_text(&e));
                        }
                        false
                    }
                };
                if boot {
                    // Session mémorisée introuvable (supprimée ailleurs, base remplacée…) :
                    // oubliée sans bruit ; la plus récente est ouverte, sinon l'accueil.
                    // Liste illisible (serveur injoignable) : on garde l'id, le chargement réessaiera.
                    if let Some(stored) = self.stored_id.clone() {
                        if list && self.active_id.as_ref() == Some(&stored) && !self.sessions.iter().any(|s| s.id == stored) {
                            self.pref_ops.push(PrefOp::Remove(format!("{HISTORY_PREFIX}{stored}")));
                            let next = most_recent(&self.sessions).map(|s| s.id.clone());
                            self.remember_active(next.clone());
                            self.active_id = next;
                        }
                    }
                    self.booted = true;
                    self.open_active();
                    self.load_commands();
                }
            }
            Msg::RecentDirs(list) => self.recent_dirs = list,
            Msg::Commands(r) => {
                if let Ok(list) = r {
                    self.commands = normalize_commands(list);
                }
            }
            Msg::Loaded { generation, id, result } => {
                if generation != self.generation {
                    return;
                }
                match result {
                    Ok(snap) => self.state.reduce(Action::Snapshot { snapshot: Box::new(snap), options: SnapshotOptions::default() }),
                    // Supprimée ailleurs entre-temps : sans bruit, comme au démarrage.
                    Err(e) if e.status == 404 => self.drop_session(&id, Fallback::Recent),
                    Err(e) => {
                        self.error = Some(err_text(&e));
                        self.need_snapshot = true;
                    }
                }
            }
            Msg::Reload { req, id, epoch, result } => {
                if req != self.reload_req {
                    return;
                }
                match result {
                    Ok(snap) => self.state.reduce(Action::Snapshot { snapshot: Box::new(snap), options: SnapshotOptions { epoch: Some(epoch), soft: true, drop_orphans: false } }),
                    Err(e) if e.status == 404 => self.drop_session(&id, Fallback::Recent),
                    Err(_) => {}
                }
            }
            Msg::Posted { sid, origin, user_message_id, plain, text, images, mentions, result } => self.posted(sid, origin, user_message_id, plain, (text, images, mentions), result),
            Msg::Responded { ticket, request_id, result } => {
                let ok = match result {
                    Ok(()) => true,
                    Err(e) => {
                        // 404 : demande déjà résolue ou expirée ; dans tous les cas on resynchronise.
                        if e.status != 404 {
                            self.error = Some(err_text(&e));
                        }
                        self.state.reduce(Action::Reload);
                        false
                    }
                };
                self.outcomes.push(Outcome::Responded { ticket, request_id, ok });
            }
            Msg::Interrupted(r) => {
                if let Err(e) = r {
                    self.error = Some(err_text(&e));
                }
            }
            Msg::ModeSet { ticket, sid, mode, prev, result } => {
                let ok = match result {
                    Ok(_) => true,
                    Err(e) => {
                        // Retour en arrière, sauf si un autre changement est intervenu entre-temps.
                        if self.active_id.as_deref() == Some(&sid) && self.current_mode() == mode {
                            self.state.reduce(Action::LocalSession(SessionPatch { mode: Some(prev), ..Default::default() }));
                            self.patch_listed(&sid, |s| s.mode = prev);
                        }
                        self.error = Some(err_text(&e));
                        false
                    }
                };
                self.outcomes.push(Outcome::ModeChanged { ticket, mode, ok });
            }
            Msg::ModelSet { ticket, sid, patch, result } => {
                let ok = match result {
                    Ok(s) => {
                        let patch = match s {
                            Some(s) if patch.provider_id.is_some() => SessionPatch { provider_id: Some(s.provider_id), model: Some(s.model), ..Default::default() },
                            Some(s) => SessionPatch { model: Some(s.model), ..Default::default() },
                            None => patch,
                        };
                        if self.active_id.as_deref() == Some(&sid) {
                            self.state.reduce(Action::LocalSession(patch.clone()));
                        }
                        self.patch_listed(&sid, |s| patch.apply(s));
                        self.state.reduce(Action::Reload); // taille de contexte du nouveau modèle
                        true
                    }
                    Err(e) => {
                        self.error = Some(err_text(&e));
                        false
                    }
                };
                self.outcomes.push(Outcome::ModelChanged { ticket, ok });
            }
            Msg::ReasoningSet { ticket, sid, pick, prev, result } => {
                let ok = match result {
                    Ok(s) => {
                        // Valeur enregistrée par le serveur (s'il la renvoie) : elle fait foi.
                        let saved = s.and_then(|s| match &pick {
                            Pick::Level(_) => s.reasoning,
                            Pick::Preserve(_) => s.preserve_thinking,
                        });
                        if let Some(v) = saved {
                            let patch = reasoning_patch(&pick, Some(v));
                            if self.active_id.as_deref() == Some(&sid) {
                                self.state.reduce(Action::LocalSession(patch.clone()));
                            }
                            self.patch_listed(&sid, |s| patch.apply(s));
                        }
                        true
                    }
                    Err(e) => {
                        // Retour en arrière, sauf si un autre choix est intervenu entre-temps.
                        let (_, value) = pick.field();
                        let current = self.session_by_id(&sid).and_then(|s| match &pick {
                            Pick::Level(_) => s.reasoning.clone(),
                            Pick::Preserve(_) => s.preserve_thinking.clone(),
                        });
                        if current.as_deref() == Some(value) {
                            let patch = reasoning_patch(&pick, prev);
                            if self.active_id.as_deref() == Some(&sid) {
                                self.state.reduce(Action::LocalSession(patch.clone()));
                            }
                            self.patch_listed(&sid, |s| patch.apply(s));
                        }
                        self.error = Some(err_text(&e));
                        false
                    }
                };
                self.outcomes.push(Outcome::ReasoningChanged { ticket, ok });
            }
            Msg::DirsSet { ticket, sid, silent, dir, mut dirs, result } => {
                let result = match result {
                    Ok(s) => {
                        let next = match s {
                            Some(s) => s.dirs,
                            None => {
                                dirs.push(dir.clone());
                                dirs
                            }
                        };
                        if self.active_id.as_deref() == Some(&sid) {
                            self.state.reduce(Action::LocalSession(SessionPatch { dirs: Some(next.clone()), ..Default::default() }));
                        }
                        let added = next.last().cloned().unwrap_or(dir);
                        self.patch_listed(&sid, |s| s.dirs = next);
                        self.notify(NoticeLevel::Info, format!("Dossier de travail ajouté : {added}"), false);
                        Ok(())
                    }
                    Err(e) => {
                        if !silent {
                            self.error = Some(err_text(&e));
                        }
                        Err(err_text(&e))
                    }
                };
                self.outcomes.push(Outcome::DirAdded { ticket, result });
            }
            Msg::Rewound { ticket, sid, result, snapshot } => {
                let result = match result {
                    Ok(report) => {
                        // Relecture immédiate : le compte rendu s'ancre sur la transcription
                        // déjà raccourcie ; les encarts locaux ancrés sur un message effacé disparaissent.
                        match snapshot {
                            Some(Ok(snap)) => {
                                if self.active_id.as_deref() == Some(&sid) {
                                    self.state.reduce(Action::Snapshot { snapshot: Box::new(snap), options: SnapshotOptions { drop_orphans: true, ..Default::default() } });
                                }
                            }
                            _ => self.state.reduce(Action::Reload),
                        }
                        Ok(report)
                    }
                    Err(e) => Err(err_text(&e)),
                };
                self.outcomes.push(Outcome::Rewound { ticket, result });
            }
            Msg::Files { req, query, result } => {
                if req == self.files_req {
                    self.file_search = FileSearch { query, files: result.unwrap_or_default(), loading: false };
                }
            }
            Msg::Changes { req, result } => {
                if req == self.changes_req {
                    self.changes = loaded(result);
                }
            }
            Msg::Memory { req, result } => {
                if req == self.memory_req {
                    self.memory = loaded(result);
                }
            }
            Msg::MemorySaved { ticket, result } => {
                if let (Ok(file), Some(list)) = (&result, self.memory.value.as_mut()) {
                    match list.iter_mut().find(|f| f.path == file.path) {
                        Some(f) => *f = file.clone(),
                        None => list.push(file.clone()),
                    }
                }
                self.outcomes.push(Outcome::MemorySaved { ticket, result: result.map_err(|e| err_text(&e)) });
            }
            Msg::ShellKilled { ticket, sid, reload, result } => {
                if result.is_ok() && reload && self.active_id.as_deref() == Some(&sid) {
                    self.state.reduce(Action::Reload); // liste des shells
                }
                self.outcomes.push(Outcome::ShellKilled { ticket, result: result.map_err(|e| err_text(&e)) });
            }
            Msg::TaskStopped { ticket, task_id, result } => {
                if let Err(e) = &result {
                    // Déjà terminée entre-temps : la liste fait foi, sans bruit.
                    if e.status != 404 {
                        self.error = Some(err_text(e));
                    }
                }
                self.outcomes.push(Outcome::TaskStopped { ticket, task_id, result: result.map_err(|e| err_text(&e)) });
            }
            Msg::AgentList { req, result } => {
                if req == self.agents_req {
                    match result {
                        Ok(list) => self.agents = Loadable { value: Some(list), loading: false, error: None },
                        Err(e) => {
                            self.agents.loading = false;
                            self.agents.error = Some(err_text(&e));
                        }
                    }
                }
            }
            Msg::AgentThread { req, agent_id, result } => {
                if req == self.agent_thread_req && self.agent_thread_id.as_deref() == Some(&agent_id) {
                    match result {
                        Ok(t) => self.agent_thread = Loadable { value: Some(t), loading: false, error: None },
                        // Relecture en échec : le dernier fil reste affiché avec l'erreur.
                        Err(e) => {
                            self.agent_thread.loading = false;
                            self.agent_thread.error = Some(if e.status == 404 { "Le serveur n’a pas de fil pour cet agent (session plus ancienne que cette fonction, ou agent effacé).".into() } else { err_text(&e) });
                        }
                    }
                }
            }
            Msg::TaskDetail { req, task_id, result } => {
                if req == self.task_detail_req && self.task_detail_id.as_deref() == Some(&task_id) {
                    match result {
                        Ok(d) => self.task_detail = Loadable { value: Some(d), loading: false, error: None },
                        // Relecture en échec : le dernier détail reste affiché avec l'erreur.
                        Err(e) => {
                            self.task_detail.loading = false;
                            self.task_detail.error = Some(if e.status == 404 { "Cette tâche n’existe plus sur le serveur (redémarrage ou nettoyage).".into() } else { err_text(&e) });
                        }
                    }
                }
            }
            Msg::Created { ticket, result } => {
                let result = match result {
                    Ok(Some(mut s)) => {
                        s.busy = false;
                        self.sessions.retain(|x| x.id != s.id);
                        self.sessions.insert(0, s.clone());
                        sort_sessions(&mut self.sessions);
                        self.restore_queue_to_draft();
                        self.error = None;
                        self.set_active_id(Some(s.id.clone()));
                        self.refresh_recent_dirs();
                        Ok(s)
                    }
                    Ok(None) => Err("Session non créée : réponse du serveur inattendue.".to_owned()),
                    Err(e) => Err(err_text(&e)),
                };
                self.outcomes.push(Outcome::SessionCreated { ticket, result });
            }
            Msg::Deleted { ticket, id, result } => {
                let ok = match result {
                    Err(e) if e.status != 404 => {
                        self.error = Some(err_text(&e));
                        false
                    }
                    _ => {
                        self.drop_session(&id, Fallback::SameRoot);
                        true
                    }
                };
                self.outcomes.push(Outcome::SessionDeleted { ticket, session_id: id, ok });
            }
            Msg::DeletedMany { ticket, results } => {
                let (mut deleted, mut failed) = (Vec::new(), Vec::new());
                for (id, result) in results {
                    match result {
                        Err(e) if e.status != 404 => {
                            self.error = Some(err_text(&e));
                            failed.push(id);
                        }
                        _ => {
                            self.drop_session(&id, Fallback::SameRoot);
                            deleted.push(id);
                        }
                    }
                }
                self.outcomes.push(Outcome::SessionsDeleted { ticket, deleted, failed });
            }
            Msg::Renamed(r) => {
                if let Err(e) = r {
                    self.error = Some(err_text(&e));
                    self.refresh_sessions(true);
                }
            }
            Msg::Pinned { id, pinned, result } => {
                if let Err(e) = result {
                    self.error = Some(err_text(&e));
                    self.patch_listed(&id, |s| s.pinned = !pinned);
                }
            }
            Msg::ClaudeStatus { req, result } => {
                if req == self.claude_req {
                    self.claude_status = loaded(result);
                }
            }
            Msg::ClaudeLogin { ticket, result } => self.outcomes.push(Outcome::ClaudeLogin { ticket, result: result.map_err(|e| err_text(&e)) }),
            Msg::Fs { req, result } => {
                if req == self.fs_req {
                    self.fs = loaded(result);
                }
            }
        }
    }

    fn handle_stream(&mut self, msg: StreamMsg) {
        let Some(id) = self.active_id.clone() else { return };
        match msg {
            StreamMsg::Status(s) => {
                self.connection = s;
                // Chargement initial manqué (serveur injoignable) : on recommence à la reconnexion.
                if s == Connection::Open && self.need_snapshot {
                    self.need_snapshot = false;
                    self.error = None;
                    self.resync();
                }
            }
            StreamMsg::Reset => self.resync(),
            StreamMsg::Gone => self.drop_session(&id, Fallback::Recent),
            StreamMsg::Event(_) => {}
        }
    }

    // --- Session active : état REST puis abonnement ----------------------------------

    fn remember_active(&mut self, id: Option<String>) {
        match id {
            Some(id) => self.pref_ops.push(PrefOp::Set(ACTIVE_KEY.into(), Value::String(id))),
            None => self.pref_ops.push(PrefOp::Remove(ACTIVE_KEY.into())),
        }
    }

    fn set_active_id(&mut self, id: Option<String>) {
        let id = id.filter(|s| !s.is_empty());
        // Ouverte : son résultat est vu.
        if let Some(i) = &id {
            self.finished.remove(i);
        }
        // Session quittée : son état « occupée » vivant remplace celui de la dernière
        // lecture de la liste (un tour fini sous les yeux de l'utilisateur n'est pas
        // signalé comme fini ailleurs).
        if self.active_id != id && self.state.session_id == self.active_id {
            let live = self.busy();
            if let Some(old) = self.active_id.clone() {
                if let Some(e) = self.sessions.iter_mut().find(|s| s.id == old) {
                    e.busy = live;
                }
            }
        }
        self.remember_active(id.clone());
        if self.active_id == id {
            return;
        }
        self.active_id = id;
        self.cutting.clear();
        if self.booted {
            self.open_active();
            self.load_commands();
        }
    }

    fn close_subscription(&mut self) {
        self.generation += 1;
        if let Some(c) = self.sub_cancel.take() {
            c.cancel();
        }
        // État quitté gardé en cache (retour instantané sur la session).
        if self.state.loaded {
            if let Some(sid) = self.state.session_id.clone() {
                self.cache.retain(|c| c.session_id.as_ref() != Some(&sid));
                self.cache.push(self.state.clone());
                if self.cache.len() > CACHE_MAX {
                    self.cache.remove(0);
                }
            }
        }
    }

    /// (Ré)ouvre la session active : état REST, puis abonnement SSE avec rejeu du tour courant.
    fn open_active(&mut self) {
        self.close_subscription();
        let id = self.active_id.clone();
        let cached = id.as_ref().and_then(|id| self.cache.iter().find(|c| c.session_id.as_ref() == Some(id))).cloned().map(Box::new);
        self.state.reduce(Action::Reset { session_id: id.clone(), cached });
        self.seen_reload_nonce = self.state.reload_nonce;
        let Some(id) = id else {
            self.connection = Connection::Closed;
            return;
        };
        self.connection = Connection::Connecting;
        self.need_snapshot = false;
        let cancel = Cancel::new();
        self.sub_cancel = Some(cancel.clone());
        let (generation, api, opts) = (self.generation, self.api.clone(), self.subscribe.clone());
        self.outbox().spawn(move |out| {
            // Tour en cours : rejeu complet (since=0) par-dessus l'état persistant ; sinon
            // reprise au seq de la lecture, sans trou ni rejeu inutile.
            let result = api.get_session(&id);
            let since = match &result {
                Ok(s) if !s.busy => s.seq.unwrap_or(0),
                _ => 0,
            };
            let gone = matches!(&result, Err(e) if e.status == 404);
            out.send(Msg::Loaded { generation, id: id.clone(), result });
            if gone || cancel.is_cancelled() {
                return;
            }
            run_subscription(api.api(), &id, since, &cancel, &opts, None, &mut |msg| {
                out.send(Msg::Stream { generation, msg });
            });
        });
    }

    /// Resynchronisation complète de la session active (compteur remis à zéro…).
    fn resync(&mut self) {
        if self.active_id.is_some() {
            self.open_active();
        }
    }

    /// Retire une session disparue. Si c'était la session active : une autre session du
    /// même dossier, sinon (`Recent`) la plus récente, sinon l'accueil.
    fn drop_session(&mut self, id: &str, fallback: Fallback) {
        self.finished.remove(id);
        let gone = self.sessions.iter().find(|s| s.id == id).cloned();
        self.sessions.retain(|s| s.id != id);
        self.cache.retain(|c| c.session_id.as_deref() != Some(id));
        self.pref_ops.push(PrefOp::Remove(format!("{HISTORY_PREFIX}{id}")));
        self.history_cache.remove(id);
        if self.active_id.as_deref() == Some(id) {
            let same_root = gone.as_ref().and_then(|g| self.sessions.iter().find(|s| path_key(&s.root) == path_key(&g.root)));
            let next = same_root.or_else(|| if fallback == Fallback::Recent { most_recent(&self.sessions) } else { None }).map(|s| s.id.clone());
            self.set_active_id(next);
        }
    }

    fn patch_listed(&mut self, id: &str, f: impl FnOnce(&mut SessionInfo)) {
        let Some(s) = self.sessions.iter_mut().find(|s| s.id == id) else { return };
        f(s);
        sort_sessions(&mut self.sessions);
    }

    fn load_commands(&mut self) {
        let sid = self.active_id.clone();
        self.spawn(move |api| {
            let r = api.commands(sid.as_deref());
            // Session supprimée entre-temps : les commandes intégrées et personnelles suffisent.
            Msg::Commands(match r {
                Err(e) if e.status == 404 && sid.is_some() => api.commands(None),
                other => other,
            })
        });
    }

    // --- Brouillon et file ------------------------------------------------------------

    /// Remplace le brouillon de la zone de saisie.
    pub fn set_draft(&mut self, text: impl Into<String>, images: Vec<Attachment>) {
        self.set_draft_with(text, images, Vec::new());
    }

    /// Comme [`CodeStore::set_draft`], avec les mentions « @ » de la saisie.
    pub fn set_draft_with(&mut self, text: impl Into<String>, images: Vec<Attachment>, mentions: Vec<Value>) {
        self.draft_nonce += 1;
        self.draft = Some(Draft { text: text.into(), images, mentions, nonce: self.draft_nonce });
    }

    fn restore_queue_to_draft(&mut self) {
        if self.queue.is_empty() {
            return;
        }
        let q = std::mem::take(&mut self.queue);
        let text = q.iter().map(|i| i.text.as_str()).collect::<Vec<_>>().join("\n\n");
        let mentions = q.iter().flat_map(|i| i.mentions.iter().cloned()).collect();
        let images = q.into_iter().flat_map(|i| i.images).collect();
        self.set_draft_with(text, images, mentions);
    }

    fn enqueue(&mut self, text: String, images: Vec<Attachment>, mentions: Vec<Value>) {
        self.queue.push(QueuedPrompt { id: uid(), text, images, mentions });
    }

    /// Retire une saisie de la file.
    pub fn remove_queued(&mut self, item_id: &str) {
        self.queue.retain(|q| q.id != item_id);
    }

    /// Envoie tout de suite une saisie en file (« Envoyer maintenant ») : le serveur coupe le
    /// tour en cours, comme « Stop », et ouvre celui de ce message dans la même requête. Le
    /// reste de la file part à la fin de ce nouveau tour. Un échec remet la saisie à sa place.
    pub fn push_queued(&mut self, item_id: &str) {
        let Some(sid) = self.active_id.clone() else { return };
        let Some(at) = self.queue.iter().position(|q| q.id == item_id) else { return };
        let item = self.queue.remove(at);
        self.error = None;
        self.post_turn(sid, item.text, item.images, item.mentions, PostOrigin::Push { at });
    }

    /// Saisie qui n'a pas pu partir tout de suite : de retour à sa place dans la file, ou
    /// dans la zone de saisie si aucun tour ne tourne plus (rien ne viderait la file).
    fn put_back(&mut self, sid: &str, at: usize, item: QueuedPrompt, e: &ApiError) {
        if self.active_id.as_deref() != Some(sid) {
            // Session changée entre-temps : sa file est déjà revenue dans la zone de saisie.
            self.error = Some(format!("Message non envoyé ({}) : la session a changé.", err_text(e)));
            return;
        }
        self.error = Some(err_text(e));
        self.queue.insert(at.min(self.queue.len()), item);
        if !self.state.running && self.sending == 0 {
            self.restore_queue_to_draft();
        }
    }

    /// Mémorise une saisie dans l'historique de la session active.
    pub fn push_history(&mut self, text: &str) {
        let Some(sid) = self.active_id.clone() else { return };
        if text.trim().is_empty() {
            return;
        }
        let fallback = history_from_messages(&self.state.messages);
        if let Some(list) = self.history_cache.get_mut(&sid) {
            if list.is_empty() {
                *list = fallback.clone();
            }
            if list.last().map(String::as_str) != Some(text) {
                list.push(text.to_owned());
            }
            let cut = list.len().saturating_sub(HISTORY_MAX);
            list.drain(..cut);
        }
        self.pref_ops.push(PrefOp::PushHistory { sid, text: text.to_owned(), fallback });
    }

    /// Encart local (non persisté) dans la transcription.
    pub fn notify(&mut self, level: NoticeLevel, text: impl Into<String>, markdown: bool) {
        let text = text.into();
        if text.is_empty() {
            return;
        }
        self.state.reduce(Action::LocalNotice { id: format!("local-{}", uid()), level, text, markdown, at: Some(now_ms()), keep: false });
    }

    /// Relit l'état persistant de la session active.
    pub fn reload(&mut self) {
        self.state.reduce(Action::Reload);
        self.after_change();
    }

    // --- Envoi --------------------------------------------------------------------------

    fn post_turn(&mut self, sid: String, text: String, images: Vec<Attachment>, mentions: Vec<Value>, origin: PostOrigin) {
        let user_message_id = uid();
        let assistant_message_id = uid();
        let plain = is_plain_prompt(&text);
        // Message optimiste pour une demande ordinaire (commandes, ! et # : le serveur décide).
        if plain && self.active_id.as_deref() == Some(&sid) {
            self.state.reduce(Action::LocalUser(Box::new(Message {
                id: user_message_id.clone(),
                role: Role::User,
                kind: MessageKind::Prompt,
                content: text.clone(),
                attachments: image_attachments(&images),
                created_at: Some(now_ms()),
                ..Default::default()
            })));
        }
        self.sending += 1;
        let interrupt = matches!(origin, PostOrigin::Push { .. });
        if interrupt {
            self.cutting.push(user_message_id.clone());
        }
        let req = TurnRequest { text: text.clone(), images: images.clone(), mentions: mentions.clone(), user_message_id: user_message_id.clone(), assistant_message_id, interrupt };
        self.spawn(move |api| Msg::Posted { result: api.send_turn(&sid, &req), sid, origin, user_message_id, plain, text, images, mentions });
    }

    /// Réponse de `POST /turn` ; `input` : texte, images et mentions envoyés.
    fn posted(&mut self, sid: String, origin: PostOrigin, user_message_id: String, plain: bool, input: (String, Vec<Attachment>, Vec<Value>), result: Result<TurnAccepted, ApiError>) {
        let (text, images, mentions) = input;
        self.sending = self.sending.saturating_sub(1);
        // Rien n'a commencé (échec, ou commande sans tour : /clear, /status…).
        if !matches!(&result, Ok(r) if r.turn_id.is_some()) {
            self.cutting.retain(|c| *c != user_message_id);
        }
        let res = match result {
            Ok(r) => {
                let active = self.active_id.as_deref() == Some(&sid);
                match r.turn_id {
                    Some(turn_id) => {
                        if active {
                            self.state.reduce(Action::LocalTurn(turn_id.clone()));
                        }
                        SendResult::Started { turn_id }
                    }
                    None => {
                        // Commande d'information : pas de tour, on relit l'état persistant.
                        if active {
                            self.state.reduce(Action::Reload);
                        }
                        SendResult::Done
                    }
                }
            }
            Err(e) => {
                if plain {
                    self.state.reduce(Action::LocalRemove(user_message_id));
                }
                let action = e.data.as_ref().and_then(|d| d.get("action")).filter(|a| crate::json::truthy(Some(a)));
                if let PostOrigin::Push { at } = origin {
                    self.put_back(&sid, at, QueuedPrompt { id: uid(), text, images, mentions }, &e);
                    SendResult::Failed(err_text(&e))
                } else if e.status == 409 {
                    // Un tour a démarré entre-temps (autre client) : mis en file, envoyé à sa fin.
                    self.enqueue(text, images, mentions);
                    SendResult::Queued
                } else if let (400, Some(action)) = (e.status, action) {
                    let args = e.data.as_ref().and_then(|d| d.get("args")).filter(|a| !a.is_null()).map(crate::json::js_string).unwrap_or_default();
                    SendResult::Client { action: crate::json::js_string(action), args }
                } else {
                    self.error = Some(err_text(&e));
                    SendResult::Failed(err_text(&e))
                }
            }
        };
        let follow = res.is_ok() && !matches!(res, SendResult::Started { .. } | SendResult::Queued);
        match origin {
            PostOrigin::Send(ticket) => {
                // Saisies mises en file pendant un envoi qui n'a pas ouvert de tour (/help…).
                if follow && !self.state.running && !self.queue.is_empty() {
                    self.flush_queue(&sid);
                }
                self.outcomes.push(Outcome::Sent { ticket, result: res });
            }
            PostOrigin::Flush => {
                if follow {
                    self.flush_queue(&sid);
                }
            }
            PostOrigin::Push { .. } => {
                if follow && !self.state.running {
                    self.flush_queue(&sid);
                }
            }
        }
    }

    /// Fin de tour : les demandes ordinaires consécutives partent ensemble ; une commande part seule.
    fn flush_queue(&mut self, sid: &str) {
        if self.queue.is_empty() || self.active_id.as_deref() != Some(sid) {
            return;
        }
        let mut take = 1;
        if is_plain_prompt(&self.queue[0].text) {
            while take < self.queue.len() && is_plain_prompt(&self.queue[take].text) {
                take += 1;
            }
        }
        let batch: Vec<QueuedPrompt> = self.queue.drain(..take).collect();
        let text = batch.iter().map(|b| b.text.as_str()).collect::<Vec<_>>().join("\n\n");
        let mentions = batch.iter().flat_map(|b| b.mentions.iter().cloned()).collect();
        let images = batch.into_iter().flat_map(|b| b.images).collect();
        self.post_turn(sid.to_owned(), text, images, mentions, PostOrigin::Flush);
    }

    /// Envoie une saisie (demande, « /commande », « !commande », « #note ») avec des
    /// images (data URLs). Pendant un tour, la saisie est mise en file (sauf les
    /// commandes d'information « / »). Résultat : [`Outcome::Sent`].
    pub fn send(&mut self, text: &str, images: Vec<Attachment>) -> Ticket {
        self.send_with(text, images, Vec::new())
    }

    /// Comme [`CodeStore::send`], avec les mentions « @ » de la saisie (corps préparés par
    /// `hector_core::mentions::prepare`, captures des fenêtres déjà dans `images`).
    pub fn send_with(&mut self, text: &str, images: Vec<Attachment>, mentions: Vec<Value>) -> Ticket {
        let ticket = next_ticket();
        let images: Vec<Attachment> = images.into_iter().filter(|i| !i.data_url.is_empty()).collect();
        if text.trim().is_empty() && images.is_empty() {
            self.outcomes.push(Outcome::Sent { ticket, result: SendResult::Empty });
            return ticket;
        }
        let Some(sid) = self.active_id.clone() else {
            let msg = "Ouvrez ou créez une session avant d’envoyer un message.".to_owned();
            self.error = Some(msg.clone());
            self.outcomes.push(Outcome::Sent { ticket, result: SendResult::Failed(msg) });
            return ticket;
        };
        self.error = None;
        // Pendant un tour, les commandes d'information (/help, /status…) passent tout de
        // suite (le serveur répond 409 aux autres, qui sont alors mises en file).
        let info_during_turn = self.state.running && self.sending == 0 && text.trim_start().starts_with('/') && images.is_empty();
        if (self.state.running || self.sending > 0) && !info_during_turn {
            self.enqueue(text.to_owned(), images, mentions);
            self.outcomes.push(Outcome::Sent { ticket, result: SendResult::Queued });
            return ticket;
        }
        self.post_turn(sid, text.to_owned(), images, mentions, PostOrigin::Send(ticket));
        ticket
    }

    /// Interrompt le tour en cours (la file revient dans la zone de saisie).
    pub fn interrupt(&mut self) {
        let Some(sid) = self.active_id.clone() else { return };
        self.restore_queue_to_draft();
        self.spawn(move |api| Msg::Interrupted(api.interrupt(&sid)));
    }

    /// Répond à la demande en attente (carte fermée tout de suite). Résultat : [`Outcome::Responded`].
    pub fn respond(&mut self, request_id: &str, response: &RequestResponse) -> Ticket {
        self.respond_json(request_id, response.to_json())
    }

    /// Comme [`CodeStore::respond`], avec un corps JSON libre.
    pub fn respond_json(&mut self, request_id: &str, response: Value) -> Ticket {
        let ticket = next_ticket();
        let (Some(sid), false) = (self.active_id.clone(), request_id.is_empty()) else {
            self.outcomes.push(Outcome::Responded { ticket, request_id: request_id.to_owned(), ok: false });
            return ticket;
        };
        self.state.reduce(Action::LocalResolve(request_id.to_owned()));
        let request_id = request_id.to_owned();
        self.spawn(move |api| Msg::Responded { ticket, result: api.respond(&sid, &request_id, &response), request_id });
        ticket
    }

    // --- Réglages de la session -----------------------------------------------------

    /// Change le mode de permission (vaut aussi pour le tour en cours : le serveur
    /// réévalue la demande affichée). Optimiste, annulé en cas d'échec.
    pub fn set_mode(&mut self, mode: PermissionMode) -> Ticket {
        let ticket = next_ticket();
        let Some(sid) = self.active_id.clone() else {
            self.outcomes.push(Outcome::ModeChanged { ticket, mode, ok: false });
            return ticket;
        };
        let prev = self.current_mode();
        if prev == mode {
            self.outcomes.push(Outcome::ModeChanged { ticket, mode, ok: true });
            return ticket;
        }
        self.state.reduce(Action::LocalSession(SessionPatch { mode: Some(mode), ..Default::default() }));
        self.patch_listed(&sid, |s| s.mode = mode);
        self.spawn(move |api| Msg::ModeSet { ticket, result: api.update_session(&sid, &json!({"mode": mode.id()})), sid, mode, prev });
        ticket
    }

    /// Maj+Tab : mode sûr suivant (Normal → Auto → Plan).
    pub fn cycle_mode(&mut self) -> Option<Ticket> {
        self.active_id.as_ref()?;
        Some(self.set_mode(self.current_mode().next()))
    }

    /// Modèle d'une session Hector (`provider_id` vide : fournisseur inchangé).
    /// Résultat : [`Outcome::ModelChanged`] ; l'état est relu (taille de contexte).
    pub fn set_model(&mut self, provider_id: &str, model: &str) -> Ticket {
        let ticket = next_ticket();
        let (Some(sid), false) = (self.active_id.clone(), model.is_empty()) else {
            self.outcomes.push(Outcome::ModelChanged { ticket, ok: false });
            return ticket;
        };
        let provider = (!provider_id.is_empty()).then(|| provider_id.to_owned());
        let patch = SessionPatch { provider_id: provider.clone().map(Some), model: Some(Some(model.to_owned())), ..Default::default() };
        let mut body = json!({"model": model});
        if let Some(p) = provider {
            body["providerId"] = p.into();
        }
        self.spawn(move |api| Msg::ModelSet { ticket, result: api.update_session(&sid, &body), sid, patch });
        ticket
    }

    /// Modèle d'une session Claude Code : alias (fable, opus…) ou None = modèle du compte.
    pub fn set_claude_model(&mut self, model: Option<&str>) -> Ticket {
        let ticket = next_ticket();
        let Some(sid) = self.active_id.clone() else {
            self.outcomes.push(Outcome::ModelChanged { ticket, ok: false });
            return ticket;
        };
        let model = model.filter(|m| !m.is_empty()).map(str::to_owned);
        let patch = SessionPatch { model: Some(model.clone()), ..Default::default() };
        let body = json!({"model": model});
        self.spawn(move |api| Msg::ModelSet { ticket, result: api.update_session(&sid, &body), sid, patch });
        ticket
    }

    /// Niveau ou conservation du raisonnement de la session active (optimiste, annulé en
    /// cas d'échec). Un changement pendant un tour vaut dès l'appel suivant du modèle.
    /// Résultat : [`Outcome::ReasoningChanged`].
    pub fn set_reasoning(&mut self, pick: &Pick) -> Ticket {
        let ticket = next_ticket();
        let (Some(sid), false) = (self.active_id.clone(), pick.field().1.is_empty()) else {
            self.outcomes.push(Outcome::ReasoningChanged { ticket, ok: false });
            return ticket;
        };
        let prev = self.session().and_then(|s| match pick {
            Pick::Level(_) => s.reasoning.clone(),
            Pick::Preserve(_) => s.preserve_thinking.clone(),
        });
        let patch = reasoning_patch(pick, Some(pick.field().1.to_owned()));
        self.state.reduce(Action::LocalSession(patch.clone()));
        self.patch_listed(&sid, |s| patch.apply(s));
        let (body, pick) = (pick.patch_body(), pick.clone());
        self.spawn(move |api| Msg::ReasoningSet { ticket, result: api.update_session(&sid, &body), sid, pick, prev });
        ticket
    }

    /// Session par identifiant : état vivant si c'est la session active, sinon la liste.
    fn session_by_id(&self, id: &str) -> Option<&SessionInfo> {
        match &self.state.session {
            Some(s) if s.id == id && self.active_id.as_deref() == Some(id) => Some(s),
            _ => self.sessions.iter().find(|s| s.id == id),
        }
    }

    /// Ajoute un dossier de travail. `silent` : l'erreur n'est pas mise dans le bandeau
    /// (le dialogue l'affiche). Résultat : [`Outcome::DirAdded`].
    pub fn add_dir(&mut self, dir: &str, silent: bool) -> Ticket {
        let ticket = next_ticket();
        let d = unquote_path(dir);
        let (Some(sid), Some(session), false) = (self.active_id.clone(), self.state.session.clone(), d.is_empty()) else {
            self.outcomes.push(Outcome::DirAdded { ticket, result: Err("Indiquez un dossier.".into()) });
            return ticket;
        };
        if path_key(&d) == path_key(&session.root) || session.dirs.iter().any(|x| path_key(x) == path_key(&d)) {
            self.notify(NoticeLevel::Info, format!("Ce dossier fait déjà partie de la session : {d}"), false);
            self.outcomes.push(Outcome::DirAdded { ticket, result: Ok(()) });
            return ticket;
        }
        let dirs = session.dirs.clone();
        let mut next = dirs.clone();
        next.push(d.clone());
        self.spawn(move |api| Msg::DirsSet { ticket, result: api.update_session(&sid, &json!({"dirs": next})), sid, silent, dir: d, dirs });
        ticket
    }

    /// Revient avant le message utilisateur `message_id` (code et/ou conversation) ;
    /// l'état est relu aussitôt. Résultat : [`Outcome::Rewound`] (texte d'origine à
    /// remettre dans la saisie, fichiers restaurés…).
    pub fn rewind(&mut self, message_id: &str, code: bool, conversation: bool) -> Ticket {
        let ticket = next_ticket();
        let Some(sid) = self.active_id.clone() else {
            self.outcomes.push(Outcome::Rewound { ticket, result: Err("Aucune session active.".into()) });
            return ticket;
        };
        let message_id = message_id.to_owned();
        self.spawn(move |api| {
            let result = api.rewind(&sid, &message_id, code, conversation);
            let snapshot = result.is_ok().then(|| api.get_session(&sid));
            Msg::Rewound { ticket, sid, result, snapshot }
        });
        ticket
    }

    /// Recherche « @ » ; résultats dans [`CodeStore::file_search`] (dernière requête seulement,
    /// liste vide en cas d'erreur).
    pub fn search_files(&mut self, q: &str) {
        self.files_req += 1;
        let (req, query) = (self.files_req, q.to_owned());
        let Some(sid) = self.active_id.clone() else {
            self.file_search = FileSearch { query, files: Vec::new(), loading: false };
            return;
        };
        self.file_search.loading = true;
        self.spawn(move |api| Msg::Files { req, result: api.files(&sid, &query), query });
    }

    /// Charge les fichiers modifiés de la session (dans [`CodeStore::changes`]).
    pub fn load_changes(&mut self) {
        self.changes_req += 1;
        let req = self.changes_req;
        let Some(sid) = self.active_id.clone() else {
            self.changes = Loadable { value: Some(Vec::new()), loading: false, error: None };
            return;
        };
        self.changes.loading = true;
        self.spawn(move |api| Msg::Changes { req, result: api.changes(&sid) });
    }

    /// Charge les fichiers mémoire du projet (dans [`CodeStore::memory`]).
    pub fn load_memory(&mut self) {
        self.memory_req += 1;
        let req = self.memory_req;
        let Some(sid) = self.active_id.clone() else { return };
        self.memory.loading = true;
        self.spawn(move |api| Msg::Memory { req, result: api.memory(&sid) });
    }

    /// Enregistre un fichier mémoire. Résultat : [`Outcome::MemorySaved`].
    pub fn save_memory(&mut self, path: &str, content: &str) -> Ticket {
        let ticket = next_ticket();
        let Some(sid) = self.active_id.clone() else {
            self.outcomes.push(Outcome::MemorySaved { ticket, result: Err("Aucune session active.".into()) });
            return ticket;
        };
        let (path, content) = (path.to_owned(), content.to_owned());
        self.spawn(move |api| Msg::MemorySaved { ticket, result: api.save_memory(&sid, &path, &content) });
        ticket
    }

    /// Arrête un shell en arrière-plan. Une commande du registre des tâches suit par
    /// l'événement `tasks` ; un ancien shell hors registre fait relire la liste.
    /// Résultat : [`Outcome::ShellKilled`].
    pub fn kill_shell(&mut self, shell_id: &str) -> Ticket {
        let ticket = next_ticket();
        let Some(sid) = self.active_id.clone() else {
            self.outcomes.push(Outcome::ShellKilled { ticket, result: Err("Aucune session active.".into()) });
            return ticket;
        };
        let shell_id = shell_id.to_owned();
        let task = self.state.tasks.iter().any(|t| t.id == shell_id);
        self.spawn(move |api| {
            let result = if task { api.stop_task(&sid, &shell_id) } else { api.kill_shell(&sid, &shell_id) };
            Msg::ShellKilled { ticket, sid, reload: !task, result }
        });
        ticket
    }

    /// Arrête une tâche en arrière-plan (commande, agent, moniteur, workflow).
    /// Résultat : [`Outcome::TaskStopped`] ; la liste suit par l'événement `tasks`.
    pub fn stop_task(&mut self, task_id: &str) -> Ticket {
        let ticket = next_ticket();
        let task_id = task_id.to_owned();
        let Some(sid) = self.active_id.clone() else {
            self.outcomes.push(Outcome::TaskStopped { ticket, task_id, result: Err("Aucune session active.".into()) });
            return ticket;
        };
        self.spawn(move |api| Msg::TaskStopped { ticket, result: api.stop_task(&sid, &task_id), task_id });
        ticket
    }

    /// Supprime une tâche planifiée (commande `/crons delete <id>` ; réponse en encart, liste
    /// suivie par l'événement `crons`). None si un tour est en cours : la commande attendrait.
    pub fn delete_cron(&mut self, cron_id: &str) -> Option<Ticket> {
        let id = cron_id.trim();
        if id.is_empty() || id.contains(char::is_whitespace) || self.busy() || self.active_id.is_none() {
            return None;
        }
        Some(self.send(&format!("/crons delete {id}"), Vec::new()))
    }

    /// Charge (ou relit) le détail d'une tâche dans [`CodeStore::task_detail`] : le détail
    /// précédent de la même tâche reste affiché pendant la relecture.
    pub fn load_task_detail(&mut self, task_id: &str) {
        self.task_detail_req += 1;
        let req = self.task_detail_req;
        if self.task_detail_id.as_deref() != Some(task_id) {
            self.task_detail = Loadable::default();
            self.task_detail_id = Some(task_id.to_owned());
        }
        let Some(sid) = self.active_id.clone() else {
            self.task_detail = Loadable { value: None, loading: false, error: Some("Aucune session active.".into()) };
            return;
        };
        self.task_detail.loading = true;
        let task_id = task_id.to_owned();
        self.spawn(move |api| Msg::TaskDetail { req, result: api.task_detail(&sid, &task_id), task_id });
    }

    /// Charge (ou relit) la liste des sous-agents de la session dans [`CodeStore::agents`].
    pub fn load_agents(&mut self) {
        self.agents_req += 1;
        let req = self.agents_req;
        let Some(sid) = self.active_id.clone() else {
            self.agents = Loadable { value: None, loading: false, error: Some("Aucune session active.".into()) };
            return;
        };
        self.agents.loading = true;
        self.spawn(move |api| Msg::AgentList { req, result: api.agent_threads(&sid) });
    }

    /// Charge (ou relit) le fil d'un sous-agent dans [`CodeStore::agent_thread`] ; le fil
    /// précédent reste affiché pendant la relecture du même agent.
    pub fn load_agent_thread(&mut self, agent_id: &str) {
        self.agent_thread_req += 1;
        let req = self.agent_thread_req;
        if self.agent_thread_id.as_deref() != Some(agent_id) {
            self.agent_thread = Loadable::default();
            self.agent_thread_id = Some(agent_id.to_owned());
        }
        let Some(sid) = self.active_id.clone() else {
            self.agent_thread = Loadable { value: None, loading: false, error: Some("Aucune session active.".into()) };
            return;
        };
        self.agent_thread.loading = true;
        let agent_id = agent_id.to_owned();
        self.spawn(move |api| Msg::AgentThread { req, result: api.agent_thread(&sid, &agent_id), agent_id });
    }

    /// Agent dont [`CodeStore::agent_thread`] porte le fil.
    pub fn agent_thread_id(&self) -> Option<&str> {
        self.agent_thread_id.as_deref()
    }

    /// Oublie les échanges chargés (dialogue fermé).
    pub fn clear_agents(&mut self) {
        self.agents_req += 1;
        self.agent_thread_req += 1;
        self.agents = Loadable::default();
        self.agent_thread = Loadable::default();
        self.agent_thread_id = None;
    }

    /// Oublie le détail chargé (dialogue fermé).
    pub fn clear_task_detail(&mut self) {
        self.task_detail_req += 1;
        self.task_detail = Loadable::default();
        self.task_detail_id = None;
    }

    /// État de Claude Code (dans [`CodeStore::claude_status`]).
    pub fn load_claude_status(&mut self, refresh: bool) {
        self.claude_req += 1;
        let req = self.claude_req;
        self.claude_status.loading = true;
        self.spawn(move |api| Msg::ClaudeStatus { req, result: api.claude_code_status(refresh) });
    }

    /// Ouvre la connexion de Claude Code dans un terminal. Résultat : [`Outcome::ClaudeLogin`].
    pub fn claude_login(&mut self) -> Ticket {
        let ticket = next_ticket();
        self.spawn(move |api| Msg::ClaudeLogin { ticket, result: api.claude_code_login() });
        ticket
    }

    /// Navigateur de dossiers du serveur (dans [`CodeStore::fs`]) ; None = racines.
    pub fn browse(&mut self, path: Option<&str>) {
        self.fs_req += 1;
        let req = self.fs_req;
        self.fs.loading = true;
        let path = path.map(str::to_owned);
        self.spawn(move |api| Msg::Fs { req, result: api.fs(path.as_deref()) });
    }

    // --- Sessions -------------------------------------------------------------------

    /// Ouvre une session (la file en cours revient dans la zone de saisie).
    pub fn select_session(&mut self, id: &str) {
        if id.is_empty() || self.active_id.as_deref() == Some(id) {
            return;
        }
        self.restore_queue_to_draft();
        self.error = None;
        self.set_active_id(Some(id.to_owned()));
    }

    /// Ferme la session active (écran d'accueil).
    pub fn close_session(&mut self) {
        self.restore_queue_to_draft();
        self.set_active_id(None);
    }

    /// Crée une session et l'ouvre. Résultat : [`Outcome::SessionCreated`].
    pub fn create_session(&mut self, new: &NewSession) -> Ticket {
        let ticket = next_ticket();
        match new.payload(&uid()) {
            Err(msg) => self.outcomes.push(Outcome::SessionCreated { ticket, result: Err(msg) }),
            Ok(payload) => self.spawn(move |api| Msg::Created { ticket, result: api.create_session(&payload) }),
        }
        ticket
    }

    /// Supprime une session (confirmée par l'utilisateur : un tour en cours est
    /// interrompu). Résultat : [`Outcome::SessionDeleted`].
    pub fn delete_session(&mut self, id: &str) -> Ticket {
        let ticket = next_ticket();
        let id = id.to_owned();
        self.spawn(move |api| Msg::Deleted { ticket, result: api.delete_session(&id, true), id });
        ticket
    }

    /// Supprime plusieurs sessions (un dossier entier de la barre latérale, confirmé par
    /// l'utilisateur : les tours en cours sont interrompus), l'une après l'autre sur un
    /// seul fil ; la liste se met à jour d'un coup. Résultat : [`Outcome::SessionsDeleted`].
    ///
    /// La session ouverte, si elle en fait partie, est fermée d'abord : sinon son flux
    /// annoncerait sa disparition avant la fin des suppressions, et la vue se replierait
    /// sur une autre session (du même dossier, qui part aussi, ou d'un autre dossier).
    pub fn delete_sessions(&mut self, ids: &[String]) -> Ticket {
        let ticket = next_ticket();
        let ids = ids.to_vec();
        if self.active_id.as_ref().is_some_and(|a| ids.contains(a)) {
            self.set_active_id(None);
        }
        self.spawn(move |api| Msg::DeletedMany { ticket, results: ids.into_iter().map(|id| (id.clone(), api.delete_session(&id, true))).collect() });
        ticket
    }

    /// Renomme une session (optimiste).
    pub fn rename_session(&mut self, id: &str, title: &str) {
        let t = title.trim().to_owned();
        if id.is_empty() || t.is_empty() {
            return;
        }
        let tt = t.clone();
        self.patch_listed(id, |s| s.title = tt);
        if self.active_id.as_deref() == Some(id) {
            self.state.reduce(Action::LocalSession(SessionPatch { title: Some(t.clone()), ..Default::default() }));
        }
        let id = id.to_owned();
        self.spawn(move |api| Msg::Renamed(api.update_session(&id, &json!({"title": t}))));
    }

    /// Épingle ou désépingle une session (optimiste).
    pub fn toggle_pin(&mut self, id: &str) {
        let Some(cur) = self.sessions.iter().find(|s| s.id == id) else { return };
        let pinned = !cur.pinned;
        self.patch_listed(id, |s| s.pinned = pinned);
        let id = id.to_owned();
        self.spawn(move |api| Msg::Pinned { result: api.update_session(&id, &json!({"pinned": pinned})), id, pinned });
    }

    /// Relit la liste des sessions (`quiet` : sans erreur affichée).
    pub fn refresh_sessions(&mut self, quiet: bool) {
        self.spawn_sessions(quiet, false);
    }

    /// Relit les dossiers récents (réglages du serveur).
    pub fn refresh_recent_dirs(&mut self) {
        let api = self.api.api().clone();
        self.outbox().spawn(move |out| {
            // Réglages indisponibles : liste inchangée.
            if let Ok(s) = api.get("/api/settings") {
                out.send(Msg::RecentDirs(crate::json::str_list(s.get("code").and_then(|c| c.get("recentDirs")))));
            }
        });
    }
}

/// Correctif d'un champ du raisonnement.
fn reasoning_patch(pick: &Pick, value: Option<String>) -> SessionPatch {
    match pick {
        Pick::Level(_) => SessionPatch { reasoning: Some(value), ..Default::default() },
        Pick::Preserve(_) => SessionPatch { preserve_thinking: Some(value), ..Default::default() },
    }
}

fn loaded<T>(r: Result<T, ApiError>) -> Loadable<T> {
    match r {
        Ok(v) => Loadable { value: Some(v), loading: false, error: None },
        Err(e) => Loadable { value: None, loading: false, error: Some(e.message) },
    }
}

/// Sessions « terminées, pas encore vues » après une relecture de la liste : une session
/// qui travaillait et ne travaille plus, sans être celle qu'on regarde, y entre ; une
/// session qui travaille de nouveau, ou qui n'existe plus, en sort.
fn finished_after(before: &[SessionInfo], after: &[SessionInfo], active: Option<&str>, finished: &HashSet<String>) -> HashSet<String> {
    let mut out: HashSet<String> = finished.iter().filter(|id| after.iter().any(|s| &s.id == *id && !s.busy)).cloned().collect();
    for s in after {
        let was_busy = before.iter().any(|b| b.id == s.id && b.busy);
        if was_busy && !s.busy && active != Some(s.id.as_str()) {
            out.insert(s.id.clone());
        }
    }
    out
}

/// Demandes en attente à présent, et sessions dont la demande est nouvelle. La même demande vue
/// par la liste puis par le flux (session qu'on ouvre), ou l'inverse, n'est pas nouvelle.
fn waits_after(before: &Waits, now: Waits) -> (Waits, Vec<String>) {
    let mut fresh = Vec::new();
    let mut out = Waits::new();
    for (id, (kind, request)) in now {
        let old = before.get(&id).filter(|(k, _)| *k == kind);
        let same = old.is_some_and(|(_, r)| r.is_none() || request.is_none() || *r == request);
        if !same {
            fresh.push(id.clone());
        }
        let request = request.or_else(|| old.and_then(|(_, r)| r.clone()));
        out.insert(id, (kind, request));
    }
    fresh.sort();
    (out, fresh)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_is_reported_once_wherever_it_is_seen() {
        use PendingKind::{Permission, Question};
        let w = |list: &[(&str, PendingKind, Option<&str>)]| list.iter().map(|(id, k, r)| ((*id).to_owned(), (*k, r.map(str::to_owned)))).collect::<Waits>();
        // Une autre session demande : signalée une fois, pas à chaque relecture de la liste.
        let (seen, fresh) = waits_after(&Waits::new(), w(&[("a", Permission, None)]));
        assert_eq!(fresh, ["a"]);
        let (seen, fresh) = waits_after(&seen, w(&[("a", Permission, None)]));
        assert!(fresh.is_empty());
        // Ouverte : la même demande arrive par le flux, avec son identifiant ; puis refermée.
        let (seen, fresh) = waits_after(&seen, w(&[("a", Permission, Some("r1"))]));
        assert!(fresh.is_empty());
        let (seen, fresh) = waits_after(&seen, w(&[("a", Permission, None)]));
        assert!(fresh.is_empty());
        // Demande suivante de la session ouverte ; autre genre ; plus rien, puis une nouvelle.
        let (seen, fresh) = waits_after(&seen, w(&[("a", Permission, Some("r2"))]));
        assert_eq!(fresh, ["a"]);
        let (seen, fresh) = waits_after(&seen, w(&[("a", Question, None), ("b", Permission, None)]));
        assert_eq!(fresh, ["a", "b"]);
        let (seen, fresh) = waits_after(&seen, Waits::new());
        assert!(seen.is_empty() && fresh.is_empty());
        assert_eq!(waits_after(&seen, w(&[("a", Question, None)])).1, ["a"]);
    }

    #[test]
    fn sessions_that_finish_elsewhere_are_marked_until_opened() {
        let s = |id: &str, busy: bool| SessionInfo { id: id.into(), busy, ..Default::default() };
        let none = HashSet::new();
        // « a » finit en arrière-plan, « b » (ouverte) aussi, « c » continue.
        let before = [s("a", true), s("b", true), s("c", true)];
        let after = [s("a", false), s("b", false), s("c", true)];
        let f = finished_after(&before, &after, Some("b"), &none);
        assert!(f.contains("a") && !f.contains("b") && !f.contains("c"), "{f:?}");
        // Marque gardée tant que rien ne change ; perdue si la session repart ou disparaît.
        assert_eq!(finished_after(&after, &after, None, &f), f);
        assert!(finished_after(&after, &[s("a", true), s("c", true)], None, &f).is_empty());
        assert!(finished_after(&after, &[s("c", true)], None, &f).is_empty());
        // Première lecture (rien avant) : aucune marque.
        assert!(finished_after(&[], &after, None, &none).is_empty());
    }

    #[test]
    fn client_commands() {
        assert_eq!(parse_client_command("  /Mode  plan "), Some(("mode".into(), "plan".into())));
        assert_eq!(parse_client_command("/add-dir C:\\x y"), Some(("add-dir".into(), "C:\\x y".into())));
        assert_eq!(parse_client_command("/new"), Some(("new".into(), String::new())));
        assert_eq!(parse_client_command("/effort"), Some(("effort".into(), String::new())));
        assert_eq!(parse_client_command("/Effort  très élevé "), Some(("effort".into(), "très élevé".into())));
        assert_eq!(parse_client_command("/clear"), None, "/clear est traité par le serveur");
        assert_eq!(parse_client_command("/help"), None);
        assert_eq!(parse_client_command("mode plan"), None);
        assert!(is_plain_prompt("Bonjour") && !is_plain_prompt("  /help") && !is_plain_prompt("!ls") && !is_plain_prompt("#note"));
    }

    #[test]
    fn session_reasoning_fields() {
        let s = SessionInfo::from_value(&json!({"id": "s", "reasoning": "high", "preserveThinking": "session"})).unwrap();
        assert_eq!((s.reasoning.as_deref(), s.preserve_thinking.as_deref()), (Some("high"), Some("session")));
        assert_eq!(s.reasoning_setting(), hector_core::reasoning::Setting { level: "high".into(), preserve: "session".into() });
        assert!(s.extra.get("reasoning").is_none());
        // Serveur sans ces champs : « Par défaut », « Tour en cours ».
        let old = SessionInfo::from_value(&json!({"id": "s"})).unwrap();
        assert_eq!(old.reasoning_setting(), hector_core::reasoning::Setting::default());
        let mut patched = old.clone();
        reasoning_patch(&Pick::Preserve("off".into()), Some("off".into())).apply(&mut patched);
        assert_eq!(patched.reasoning_setting().preserve, "off");
        reasoning_patch(&Pick::Preserve("off".into()), None).apply(&mut patched);
        assert_eq!(patched, old, "retour en arrière");
    }

    #[test]
    fn commands_are_normalized() {
        let list = vec![
            SlashCommand { name: "/help".into(), description: "Aide".into(), ..Default::default() },
            SlashCommand { name: "help".into(), ..Default::default() },
            SlashCommand { name: "deploy".into(), source: "project".into(), ..Default::default() },
        ];
        let out = normalize_commands(list);
        assert_eq!(out[0].name, "help");
        assert_eq!(out[0].source, "builtin");
        assert_eq!(out[1].source, "project");
        assert_eq!(out.len(), 2 + CLIENT_COMMANDS.len(), "les commandes client sont ajoutées");
        // Comme en JS : liste vide → seulement les commandes client (la liste de secours ne sert qu’en cas d’échec de la requête).
        assert_eq!(normalize_commands(vec![]).len(), CLIENT_COMMANDS.len());
    }

    #[test]
    fn paths_and_sessions() {
        assert_eq!(path_key(" C:\\Proj\\\\src\\ "), "c:/proj/src");
        assert_eq!(path_key("/"), "/");
        assert_eq!(path_key("c:/proj/src/"), path_key("C:\\PROJ\\SRC"));
        let s = |id: &str, pinned: bool, at: i64| SessionInfo { id: id.into(), pinned, updated_at: at, ..Default::default() };
        let mut list = vec![s("a", false, 5), s("b", true, 1), s("c", false, 9)];
        sort_sessions(&mut list);
        assert_eq!(list.iter().map(|x| x.id.as_str()).collect::<Vec<_>>(), ["b", "c", "a"]);
        assert_eq!(most_recent(&list).unwrap().id, "c");
    }

    #[test]
    fn history_is_rebuilt_from_the_transcript() {
        let m = |kind: MessageKind, content: &str, display: Option<&str>| Message { role: Role::User, kind, content: content.into(), display: display.map(Into::into), ..Default::default() };
        let msgs = vec![
            m(MessageKind::Prompt, "Bonjour", None),
            m(MessageKind::Bash, "<bash-input>ls -la </bash-input>\n<bash-stdout>x</bash-stdout>", Some("!ls -la")),
            m(MessageKind::Memory, "Retenir ceci", Some("#Retenir ceci")),
            m(MessageKind::Memory, "Sans dièse", None),
            m(MessageKind::Command, "/init", Some("/init")),
            Message { optimistic: true, ..m(MessageKind::Prompt, "en vol", None) },
            Message { role: Role::Assistant, content: "réponse".into(), ..Default::default() },
        ];
        assert_eq!(history_from_messages(&msgs), ["Bonjour", "!ls -la", "#Retenir ceci", "#Sans dièse", "/init"]);
        // Tours autonomes : ni notification de tâche ni tâche planifiée dans l'historique.
        let auto = vec![
            m(MessageKind::Prompt, "Lance le build", None),
            m(MessageKind::Notification, "<task-notification>\n<task-id>shell_1</task-id>\n</task-notification>", Some("Commande shell_1 terminé")),
            m(MessageKind::Scheduled, "Vérifie la CI", Some("Tâche planifiée")),
        ];
        assert_eq!(history_from_messages(&auto), ["Lance le build"]);
    }

    /// « Envoyer maintenant » : la fin du tour coupé laisse le reste de la file en place ; un
    /// envoi refusé remet la saisie à sa place.
    #[test]
    fn sending_now_cuts_the_turn_and_keeps_the_rest_of_the_queue() {
        let mut prefs = Prefs::in_memory();
        prefs.set(ACTIVE_KEY, "s");
        // Port fermé : les réponses du serveur sont données à la main.
        let mut store = CodeStore::new(Api::local(9), &egui::Context::default(), &prefs);
        let mut seq = 0;
        let mut event = |store: &mut CodeStore, mut v: Value| {
            seq += 1;
            v["sessionId"] = json!("s");
            v["seq"] = json!(seq);
            store.flush_events(&mut vec![CodeEvent::from_value(&v).unwrap()]);
        };
        let start = |turn: &str, user: &str| json!({"type": "turn_start", "turnId": turn, "userMessage": {"id": user, "role": "user", "content": "x"}});
        let accepted = |turn: &str| Ok(TurnAccepted { turn_id: Some(turn.into()), ..Default::default() });
        let texts = |store: &CodeStore| store.queue().iter().map(|q| q.text.clone()).collect::<Vec<_>>();
        let input = |text: &str| (text.to_owned(), Vec::new(), Vec::new());

        event(&mut store, start("t1", "u1"));
        for t in ["un", "!deux", "trois"] {
            store.send(t, Vec::new());
        }
        assert_eq!(texts(&store), ["un", "!deux", "trois"]);

        // Coupé : « un » et « trois » restent en file, que la réponse du serveur arrive
        // avant ou après la fin du tour coupé.
        let id = store.queue()[1].id.clone();
        store.push_queued(&id);
        assert_eq!(texts(&store), ["un", "trois"]);
        let user = store.cutting[0].clone();
        store.posted("s".into(), PostOrigin::Push { at: 1 }, user.clone(), false, input("!deux"), accepted("t2"));
        event(&mut store, json!({"type": "turn_end", "status": "interrupted"}));
        assert_eq!(texts(&store), ["un", "trois"], "la file attend la fin du nouveau tour");
        event(&mut store, start("t2", &user));
        assert!(store.cutting.is_empty());

        // Refusé pendant le tour : retour à la même place, l'erreur s'affiche.
        let id = store.queue()[1].id.clone();
        store.push_queued(&id);
        let user = store.cutting[0].clone();
        let refused = || ApiError { status: 409, message: "Le tour ne s’est pas arrêté.".into(), data: None };
        store.posted("s".into(), PostOrigin::Push { at: 1 }, user.clone(), true, input("trois"), Err(refused()));
        assert_eq!(texts(&store), ["un", "trois"]);
        assert!(store.error().is_some() && store.cutting.is_empty());
        assert!(!store.state.messages.iter().any(|m| m.id == user), "la bulle affichée d'avance est retirée");

        // Fin normale de ce tour : la file part, en un seul message.
        event(&mut store, json!({"type": "turn_end", "status": "completed"}));
        assert!(store.queue().is_empty() && store.cutting.is_empty());

        // Refusé alors que plus rien ne tourne : tout revient dans la zone de saisie.
        store.sending = 0;
        event(&mut store, start("t3", "u3"));
        store.send("quatre", Vec::new());
        store.send("cinq", Vec::new());
        let id = store.queue()[0].id.clone();
        store.push_queued(&id);
        let user = store.cutting[0].clone();
        event(&mut store, json!({"type": "turn_end", "status": "interrupted"}));
        assert_eq!(texts(&store), ["cinq"]);
        store.posted("s".into(), PostOrigin::Push { at: 0 }, user, true, input("quatre"), Err(refused()));
        assert!(store.queue().is_empty());
        assert_eq!(store.draft.as_ref().map(|d| d.text.as_str()), Some("quatre\n\ncinq"));
    }

    /// Serveur injoignable : la session mémorisée est gardée (le chargement réessaiera),
    /// l'erreur s'affiche ; sans session, les actions échouent proprement.
    #[test]
    fn without_server_or_session() {
        // Port libre puis fermé : connexion refusée.
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let ctx = egui::Context::default();
        let mut prefs = Prefs::in_memory();
        prefs.set(ACTIVE_KEY, "memorisee");
        let mut store = CodeStore::new(Api::local(port), &ctx, &prefs);
        assert_eq!(store.active_id(), Some("memorisee"));
        assert!(store.loading());
        let deadline = Instant::now() + Duration::from_secs(20);
        while !(store.booted() && store.error().is_some()) {
            store.poll(&mut prefs);
            assert!(Instant::now() < deadline, "démarrage sans serveur");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(store.active_id(), Some("memorisee"), "liste illisible : session mémorisée gardée");
        assert!(store.sessions_loaded() && store.sessions().is_empty());
        assert_eq!(store.commands().len(), FALLBACK_COMMANDS.len(), "liste de secours");

        store.close_session();
        store.poll(&mut prefs);
        assert_eq!(prefs.str(ACTIVE_KEY), None);
        assert_eq!(store.connection(), Connection::Closed);
        let empty = store.send("   ", Vec::new());
        let none = store.send("Bonjour", Vec::new());
        let resp = store.respond("r1", &RequestResponse::allow());
        let mode = store.set_mode(PermissionMode::Plan);
        let rew = store.rewind("u1", true, true);
        let dir = store.add_dir("C:\\x", false);
        let model = store.set_model("p", "m");
        let reasoning = store.set_reasoning(&Pick::Level("high".into()));
        assert!(store.cycle_mode().is_none());
        let out = store.take_outcomes();
        assert_eq!(out.len(), 8);
        assert_eq!(out[0], Outcome::Sent { ticket: empty, result: SendResult::Empty });
        assert_eq!(out[1], Outcome::Sent { ticket: none, result: SendResult::Failed("Ouvrez ou créez une session avant d’envoyer un message.".into()) });
        assert_eq!(store.error(), Some("Ouvrez ou créez une session avant d’envoyer un message."));
        assert_eq!(out[2], Outcome::Responded { ticket: resp, request_id: "r1".into(), ok: false });
        assert_eq!(out[3], Outcome::ModeChanged { ticket: mode, mode: PermissionMode::Plan, ok: false });
        assert_eq!(out[4], Outcome::Rewound { ticket: rew, result: Err("Aucune session active.".into()) });
        assert_eq!(out[5], Outcome::DirAdded { ticket: dir, result: Err("Indiquez un dossier.".into()) });
        assert_eq!(out[6], Outcome::ModelChanged { ticket: model, ok: false });
        assert_eq!(out[7], Outcome::ReasoningChanged { ticket: reasoning, ok: false });
        let t = store.create_session(&NewSession { root: "  ".into(), ..Default::default() });
        assert_eq!(store.take_outcomes(), [Outcome::SessionCreated { ticket: t, result: Err("Indiquez le dossier de travail.".into()) }]);
    }
}
