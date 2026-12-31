//! Types de la transcription et des sessions Hector Code.
//!
//! Lus depuis le JSON du serveur avec la même tolérance que l'ancien client : un champ
//! absent prend sa valeur par défaut, un champ inconnu est gardé dans `extra` (rien
//! n'est perdu entre deux fusions). Les données propres à chaque outil (`input`,
//! `display`, `preview`) restent en [`serde_json::Value`] : leur forme dépend de
//! l'outil et les vues les lisent avec les fonctions de [`crate::format`].

use serde_json::{Map, Value};

use crate::json::*;

// ---------------------------------------------------------------------------
// Modes, moteurs

/// Mode de permission d'une session.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum PermissionMode {
    /// « Normal » : demande avant chaque modification et commande non sûre.
    #[default]
    Default,
    /// « Auto » (identifiant historique `acceptEdits`, n° 25 des essais Qwen4) : modifications du
    /// projet sans demander, autres actions jugées par le classifieur du serveur.
    AcceptEdits,
    /// « Plan » : lecture seule.
    Plan,
    /// « Sans permissions ».
    BypassPermissions,
}

/// Présentation d'un mode (sélecteur de l'en-tête, `/mode`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModeInfo {
    pub mode: PermissionMode,
    pub label: &'static str,
    /// Nom d'icône Lucide (`hector_core::icons`).
    pub icon: &'static str,
    pub hint: &'static str,
    /// Mode dangereux (affiché en rouge).
    pub danger: bool,
}

/// Les quatre modes, dans l'ordre du sélecteur (`CODE_MODES`).
pub const CODE_MODES: [ModeInfo; 4] = [
    ModeInfo {
        mode: PermissionMode::Default,
        label: "Normal",
        icon: "shield",
        hint: "Demande avant chaque modification de fichier et chaque commande non sûre.",
        danger: false,
    },
    ModeInfo {
        mode: PermissionMode::AcceptEdits,
        label: "Auto",
        icon: "sparkles",
        hint: "Applique les modifications de fichiers du projet sans demander. Les autres actions qui demanderaient votre accord sont jugées par un classifieur (le modèle de la session, ou celui des réglages) : il autorise ce qui est sûr et dans la demande, et vous demande le reste, comme en mode Normal.",
        danger: false,
    },
    ModeInfo {
        mode: PermissionMode::Plan,
        label: "Plan",
        icon: "list-checks",
        hint: "Lecture seule : Hector explore le code et propose un plan avant de modifier quoi que ce soit.",
        danger: false,
    },
    ModeInfo {
        mode: PermissionMode::BypassPermissions,
        label: "Sans permissions",
        icon: "alert",
        hint: "Tout est exécuté sans demander (seules les règles de refus s’appliquent). À réserver à un dossier jetable ou versionné.",
        danger: true,
    },
];

impl PermissionMode {
    pub const ALL: [PermissionMode; 4] = [Self::Default, Self::AcceptEdits, Self::Plan, Self::BypassPermissions];

    /// Identifiant du serveur (`default`, `acceptEdits`, `plan`, `bypassPermissions`).
    pub fn id(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::AcceptEdits => "acceptEdits",
            Self::Plan => "plan",
            Self::BypassPermissions => "bypassPermissions",
        }
    }

    /// Mode d'après son identifiant exact (None s'il est inconnu).
    pub fn parse(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|m| m.id() == id)
    }

    /// Libellé français (`MODE_LABELS`).
    pub fn label(self) -> &'static str {
        self.info().label
    }

    pub fn info(self) -> &'static ModeInfo {
        &CODE_MODES[self as usize]
    }

    /// Maj+Tab : mode sûr suivant (Normal → Auto → Plan → Normal) ;
    /// « Sans permissions » se choisit explicitement et repart sur Normal.
    pub fn next(self) -> Self {
        match self {
            Self::Default => Self::AcceptEdits,
            Self::AcceptEdits => Self::Plan,
            Self::Plan | Self::BypassPermissions => Self::Default,
        }
    }

    /// « plan », « accept », « bypass », « yolo »… (`/mode <alias>`) → mode, ou None.
    pub fn from_alias(value: &str) -> Option<Self> {
        let key: String = value.trim().to_lowercase().chars().filter(|c| !c.is_whitespace() && *c != '_' && *c != '-').collect();
        Some(match key.as_str() {
            "default" | "normal" | "defaut" | "défaut" | "ask" => Self::Default,
            "acceptedits" | "accept" | "edits" | "auto" | "modifs" => Self::AcceptEdits,
            "plan" | "planning" => Self::Plan,
            "bypass" | "bypasspermissions" | "yolo" | "sans" => Self::BypassPermissions,
            _ => return None,
        })
    }
}

/// Informations d'un mode par identifiant, Normal si inconnu (`modeInfo`).
pub fn mode_info(id: Option<&str>) -> &'static ModeInfo {
    id.and_then(PermissionMode::parse).unwrap_or_default().info()
}

/// Moteur d'une session.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum Engine {
    /// Outils d'Hector Code et modèle choisi dans les fournisseurs.
    #[default]
    Hector,
    /// Binaire officiel de Claude Code (abonnement de l'utilisateur).
    ClaudeCode,
}

impl Engine {
    pub fn id(self) -> &'static str {
        match self {
            Self::Hector => "hector",
            Self::ClaudeCode => "claude-code",
        }
    }

    pub fn parse(id: &str) -> Self {
        if id == "claude-code" { Self::ClaudeCode } else { Self::Hector }
    }
}

// ---------------------------------------------------------------------------
// Sessions

/// Tâche de la liste TodoWrite.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Todo {
    pub content: String,
    pub status: TodoStatus,
    /// Forme progressive (« Lancement des tests ») affichée pendant la tâche.
    pub active_form: Option<String>,
    pub extra: JsonMap,
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum TodoStatus {
    #[default]
    Pending,
    InProgress,
    Completed,
    Other(String),
}

impl TodoStatus {
    pub fn parse(s: &str) -> Self {
        match s {
            "pending" => Self::Pending,
            "in_progress" => Self::InProgress,
            "completed" => Self::Completed,
            other => Self::Other(other.to_owned()),
        }
    }

    pub fn id(&self) -> &str {
        match self {
            Self::Pending => "pending",
            Self::InProgress => "in_progress",
            Self::Completed => "completed",
            Self::Other(s) => s,
        }
    }
}

impl Todo {
    pub fn from_json(v: &Value) -> Option<Todo> {
        let m = v.as_object()?;
        let mut extra = m.clone();
        for k in ["content", "status", "activeForm"] {
            extra.remove(k);
        }
        Some(Todo {
            content: m.get("content").map(js_text).unwrap_or_default(),
            status: m.get("status").and_then(Value::as_str).map(TodoStatus::parse).unwrap_or_default(),
            active_form: str_nonempty(m, "activeForm"),
            extra,
        })
    }

    pub fn list(v: Option<&Value>) -> Option<Vec<Todo>> {
        v.and_then(Value::as_array).map(|a| a.iter().filter_map(Todo::from_json).collect())
    }
}

fn js_text(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        other => js_string(other),
    }
}

/// Session telle que la renvoie le serveur (`GET /sessions`, `GET /sessions/:id`).
#[derive(Clone, Debug, PartialEq, Default)]
pub struct SessionInfo {
    pub id: String,
    pub title: String,
    /// Dossier du projet.
    pub root: String,
    /// Dossier courant du shell.
    pub cwd: String,
    /// Dossiers de travail supplémentaires.
    pub dirs: Vec<String>,
    pub provider_id: Option<String>,
    /// Modèle (session Claude Code : alias, None = modèle du compte).
    pub model: Option<String>,
    pub mode: PermissionMode,
    /// Niveau de raisonnement (`default`, `none`… `max` ; None : serveur sans ce champ).
    pub reasoning: Option<String>,
    /// Conservation du raisonnement (`turn`, `session`, `off`).
    pub preserve_thinking: Option<String>,
    pub todos: Vec<Todo>,
    pub token_count: i64,
    pub pinned: bool,
    pub engine: Engine,
    /// Un tour est en cours.
    pub busy: bool,
    /// Demande qui attend l'utilisateur (autorisation, question, plan), ou None
    /// (`waiting` ; serveur sans ce champ : None).
    pub waiting: Option<PendingKind>,
    /// Session sans dossier : `root` est un espace de travail qui n'appartient qu'à elle,
    /// effacé avec elle (`scratch`).
    pub scratch: bool,
    pub created_at: i64,
    pub updated_at: i64,
    /// Autres champs (`allowRules`, `systemPrompt`, `externalSessionId`…).
    pub extra: JsonMap,
}

impl SessionInfo {
    /// Session d'un objet JSON (None sans identifiant).
    pub fn from_value(v: &Value) -> Option<SessionInfo> {
        let m = v.as_object()?;
        let id = str_nonempty(m, "id")?;
        let mut s = SessionInfo { id, ..Default::default() };
        s.merge_json(m);
        Some(s)
    }

    /// Applique les champs présents de `m` (`{ ...session, ...m }`).
    pub fn merge_json(&mut self, m: &JsonMap) {
        for (k, v) in m {
            match k.as_str() {
                "id" => self.id = v.as_str().unwrap_or_default().to_owned(),
                "title" => self.title = js_text(v),
                "root" => self.root = js_text(v),
                "cwd" => self.cwd = js_text(v),
                "dirs" => self.dirs = str_list(Some(v)),
                "providerId" => self.provider_id = v.as_str().map(str::to_owned),
                "model" => self.model = v.as_str().map(str::to_owned),
                "mode" => {
                    if let Some(mode) = v.as_str().and_then(PermissionMode::parse) {
                        self.mode = mode;
                    }
                }
                "reasoning" => self.reasoning = v.as_str().filter(|r| !r.is_empty()).map(str::to_owned),
                "preserveThinking" => self.preserve_thinking = v.as_str().filter(|r| !r.is_empty()).map(str::to_owned),
                "todos" => self.todos = Todo::list(Some(v)).unwrap_or_default(),
                "tokenCount" => self.token_count = int(v).unwrap_or(0),
                "pinned" => self.pinned = truthy(Some(v)),
                "engine" => self.engine = Engine::parse(v.as_str().unwrap_or_default()),
                "busy" => self.busy = truthy(Some(v)),
                "waiting" => self.waiting = v.as_str().and_then(PendingKind::parse),
                "scratch" => self.scratch = truthy(Some(v)),
                "createdAt" => self.created_at = int(v).unwrap_or(0),
                "updatedAt" => self.updated_at = int(v).unwrap_or(0),
                _ => {
                    self.extra.insert(k.clone(), v.clone());
                }
            }
        }
    }

    pub fn is_claude_code(&self) -> bool {
        self.engine == Engine::ClaudeCode
    }

    /// Raisonnement de la session (champs absents : « Par défaut », « Tour en cours »).
    pub fn reasoning_setting(&self) -> hector_core::reasoning::Setting {
        hector_core::reasoning::Setting::of(self.reasoning.as_deref(), self.preserve_thinking.as_deref())
    }
}

/// Shell en arrière-plan (`run_in_background`).
#[derive(Clone, Debug, PartialEq, Default)]
pub struct ShellInfo {
    pub id: String,
    pub command: String,
    pub shell: String,
    pub cwd: String,
    /// `running`, `completed`, `killed`, `failed`…
    pub status: String,
    pub exit_code: Option<i64>,
    pub started_at: Option<i64>,
    pub finished_at: Option<i64>,
}

impl ShellInfo {
    pub fn from_json(v: &Value) -> Option<ShellInfo> {
        let m = v.as_object()?;
        Some(ShellInfo {
            id: m.get("id").map(js_text).unwrap_or_default(),
            command: m.get("command").map(js_text).unwrap_or_default(),
            shell: m.get("shell").map(js_text).unwrap_or_default(),
            cwd: m.get("cwd").map(js_text).unwrap_or_default(),
            status: m.get("status").map(js_text).unwrap_or_default(),
            exit_code: int_field(m, "exitCode"),
            started_at: int_field(m, "startedAt"),
            finished_at: int_field(m, "finishedAt"),
        })
    }

    pub fn list(v: Option<&Value>) -> Option<Vec<ShellInfo>> {
        v.and_then(Value::as_array).map(|a| a.iter().filter_map(ShellInfo::from_json).collect())
    }

    pub fn is_running(&self) -> bool {
        self.status == "running"
    }
}

/// Consommation de jetons du dernier appel au modèle.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Usage {
    pub prompt_tokens: Option<i64>,
    pub completion_tokens: Option<i64>,
    pub total_tokens: Option<i64>,
}

/// Fenêtre de contexte que demande une session Hector avant son premier mot : ses instructions et
/// ses outils partent à chaque appel du modèle (`server/utils/code/contextNeed.js`).
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct ContextNeed {
    /// Jetons pris par les instructions et les outils.
    pub fixed: i64,
    /// En dessous, même un premier message ne tient pas.
    pub minimum: i64,
    /// En dessous, la conversation est résumée presque aussitôt.
    pub comfortable: i64,
    /// Quoi faire dans le serveur du modèle (suite d'une phrase).
    pub advice: String,
}

impl ContextNeed {
    /// None si le serveur ne le donne pas (Claude Code, fenêtre supposée, ancien serveur).
    pub fn from_value(v: &Value) -> Option<ContextNeed> {
        let m = v.as_object()?;
        Some(ContextNeed { fixed: int_field(m, "fixed")?, minimum: int_field(m, "minimum")?, comfortable: int_field(m, "comfortable")?, advice: str_nonempty(m, "advice")? })
    }
}

// ---------------------------------------------------------------------------
// Messages et blocs

/// Rôle d'un message.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum Role {
    User,
    #[default]
    Assistant,
    System,
    Other(String),
}

impl Role {
    pub fn parse(s: &str) -> Self {
        match s {
            "user" => Self::User,
            "assistant" => Self::Assistant,
            "system" => Self::System,
            other => Self::Other(other.to_owned()),
        }
    }

    pub fn id(&self) -> &str {
        match self {
            Self::User => "user",
            Self::Assistant => "assistant",
            Self::System => "system",
            Self::Other(s) => s,
        }
    }
}

/// Genre d'un message.
///
/// - utilisateur : `Prompt`, `Command` (`/init …`), `Bash` (« ! »), `Memory` (« # ») ;
/// - assistant : `Turn` ;
/// - système : `Compact` (résumé), `Notice` (encart, hors contexte).
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum MessageKind {
    Prompt,
    Command,
    Bash,
    Memory,
    /// Tour autonome : notifications `<task-notification>` de tâches en arrière-plan.
    Notification,
    /// Tour autonome : tâche planifiée (CronCreate, /loop, ScheduleWakeup).
    Scheduled,
    /// Message d'un orchestrateur (agent extérieur qui pilote la session par MCP) ;
    /// son nom est dans `Message::author`.
    Orchestrator,
    #[default]
    Turn,
    Compact,
    Notice,
    Other(String),
}

impl MessageKind {
    pub fn parse(s: &str) -> Self {
        match s {
            "prompt" => Self::Prompt,
            "command" => Self::Command,
            "bash" => Self::Bash,
            "memory" => Self::Memory,
            "notification" => Self::Notification,
            "scheduled" => Self::Scheduled,
            "orchestrator" => Self::Orchestrator,
            "turn" => Self::Turn,
            "compact" => Self::Compact,
            "notice" => Self::Notice,
            other => Self::Other(other.to_owned()),
        }
    }

    pub fn id(&self) -> &str {
        match self {
            Self::Prompt => "prompt",
            Self::Command => "command",
            Self::Bash => "bash",
            Self::Memory => "memory",
            Self::Notification => "notification",
            Self::Scheduled => "scheduled",
            Self::Orchestrator => "orchestrator",
            Self::Turn => "turn",
            Self::Compact => "compact",
            Self::Notice => "notice",
            Self::Other(s) => s,
        }
    }
}

/// Niveau d'un encart.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum NoticeLevel {
    #[default]
    Info,
    Warn,
    Error,
}

impl NoticeLevel {
    /// `info`, `warn`/`warning`, `error` ; autre → Info.
    pub fn parse(s: &str) -> Self {
        match s {
            "warn" | "warning" => Self::Warn,
            "error" => Self::Error,
            _ => Self::Info,
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Warn => "warn",
            Self::Error => "error",
        }
    }
}

/// Image jointe à une demande (data URL), et le fichier d'où elle vient.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Attachment {
    pub name: Option<String>,
    /// Type MIME (`image/png`…) ou `image`.
    pub mime: Option<String>,
    pub data_url: String,
    /// Fichier de l'image sur le disque : celui que l'utilisateur a choisi ou déposé, ou
    /// celui où le serveur a enregistré une image collée. Le serveur le donne au modèle :
    /// Hector Code est un agent, il agit sur le fichier (copie, déplacement, relecture).
    pub path: Option<String>,
}

impl Attachment {
    /// Image sans fichier (collée depuis le presse-papiers, capture d'une fenêtre).
    pub fn image(data_url: impl Into<String>) -> Self {
        Attachment { name: None, mime: Some("image".into()), data_url: data_url.into(), path: None }
    }

    /// Image lue d'un fichier (choisie ou déposée dans la saisie) : son chemin la suit.
    pub fn image_file(data_url: impl Into<String>, path: &std::path::Path) -> Self {
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned());
        Attachment { name, mime: Some("image".into()), data_url: data_url.into(), path: Some(path.to_string_lossy().into_owned()) }
    }

    pub fn from_json(v: &Value) -> Option<Attachment> {
        match v {
            Value::String(s) => Some(Attachment { name: None, mime: None, data_url: s.clone(), path: None }),
            Value::Object(m) => Some(Attachment {
                name: str_nonempty(m, "name"),
                mime: str_nonempty(m, "type"),
                data_url: str_any(m, "dataUrl").unwrap_or_default(),
                path: str_nonempty(m, "path"),
            }),
            _ => None,
        }
    }

    /// Corps envoyé au serveur (`POST /turn`, `POST /push`) : `{ name?, dataUrl, path? }`.
    pub fn to_json(&self) -> Value {
        let mut m = Map::new();
        if let Some(n) = &self.name {
            m.insert("name".into(), n.clone().into());
        }
        if let Some(t) = &self.mime {
            m.insert("type".into(), t.clone().into());
        }
        m.insert("dataUrl".into(), self.data_url.clone().into());
        if let Some(p) = &self.path {
            m.insert("path".into(), p.clone().into());
        }
        Value::Object(m)
    }

    /// Image utilisable (data URL `data:image/…`).
    pub fn is_image(&self) -> bool {
        self.data_url.starts_with("data:image/")
    }
}

/// Statut d'un appel d'outil.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum ToolStatus {
    #[default]
    Running,
    /// En attente d'une réponse de l'utilisateur (permission, question, plan).
    Waiting,
    Success,
    Error,
    /// Refusé (par l'utilisateur ou une règle).
    Denied,
    /// Interrompu ou annulé.
    Cancelled,
    Other(String),
}

impl ToolStatus {
    pub fn parse(s: &str) -> Self {
        match s {
            "running" => Self::Running,
            "waiting" => Self::Waiting,
            "success" => Self::Success,
            "error" => Self::Error,
            "denied" => Self::Denied,
            "cancelled" => Self::Cancelled,
            other => Self::Other(other.to_owned()),
        }
    }

    pub fn id(&self) -> &str {
        match self {
            Self::Running => "running",
            Self::Waiting => "waiting",
            Self::Success => "success",
            Self::Error => "error",
            Self::Denied => "denied",
            Self::Cancelled => "cancelled",
            Self::Other(s) => s,
        }
    }

    /// En cours (running ou waiting).
    pub fn is_active(&self) -> bool {
        matches!(self, Self::Running | Self::Waiting)
    }
}

/// Appel d'outil (bloc `tool`).
#[derive(Clone, Debug, PartialEq, Default)]
pub struct ToolBlock {
    pub id: String,
    /// Nom de l'outil (`Read`, `Bash`, `Task`…).
    pub name: String,
    /// Libellé français de l'outil.
    pub label: String,
    /// Arguments donnés par le modèle (forme propre à l'outil).
    pub input: Value,
    pub status: ToolStatus,
    /// Bloc Task parent (appel d'un sous-agent).
    pub parent_id: Option<String>,
    pub started_at: Option<i64>,
    pub finished_at: Option<i64>,
    /// Résultat rendu au modèle (tronqué pour l'interface).
    pub output: Option<String>,
    /// Données d'affichage structurées (diff, sortie, résultats…), propres à l'outil.
    pub display: Option<Value>,
    pub error: Option<String>,
    /// Aperçu montré pendant la demande de permission.
    pub preview: Option<Value>,
    /// Sortie en direct d'une commande en cours (fin seulement).
    pub live_output: Option<String>,
    /// Appels d'un sous-agent (bloc Task).
    pub children: Vec<ToolBlock>,
    /// Autres champs (`autoApproved`, `permission`, `doomLoop`, `agent`…).
    pub extra: JsonMap,
}

impl ToolBlock {
    pub fn from_json(m: &JsonMap) -> ToolBlock {
        let mut b = ToolBlock::default();
        b.assign(m);
        b
    }

    /// Fusion `{ ...prev, ...patch }` d'une mise à jour (`tool_start` d'un id déjà
    /// présent) : les enfants et la sortie en direct sont gardés si le correctif ne
    /// les porte pas.
    pub fn merge_json(&mut self, patch: &JsonMap) {
        let children = (!truthy(patch.get("children"))).then(|| std::mem::take(&mut self.children));
        let live = patch.get("liveOutput").is_none_or(Value::is_null).then(|| self.live_output.take());
        self.assign(patch);
        if let Some(c) = children {
            self.children = c;
        }
        if let Some(l) = live {
            if l.is_some() {
                self.live_output = l;
            }
        }
    }

    fn assign(&mut self, m: &JsonMap) {
        for (k, v) in m {
            match k.as_str() {
                "type" => {}
                "id" => self.id = js_text(v),
                "name" => self.name = js_text(v),
                "label" => self.label = js_text(v),
                "input" => self.input = v.clone(),
                "status" => self.status = v.as_str().map(ToolStatus::parse).unwrap_or_default(),
                "parentId" => self.parent_id = opt_text(Some(v)).filter(|s| !s.is_empty()),
                "startedAt" => self.started_at = int(v),
                "finishedAt" => self.finished_at = int(v),
                "output" => self.output = opt_text(Some(v)),
                "display" => self.display = opt_value(Some(v)),
                "error" => self.error = opt_text(Some(v)),
                "preview" => self.preview = opt_value(Some(v)),
                "liveOutput" => self.live_output = opt_text(Some(v)),
                "children" => {
                    self.children = v
                        .as_array()
                        .map(|a| a.iter().filter_map(Value::as_object).filter(|c| is_tool_json(c)).map(ToolBlock::from_json).collect())
                        .unwrap_or_default()
                }
                _ => {
                    self.extra.insert(k.clone(), v.clone());
                }
            }
        }
    }

    /// Champ supplémentaire (`autoApproved`, `doomLoop`…).
    pub fn extra(&self, key: &str) -> Option<&Value> {
        self.extra.get(key)
    }
}

fn is_tool_json(m: &JsonMap) -> bool {
    m.get("type").and_then(Value::as_str).is_none_or(|t| t == "tool")
}

/// Bloc d'un message.
#[derive(Clone, Debug, PartialEq)]
pub enum Block {
    /// Texte du modèle (peut contenir du raisonnement `<think>` : voir [`crate::format::split_reasoning`]).
    Text(String),
    Tool(ToolBlock),
    /// Bloc d'un genre inconnu, gardé tel quel.
    Other(JsonMap),
}

impl Block {
    pub fn from_json(v: &Value) -> Option<Block> {
        let m = v.as_object()?;
        Some(match m.get("type").and_then(Value::as_str) {
            Some("text") => Block::Text(m.get("text").map(js_text).unwrap_or_default()),
            Some("tool") => Block::Tool(ToolBlock::from_json(m)),
            _ => Block::Other(m.clone()),
        })
    }

    pub fn as_tool(&self) -> Option<&ToolBlock> {
        match self {
            Block::Tool(t) => Some(t),
            _ => None,
        }
    }

    pub fn as_text(&self) -> Option<&str> {
        match self {
            Block::Text(t) => Some(t),
            _ => None,
        }
    }
}

/// Message de la transcription (persisté par le serveur, ou local : demande
/// optimiste, encart).
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Message {
    pub id: String,
    pub role: Role,
    pub kind: MessageKind,
    /// Texte (demande, résumé, encart…).
    pub content: String,
    /// Texte affiché à la place de `content` (« /init », « !ls »…).
    pub display: Option<String>,
    /// Blocs : texte et appels d'outils (assistant, commande « ! »).
    pub blocks: Vec<Block>,
    pub attachments: Vec<Attachment>,
    /// Erreur du tour (message assistant).
    pub error: Option<String>,
    /// Auteur d'un message de l'orchestrateur (nom affiché sur sa bulle).
    pub author: Option<String>,
    /// Horodatage (ms).
    pub created_at: Option<i64>,
    /// Rang dans la session (messages persistés).
    pub seq: Option<i64>,
    /// Message local, pas (encore) dans la liste du serveur.
    pub transient: bool,
    /// Demande optimiste en cours d'envoi.
    pub optimistic: bool,
    /// Encart local : id du dernier message persistant au moment de son ajout.
    pub anchor: Option<String>,
    /// Encart local gardé même si son message d'ancrage disparaît.
    pub keep: bool,
    /// Niveau d'un encart.
    pub level: NoticeLevel,
    /// Encart en Markdown.
    pub markdown: bool,
    /// Compaction automatique.
    pub auto: bool,
    pub extra: JsonMap,
}

impl Message {
    /// Message de l'interface (`normalizeMessage`) : l'historique du modèle est retiré.
    pub fn from_json(m: &JsonMap) -> Message {
        let mut msg = Message::default();
        msg.merge_json(m);
        msg
    }

    pub fn from_value(v: &Value) -> Option<Message> {
        v.as_object().map(Message::from_json)
    }

    /// Fusion `{ ...prev, ...normalizeMessage(m) }` : seuls les champs présents changent ;
    /// un message assistant sans blocs en reçoit une liste vide.
    pub fn merge_json(&mut self, m: &JsonMap) {
        let mut saw_blocks = false;
        let mut saw_role = None;
        for (k, v) in m {
            match k.as_str() {
                "history" => {}
                "id" => self.id = js_text(v),
                "role" => {
                    let r = Role::parse(v.as_str().unwrap_or_default());
                    saw_role = Some(r.clone());
                    self.role = r;
                }
                "kind" => self.kind = MessageKind::parse(v.as_str().unwrap_or_default()),
                "content" => self.content = js_text(v),
                "display" => self.display = opt_text(Some(v)),
                "blocks" => {
                    saw_blocks = true;
                    self.blocks = v.as_array().map(|a| a.iter().filter_map(Block::from_json).collect()).unwrap_or_default();
                }
                "attachments" => self.attachments = v.as_array().map(|a| a.iter().filter_map(Attachment::from_json).collect()).unwrap_or_default(),
                "error" => self.error = opt_text(Some(v)),
                "author" => self.author = opt_text(Some(v)),
                "createdAt" => self.created_at = int(v),
                "seq" => self.seq = int(v),
                "transient" => self.transient = truthy(Some(v)),
                "optimistic" => self.optimistic = truthy(Some(v)),
                "anchor" => self.anchor = opt_text(Some(v)),
                "keep" => self.keep = truthy(Some(v)),
                "level" => self.level = NoticeLevel::parse(v.as_str().unwrap_or_default()),
                "markdown" => self.markdown = truthy(Some(v)),
                "auto" => self.auto = truthy(Some(v)),
                _ => {
                    self.extra.insert(k.clone(), v.clone());
                }
            }
        }
        if saw_role == Some(Role::Assistant) && !saw_blocks {
            self.blocks.clear();
        }
    }

    /// Texte affiché d'une demande (`display || content`).
    pub fn shown_text(&self) -> &str {
        self.display.as_deref().filter(|d| !d.is_empty()).unwrap_or(&self.content)
    }

    pub fn is_notice(&self) -> bool {
        self.role == Role::System && self.kind == MessageKind::Notice
    }

    /// Appels d'outils de premier niveau.
    pub fn tools(&self) -> impl Iterator<Item = &ToolBlock> {
        self.blocks.iter().filter_map(Block::as_tool)
    }
}

// ---------------------------------------------------------------------------
// Demandes en attente

/// Genre d'une demande.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PendingKind {
    Permission,
    Question,
    Plan,
}

impl PendingKind {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "permission" => Some(Self::Permission),
            "question" => Some(Self::Question),
            "plan" => Some(Self::Plan),
            _ => None,
        }
    }

    /// Genre d'après le type d'événement (`permission_request`…).
    pub fn from_event_type(t: &str) -> Option<Self> {
        Self::parse(t.strip_suffix("_request")?)
    }

    pub fn id(self) -> &'static str {
        match self {
            Self::Permission => "permission",
            Self::Question => "question",
            Self::Plan => "plan",
        }
    }
}

/// Suggestion d'une demande de permission (règle à retenir ou mode à adopter).
#[derive(Clone, Debug, PartialEq, Default)]
pub struct PermissionSuggestion {
    /// Règle (« Bash(npm test:*) »).
    pub rule: Option<String>,
    /// `session` ou `project`.
    pub scope: Option<String>,
    /// Mode proposé (`acceptEdits`…).
    pub mode: Option<String>,
    /// Libellé fourni par le serveur.
    pub label: Option<String>,
}

/// Option de réponse à une question.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct QuestionOption {
    pub label: String,
    pub description: String,
}

/// Question de l'outil AskUserQuestion.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Question {
    pub question: String,
    pub header: String,
    pub multi_select: bool,
    pub options: Vec<QuestionOption>,
}

/// Contenu propre au genre de la demande.
#[derive(Clone, Debug, PartialEq)]
pub enum PendingBody {
    Permission {
        /// Outil demandé (`Write`, `Bash`… ; `doom_loop` pour une répétition).
        tool: String,
        label: String,
        input: Value,
        /// Aperçu (diff, commande…).
        preview: Option<Value>,
        reason: String,
        suggestions: Vec<PermissionSuggestion>,
    },
    Question {
        questions: Vec<Question>,
    },
    Plan {
        /// Plan proposé (Markdown).
        plan: String,
    },
}

/// Demande en attente d'une réponse de l'utilisateur.
#[derive(Clone, Debug, PartialEq)]
pub struct PendingRequest {
    pub kind: PendingKind,
    pub request_id: String,
    /// Appel d'outil concerné.
    pub tool_use_id: Option<String>,
    /// Sous-agent à l'origine de la demande (chaîne ou objet `{ name, description }`).
    pub agent: Option<Value>,
    pub body: PendingBody,
    /// Charge utile complète (sans `type`, `seq`, `sessionId`).
    pub payload: JsonMap,
}

impl PendingRequest {
    /// `normalizePending` : accepte la forme REST (`{ kind, … }`) comme la forme
    /// « événement brut » (`{ type: 'permission_request', … }`). None sans genre ni requestId.
    pub fn from_value(v: &Value) -> Option<PendingRequest> {
        let m = v.as_object()?;
        let kind = m
            .get("kind")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .and_then(PendingKind::parse)
            .or_else(|| m.get("type").and_then(Value::as_str).and_then(PendingKind::from_event_type))?;
        let request_id = str_nonempty(m, "requestId")?;
        let mut payload = m.clone();
        for k in ["type", "seq", "sessionId", "kind"] {
            payload.remove(k);
        }
        let body = match kind {
            PendingKind::Permission => PendingBody::Permission {
                tool: m.get("tool").map(js_text).unwrap_or_default(),
                label: m.get("label").map(js_text).unwrap_or_default(),
                input: m.get("input").cloned().unwrap_or(Value::Null),
                preview: opt_value(m.get("preview")),
                reason: m.get("reason").map(js_text).unwrap_or_default(),
                suggestions: m
                    .get("suggestions")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(Value::as_object)
                            .map(|s| PermissionSuggestion {
                                rule: str_nonempty(s, "rule"),
                                scope: str_nonempty(s, "scope"),
                                mode: str_nonempty(s, "mode"),
                                label: str_nonempty(s, "label"),
                            })
                            .collect()
                    })
                    .unwrap_or_default(),
            },
            PendingKind::Question => PendingBody::Question {
                questions: m
                    .get("questions")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(Value::as_object)
                            .map(|q| Question {
                                question: q.get("question").map(js_text).unwrap_or_default(),
                                header: q.get("header").and_then(Value::as_str).unwrap_or_default().trim().to_owned(),
                                multi_select: bool_field(q, "multiSelect"),
                                options: q
                                    .get("options")
                                    .and_then(Value::as_array)
                                    .map(|o| {
                                        o.iter()
                                            .filter_map(|x| match x {
                                                Value::String(s) => Some(QuestionOption { label: s.clone(), description: String::new() }),
                                                Value::Object(o) => Some(QuestionOption {
                                                    label: o.get("label").map(js_text).unwrap_or_default(),
                                                    description: o.get("description").map(js_text).unwrap_or_default(),
                                                }),
                                                _ => None,
                                            })
                                            .collect()
                                    })
                                    .unwrap_or_default(),
                            })
                            .collect()
                    })
                    .unwrap_or_default(),
            },
            PendingKind::Plan => PendingBody::Plan { plan: m.get("plan").map(js_text).unwrap_or_default() },
        };
        Some(PendingRequest {
            kind,
            request_id,
            tool_use_id: str_nonempty(m, "toolUseId"),
            agent: opt_value(m.get("agent")),
            body,
            payload,
        })
    }
}

/// Réponse à une demande (`POST /respond`).
#[derive(Clone, Debug, PartialEq)]
pub enum RequestResponse {
    /// Permission : `allow` ou `deny`, règle à retenir, mode à adopter, consigne.
    Permission {
        allow: bool,
        rule: Option<String>,
        /// `session` ou `project`.
        scope: Option<String>,
        mode: Option<String>,
        feedback: Option<String>,
    },
    /// Réponses aux questions : texte par question (choix séparés par « , »).
    Question { answers: Vec<(String, String)> },
    /// Plan : approuvé (et mode suivant) ou non (avec une consigne).
    Plan { approved: bool, mode: Option<String>, feedback: String },
}

impl RequestResponse {
    /// Autorisation simple.
    pub fn allow() -> Self {
        Self::Permission { allow: true, rule: None, scope: None, mode: None, feedback: None }
    }

    /// Refus, avec une consigne facultative.
    pub fn deny(feedback: Option<String>) -> Self {
        Self::Permission { allow: false, rule: None, scope: None, mode: None, feedback: feedback.filter(|f| !f.trim().is_empty()) }
    }

    /// Autorisation d'après une suggestion du serveur.
    pub fn allow_suggestion(s: &PermissionSuggestion) -> Self {
        Self::Permission { allow: true, rule: s.rule.clone(), scope: s.scope.clone(), mode: s.mode.clone(), feedback: None }
    }

    /// Corps JSON attendu par le serveur.
    pub fn to_json(&self) -> Value {
        let mut m = Map::new();
        match self {
            Self::Permission { allow, rule, scope, mode, feedback } => {
                m.insert("decision".into(), (if *allow { "allow" } else { "deny" }).into());
                for (k, v) in [("rule", rule), ("scope", scope), ("mode", mode), ("feedback", feedback)] {
                    if let Some(v) = v {
                        m.insert(k.into(), v.clone().into());
                    }
                }
            }
            Self::Question { answers } => {
                let mut a = Map::new();
                for (q, r) in answers {
                    a.insert(q.clone(), r.clone().into());
                }
                m.insert("answers".into(), Value::Object(a));
            }
            Self::Plan { approved, mode, feedback } => {
                m.insert("approved".into(), (*approved).into());
                if let Some(mode) = mode {
                    m.insert("mode".into(), mode.clone().into());
                }
                m.insert("feedback".into(), feedback.clone().into());
            }
        }
        Value::Object(m)
    }
}

// ---------------------------------------------------------------------------
// État local de la transcription

/// Encart récent (`state.notices`, 50 au plus).
#[derive(Clone, Debug, PartialEq, Default)]
pub struct NoticeEntry {
    pub id: String,
    pub level: NoticeLevel,
    pub text: String,
    pub markdown: bool,
    pub created_at: Option<i64>,
}

/// Issue d'un tour.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum TurnStatus {
    #[default]
    Completed,
    Interrupted,
    Error,
    Other(String),
}

impl TurnStatus {
    pub fn parse(s: &str) -> Self {
        match s {
            "completed" => Self::Completed,
            "interrupted" => Self::Interrupted,
            "error" => Self::Error,
            other => Self::Other(other.to_owned()),
        }
    }

    pub fn id(&self) -> &str {
        match self {
            Self::Completed => "completed",
            Self::Interrupted => "interrupted",
            Self::Error => "error",
            Self::Other(s) => s,
        }
    }
}

/// Dernier tour terminé.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct LastTurn {
    pub status: TurnStatus,
    pub error: Option<String>,
    pub turn_id: Option<String>,
    pub user_message_id: Option<String>,
    pub assistant_message_id: Option<String>,
    /// Échec déjà signalé après relecture.
    pub noted: bool,
}

/// Saisie à remettre dans la zone de saisie (demande d'un tour en échec jamais enregistrée).
#[derive(Clone, Debug, PartialEq, Default)]
pub struct RestoreDraft {
    /// Compteur (une nouvelle valeur = une nouvelle restauration).
    pub id: u64,
    /// Id du message perdu.
    pub key: Option<String>,
    pub text: String,
    /// Images (data URL et fichier d'origine).
    pub images: Vec<Attachment>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn modes_and_aliases() {
        assert_eq!(PermissionMode::from_alias(" Accept-Edits "), Some(PermissionMode::AcceptEdits));
        assert_eq!(PermissionMode::from_alias("YOLO"), Some(PermissionMode::BypassPermissions));
        assert_eq!(PermissionMode::from_alias("défaut"), Some(PermissionMode::Default));
        assert_eq!(PermissionMode::from_alias("nope"), None);
        assert_eq!(PermissionMode::Plan.next(), PermissionMode::Default);
        assert_eq!(PermissionMode::BypassPermissions.next(), PermissionMode::Default);
        assert_eq!(mode_info(Some("inconnu")).label, "Normal");
        assert_eq!(PermissionMode::AcceptEdits.label(), "Auto");
    }

    #[test]
    fn tool_block_merge_keeps_children_and_live_output() {
        let mut b = ToolBlock::from_json(json!({"id":"t","name":"Task","status":"running","children":[{"type":"tool","id":"c1"}],"liveOutput":"abc"}).as_object().unwrap());
        b.merge_json(json!({"id":"t","status":"waiting","label":"Tâche"}).as_object().unwrap());
        assert_eq!(b.status, ToolStatus::Waiting);
        assert_eq!(b.children.len(), 1);
        assert_eq!(b.live_output.as_deref(), Some("abc"));
        assert_eq!(b.label, "Tâche");
        b.merge_json(json!({"liveOutput": null}).as_object().unwrap());
        assert_eq!(b.live_output.as_deref(), Some("abc"), "null ne remplace pas la sortie en direct");
        b.merge_json(json!({"children":[], "liveOutput": "x"}).as_object().unwrap());
        assert!(b.children.is_empty(), "un tableau, même vide, est « vrai » en JS : il remplace les enfants");
        assert_eq!(b.live_output.as_deref(), Some("x"));
    }

    #[test]
    fn pending_from_event_or_rest() {
        let ev = json!({"type":"permission_request","seq":4,"sessionId":"s","requestId":"r1","tool":"Write","suggestions":[{"rule":"Write(*)","scope":"session"}]});
        let p = PendingRequest::from_value(&ev).unwrap();
        assert_eq!(p.kind, PendingKind::Permission);
        assert!(!p.payload.contains_key("seq") && !p.payload.contains_key("type"));
        let PendingBody::Permission { tool, suggestions, .. } = &p.body else { panic!() };
        assert_eq!(tool, "Write");
        assert_eq!(suggestions[0].scope.as_deref(), Some("session"));
        assert!(PendingRequest::from_value(&json!({"kind":"plan"})).is_none());
        let q = PendingRequest::from_value(&json!({"kind":"question","requestId":"q","questions":[{"question":"A ?","options":[{"label":"x"}]}]})).unwrap();
        let PendingBody::Question { questions } = q.body else { panic!() };
        assert_eq!(questions[0].options[0].label, "x");
    }

    #[test]
    fn responses_serialize_like_the_old_client() {
        assert_eq!(RequestResponse::allow().to_json(), json!({"decision":"allow"}));
        assert_eq!(RequestResponse::deny(Some("non".into())).to_json(), json!({"decision":"deny","feedback":"non"}));
        let s = PermissionSuggestion { rule: Some("Bash(ls:*)".into()), scope: Some("project".into()), mode: None, label: None };
        assert_eq!(RequestResponse::allow_suggestion(&s).to_json(), json!({"decision":"allow","rule":"Bash(ls:*)","scope":"project"}));
        assert_eq!(RequestResponse::Plan { approved: true, mode: Some("default".into()), feedback: String::new() }.to_json(), json!({"approved":true,"mode":"default","feedback":""}));
    }

    #[test]
    fn assistant_message_without_blocks_gets_empty_list() {
        let mut m = Message::from_json(json!({"id":"a","role":"assistant","blocks":[{"type":"text","text":"x"}]}).as_object().unwrap());
        assert_eq!(m.blocks.len(), 1);
        m.merge_json(json!({"role":"assistant","kind":"turn"}).as_object().unwrap());
        assert!(m.blocks.is_empty());
        let u = Message::from_json(json!({"id":"u","role":"user","content":"hi","history":[1],"attachments":["data:image/png;base64,AA"]}).as_object().unwrap());
        assert!(u.extra.is_empty());
        assert!(u.attachments[0].is_image());
    }
}
