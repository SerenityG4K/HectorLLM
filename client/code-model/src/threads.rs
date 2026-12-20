//! Échanges entre agents (essais Qwen4, n° 50) : fil de chaque sous-agent d'une session,
//! enregistré par le serveur (`server/utils/code/agentThreads.js`).
//!
//! Formes du serveur :
//!  - `GET /sessions/:id/agents` : `{ agents: [résumé] }`, du plus ancien au plus récent ;
//!  - `GET /sessions/:id/agents/:agentId` : résumé + `{ trimmed, entries: [entrée] }`.
//!
//! Entrée : `{ kind, from, text?, name?, summary?, status?, input?, output?, error?, via?,
//! resumed?, at }`, où `kind` vaut `task` (consigne de l'agent principal), `text` (ce que
//! le sous-agent écrit en cours de route), `tool` (un appel d'outil), `message` (SendMessage
//! de l'agent principal), `report` (rapport rendu) ou `end` (échec, arrêt). Lecture
//! tolérante : champ absent → valeur par défaut, entrée illisible ignorée.

use serde_json::Value;

use crate::json::*;

/// Résumé du fil d'un sous-agent.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct AgentSummary {
    pub id: String,
    pub name: Option<String>,
    pub subagent_type: String,
    pub description: String,
    pub background: bool,
    pub workflow: bool,
    /// running, completed, failed, killed.
    pub status: String,
    pub started_at: Option<i64>,
    pub finished_at: Option<i64>,
    pub updated_at: Option<i64>,
    pub entries: usize,
    /// Début du dernier rapport.
    pub report: Option<String>,
}

impl AgentSummary {
    pub fn from_value(v: &Value) -> Option<AgentSummary> {
        let m = v.as_object()?;
        let id = str_nonempty(m, "id")?;
        Some(AgentSummary {
            id,
            name: str_nonempty(m, "name").filter(|n| !n.trim().is_empty()),
            subagent_type: str_any(m, "subagentType").unwrap_or_default(),
            description: str_any(m, "description").unwrap_or_default(),
            background: bool_field(m, "background"),
            workflow: bool_field(m, "workflow"),
            status: str_nonempty(m, "status").unwrap_or_else(|| "completed".into()),
            started_at: int_field(m, "startedAt"),
            finished_at: int_field(m, "finishedAt"),
            updated_at: int_field(m, "updatedAt"),
            entries: int_field(m, "entries").map_or(0, |n| n.max(0) as usize),
            report: str_nonempty(m, "report").filter(|r| !r.trim().is_empty()),
        })
    }

    /// Nom affiché : le nom donné, sinon l'identifiant.
    pub fn label(&self) -> &str {
        self.name.as_deref().unwrap_or(&self.id)
    }

    pub fn is_running(&self) -> bool {
        self.status == "running"
    }
}

/// Liste `{ agents: [...] }` (ou un tableau nu).
pub fn summaries_from_value(v: &Value) -> Vec<AgentSummary> {
    let list = v.get("agents").unwrap_or(v);
    list.as_array().map(|a| a.iter().filter_map(AgentSummary::from_value).collect()).unwrap_or_default()
}

/// Genre d'une entrée du fil.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EntryKind {
    Task,
    Text,
    Tool,
    Message,
    Report,
    End,
    Other(String),
}

impl EntryKind {
    pub fn parse(s: &str) -> Self {
        match s {
            "task" => Self::Task,
            "text" => Self::Text,
            "tool" => Self::Tool,
            "message" => Self::Message,
            "report" => Self::Report,
            "end" => Self::End,
            other => Self::Other(other.to_owned()),
        }
    }
}

/// Entrée du fil d'un sous-agent.
#[derive(Clone, Debug, PartialEq)]
pub struct ThreadEntry {
    pub kind: EntryKind,
    /// `main` (agent principal) ou `agent` (le sous-agent).
    pub from: String,
    pub text: String,
    /// Appel d'outil : nom, résumé de l'argument, statut, entrée et sortie (raccourcies).
    pub name: String,
    pub summary: String,
    pub status: String,
    pub input: String,
    pub output: String,
    pub error: Option<String>,
    /// Rapport rendu par notification (agent en arrière-plan).
    pub via_notification: bool,
    /// Message qui a relancé un agent terminé.
    pub resumed: bool,
    pub at: Option<i64>,
}

impl ThreadEntry {
    pub fn from_value(v: &Value) -> Option<ThreadEntry> {
        let m = v.as_object()?;
        let kind = EntryKind::parse(&str_nonempty(m, "kind")?);
        let from = str_nonempty(m, "from").unwrap_or_else(|| if matches!(kind, EntryKind::Task | EntryKind::Message) { "main".into() } else { "agent".into() });
        Some(ThreadEntry {
            kind,
            from,
            text: str_any(m, "text").unwrap_or_default(),
            name: str_any(m, "name").unwrap_or_default(),
            summary: str_any(m, "summary").unwrap_or_default(),
            status: str_any(m, "status").unwrap_or_default(),
            input: str_any(m, "input").unwrap_or_default(),
            output: str_any(m, "output").unwrap_or_default(),
            error: str_nonempty(m, "error").filter(|e| !e.trim().is_empty()),
            via_notification: m.get("via").and_then(Value::as_str) == Some("notification"),
            resumed: bool_field(m, "resumed"),
            at: int_field(m, "at"),
        })
    }

    /// L'entrée vient-elle de l'agent principal ?
    pub fn from_main(&self) -> bool {
        self.from == "main"
    }
}

/// Fil complet d'un sous-agent.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct AgentThread {
    pub summary: AgentSummary,
    /// Entrées retirées du début (fil très long ; la consigne est toujours gardée).
    pub trimmed: usize,
    pub entries: Vec<ThreadEntry>,
}

impl AgentThread {
    pub fn from_value(v: &Value) -> Option<AgentThread> {
        let summary = AgentSummary::from_value(v)?;
        let m = v.as_object()?;
        let entries: Vec<ThreadEntry> = m.get("entries").and_then(Value::as_array).map(|a| a.iter().filter_map(ThreadEntry::from_value).collect()).unwrap_or_default();
        Some(AgentThread { summary, trimmed: int_field(m, "trimmed").map_or(0, |n| n.max(0) as usize), entries })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn summaries_and_thread_are_read_tolerantly() {
        let list = summaries_from_value(&json!({ "agents": [
            { "id": "agent_1", "name": "analyste", "subagentType": "Explore", "description": "Lire", "background": true, "status": "running", "startedAt": 5, "entries": 3, "report": "Fait." },
            { "name": "sans identifiant" },
            { "id": "agent_2" }
        ] }));
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].label(), "analyste");
        assert!(list[0].is_running() && list[0].background);
        assert_eq!(list[0].report.as_deref(), Some("Fait."));
        assert_eq!(list[1].label(), "agent_2");
        assert_eq!(list[1].status, "completed");

        let t = AgentThread::from_value(&json!({
            "id": "agent_1", "status": "completed", "trimmed": 2,
            "entries": [
                { "kind": "task", "from": "main", "text": "Lis a.txt", "at": 1 },
                { "kind": "tool", "from": "agent", "name": "Read", "summary": "a.txt", "status": "success", "output": "A" },
                { "kind": "message", "text": "Et b.txt ?", "resumed": true },
                { "kind": "report", "text": "Fait.", "via": "notification" },
                { "kind": "nouveau-genre" },
                "illisible"
            ]
        }))
        .unwrap();
        assert_eq!(t.trimmed, 2);
        assert_eq!(t.entries.len(), 5);
        assert_eq!(t.entries[0].kind, EntryKind::Task);
        assert!(t.entries[0].from_main());
        assert_eq!((t.entries[1].name.as_str(), t.entries[1].status.as_str()), ("Read", "success"));
        assert!(t.entries[2].from_main() && t.entries[2].resumed, "message : de l'agent principal par défaut");
        assert!(t.entries[3].via_notification && !t.entries[3].from_main());
        assert_eq!(t.entries[4].kind, EntryKind::Other("nouveau-genre".into()));
    }
}
