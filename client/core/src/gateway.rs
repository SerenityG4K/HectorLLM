//! Passerelle MCP de l'orchestrateur, vue depuis l'interface : état partagé (tenu à jour par
//! le crate `hector-gateway`, lu par les réglages) et prompt d'installation à donner à un
//! agent de programmation (Claude Code, Codex…).
//!
//! Les agents extérieurs se branchent au **client** (`http://127.0.0.1:<port>/mcp`, ou en
//! stdio avec `HectorLLM.exe --mcp-stdio`) ; le client relaie leurs requêtes au serveur
//! (`/api/code/orchestrator/mcp`). Leur adresse ne change donc pas si le serveur est un jour
//! séparé du client.

use std::sync::Arc;

use parking_lot::Mutex;

/// Port local par défaut de la passerelle.
pub const DEFAULT_PORT: u16 = 3002;
/// Préférence locale du port (`hector_core::prefs`).
pub const PORT_PREF: &str = "orchestrator.port";
/// Dernier état connu du réglage serveur `code.orchestrator`, gardé localement : la passerelle
/// s'ouvre dès le lancement, avant que le serveur ait démarré.
pub const ENABLED_PREF: &str = "orchestrator.enabled";
/// Variable d'environnement qui remplace le port (tests, instances jetables).
pub const PORT_ENV: &str = "HECTOR_MCP_PORT";
/// Argument de `HectorLLM.exe` pour le pont stdio.
pub const STDIO_ARG: &str = "--mcp-stdio";

/// État de l'écoute.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum GatewayState {
    /// Mode orchestrateur désactivé : aucun port ouvert.
    #[default]
    Off,
    /// En écoute sur `GatewayStatus::port`.
    Listening,
    /// Impossible d'écouter (port occupé…) : message en français.
    Error(String),
}

/// État de la passerelle et de son dernier agent.
#[derive(Clone, Debug, Default)]
pub struct GatewayStatus {
    pub state: GatewayState,
    pub port: u16,
    /// Dernier agent connecté, d'après `clientInfo` de `initialize` (« Claude Code 2.1.4 »).
    pub client: Option<String>,
    /// Dernière requête reçue (ms depuis l'époque Unix).
    pub last_activity_ms: Option<i64>,
    /// Requêtes relayées depuis le démarrage.
    pub requests: u64,
    /// Dernier outil appelé (`send_message`…).
    pub last_tool: Option<String>,
}

/// État partagé entre le fil de la passerelle et l'interface.
pub type SharedGateway = Arc<Mutex<GatewayStatus>>;

/// Port configuré : variable d'environnement, sinon préférence, sinon [`DEFAULT_PORT`].
pub fn configured_port(prefs: &crate::prefs::Prefs) -> u16 {
    if let Some(p) = std::env::var(PORT_ENV).ok().and_then(|v| v.trim().parse::<u16>().ok()).filter(|p| *p > 0) {
        return p;
    }
    prefs
        .get(PORT_PREF)
        .and_then(serde_json::Value::as_u64)
        .and_then(|p| u16::try_from(p).ok())
        .filter(|p| *p >= 1024)
        .unwrap_or(DEFAULT_PORT)
}

/// Adresse MCP de la passerelle.
pub fn url(port: u16) -> String {
    format!("http://127.0.0.1:{port}/mcp")
}

/// Nom lisible d'un agent d'après son `clientInfo.name` (« claude-code » → « Claude Code »).
pub fn friendly_client(name: &str) -> String {
    let n = name.trim();
    let key = n.to_ascii_lowercase().replace(['_', ' '], "-");
    if key.starts_with("claude-code") || key == "claude" || key.starts_with("claude-ai") {
        return "Claude Code".into();
    }
    if key.starts_with("codex") {
        return "Codex".into();
    }
    if key.starts_with("cursor") {
        return "Cursor".into();
    }
    if key.starts_with("gemini") {
        return "Gemini CLI".into();
    }
    if key.starts_with("opencode") {
        return "opencode".into();
    }
    if n.is_empty() { "Orchestrateur".into() } else { n.chars().take(60).collect() }
}

/// Prompt à coller dans un agent de programmation pour qu'il ajoute lui-même le serveur MCP
/// « hector » (HTTP, ou stdio en repli) et vérifie la connexion.
pub fn install_prompt(url: &str, exe: &str) -> String {
    // Chemin pour config.toml : chaîne TOML entre guillemets, barres obliques inverses doublées.
    let exe_toml = exe.replace('\\', "\\\\").replace('"', "\\\"");
    format!(
        "Ajoute à ta configuration le serveur MCP « hector », qui permet de piloter Hector Code (l’agent de programmation local de HectorLLM), puis vérifie qu’il fonctionne. Ne modifie rien d’autre dans ta configuration ; si un serveur « hector » existe déjà, remplace-le.

Serveur à ajouter :
- nom : hector
- transport : HTTP streamable, adresse {url}
- repli si ton client ne gère pas le transport HTTP : transport stdio, commande \"{exe}\" avec l’argument {STDIO_ARG}

Selon l’agent que tu es :
- Claude Code : exécute  claude mcp add --transport http --scope user hector {url}
- Codex : exécute  codex mcp add hector --url {url}
  Si ta version ne connaît pas --url (vérifie avec  codex mcp add --help), ajoute plutôt dans ~/.codex/config.toml :
    [mcp_servers.hector]
    command = \"{exe_toml}\"
    args = [\"{STDIO_ARG}\"]
- Autre agent : ajoute ce serveur selon ta documentation MCP, en HTTP de préférence, sinon en stdio.

Ensuite :
1. Vérifie que le serveur est listé et connecté (claude mcp list, codex mcp list ou équivalent). HectorLLM doit être ouvert, avec le mode orchestrateur activé : c’est lui qui reçoit les requêtes.
2. Si ses outils ne sont pas encore visibles dans cette session, dis-moi de redémarrer ta session ; sinon appelle l’outil list_models du serveur hector.
3. Résume en deux phrases ce que ces outils te permettent de faire (créer des sessions Hector Code, envoyer des messages au modèle, répondre à ses demandes de permission, lire la transcription et les fichiers du projet).
"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompt_contains_both_transports_and_escaped_path() {
        let p = install_prompt(&url(3002), r"C:\Program Files\HectorLLM\HectorLLM.exe");
        assert!(p.contains("claude mcp add --transport http --scope user hector http://127.0.0.1:3002/mcp"));
        assert!(p.contains("codex mcp add hector --url http://127.0.0.1:3002/mcp"));
        assert!(p.contains(r#"command = "C:\\Program Files\\HectorLLM\\HectorLLM.exe""#));
        assert!(p.contains(r#"args = ["--mcp-stdio"]"#));
        assert!(p.contains(r#"commande "C:\Program Files\HectorLLM\HectorLLM.exe" avec l’argument --mcp-stdio"#));
    }

    #[test]
    fn friendly_names() {
        assert_eq!(friendly_client("claude-code"), "Claude Code");
        assert_eq!(friendly_client("codex-mcp-client"), "Codex");
        assert_eq!(friendly_client("Codex"), "Codex");
        assert_eq!(friendly_client(""), "Orchestrateur");
        assert_eq!(friendly_client("mon-script"), "mon-script");
    }

    #[test]
    fn port_from_prefs() {
        let mut prefs = crate::prefs::Prefs::in_memory();
        assert_eq!(configured_port(&prefs), DEFAULT_PORT);
        prefs.set(PORT_PREF, 4555);
        assert_eq!(configured_port(&prefs), 4555);
        prefs.set(PORT_PREF, 80);
        assert_eq!(configured_port(&prefs), DEFAULT_PORT, "ports privilégiés refusés");
    }
}
