//! Agent qui travaille dans la session, pour les libellés de l'interface (portage de
//! `agent.js`) : « Hector » (moteur d'Hector Code) ou « Claude Code » (moteur
//! « Claude Code · abonnement »).

use crate::types::{Engine, SessionInfo};

/// Libellés d'un agent. `of` / `to` : formes élidées (« d’Hector », « à Hector »),
/// `memory` : son fichier mémoire.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Agent {
    pub name: &'static str,
    pub of: &'static str,
    pub to: &'static str,
    pub memory: &'static str,
}

pub const HECTOR_AGENT: Agent = Agent { name: "Hector", of: "d’Hector", to: "à Hector", memory: "HECTOR.md" };
pub const CLAUDE_AGENT: Agent = Agent { name: "Claude Code", of: "de Claude Code", to: "à Claude Code", memory: "CLAUDE.md" };

/// Agent d'une session (Hector si aucune).
pub fn agent_for(session: Option<&SessionInfo>) -> Agent {
    agent_for_engine(session.map(|s| s.engine).unwrap_or_default())
}

pub fn agent_for_engine(engine: Engine) -> Agent {
    match engine {
        Engine::ClaudeCode => CLAUDE_AGENT,
        Engine::Hector => HECTOR_AGENT,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agent_follows_the_engine() {
        assert_eq!(agent_for(None).name, "Hector");
        let s = SessionInfo { engine: Engine::ClaudeCode, ..Default::default() };
        assert_eq!(agent_for(Some(&s)).memory, "CLAUDE.md");
        assert_eq!(agent_for(Some(&s)).of, "de Claude Code");
    }
}
