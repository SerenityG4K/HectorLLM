//! Onglet « Hector Code », outils de l'agent : suivi des tâches, chargement des outils,
//! réveil automatique, tâches planifiées, notifications de bureau, intelligence de code
//! (serveurs de langage), serveurs MCP, workflow et Code Mode (REPL). Brouillon et
//! validation, fonctions pures et testées ; le serveur revalide tout
//! (`server/utils/code/settings.js`).
//!
//! Les décisions sur les serveurs MCP des projets (`mcpProjectServers`) ne passent pas
//! par le brouillon : elles sont enregistrées aussitôt par `POST /api/code/mcp/project-decision`
//! et ne sont donc jamais renvoyées par « Enregistrer » (le serveur garde sa valeur).
//!
//! Secrets des serveurs MCP : le serveur ne renvoie jamais en clair un en-tête ou une
//! variable d'environnement dont le nom évoque un secret, mais un masque (« •••• » suivi
//! des 4 derniers caractères). Renvoyé tel quel, le masque garde la valeur enregistrée ;
//! la vue n'affiche jamais le masque comme une valeur saisie.

use hector_core::JsonExt;
use serde_json::{Map, Value, json};

/// Suivi des tâches du modèle (`code.taskTools`).
pub const TASK_TOOLS: &[(&str, &str)] = &[("todo", "Liste simple · TodoWrite"), ("tasks", "Tâches détaillées · TaskCreate…")];

/// Chargement des outils (`code.toolSearch`) : identifiant, libellé, aide.
pub const TOOL_SEARCH: &[(&str, &str, &str)] = &[
    ("auto", "Automatique", "Les outils rarement utiles (serveurs MCP, planification…) sont chargés à la demande seulement s’ils pèseraient plus de 10 % de la fenêtre de contexte du modèle."),
    ("never", "Toujours tout envoyer", "Tous les outils sont décrits au modèle à chaque requête : plus simple pour lui, mais chaque requête est plus lourde."),
    ("always", "À la demande", "Les outils rarement utiles ne sont décrits qu’après une recherche du modèle (ToolSearch) : requêtes plus légères."),
];

/// Transports d'un serveur MCP : identifiant, libellé, icône.
pub const MCP_TRANSPORTS: &[(&str, &str, &str)] = &[("stdio", "stdio", "terminal"), ("http", "http", "globe"), ("sse", "sse", "globe")];

/// Sous-agents simultanés proposés (`code.workflowConcurrency`, le serveur accepte 1 à 16).
pub const CONCURRENCY_CHOICES: std::ops::RangeInclusive<i64> = 1..=8;

/// Début du masque d'une valeur secrète renvoyée par le serveur.
pub const SECRET_MASK: &str = "••••";

const LSP_KNOWN: [&str; 5] = ["name", "command", "args", "extensions", "languageId"];
const MCP_KNOWN: [&str; 9] = ["name", "type", "command", "args", "env", "cwd", "url", "headers", "enabled"];
const SECRET_HINTS: [&str; 10] = ["token", "key", "secret", "passw", "pwd", "auth", "bearer", "cookie", "credential", "session"];

/// Le nom d'un en-tête ou d'une variable évoque-t-il un secret (même règle que le serveur) ?
pub fn is_secret_name(name: &str) -> bool {
    let lower = name.to_lowercase();
    SECRET_HINTS.iter().any(|h| lower.contains(h))
}

/// Serveur de langage ajouté par l'utilisateur, tel que saisi.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct LspServerDraft {
    pub name: String,
    pub command: String,
    /// Arguments sur une ligne (guillemets pour un argument avec espaces).
    pub args: String,
    /// Extensions séparées par des espaces ou des virgules (« .vue, .svelte »).
    pub extensions: String,
    pub language_id: String,
    /// Champs inconnus de ce client, renvoyés tels quels.
    pub extra: Map<String, Value>,
}

/// Variable d'environnement ou en-tête d'un serveur MCP.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct KvDraft {
    pub key: String,
    /// Valeur saisie ; vide avec `saved` : la valeur enregistrée est gardée.
    pub value: String,
    /// Masque d'une valeur secrète déjà enregistrée (« ••••abcd »).
    pub saved: Option<String>,
}

impl KvDraft {
    /// Valeur affichable du masque (« enregistrée, se termine par abcd »).
    pub fn saved_hint(&self) -> Option<String> {
        let mask = self.saved.as_deref()?;
        let tail = mask.strip_prefix(SECRET_MASK).unwrap_or("");
        Some(if tail.is_empty() { "Valeur enregistrée (masquée)".to_owned() } else { format!("Valeur enregistrée (…{tail})") })
    }

    pub(crate) fn is_blank(&self) -> bool {
        self.key.trim().is_empty() && self.value.is_empty() && self.saved.is_none()
    }
}

/// Serveur MCP des réglages de l'utilisateur, tel que saisi.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct McpServerDraft {
    pub name: String,
    /// `stdio` (programme lancé sur cette machine), `http` ou `sse` (adresse).
    pub transport: String,
    pub command: String,
    pub args: String,
    pub env: Vec<KvDraft>,
    pub cwd: String,
    pub url: String,
    pub headers: Vec<KvDraft>,
    pub enabled: bool,
    /// Nom enregistré : le serveur retrouve les secrets masqués par ce nom.
    pub original_name: Option<String>,
    pub extra: Map<String, Value>,
}

impl McpServerDraft {
    /// Nouveau serveur (stdio, activé).
    pub fn new() -> Self {
        McpServerDraft { transport: "stdio".into(), enabled: true, ..Default::default() }
    }

    /// Serveur joint à une adresse (http ou sse).
    pub fn remote(&self) -> bool {
        self.transport != "stdio"
    }

    /// Commande ou adresse, pour la ligne de résumé.
    pub fn target(&self) -> String {
        if self.remote() {
            self.url.trim().to_owned()
        } else {
            let args = self.args.trim();
            if args.is_empty() { self.command.trim().to_owned() } else { format!("{} {args}", self.command.trim()) }
        }
    }
}

/// Réglages des outils de l'agent, tels que saisis.
#[derive(Clone, Debug, PartialEq)]
pub struct AgentDraft {
    pub task_tools: String,
    pub tool_search: String,
    pub auto_wake: bool,
    pub cron: bool,
    pub push_notifications: bool,
    pub lsp: bool,
    pub lsp_servers: Vec<LspServerDraft>,
    pub mcp_servers: Vec<McpServerDraft>,
    pub workflow: bool,
    /// None : automatique (1 avec un modèle local, 4 avec un fournisseur cloud).
    pub workflow_concurrency: Option<i64>,
    /// Code Mode (outil REPL) : expérimental, désactivé par défaut.
    pub code_mode: bool,
}

fn extra_of(m: &Map<String, Value>, known: &[&str]) -> Map<String, Value> {
    m.iter().filter(|(k, _)| !known.contains(&k.as_str())).map(|(k, v)| (k.clone(), v.clone())).collect()
}

fn strings(v: Option<&Value>) -> Vec<String> {
    v.and_then(Value::as_array).map(|a| a.iter().filter_map(|s| s.as_str().map(str::to_owned)).collect()).unwrap_or_default()
}

/// Objet `{ nom: valeur }` → lignes ; une valeur masquée devient « enregistrée ».
pub(crate) fn kv_list(v: Option<&Value>) -> Vec<KvDraft> {
    v.and_then(Value::as_object)
        .map(|m| {
            m.iter()
                .filter_map(|(k, v)| v.as_str().map(|v| (k, v)))
                .map(|(k, v)| {
                    if v.starts_with(SECRET_MASK) {
                        KvDraft { key: k.clone(), value: String::new(), saved: Some(v.to_owned()) }
                    } else {
                        KvDraft { key: k.clone(), value: v.to_owned(), saved: None }
                    }
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Brouillon à partir de `settings.code` (valeurs par défaut pour ce qui manque).
pub fn agent_draft_from(c: &Value) -> AgentDraft {
    let choice = |key: &str, allowed: &[&str], default: &str| {
        let v = c.str_of(key);
        if allowed.contains(&v) { v.to_owned() } else { default.to_owned() }
    };
    let on = |key: &str| c.get(key) != Some(&Value::Bool(false));
    let lsp_servers = c
        .arr_of("lspServers")
        .iter()
        .filter_map(Value::as_object)
        .map(|m| LspServerDraft {
            name: m.get("name").and_then(Value::as_str).unwrap_or_default().to_owned(),
            command: m.get("command").and_then(Value::as_str).unwrap_or_default().to_owned(),
            args: join_args(&strings(m.get("args"))),
            extensions: strings(m.get("extensions")).join(" "),
            language_id: m.get("languageId").and_then(Value::as_str).unwrap_or_default().to_owned(),
            extra: extra_of(m, &LSP_KNOWN),
        })
        .collect();
    let mcp_servers = c
        .arr_of("mcpServers")
        .iter()
        .filter_map(Value::as_object)
        .map(|m| {
            let name = m.get("name").and_then(Value::as_str).unwrap_or_default().to_owned();
            let transport = m.get("type").and_then(Value::as_str).filter(|t| MCP_TRANSPORTS.iter().any(|(id, _, _)| id == t)).unwrap_or("stdio").to_owned();
            McpServerDraft {
                original_name: Some(name.clone()).filter(|n| !n.is_empty()),
                name,
                transport,
                command: m.get("command").and_then(Value::as_str).unwrap_or_default().to_owned(),
                args: join_args(&strings(m.get("args"))),
                env: kv_list(m.get("env")),
                cwd: m.get("cwd").and_then(Value::as_str).unwrap_or_default().to_owned(),
                url: m.get("url").and_then(Value::as_str).unwrap_or_default().to_owned(),
                headers: kv_list(m.get("headers")),
                enabled: m.get("enabled") != Some(&Value::Bool(false)),
                extra: extra_of(m, &MCP_KNOWN),
            }
        })
        .collect();
    let concurrency = c.get("workflowConcurrency").and_then(Value::as_i64).filter(|n| (1..=16).contains(n));
    AgentDraft {
        task_tools: choice("taskTools", &["todo", "tasks"], "todo"),
        tool_search: choice("toolSearch", &["auto", "always", "never"], "auto"),
        auto_wake: on("autoWake"),
        cron: on("cron"),
        push_notifications: on("pushNotifications"),
        lsp: on("lsp"),
        lsp_servers,
        mcp_servers,
        workflow: on("workflow"),
        workflow_concurrency: concurrency,
        // Expérimental : seul `true` l'active.
        code_mode: c.get("codeMode") == Some(&Value::Bool(true)),
    }
}

// --- Saisies -----------------------------------------------------------------------

/// Arguments saisis sur une ligne : séparés par des espaces, « "…" » ou « '…' » pour
/// un argument qui en contient (les barres obliques inverses des chemins Windows restent).
pub fn split_args(text: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut started = false;
    for c in text.chars() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => cur.push(c),
            None if c == '"' || c == '\'' => {
                quote = Some(c);
                started = true;
            }
            None if c.is_whitespace() => {
                if started {
                    out.push(std::mem::take(&mut cur));
                    started = false;
                }
            }
            None => {
                cur.push(c);
                started = true;
            }
        }
    }
    if quote.is_some() {
        return Err("guillemet non refermé".into());
    }
    if started {
        out.push(cur);
    }
    Ok(out)
}

/// Arguments sur une ligne (inverse de [`split_args`]).
pub fn join_args(args: &[String]) -> String {
    args.iter()
        .map(|a| {
            if !a.is_empty() && !a.chars().any(|c| c.is_whitespace() || c == '"' || c == '\'') {
                a.clone()
            } else if a.contains('"') {
                format!("'{a}'")
            } else {
                format!("\"{a}\"")
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Extensions saisies (« vue, .svelte ») → `[".vue", ".svelte"]` ; Err si l'une est invalide.
pub fn parse_extensions(text: &str) -> Result<Vec<String>, String> {
    let mut out: Vec<String> = Vec::new();
    for raw in text.split(|c: char| c.is_whitespace() || c == ',' || c == ';').filter(|s| !s.is_empty()) {
        let ext = if raw.starts_with('.') { raw.to_owned() } else { format!(".{raw}") };
        let ok = ext.len() > 1 && ext.len() <= 32 && ext[1..].chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '+' | '-'));
        if !ok {
            return Err(format!("« {raw} » n’est pas une extension valide (ex. .vue)"));
        }
        if !out.contains(&ext) {
            out.push(ext);
        }
    }
    Ok(out)
}

/// Lignes nom / valeur → objet (en-têtes si `header`, sinon variables d'environnement).
/// Une valeur secrète enregistrée et laissée vide est renvoyée masquée (le serveur la garde),
/// sauf si le serveur a été renommé : il ne pourrait plus la retrouver.
pub(crate) fn kv_object(server: &str, rows: &[KvDraft], header: bool, renamed: bool) -> Result<Map<String, Value>, String> {
    let (of, what, many) = if header { ("d’en-tête", "en-tête", "en-têtes") } else { ("de variable d’environnement", "variable d’environnement", "variables d’environnement") };
    let mut out = Map::new();
    for row in rows.iter().filter(|r| !r.is_blank()) {
        let key = row.key.trim();
        let bad_char = if header { key.contains(|c: char| c.is_whitespace() || c == ':') } else { key.contains(|c: char| c.is_whitespace() || c == '=') };
        if key.is_empty() || key.chars().count() > 200 || bad_char {
            return Err(format!("Serveur MCP « {server} » : nom {of} invalide{}.", if key.is_empty() { String::new() } else { format!(" (« {key} »)") }));
        }
        if out.contains_key(key) {
            return Err(format!("Serveur MCP « {server} » : {what} « {key} » en double."));
        }
        if row.value.contains(['\r', '\n', '\0']) || row.value.chars().count() > 8000 {
            return Err(format!("Serveur MCP « {server} » : valeur de « {key} » invalide (une seule ligne)."));
        }
        let value = match (&row.saved, row.value.is_empty()) {
            (Some(_), true) if renamed => return Err(format!("Serveur MCP « {server} » : saisissez de nouveau la valeur de « {key} » (le serveur a été renommé).")),
            (Some(mask), true) => mask.clone(),
            _ => row.value.clone(),
        };
        out.insert(key.to_owned(), Value::String(value));
    }
    if out.len() > 100 {
        return Err(format!("Serveur MCP « {server} » : 100 {many} au plus."));
    }
    Ok(out)
}

fn valid_mcp_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 64 && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

fn single_line(s: &str) -> bool {
    !s.contains(['\r', '\n', '\0'])
}

/// Serveur de langage → objet du serveur (ou message d'erreur).
pub fn lsp_to_json(s: &LspServerDraft) -> Result<Value, String> {
    let name = s.name.trim();
    if name.is_empty() || name.chars().count() > 64 {
        return Err("Serveur de langage : indiquez un nom (64 caractères au plus).".into());
    }
    let command = s.command.trim();
    if command.is_empty() || command.chars().count() > 4096 || !single_line(command) {
        return Err(format!("Serveur de langage « {name} » : indiquez la commande à lancer."));
    }
    let args = split_args(&s.args).map_err(|e| format!("Serveur de langage « {name} » : arguments invalides ({e})."))?;
    let extensions = parse_extensions(&s.extensions).map_err(|e| format!("Serveur de langage « {name} » : {e}."))?;
    if extensions.is_empty() {
        return Err(format!("Serveur de langage « {name} » : indiquez au moins une extension de fichier (ex. .vue)."));
    }
    let mut m = s.extra.clone();
    m.insert("name".into(), name.into());
    m.insert("command".into(), command.into());
    m.insert("args".into(), json!(args));
    m.insert("extensions".into(), json!(extensions));
    let lang = s.language_id.trim();
    if lang.is_empty() {
        m.remove("languageId");
    } else {
        m.insert("languageId".into(), lang.into());
    }
    Ok(Value::Object(m))
}

/// Serveur MCP → objet du serveur (ou message d'erreur).
pub fn mcp_to_json(s: &McpServerDraft) -> Result<Value, String> {
    let name = s.name.trim();
    if !valid_mcp_name(name) {
        return Err(if name.is_empty() {
            "Serveur MCP : indiquez un nom.".into()
        } else {
            format!("Serveur MCP « {name} » : nom invalide (lettres, chiffres, « _ » ou « - », 64 caractères au plus).")
        });
    }
    let renamed = s.original_name.as_deref().is_some_and(|o| o != name);
    let mut m = s.extra.clone();
    m.insert("name".into(), name.into());
    m.insert("enabled".into(), s.enabled.into());
    if s.remote() {
        let url = s.url.trim();
        let lower = url.to_ascii_lowercase();
        let host = lower.strip_prefix("https://").or_else(|| lower.strip_prefix("http://")).unwrap_or("");
        if host.is_empty() || !single_line(url) || url.contains(char::is_whitespace) {
            return Err(format!("Serveur MCP « {name} » : adresse invalide (http:// ou https://)."));
        }
        let headers = kv_object(name, &s.headers, true, renamed)?;
        for k in ["command", "args", "env", "cwd"] {
            m.remove(k);
        }
        m.insert("type".into(), (if s.transport == "sse" { "sse" } else { "http" }).into());
        m.insert("url".into(), url.into());
        m.insert("headers".into(), Value::Object(headers));
    } else {
        let command = s.command.trim();
        if command.is_empty() || command.chars().count() > 4096 || !single_line(command) {
            return Err(format!("Serveur MCP « {name} » : indiquez la commande à lancer."));
        }
        let args = split_args(&s.args).map_err(|e| format!("Serveur MCP « {name} » : arguments invalides ({e})."))?;
        let env = kv_object(name, &s.env, false, renamed)?;
        for k in ["url", "headers"] {
            m.remove(k);
        }
        m.insert("type".into(), "stdio".into());
        m.insert("command".into(), command.into());
        m.insert("args".into(), json!(args));
        m.insert("env".into(), Value::Object(env));
        let cwd = s.cwd.trim();
        if cwd.is_empty() {
            m.remove("cwd");
        } else {
            m.insert("cwd".into(), cwd.into());
        }
    }
    Ok(Value::Object(m))
}

/// Valide le brouillon et ajoute ses clés à l'objet `code` à envoyer.
pub fn agent_into(d: &AgentDraft, out: &mut Map<String, Value>) -> Result<(), String> {
    let lsp: Vec<Value> = d.lsp_servers.iter().map(lsp_to_json).collect::<Result<_, _>>()?;
    let mcp: Vec<Value> = d.mcp_servers.iter().map(mcp_to_json).collect::<Result<_, _>>()?;
    let mut names: Vec<String> = Vec::new();
    for s in &mcp {
        let n = s.str_of("name").to_lowercase();
        if names.contains(&n) {
            return Err(format!("Serveur MCP en double : {}.", s.str_of("name")));
        }
        names.push(n);
    }
    if let Some(n) = d.workflow_concurrency.filter(|n| !(1..=16).contains(n)) {
        return Err(format!("Sous-agents simultanés : {n} n’est pas compris entre 1 et 16."));
    }
    out.insert("taskTools".into(), d.task_tools.clone().into());
    out.insert("toolSearch".into(), d.tool_search.clone().into());
    out.insert("autoWake".into(), d.auto_wake.into());
    out.insert("cron".into(), d.cron.into());
    out.insert("pushNotifications".into(), d.push_notifications.into());
    out.insert("lsp".into(), d.lsp.into());
    out.insert("lspServers".into(), Value::Array(lsp));
    out.insert("mcpServers".into(), Value::Array(mcp));
    out.insert("workflow".into(), d.workflow.into());
    out.insert("workflowConcurrency".into(), d.workflow_concurrency.map_or(Value::Null, Value::from));
    out.insert("codeMode".into(), d.code_mode.into());
    Ok(())
}

/// Libellés d'état d'un serveur MCP (`status` du serveur).
pub fn mcp_status_label(status: &str) -> &'static str {
    match status {
        "connected" => "Connecté",
        "disconnected" => "Déconnecté",
        "error" => "Erreur",
        "pending" => "En attente",
        "disabled" => "Désactivé",
        _ => "État inconnu",
    }
}

/// Libellé de la décision sur un serveur de projet.
pub fn approval_label(approval: Option<&str>) -> &'static str {
    match approval {
        Some("approved") => "Approuvé",
        Some("denied") => "Refusé",
        _ => "En attente de votre accord",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_and_existing_values() {
        let d = agent_draft_from(&json!({}));
        assert_eq!((d.task_tools.as_str(), d.tool_search.as_str()), ("todo", "auto"));
        assert!(d.auto_wake && d.cron && d.push_notifications && d.lsp && d.workflow);
        assert!(!d.code_mode, "Code Mode désactivé par défaut");
        assert_eq!(d.workflow_concurrency, None);
        let mut out = Map::new();
        agent_into(&d, &mut out).unwrap();
        assert_eq!(out["workflowConcurrency"], Value::Null);
        assert_eq!((out["mcpServers"].clone(), out["codeMode"].clone()), (json!([]), json!(false)));
        assert!(!out.contains_key("mcpProjectServers"), "décisions de projet : jamais renvoyées");
        let c = json!({
            "taskTools": "tasks", "toolSearch": "never", "autoWake": false, "cron": false, "pushNotifications": false, "lsp": false,
            "workflow": false, "workflowConcurrency": 3, "codeMode": true,
            "lspServers": [{"name": "vue", "command": "vue-language-server", "args": ["--stdio"], "extensions": [".vue"], "languageId": "vue", "futur": 1}],
            "mcpServers": [
                {"name": "fs", "type": "stdio", "command": "npx", "args": ["-y", "@modelcontextprotocol/server-filesystem", "C:\\Mes documents"], "env": {"DEBUG": "1", "GITHUB_TOKEN": "••••abcd"}, "enabled": false},
                {"name": "docs", "type": "sse", "url": "https://mcp.example.org/sse", "headers": {"Authorization": "••••"}, "enabled": true}
            ],
            "taskToolsInconnu": "x"
        });
        let d = agent_draft_from(&c);
        assert_eq!((d.task_tools.as_str(), d.tool_search.as_str(), d.workflow_concurrency), ("tasks", "never", Some(3)));
        assert!(!d.auto_wake && !d.cron && !d.push_notifications && !d.lsp && !d.workflow && d.code_mode);
        assert_eq!(d.lsp_servers[0].args, "--stdio");
        assert_eq!(d.mcp_servers[0].args, "-y @modelcontextprotocol/server-filesystem \"C:\\Mes documents\"");
        assert_eq!(d.mcp_servers[0].env[0], KvDraft { key: "DEBUG".into(), value: "1".into(), saved: None });
        assert_eq!(d.mcp_servers[0].env[1], KvDraft { key: "GITHUB_TOKEN".into(), value: String::new(), saved: Some("••••abcd".into()) }, "masque : jamais affiché comme une valeur");
        assert_eq!(d.mcp_servers[0].env[1].saved_hint().as_deref(), Some("Valeur enregistrée (…abcd)"));
        assert_eq!(d.mcp_servers[1].headers[0].saved_hint().as_deref(), Some("Valeur enregistrée (masquée)"));
        assert!(!d.mcp_servers[0].enabled && d.mcp_servers[1].transport == "sse" && d.mcp_servers[1].remote());
        let mut out = Map::new();
        agent_into(&d, &mut out).unwrap();
        assert_eq!(out["lspServers"], json!([{"name": "vue", "command": "vue-language-server", "args": ["--stdio"], "extensions": [".vue"], "languageId": "vue", "futur": 1}]), "aller-retour fidèle, champs inconnus gardés");
        assert_eq!(out["mcpServers"], c["mcpServers"], "aller-retour fidèle : les masques repartent tels quels");
        assert_eq!(out["codeMode"], json!(true));
        assert_eq!(agent_draft_from(&json!({"toolSearch": "bizarre", "workflowConcurrency": 40})).tool_search, "auto");
        assert_eq!(agent_draft_from(&json!({"workflowConcurrency": 40})).workflow_concurrency, None);
        assert_eq!(agent_draft_from(&json!({"codeMode": "oui"})).code_mode, false, "seul true l'active");
        assert_eq!(agent_draft_from(&json!({"mcpServers": [{"name": "x", "type": "ws"}]})).mcp_servers[0].transport, "stdio");
    }

    #[test]
    fn secrets_are_kept_or_replaced() {
        let mut s = agent_draft_from(&json!({"mcpServers": [{"name": "gh", "type": "http", "url": "https://x.org/mcp", "headers": {"Authorization": "••••1234", "X-Trace": "1"}, "enabled": true}]})).mcp_servers.remove(0);
        assert_eq!(mcp_to_json(&s).unwrap()["headers"], json!({"Authorization": "••••1234", "X-Trace": "1"}), "laissée vide : valeur enregistrée gardée");
        s.headers[0].value = "Bearer nouveau".into();
        assert_eq!(mcp_to_json(&s).unwrap()["headers"]["Authorization"], json!("Bearer nouveau"), "nouvelle valeur envoyée");
        s.headers[0].value.clear();
        s.name = "github".into();
        assert!(mcp_to_json(&s).unwrap_err().contains("saisissez de nouveau la valeur de « Authorization »"), "renommé : le masque ne serait plus reconnu");
        s.headers.push(KvDraft::default());
        s.headers[0].value = "x".into();
        assert!(mcp_to_json(&s).is_ok(), "ligne vide ignorée");
        s.headers.push(KvDraft { key: "Mauvais nom".into(), value: "v".into(), saved: None });
        assert_eq!(mcp_to_json(&s).unwrap_err(), "Serveur MCP « github » : nom d’en-tête invalide (« Mauvais nom »).");
        s.headers.pop();
        s.headers.push(KvDraft { key: "X-Trace".into(), value: "2".into(), saved: None });
        assert!(mcp_to_json(&s).unwrap_err().contains("en double"));
        assert!(is_secret_name("GITHUB_TOKEN") && is_secret_name("x-api-key") && is_secret_name("Authorization") && !is_secret_name("DEBUG"));
    }

    #[test]
    fn arguments_and_extensions() {
        assert_eq!(split_args("  --stdio   -p 3  ").unwrap(), ["--stdio", "-p", "3"]);
        assert_eq!(split_args(r#"run "C:\Program Files\x" 'a "b"' """#).unwrap(), ["run", r"C:\Program Files\x", "a \"b\"", ""]);
        assert!(split_args("\"ouvert").is_err());
        let args = vec!["a b".to_owned(), "c".to_owned(), "say \"hi\"".to_owned(), String::new()];
        assert_eq!(split_args(&join_args(&args)).unwrap(), args);
        assert_eq!(parse_extensions("vue, .svelte;.vue  .d.ts").unwrap_err(), "« .d.ts » n’est pas une extension valide (ex. .vue)");
        assert_eq!(parse_extensions("vue, .svelte;.vue").unwrap(), [".vue", ".svelte"]);
        assert_eq!(parse_extensions("  ").unwrap(), Vec::<String>::new());
    }

    #[test]
    fn servers_are_validated() {
        let lsp = LspServerDraft { name: "vue".into(), command: "vls".into(), extensions: "vue".into(), ..Default::default() };
        assert_eq!(lsp_to_json(&lsp).unwrap(), json!({"name": "vue", "command": "vls", "args": [], "extensions": [".vue"]}));
        assert!(lsp_to_json(&LspServerDraft { extensions: String::new(), ..lsp.clone() }).unwrap_err().contains("au moins une extension"));
        assert!(lsp_to_json(&LspServerDraft { command: " ".into(), ..lsp.clone() }).unwrap_err().contains("commande"));
        assert!(lsp_to_json(&LspServerDraft { name: String::new(), ..lsp }).unwrap_err().contains("nom"));

        let mut mcp = McpServerDraft::new();
        assert_eq!(mcp_to_json(&mcp).unwrap_err(), "Serveur MCP : indiquez un nom.");
        mcp.name = "mon serveur".into();
        assert!(mcp_to_json(&mcp).unwrap_err().contains("nom invalide"));
        mcp.name = "fs".into();
        assert!(mcp_to_json(&mcp).unwrap_err().contains("commande"));
        mcp.command = "npx".into();
        mcp.env = vec![KvDraft { key: "DEBUG".into(), value: "1".into(), saved: None }, KvDraft { key: "TOKEN".into(), value: "abc=def".into(), saved: None }];
        mcp.cwd = "  ".into();
        assert_eq!(mcp_to_json(&mcp).unwrap(), json!({"name": "fs", "enabled": true, "type": "stdio", "command": "npx", "args": [], "env": {"DEBUG": "1", "TOKEN": "abc=def"}}));
        mcp.env.push(KvDraft { key: "A=B".into(), value: "1".into(), saved: None });
        assert!(mcp_to_json(&mcp).unwrap_err().contains("nom de variable d’environnement invalide"));
        mcp.transport = "http".into();
        mcp.url = "ftp://x".into();
        assert!(mcp_to_json(&mcp).unwrap_err().contains("adresse invalide"));
        mcp.url = "https://x.org/mcp".into();
        mcp.headers = vec![KvDraft { key: "Authorization".into(), value: "Bearer a:b".into(), saved: None }];
        assert_eq!(mcp_to_json(&mcp).unwrap(), json!({"name": "fs", "enabled": true, "type": "http", "url": "https://x.org/mcp", "headers": {"Authorization": "Bearer a:b"}}));
        assert_eq!(mcp.target(), "https://x.org/mcp");
        mcp.transport = "sse".into();
        assert_eq!(mcp_to_json(&mcp).unwrap()["type"], json!("sse"));

        let mut d = agent_draft_from(&json!({}));
        d.mcp_servers = vec![McpServerDraft { name: "FS".into(), command: "a".into(), ..McpServerDraft::new() }, McpServerDraft { name: "fs".into(), command: "b".into(), ..McpServerDraft::new() }];
        assert_eq!(agent_into(&d, &mut Map::new()).unwrap_err(), "Serveur MCP en double : fs.");
        d.mcp_servers.clear();
        d.workflow_concurrency = Some(0);
        assert!(agent_into(&d, &mut Map::new()).unwrap_err().contains("entre 1 et 16"));
        assert_eq!(mcp_status_label("connected"), "Connecté");
        assert_eq!(approval_label(None), "En attente de votre accord");
    }
}
