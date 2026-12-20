//! Client de l'API Hector Code (`/api/code`) et des fournisseurs (`/api/providers`),
//! portage de `codeApi.js`. Fonctions BLOQUANTES : à appeler sur un fil de travail
//! (c'est ce que fait [`crate::CodeStore`]), jamais sur le fil d'interface.
//!
//! Les erreurs sont des [`ApiError`] de `hector-core` : `status` HTTP (0 = réseau),
//! `message` lisible (champ `error` du serveur), `data` (corps JSON, ex.
//! `{ error, action, args }` d'une commande gérée par l'interface).

use hector_core::api::{Api, ApiError, ApiResult, enc};
use hector_core::reasoning::Setting;
use serde_json::{Map, Value, json};

use crate::json::*;
use crate::reducer::SessionSnapshot;
use crate::tasks::{BackgroundTask, LspServerInfo, McpServerList, TaskDetail};
use crate::threads::{AgentSummary, AgentThread, summaries_from_value};
use crate::types::{Attachment, Engine, PermissionMode, SessionInfo};

const BASE: &str = "/api/code";

fn unreadable() -> ApiError {
    ApiError { status: 0, message: "Réponse du serveur illisible.".into(), data: None }
}

fn text(m: &JsonMap, key: &str) -> String {
    m.get(key).and_then(Value::as_str).unwrap_or_default().to_owned()
}

// ---------------------------------------------------------------------------
// Types des réponses

/// Shells détectés (chemins, None si absent).
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Shells {
    pub bash: Option<String>,
    pub powershell: Option<String>,
}

/// Outil du catalogue.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct ToolInfo {
    pub name: String,
    pub label: String,
    /// `read`, `edit`, `execute`, `meta`…
    pub kind: String,
}

/// Sous-agent disponible.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct AgentInfo {
    pub name: String,
    pub description: String,
    /// Outils autorisés (None = tous).
    pub tools: Option<Value>,
    pub source: String,
}

/// Modèle proposé pour une session Claude Code (None = modèle du compte).
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct ClaudeModel {
    pub id: Option<String>,
    pub label: String,
}

/// `GET /info` : plateforme, shells, outils, sous-agents, modes, moteurs.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct CodeInfo {
    pub platform: String,
    pub homedir: String,
    pub shells: Shells,
    pub ripgrep: bool,
    pub tools: Vec<ToolInfo>,
    pub agents: Vec<AgentInfo>,
    pub modes: Vec<String>,
    pub engines: Vec<String>,
    pub claude_code_models: Vec<ClaudeModel>,
}

impl CodeInfo {
    pub fn from_value(v: &Value) -> Option<CodeInfo> {
        let m = v.as_object()?;
        let list = |k: &str| m.get(k).and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_object).collect::<Vec<_>>()).unwrap_or_default();
        let shells = m.get("shells").and_then(Value::as_object);
        Some(CodeInfo {
            platform: text(m, "platform"),
            homedir: text(m, "homedir"),
            shells: Shells { bash: shells.and_then(|s| str_nonempty(s, "bash")), powershell: shells.and_then(|s| str_nonempty(s, "powershell")) },
            ripgrep: bool_field(m, "ripgrep"),
            tools: list("tools").into_iter().map(|t| ToolInfo { name: text(t, "name"), label: text(t, "label"), kind: text(t, "kind") }).collect(),
            agents: list("agents")
                .into_iter()
                .map(|a| AgentInfo { name: text(a, "name"), description: text(a, "description"), tools: opt_value(a.get("tools")), source: text(a, "source") })
                .collect(),
            modes: str_list(m.get("modes")),
            engines: str_list(m.get("engines")),
            claude_code_models: list("claudeCodeModels").into_iter().map(|c| ClaudeModel { id: str_nonempty(c, "id"), label: text(c, "label") }).collect(),
        })
    }
}

/// Dossier du sélecteur de dossiers (`GET /fs`).
#[derive(Clone, Debug, PartialEq, Default)]
pub struct FsEntry {
    pub name: String,
    pub path: String,
    pub hidden: bool,
    /// Lecteur qui ne répond pas (réseau déconnecté).
    pub slow: bool,
}

/// `GET /fs?path=` : dossiers seulement. Sans chemin : dossier personnel + lecteurs.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct FsListing {
    pub path: Option<String>,
    pub parent: Option<String>,
    pub entries: Vec<FsEntry>,
}

impl FsListing {
    pub fn from_value(v: &Value) -> Option<FsListing> {
        let m = v.as_object()?;
        Some(FsListing {
            path: str_nonempty(m, "path"),
            parent: str_nonempty(m, "parent"),
            entries: m
                .get("entries")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_object)
                        .map(|e| FsEntry { name: text(e, "name"), path: text(e, "path"), hidden: bool_field(e, "hidden"), slow: bool_field(e, "slow") })
                        .collect()
                })
                .unwrap_or_default(),
        })
    }
}

/// Fichier modifié pendant la session (`GET /changes`).
#[derive(Clone, Debug, PartialEq, Default)]
pub struct FileChange {
    pub path: String,
    /// Chemin relatif au projet.
    pub display_path: String,
    /// `added`, `modified` ou `deleted`.
    pub status: String,
    /// `{ hunks, added, removed, binary? }` : voir [`crate::format::build_diff_rows`].
    pub diff: Value,
}

/// Fichier mémoire (`GET/PUT /memory`).
#[derive(Clone, Debug, PartialEq, Default)]
pub struct MemoryFile {
    pub path: String,
    /// `user`, `project` ou `parent`.
    pub scope: String,
    pub content: String,
    pub exists: bool,
    pub editable: bool,
    /// Lien vers un fichier hors du projet (ni affiché ni modifiable).
    pub outside: bool,
    pub too_large: bool,
}

impl MemoryFile {
    pub fn from_value(v: &Value) -> Option<MemoryFile> {
        let m = v.as_object()?;
        Some(MemoryFile {
            path: text(m, "path"),
            scope: text(m, "scope"),
            content: text(m, "content"),
            exists: bool_field(m, "exists"),
            editable: bool_field(m, "editable"),
            outside: bool_field(m, "outside"),
            too_large: bool_field(m, "tooLarge"),
        })
    }
}

/// Commande « / ».
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct SlashCommand {
    /// Nom sans « / ».
    pub name: String,
    pub description: String,
    /// Arguments attendus (« \[modèle\] »).
    pub argument_hint: String,
    /// `builtin`, `project`, `user`…
    pub source: String,
}

/// État du binaire Claude Code (moteur « abonnement »).
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct ClaudeCodeStatus {
    pub installed: bool,
    pub path: Option<String>,
    pub version: Option<String>,
    pub logged_in: bool,
    pub auth_method: Option<String>,
    pub api_provider: Option<String>,
    pub error: Option<String>,
}

impl ClaudeCodeStatus {
    pub fn from_value(v: &Value) -> Option<ClaudeCodeStatus> {
        let m = v.as_object()?;
        Some(ClaudeCodeStatus {
            installed: bool_field(m, "installed"),
            path: str_nonempty(m, "path"),
            version: str_nonempty(m, "version"),
            logged_in: m.get("loggedIn") == Some(&Value::Bool(true)),
            auth_method: str_nonempty(m, "authMethod"),
            api_provider: str_nonempty(m, "apiProvider"),
            error: str_nonempty(m, "error"),
        })
    }
}

/// Fournisseur configuré (jamais de clé d'API).
#[derive(Clone, Debug, PartialEq, Default)]
pub struct ProviderInfo {
    pub id: String,
    /// `lmstudio`, `ollama`, `openai`, `anthropic`, `gemini`, `openai-compatible`…
    pub kind: String,
    pub label: String,
    pub base_url: String,
    pub enabled: bool,
    /// Objet complet renvoyé par le serveur.
    pub raw: Value,
}

impl ProviderInfo {
    pub fn from_value(v: &Value) -> Option<ProviderInfo> {
        let m = v.as_object()?;
        let id = str_nonempty(m, "id")?;
        Some(ProviderInfo {
            label: str_nonempty(m, "label").unwrap_or_else(|| id.clone()),
            id,
            kind: text(m, "type"),
            base_url: text(m, "baseUrl"),
            enabled: m.get("enabled") != Some(&Value::Bool(false)),
            raw: v.clone(),
        })
    }

    /// Les messages envoyés à ce fournisseur quittent-ils la machine (`isRemoteProvider`) ?
    pub fn is_remote(&self) -> bool {
        crate::catalog::is_remote_provider(Some(self))
    }
}

/// Modèle d'un fournisseur.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct ModelEntry {
    pub id: String,
    /// Libellé distinct de l'id (vide sinon).
    pub label: String,
    pub context_length: Option<i64>,
}

/// Modèles renvoyés par un fournisseur → liste tolérante et dédoublonnée (`normalizeModels`).
pub fn normalize_models(list: &Value) -> Vec<ModelEntry> {
    let mut out: Vec<ModelEntry> = Vec::new();
    for m in list.as_array().into_iter().flatten() {
        let id = match m {
            Value::String(s) => s.trim().to_owned(),
            Value::Object(o) => o.get("id").filter(|v| !v.is_null()).or_else(|| o.get("name")).map(|v| if v.is_null() { String::new() } else { js_string(v) }).unwrap_or_default().trim().to_owned(),
            _ => String::new(),
        };
        if id.is_empty() || out.iter().any(|e| e.id == id) {
            continue;
        }
        let (label, context_length) = match m {
            Value::Object(o) => {
                let label = ["label", "displayName", "display_name"].iter().filter_map(|k| o.get(*k)).find(|v| truthy(Some(v))).map(js_string).unwrap_or_default().trim().to_owned();
                let ctx = ["contextLength", "context_length", "maxInputTokens", "max_input_tokens"].iter().filter_map(|k| o.get(*k)).find(|v| !v.is_null());
                let ctx = ctx.and_then(|v| match v {
                    Value::Number(n) => n.as_f64(),
                    Value::String(s) => s.trim().parse::<f64>().ok(),
                    _ => None,
                });
                (label, ctx.filter(|c| c.is_finite() && *c > 0.0).map(|c| c as i64))
            }
            _ => (String::new(), None),
        };
        out.push(ModelEntry { label: if label != id { label } else { String::new() }, id, context_length });
    }
    out
}

/// Réponse de `POST /turn` (202) ou d'une commande d'information (200).
#[derive(Clone, Debug, PartialEq, Default)]
pub struct TurnAccepted {
    /// `prompt`, `bash`, `memory`, `compact` ou `info`.
    pub kind: String,
    /// Tour ouvert (None : commande d'information, aucun tour).
    pub turn_id: Option<String>,
    pub user_message_id: Option<String>,
    pub assistant_message_id: Option<String>,
    /// Réponse d'une commande d'information.
    pub markdown: Option<String>,
}

/// Fichier non restauré par un retour en arrière.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct RewindFailure {
    pub path: String,
    pub error: String,
}

/// Résultat d'un retour en arrière.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct RewindReport {
    /// Saisie d'origine, à remettre dans la zone de saisie.
    pub text: String,
    pub restored: Vec<String>,
    pub deleted: Vec<String>,
    pub failed: Vec<RewindFailure>,
}

impl RewindReport {
    pub fn from_value(v: &Value) -> RewindReport {
        let empty = Map::new();
        let m = v.as_object().unwrap_or(&empty);
        RewindReport {
            text: m.get("text").map(|t| if t.is_null() { String::new() } else { js_string(t) }).unwrap_or_default(),
            restored: str_list(m.get("restored")),
            deleted: str_list(m.get("deleted")),
            failed: m
                .get("failed")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(Value::as_object).map(|f| RewindFailure { path: text(f, "path"), error: text(f, "error") }).collect())
                .unwrap_or_default(),
        }
    }
}

/// Nouvelle session (`createSession` de l'ancien client).
#[derive(Clone, Debug, PartialEq, Default)]
pub struct NewSession {
    /// Dossier du projet (guillemets autour retirés) ; ignoré sans dossier.
    pub root: String,
    /// Session sans dossier : le serveur lui crée un espace de travail à elle (`scratch`).
    pub scratch: bool,
    pub title: Option<String>,
    /// Ignoré pour une session Claude Code.
    pub provider_id: Option<String>,
    /// Modèle (alias Claude Code pour ce moteur).
    pub model: Option<String>,
    pub mode: Option<PermissionMode>,
    pub engine: Engine,
    /// Raisonnement de départ (dernier choix de l'utilisateur) ; ignoré pour une session
    /// Claude Code, qui n'a pas ce réglage.
    pub reasoning: Option<Setting>,
}

/// Retire des guillemets droits entourant un chemin collé (`"C:\x"`).
pub fn unquote_path(s: &str) -> String {
    let t = s.trim();
    t.strip_prefix('"').and_then(|x| x.strip_suffix('"')).unwrap_or(t).to_owned()
}

impl NewSession {
    /// Corps de `POST /sessions` ; Err si le dossier manque (session avec dossier).
    pub fn payload(&self, id: &str) -> Result<Value, String> {
        let root = unquote_path(&self.root);
        if root.is_empty() && !self.scratch {
            return Err("Indiquez le dossier de travail.".into());
        }
        let mut m = Map::new();
        m.insert("id".into(), id.into());
        if self.scratch {
            m.insert("scratch".into(), true.into());
        } else {
            m.insert("root".into(), root.into());
        }
        if let Some(t) = self.title.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
            m.insert("title".into(), t.into());
        }
        if self.engine == Engine::ClaudeCode {
            m.insert("engine".into(), "claude-code".into());
        } else if let Some(p) = self.provider_id.as_deref().filter(|p| !p.is_empty()) {
            m.insert("providerId".into(), p.into());
        }
        if let Some(model) = self.model.as_deref().filter(|p| !p.is_empty()) {
            m.insert("model".into(), model.into());
        }
        if let Some(mode) = self.mode {
            m.insert("mode".into(), mode.id().into());
        }
        if let (Some(r), Engine::Hector) = (&self.reasoning, self.engine) {
            r.insert_into(&mut m);
        }
        Ok(Value::Object(m))
    }
}

/// Corps de `POST /sessions/:id/turn`.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct TurnRequest {
    pub text: String,
    /// Images (data URL et fichier d'origine).
    pub images: Vec<Attachment>,
    /// Mentions « @ » (`hector_core::mentions::Prepared::mentions`).
    pub mentions: Vec<Value>,
    pub user_message_id: String,
    pub assistant_message_id: String,
}

impl TurnRequest {
    pub fn to_json(&self) -> Value {
        let mut v = json!({"text": self.text, "userMessageId": self.user_message_id, "assistantMessageId": self.assistant_message_id});
        if !self.images.is_empty() {
            v["images"] = Value::Array(self.images.iter().map(Attachment::to_json).collect());
        }
        if !self.mentions.is_empty() {
            v["mentions"] = Value::Array(self.mentions.clone());
        }
        v
    }
}

/// Corps de `POST /sessions/:id/push` (saisie poussée dans le tour en cours).
#[derive(Clone, Debug, PartialEq, Default)]
pub struct PushRequest {
    pub text: String,
    /// Images (data URL et fichier d'origine).
    pub images: Vec<Attachment>,
    /// Mentions « @ » (`hector_core::mentions::Prepared::mentions`).
    pub mentions: Vec<Value>,
    /// Identifiant du message de l'utilisateur : la bulle diffusée prend la place du
    /// message affiché tout de suite par l'interface.
    pub user_message_id: String,
}

impl PushRequest {
    pub fn to_json(&self) -> Value {
        let mut v = json!({"text": self.text});
        if !self.user_message_id.is_empty() {
            v["userMessageId"] = json!(self.user_message_id);
        }
        if !self.images.is_empty() {
            v["images"] = Value::Array(self.images.iter().map(Attachment::to_json).collect());
        }
        if !self.mentions.is_empty() {
            v["mentions"] = Value::Array(self.mentions.clone());
        }
        v
    }
}

// ---------------------------------------------------------------------------
// Client

/// Client typé de `/api/code`. Peu coûteux à cloner.
#[derive(Clone)]
pub struct CodeApi {
    api: Api,
}

impl CodeApi {
    pub fn new(api: Api) -> Self {
        CodeApi { api }
    }

    /// Client HTTP sous-jacent.
    pub fn api(&self) -> &Api {
        &self.api
    }

    fn get(&self, path: &str) -> ApiResult<Value> {
        self.api.get(&format!("{BASE}{path}"))
    }

    fn post(&self, path: &str, body: &Value) -> ApiResult<Value> {
        self.api.post(&format!("{BASE}{path}"), body)
    }

    pub fn info(&self) -> ApiResult<CodeInfo> {
        CodeInfo::from_value(&self.get("/info")?).ok_or_else(unreadable)
    }

    /// Sélecteur de dossiers : sans chemin → lecteurs + dossier personnel.
    pub fn fs(&self, path: Option<&str>) -> ApiResult<FsListing> {
        let q = path.filter(|p| !p.is_empty()).map(|p| format!("?path={}", enc(p))).unwrap_or_default();
        FsListing::from_value(&self.get(&format!("/fs{q}"))?).ok_or_else(unreadable)
    }

    /// Sessions (épinglées d'abord, puis les plus récentes).
    pub fn list_sessions(&self) -> ApiResult<Vec<SessionInfo>> {
        let v = self.get("/sessions")?;
        Ok(v.as_array().map(|a| a.iter().filter_map(SessionInfo::from_value).collect()).unwrap_or_default())
    }

    /// Crée une session (`payload` : voir [`NewSession::payload`]).
    pub fn create_session(&self, payload: &Value) -> ApiResult<Option<SessionInfo>> {
        Ok(SessionInfo::from_value(&self.post("/sessions", payload)?))
    }

    /// État persistant d'une session.
    pub fn get_session(&self, id: &str) -> ApiResult<SessionSnapshot> {
        SessionSnapshot::from_value(&self.get(&format!("/sessions/{}", enc(id)))?).ok_or_else(unreadable)
    }

    /// Modifie une session (`title`, `mode`, `providerId`, `model`, `pinned`, `dirs`) ; renvoie la session.
    pub fn update_session(&self, id: &str, patch: &Value) -> ApiResult<Option<SessionInfo>> {
        Ok(SessionInfo::from_value(&self.api.patch(&format!("{BASE}/sessions/{}", enc(id)), patch)?))
    }

    /// Supprime une session (`force` : interrompt un tour en cours).
    pub fn delete_session(&self, id: &str, force: bool) -> ApiResult<()> {
        self.api.delete(&format!("{BASE}/sessions/{}{}", enc(id), if force { "?force=1" } else { "" })).map(|_| ())
    }

    /// Envoie une saisie (demande, « / », « ! », « # »). 409 : un tour est en cours ;
    /// 400 avec `data.action` : commande gérée par l'interface.
    pub fn send_turn(&self, id: &str, req: &TurnRequest) -> ApiResult<TurnAccepted> {
        let v = self.post(&format!("/sessions/{}/turn", enc(id)), &req.to_json())?;
        let empty = Map::new();
        let m = v.as_object().unwrap_or(&empty);
        Ok(TurnAccepted {
            kind: text(m, "type"),
            turn_id: str_nonempty(m, "turnId"),
            user_message_id: str_nonempty(m, "userMessageId"),
            assistant_message_id: str_nonempty(m, "assistantMessageId"),
            markdown: str_any(m, "markdown"),
        })
    }

    /// Pousse une saisie dans le tour en cours (« Envoyer maintenant ») : le modèle la
    /// reçoit avant son prochain appel. 409 avec `data.idle` : plus de tour qui l'accepte,
    /// l'appelant envoie normalement ; 400 : commande (« / », « ! », « # ») ou saisie vide.
    pub fn push_message(&self, id: &str, req: &PushRequest) -> ApiResult<String> {
        let v = self.post(&format!("/sessions/{}/push", enc(id)), &req.to_json())?;
        Ok(v.as_object().and_then(|m| str_nonempty(m, "userMessageId")).unwrap_or_default())
    }

    /// Répond à une demande (404 : déjà résolue ou expirée).
    pub fn respond(&self, id: &str, request_id: &str, response: &Value) -> ApiResult<()> {
        self.post(&format!("/sessions/{}/respond", enc(id)), &json!({"requestId": request_id, "response": response})).map(|_| ())
    }

    /// Interrompt le tour en cours ; vrai si un tour a été interrompu.
    pub fn interrupt(&self, id: &str) -> ApiResult<bool> {
        Ok(self.post(&format!("/sessions/{}/interrupt", enc(id)), &json!({}))?.get("interrupted") == Some(&Value::Bool(true)))
    }

    /// Revient avant le message utilisateur `message_id` (code et/ou conversation).
    pub fn rewind(&self, id: &str, message_id: &str, code: bool, conversation: bool) -> ApiResult<RewindReport> {
        let v = self.post(&format!("/sessions/{}/rewind", enc(id)), &json!({"messageId": message_id, "code": code, "conversation": conversation}))?;
        Ok(RewindReport::from_value(&v))
    }

    /// Fichiers du projet pour les mentions « @ » (recherche floue, 50 au plus).
    pub fn files(&self, id: &str, q: &str) -> ApiResult<Vec<String>> {
        let v = self.get(&format!("/sessions/{}/files?q={}", enc(id), enc(q)))?;
        let list = if v.is_array() { Some(&v) } else { v.get("files") };
        Ok(str_list(list))
    }

    /// Fichiers modifiés pendant la session, avec leur diff.
    pub fn changes(&self, id: &str) -> ApiResult<Vec<FileChange>> {
        let v = self.get(&format!("/sessions/{}/changes", enc(id)))?;
        let list = if v.is_array() { Some(&v) } else { v.get("changes") };
        Ok(list
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_object)
                    .map(|c| FileChange { path: text(c, "path"), display_path: text(c, "displayPath"), status: text(c, "status"), diff: c.get("diff").cloned().unwrap_or(Value::Null) })
                    .collect()
            })
            .unwrap_or_default())
    }

    /// Fichiers mémoire (HECTOR.md modifiables, mémoires chargées en lecture seule).
    pub fn memory(&self, id: &str) -> ApiResult<Vec<MemoryFile>> {
        let v = self.get(&format!("/sessions/{}/memory", enc(id)))?;
        Ok(v.get("files").and_then(Value::as_array).map(|a| a.iter().filter_map(MemoryFile::from_value).collect()).unwrap_or_default())
    }

    /// Enregistre un fichier mémoire.
    pub fn save_memory(&self, id: &str, path: &str, content: &str) -> ApiResult<MemoryFile> {
        let v = self.api.put(&format!("{BASE}/sessions/{}/memory", enc(id)), &json!({"path": path, "content": content}))?;
        MemoryFile::from_value(&v).ok_or_else(unreadable)
    }

    /// Arrête un shell en arrière-plan.
    pub fn kill_shell(&self, id: &str, shell_id: &str) -> ApiResult<()> {
        self.post(&format!("/sessions/{}/shells/{}/kill", enc(id), enc(shell_id)), &json!({})).map(|_| ())
    }

    /// Tâches en arrière-plan de la session (la plus récente d'abord).
    pub fn tasks(&self, id: &str) -> ApiResult<Vec<BackgroundTask>> {
        let v = self.get(&format!("/sessions/{}/tasks", enc(id)))?;
        let list = if v.is_array() { Some(&v) } else { v.get("tasks") };
        Ok(BackgroundTask::list(list).unwrap_or_default())
    }

    /// Détail d'une tâche : fin de son fichier de sortie (64 Ko) et résultat final.
    pub fn task_detail(&self, id: &str, task_id: &str) -> ApiResult<TaskDetail> {
        TaskDetail::from_value(&self.get(&format!("/sessions/{}/tasks/{}", enc(id), enc(task_id)))?).ok_or_else(unreadable)
    }

    /// Sous-agents de la session dont le serveur garde le fil (échanges entre agents).
    pub fn agent_threads(&self, id: &str) -> ApiResult<Vec<AgentSummary>> {
        Ok(summaries_from_value(&self.get(&format!("/sessions/{}/agents", enc(id)))?))
    }

    /// Fil d'un sous-agent : consigne, texte, appels d'outils, messages et rapports.
    pub fn agent_thread(&self, id: &str, agent_id: &str) -> ApiResult<AgentThread> {
        AgentThread::from_value(&self.get(&format!("/sessions/{}/agents/{}", enc(id), enc(agent_id)))?).ok_or_else(unreadable)
    }

    /// Arrête une tâche en cours (404 : introuvable ou déjà terminée).
    pub fn stop_task(&self, id: &str, task_id: &str) -> ApiResult<()> {
        self.post(&format!("/sessions/{}/tasks/{}/stop", enc(id), enc(task_id)), &json!({})).map(|_| ())
    }

    /// Serveurs MCP (réglages de l'utilisateur, et ceux du projet `root` s'il est donné)
    /// avec leur état de connexion.
    pub fn mcp_servers(&self, root: Option<&str>) -> ApiResult<McpServerList> {
        let q = root.filter(|r| !r.is_empty()).map(|r| format!("?root={}", enc(r))).unwrap_or_default();
        Ok(McpServerList::from_value(&self.get(&format!("/mcp/servers{q}"))?))
    }

    /// Accepte (`approved`) ou refuse (`denied`) un serveur MCP déclaré par un projet.
    pub fn mcp_project_decision(&self, root: &str, name: &str, approved: bool) -> ApiResult<()> {
        let decision = if approved { "approved" } else { "denied" };
        self.post("/mcp/project-decision", &json!({"root": root, "name": name, "decision": decision})).map(|_| ())
    }

    /// Relance la connexion à un serveur MCP (404 : inconnu ; 409 : en attente, refusé ou
    /// désactivé — message du serveur en français).
    pub fn mcp_reconnect(&self, name: &str, root: Option<&str>) -> ApiResult<()> {
        let mut body = json!({"name": name});
        if let Some(r) = root.filter(|r| !r.is_empty()) {
            body["root"] = r.into();
        }
        self.post("/mcp/reconnect", &body).map(|_| ())
    }

    /// Serveurs de langage connus (intégrés et ajoutés), avec leur disponibilité.
    /// `Ok(None)` : la fonction n'existe pas sur ce serveur (404), ce n'est pas une erreur.
    pub fn lsp_servers(&self) -> ApiResult<Option<Vec<LspServerInfo>>> {
        match self.get("/lsp/servers") {
            Ok(v) => Ok(Some(LspServerInfo::list(&v))),
            Err(e) if e.status == 404 => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Commandes « / » (intégrées + personnalisées du projet de la session).
    pub fn commands(&self, session_id: Option<&str>) -> ApiResult<Vec<SlashCommand>> {
        let q = session_id.map(|s| format!("?sessionId={}", enc(s))).unwrap_or_default();
        let v = self.get(&format!("/commands{q}"))?;
        Ok(v.as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|c| match c {
                        Value::String(s) => Some(SlashCommand { name: s.clone(), source: "builtin".into(), ..Default::default() }),
                        Value::Object(o) => Some(SlashCommand {
                            name: text(o, "name"),
                            description: text(o, "description"),
                            argument_hint: str_nonempty(o, "argumentHint").or_else(|| str_nonempty(o, "argument-hint")).unwrap_or_default(),
                            source: str_nonempty(o, "source").unwrap_or_else(|| "builtin".into()),
                        }),
                        _ => None,
                    })
                    .collect()
            })
            .unwrap_or_default())
    }

    /// État du binaire Claude Code (installé, version, compte connecté).
    pub fn claude_code_status(&self, refresh: bool) -> ApiResult<ClaudeCodeStatus> {
        ClaudeCodeStatus::from_value(&self.get(if refresh { "/claude-code/status?refresh=1" } else { "/claude-code/status" })?).ok_or_else(unreadable)
    }

    /// Ouvre la connexion de Claude Code dans un terminal visible (`{ opened, path }`).
    pub fn claude_code_login(&self) -> ApiResult<Value> {
        self.post("/claude-code/login", &json!({}))
    }

    /// Fournisseurs configurés.
    pub fn providers(&self) -> ApiResult<Vec<ProviderInfo>> {
        let v = self.api.get("/api/providers")?;
        let list = if v.is_array() { Some(&v) } else { v.get("providers") };
        Ok(list.and_then(Value::as_array).map(|a| a.iter().filter_map(ProviderInfo::from_value).collect()).unwrap_or_default())
    }

    /// Modèles d'un fournisseur (502 si son serveur est injoignable).
    pub fn provider_models(&self, provider_id: &str) -> ApiResult<Vec<ModelEntry>> {
        let v = self.api.get(&format!("/api/providers/{}/models", enc(provider_id)))?;
        let list = if v.is_array() { v } else { v.get("models").or_else(|| v.get("data")).cloned().unwrap_or(Value::Null) };
        Ok(normalize_models(&list))
    }
}

/// Pièces jointes d'un message optimiste (`{ type: 'image', dataUrl, path? }`).
pub fn image_attachments(images: &[Attachment]) -> Vec<Attachment> {
    images.iter().map(|a| Attachment { mime: Some("image".into()), ..a.clone() }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_session_payload() {
        let mut n = NewSession {
            root: "  \"C:\\proj\" ".into(),
            title: Some("  ".into()),
            provider_id: Some("lm".into()),
            model: Some("m".into()),
            mode: Some(PermissionMode::Plan),
            engine: Engine::Hector,
            reasoning: None,
            scratch: false,
        };
        assert_eq!(n.payload("x").unwrap(), json!({"id":"x","root":"C:\\proj","providerId":"lm","model":"m","mode":"plan"}));
        // Dernier choix de l'utilisateur repris par la nouvelle session.
        n.reasoning = Some(Setting { level: "high".into(), preserve: "session".into() });
        assert_eq!(n.payload("x").unwrap(), json!({"id":"x","root":"C:\\proj","providerId":"lm","model":"m","mode":"plan","reasoning":"high","preserveThinking":"session"}));
        // Session Claude Code : pas de réglage de raisonnement.
        n.engine = Engine::ClaudeCode;
        n.model = Some("opus".into());
        assert_eq!(n.payload("x").unwrap(), json!({"id":"x","root":"C:\\proj","engine":"claude-code","model":"opus","mode":"plan"}));
        n.root = " ".into();
        assert_eq!(n.payload("x").unwrap_err(), "Indiquez le dossier de travail.");
        // Sans dossier : pas de chemin, le serveur crée l'espace de la session.
        let free = NewSession { scratch: true, root: "C:\\ignoré".into(), ..Default::default() };
        assert_eq!(free.payload("y").unwrap(), json!({"id":"y","scratch":true}));
    }

    #[test]
    fn models_are_normalized() {
        let v = json!(["a", {"id":"a"}, {"name":"b","display_name":"B joli","context_length":"8192"}, {"id":"c","label":"c","maxInputTokens":0}, 5, {"id":""}]);
        let m = normalize_models(&v);
        assert_eq!(m.len(), 3);
        assert_eq!(m[1], ModelEntry { id: "b".into(), label: "B joli".into(), context_length: Some(8192) });
        assert_eq!(m[2], ModelEntry { id: "c".into(), label: String::new(), context_length: None });
    }

    #[test]
    fn turn_request_omits_empty_images() {
        let r = TurnRequest { text: "x".into(), user_message_id: "u".into(), assistant_message_id: "a".into(), ..Default::default() };
        assert!(r.to_json().get("images").is_none());
        assert!(r.to_json().get("mentions").is_none());
        let with = TurnRequest { mentions: vec![json!({"kind": "session", "value": "s1", "label": "S"})], ..r };
        assert_eq!(with.to_json()["mentions"], json!([{"kind": "session", "value": "s1", "label": "S"}]));
    }

    #[test]
    fn images_carry_the_file_they_come_from() {
        let photo = Attachment::image_file("data:image/jpeg;base64,AA", std::path::Path::new("C:\\Images\\photo.png"));
        let r = TurnRequest { text: "range-la".into(), images: vec![photo, Attachment::image("data:image/jpeg;base64,BB")], ..Default::default() };
        assert_eq!(
            r.to_json()["images"],
            json!([
                {"name": "photo.png", "type": "image", "dataUrl": "data:image/jpeg;base64,AA", "path": "C:\\Images\\photo.png"},
                {"type": "image", "dataUrl": "data:image/jpeg;base64,BB"},
            ])
        );
        let p = PushRequest { text: "x".into(), images: r.images.clone(), ..Default::default() };
        assert_eq!(p.to_json()["images"], r.to_json()["images"]);
    }

    #[test]
    fn rewind_report_is_tolerant() {
        let r = RewindReport::from_value(&json!({"text":"Crée","deleted":["C:\\a"],"failed":[{"path":"C:\\b","error":"x"}]}));
        assert_eq!((r.text.as_str(), r.deleted.len(), r.failed[0].error.as_str()), ("Crée", 1, "x"));
        assert_eq!(RewindReport::from_value(&Value::Null), RewindReport::default());
    }
}
