//! Événements du flux d'une session (`GET /sessions/:id/events`, spec §12).
//!
//! Chaque événement diffusé porte `seq` (entier croissant par session) et
//! `sessionId`. Les données utiles sont typées ; les messages et blocs portés par
//! un événement restent en JSON brut jusqu'au réducteur, qui les fusionne champ par
//! champ (un champ absent ne doit pas écraser un champ connu).

use serde_json::Value;

use crate::json::*;
use crate::tasks::{BackgroundTask, CronJob, WorktreeInfo};
use crate::types::{PendingRequest, Todo};

/// Événement du serveur, décodé.
#[derive(Clone, Debug, PartialEq)]
pub struct CodeEvent {
    /// Numéro de séquence (absent pour un événement local).
    pub seq: Option<u64>,
    pub session_id: Option<String>,
    /// Réception par le client (ms), posée par l'abonnement.
    pub received_at: Option<i64>,
    pub created_at: Option<i64>,
    /// Identifiant local d'un encart sans `seq`.
    pub local_id: Option<String>,
    pub kind: EventKind,
}

/// Contenu d'un événement.
#[derive(Clone, Debug, PartialEq)]
pub enum EventKind {
    /// Début d'un tour : demande de l'utilisateur et réponse à venir.
    TurnStart { turn_id: Option<String>, user_message: Option<JsonMap>, assistant_message_id: Option<String> },
    /// Nouveau message assistant dans le tour (après une compaction…).
    MessageStart { message: Option<JsonMap> },
    /// Texte du modèle (regroupé par le serveur).
    Token { message_id: Option<String>, text: String },
    /// Appel d'outil ouvert, ou mis à jour si son id existe déjà.
    ToolStart { message_id: Option<String>, block: Option<JsonMap> },
    /// Sortie en direct d'une commande.
    /// `display` : affichage provisoire de l'appel en cours (connexion d'un compte…).
    ToolProgress { id: Option<String>, output: Option<String>, display: Option<Value> },
    /// Fin d'un appel. `Some(Value::Null)` = champ présent mais nul (il remplace la valeur).
    ToolEnd {
        message_id: Option<String>,
        id: Option<String>,
        status: Option<String>,
        output: Option<Value>,
        display: Option<Value>,
        error: Option<Value>,
        finished_at: Option<Value>,
        name: Option<String>,
        label: Option<String>,
    },
    /// Demande de permission, question ou plan (None si illisible).
    Request(Option<Box<PendingRequest>>),
    /// Demande close (réponse, interruption, ou d'office par un changement de mode).
    RequestResolved { request_id: Option<String>, response: Value },
    /// Liste de tâches (None si le champ n'est pas une liste).
    Todos(Option<Vec<Todo>>),
    Mode(Option<String>),
    Cwd(Option<String>),
    Title(Option<String>),
    Usage { prompt_tokens: Option<i64>, completion_tokens: Option<i64>, total_tokens: Option<i64>, context_length: Option<i64> },
    /// Message poussé par l'utilisateur pendant le tour (« Envoyer maintenant ») : sa bulle
    /// prend place dans la transcription, la suite du tour s'écrit dans un nouveau message.
    UserMessage { message: Option<JsonMap> },
    /// Résumé du contexte (`auto` : compaction automatique avant le tour).
    Compact { message: Option<JsonMap>, auto: bool },
    Notice { text: String, level: Option<String>, markdown: bool },
    TurnEnd { status: Option<String>, error: Option<String> },
    /// Tâches en arrière-plan de la session, la plus récente d'abord (None si le champ
    /// n'est pas une liste).
    Tasks(Option<Vec<BackgroundTask>>),
    /// Worktree où travaille la session (None : retour au dossier du projet).
    Worktree(Option<WorktreeInfo>),
    /// Notification de bureau (outil PushNotification).
    Push { title: String, message: String },
    /// Tâches planifiées de la session (None si le champ n'est pas une liste).
    Crons(Option<Vec<CronJob>>),
    /// Connexion établie sans tour actif (porte le seq courant).
    Idle,
    /// Reprise impossible : le client doit relire l'état complet.
    Resync,
    /// `/clear` : historique et contexte de la session vidés (la session reste).
    Cleared,
    /// Type inconnu (ignoré par le réducteur).
    Other(String),
}

impl CodeEvent {
    /// Décode un objet `{ type, seq?, … }` (voir `SseEvent::decode_typed`). None sans type.
    pub fn from_value(v: &Value) -> Option<CodeEvent> {
        let m = v.as_object()?;
        let ty = m.get("type").and_then(Value::as_str).filter(|t| !t.is_empty())?;
        let msg = |k: &str| m.get(k).and_then(Value::as_object).cloned();
        let kind = match ty {
            "turn_start" => EventKind::TurnStart {
                turn_id: str_nonempty(m, "turnId"),
                user_message: msg("userMessage"),
                assistant_message_id: str_nonempty(m, "assistantMessageId"),
            },
            "message_start" => EventKind::MessageStart { message: msg("message") },
            "user_message" => EventKind::UserMessage { message: msg("message") },
            "token" => EventKind::Token { message_id: str_nonempty(m, "messageId"), text: m.get("text").and_then(Value::as_str).unwrap_or_default().to_owned() },
            "tool_start" => EventKind::ToolStart { message_id: str_nonempty(m, "messageId"), block: msg("block") },
            "tool_progress" => EventKind::ToolProgress {
                id: str_nonempty(m, "id"),
                output: m.get("output").and_then(Value::as_str).map(str::to_owned),
                display: m.get("display").filter(|d| d.is_object()).cloned(),
            },
            "tool_end" => EventKind::ToolEnd {
                message_id: str_nonempty(m, "messageId"),
                id: str_nonempty(m, "id"),
                status: str_nonempty(m, "status"),
                output: m.get("output").cloned(),
                display: m.get("display").cloned(),
                error: m.get("error").cloned(),
                finished_at: m.get("finishedAt").cloned(),
                name: str_nonempty(m, "name"),
                label: str_nonempty(m, "label"),
            },
            "permission_request" | "question_request" | "plan_request" => EventKind::Request(PendingRequest::from_value(v).map(Box::new)),
            "request_resolved" => EventKind::RequestResolved { request_id: opt_text(m.get("requestId")), response: m.get("response").cloned().unwrap_or(Value::Null) },
            "todos" => EventKind::Todos(Todo::list(m.get("todos"))),
            "mode" => EventKind::Mode(str_nonempty(m, "mode")),
            "cwd" => EventKind::Cwd(str_nonempty(m, "cwd")),
            "title" => EventKind::Title(str_nonempty(m, "title")),
            "usage" => EventKind::Usage {
                prompt_tokens: int_field(m, "promptTokens"),
                completion_tokens: int_field(m, "completionTokens"),
                total_tokens: int_field(m, "totalTokens"),
                context_length: int_field(m, "contextLength"),
            },
            "compact" => EventKind::Compact { message: msg("message"), auto: bool_field(m, "auto") },
            "notice" => EventKind::Notice {
                text: m.get("text").map(|t| if t.is_null() { String::new() } else { js_string(t) }).unwrap_or_default(),
                level: str_nonempty(m, "level"),
                markdown: bool_field(m, "markdown"),
            },
            "turn_end" => EventKind::TurnEnd { status: str_nonempty(m, "status"), error: m.get("error").filter(|e| truthy(Some(e))).map(js_string) },
            "tasks" => EventKind::Tasks(BackgroundTask::list(m.get("tasks"))),
            "worktree" => EventKind::Worktree(WorktreeInfo::from_value(m.get("worktree"))),
            "push" => EventKind::Push {
                title: m.get("title").filter(|t| !t.is_null()).map(js_string).unwrap_or_default(),
                message: m.get("message").filter(|t| !t.is_null()).map(js_string).unwrap_or_default(),
            },
            "crons" => EventKind::Crons(CronJob::list(m.get("jobs"))),
            "idle" => EventKind::Idle,
            "resync" => EventKind::Resync,
            "cleared" => EventKind::Cleared,
            other => EventKind::Other(other.to_owned()),
        };
        Some(CodeEvent {
            seq: m.get("seq").and_then(seq_of),
            session_id: str_nonempty(m, "sessionId"),
            received_at: int_field(m, "receivedAt"),
            created_at: int_field(m, "createdAt"),
            local_id: str_nonempty(m, "localId"),
            kind,
        })
    }

    /// Événement local (tests, rejeu) : sans seq ni session.
    pub fn local(kind: EventKind) -> CodeEvent {
        CodeEvent { seq: None, session_id: None, received_at: None, created_at: None, local_id: None, kind }
    }

    /// Nom du type (`turn_start`…).
    pub fn type_name(&self) -> &str {
        match &self.kind {
            EventKind::TurnStart { .. } => "turn_start",
            EventKind::MessageStart { .. } => "message_start",
            EventKind::UserMessage { .. } => "user_message",
            EventKind::Token { .. } => "token",
            EventKind::ToolStart { .. } => "tool_start",
            EventKind::ToolProgress { .. } => "tool_progress",
            EventKind::ToolEnd { .. } => "tool_end",
            EventKind::Request(Some(p)) => match p.kind {
                crate::types::PendingKind::Permission => "permission_request",
                crate::types::PendingKind::Question => "question_request",
                crate::types::PendingKind::Plan => "plan_request",
            },
            EventKind::Request(None) => "request",
            EventKind::RequestResolved { .. } => "request_resolved",
            EventKind::Todos(_) => "todos",
            EventKind::Mode(_) => "mode",
            EventKind::Cwd(_) => "cwd",
            EventKind::Title(_) => "title",
            EventKind::Usage { .. } => "usage",
            EventKind::Compact { .. } => "compact",
            EventKind::Notice { .. } => "notice",
            EventKind::TurnEnd { .. } => "turn_end",
            EventKind::Tasks(_) => "tasks",
            EventKind::Worktree(_) => "worktree",
            EventKind::Push { .. } => "push",
            EventKind::Crons(_) => "crons",
            EventKind::Idle => "idle",
            EventKind::Resync => "resync",
            EventKind::Cleared => "cleared",
            EventKind::Other(t) => t,
        }
    }

    /// Horodatage de l'événement (`receivedAt ?? createdAt`).
    pub fn at(&self) -> Option<i64> {
        self.received_at.or(self.created_at)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn decodes_typed_fields() {
        let ev = CodeEvent::from_value(&json!({"type":"tool_end","seq":"12","sessionId":"s","id":"t1","status":"success","output":"ok","display":null})).unwrap();
        assert_eq!(ev.seq, Some(12));
        let EventKind::ToolEnd { display, error, output, .. } = &ev.kind else { panic!() };
        assert_eq!(display, &Some(Value::Null), "présent mais nul");
        assert_eq!(error, &None, "absent");
        assert_eq!(output, &Some(json!("ok")));
        assert!(CodeEvent::from_value(&json!({"seq":1})).is_none());
        let r = CodeEvent::from_value(&json!({"type":"permission_request","requestId":"r","tool":"Bash"})).unwrap();
        assert_eq!(r.type_name(), "permission_request");
        let e = CodeEvent::from_value(&json!({"type":"turn_end","status":"error","error":""})).unwrap();
        assert_eq!(e.kind, EventKind::TurnEnd { status: Some("error".into()), error: None });
    }

    #[test]
    fn decodes_workspace_events() {
        let t = CodeEvent::from_value(&json!({"type":"tasks","seq":5,"tasks":[{"id":"shell_1","kind":"shell","status":"running"}]})).unwrap();
        let EventKind::Tasks(Some(list)) = &t.kind else { panic!("{t:?}") };
        assert_eq!((list[0].id.as_str(), t.type_name()), ("shell_1", "tasks"));
        assert_eq!(CodeEvent::from_value(&json!({"type":"tasks","tasks":null})).unwrap().kind, EventKind::Tasks(None));
        let w = CodeEvent::from_value(&json!({"type":"worktree","worktree":{"path":"C:/w","branch":"b"}})).unwrap();
        assert!(matches!(&w.kind, EventKind::Worktree(Some(x)) if x.branch.as_deref() == Some("b")));
        assert_eq!(CodeEvent::from_value(&json!({"type":"worktree","worktree":null})).unwrap().kind, EventKind::Worktree(None));
        let p = CodeEvent::from_value(&json!({"type":"push","title":"Build","message":null})).unwrap();
        assert_eq!(p.kind, EventKind::Push { title: "Build".into(), message: String::new() });
        let c = CodeEvent::from_value(&json!({"type":"crons","jobs":[{"id":"c1","schedule":"chaque heure"}]})).unwrap();
        assert!(matches!(&c.kind, EventKind::Crons(Some(j)) if j[0].schedule == "chaque heure"));
        assert_eq!(c.type_name(), "crons");
    }
}
