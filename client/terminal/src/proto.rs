//! Protocole du terminal (contrat `docs/contrat-terminal.md` §2) : routes, objet onglet
//! (`Term`), shells proposés, événements du flux SSE. Lectures tolérantes : champs
//! absents, nuls ou ajoutés ignorés ; un événement illisible est ignoré.

use serde_json::Value;

/// Racine des routes du terminal.
pub const BASE: &str = "/api/code/terminal";
/// État complet (`available`, `shells`, `terminals`, `view`…).
pub const STATE_PATH: &str = "/api/code/terminal/state";
/// Flux SSE des événements.
pub const EVENTS_PATH: &str = "/api/code/terminal/events";
/// Onglets (`POST` : nouvel onglet).
pub const TABS_PATH: &str = "/api/code/terminal/tabs";
/// Panneau ouvert et onglet au premier plan, publiés par le client.
pub const VIEW_PATH: &str = "/api/code/terminal/view";

/// Bornes du redimensionnement acceptées par le serveur (§2.4).
pub const MIN_COLS: u16 = 10;
pub const MAX_COLS: u16 = 500;
pub const MIN_ROWS: u16 = 4;
pub const MAX_ROWS: u16 = 200;

/// Identifiant d'onglet sûr dans un chemin d'URL (`term-12`).
pub fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Chemin d'une route d'un onglet (`/api/code/terminal/tabs/term-1/input`).
pub fn tab_path(id: &str, action: &str) -> String {
    if action.is_empty() { format!("{TABS_PATH}/{id}") } else { format!("{TABS_PATH}/{id}/{action}") }
}

/// Onglet du terminal tel que le serveur le décrit (§2.1).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TermInfo {
    pub id: String,
    pub title: String,
    /// Identifiant du shell (§2.6).
    pub shell: String,
    /// Dossier courant (intégration shell), sinon dossier de départ.
    pub cwd: String,
    pub start_cwd: String,
    /// Session Hector Code qui l'a ouvert.
    pub session_id: Option<String>,
    /// Ouvert par le modèle (sinon par l'utilisateur).
    pub by_model: bool,
    pub pid: Option<i64>,
    pub cols: u16,
    pub rows: u16,
    /// Le shell s'est arrêté.
    pub exited: bool,
    pub exit_code: Option<i64>,
    /// Une commande tourne (entre OSC 133;C et 133;D).
    pub busy: bool,
    /// Commande en cours, sinon dernière commande.
    pub command: Option<String>,
    pub last_exit_code: Option<i64>,
    pub integration: bool,
    pub created_at: i64,
}

fn s<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v.get(k).and_then(Value::as_str)
}

fn int(v: &Value, k: &str) -> Option<i64> {
    v.get(k).and_then(|x| x.as_i64().or_else(|| x.as_f64().filter(|f| f.is_finite()).map(|f| f as i64)))
}

fn dim(v: &Value, k: &str) -> u16 {
    int(v, k).map(|n| n.clamp(0, u16::MAX as i64) as u16).unwrap_or(0)
}

impl TermInfo {
    /// Lit un objet onglet (None sans identifiant valide).
    pub fn from_json(v: &Value) -> Option<Self> {
        let id = s(v, "id").filter(|i| valid_id(i))?.to_owned();
        let text = |k: &str| s(v, k).map(str::trim).filter(|t| !t.is_empty()).map(str::to_owned);
        Some(TermInfo {
            title: text("title").unwrap_or_else(|| id.clone()),
            shell: text("shell").unwrap_or_default(),
            cwd: text("cwd").or_else(|| text("startCwd")).unwrap_or_default(),
            start_cwd: text("startCwd").unwrap_or_default(),
            session_id: text("sessionId"),
            by_model: s(v, "by") == Some("model"),
            pid: int(v, "pid"),
            cols: dim(v, "cols"),
            rows: dim(v, "rows"),
            exited: s(v, "status") == Some("exited"),
            exit_code: int(v, "exitCode"),
            busy: v.get("busy").and_then(Value::as_bool) == Some(true),
            command: text("command"),
            last_exit_code: int(v, "lastExitCode"),
            integration: v.get("integration").and_then(Value::as_bool) == Some(true),
            created_at: int(v, "createdAt").unwrap_or(0),
            id,
        })
    }
}

/// Shell proposé pour un nouvel onglet (§2.6).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShellInfo {
    pub id: String,
    pub label: String,
    pub path: String,
}

/// État lu par `GET /state` (§2.2) : seuls les champs utiles au client.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct State {
    pub available: bool,
    pub error: Option<String>,
    pub shells: Vec<ShellInfo>,
    pub default_shell: Option<String>,
    pub terminals: Vec<TermInfo>,
    pub view_open: Option<bool>,
    pub view_active: Option<String>,
}

/// Erreur lisible du serveur (`{ error }`), si présente et non vide.
fn error_of(v: &Value) -> Option<String> {
    s(v, "error").map(str::trim).filter(|e| !e.is_empty()).map(str::to_owned)
}

fn terminals(v: &Value) -> Vec<TermInfo> {
    v.get("terminals").and_then(Value::as_array).map(|a| a.iter().filter_map(TermInfo::from_json).collect()).unwrap_or_default()
}

/// Shells proposés : liste du serveur, identifiants et libellés non vides.
pub fn shells_of(v: &Value) -> Vec<ShellInfo> {
    v.get("shells")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|x| {
                    let id = s(x, "id").map(str::trim).filter(|i| !i.is_empty())?.to_owned();
                    let label = s(x, "label").map(str::trim).filter(|l| !l.is_empty()).unwrap_or(&id).to_owned();
                    Some(ShellInfo { label, path: s(x, "path").unwrap_or_default().to_owned(), id })
                })
                .collect()
        })
        .unwrap_or_default()
}

impl State {
    pub fn from_json(v: &Value) -> Self {
        let view = v.get("view");
        State {
            available: v.get("available").and_then(Value::as_bool) == Some(true),
            error: error_of(v),
            shells: shells_of(v),
            default_shell: s(v, "defaultShell").map(str::trim).filter(|d| !d.is_empty()).map(str::to_owned),
            terminals: terminals(v),
            view_open: view.and_then(|w| w.get("open")).and_then(Value::as_bool),
            view_active: view.and_then(|w| s(w, "activeId")).filter(|i| valid_id(i)).map(str::to_owned),
        }
    }
}

/// Événement du flux (§2.3).
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// Ouverture du flux : les instantanés de chaque onglet suivent.
    Hello { available: bool, error: Option<String>, terminals: Vec<TermInfo> },
    /// Écran et historique sérialisés, à rejouer dans un émulateur vide de cette taille.
    Snapshot { id: String, cols: u16, rows: u16, data: String },
    /// Texte écrit par le shell.
    Output { id: String, data: String },
    Created(TermInfo),
    Updated(TermInfo),
    Exited { id: String, exit_code: Option<i64> },
    Closed { id: String },
    /// L'historique a été effacé.
    Clear { id: String },
    /// Le modèle commence à utiliser cet onglet : panneau ouvert, onglet au premier plan.
    Show { id: String },
    /// Le modèle agit sur cet onglet (`None` : fin).
    Activity { id: String, label: Option<String> },
}

/// Lit un événement du flux (None : inconnu ou invalide, ignoré).
pub fn parse_event(v: &Value) -> Option<Event> {
    let id = || s(v, "id").filter(|i| valid_id(i)).map(str::to_owned);
    let data = || s(v, "data").unwrap_or_default().to_owned();
    Some(match s(v, "type")? {
        "hello" => Event::Hello { available: v.get("available").and_then(Value::as_bool) != Some(false), error: error_of(v), terminals: terminals(v) },
        "snapshot" => Event::Snapshot { id: id()?, cols: dim(v, "cols"), rows: dim(v, "rows"), data: data() },
        "output" => Event::Output { id: id()?, data: data() },
        "created" => Event::Created(TermInfo::from_json(v.get("terminal")?)?),
        "updated" => Event::Updated(TermInfo::from_json(v.get("terminal")?)?),
        "exited" => Event::Exited { id: id()?, exit_code: int(v, "exitCode") },
        "closed" => Event::Closed { id: id()? },
        "clear" => Event::Clear { id: id()? },
        "show" => Event::Show { id: id()? },
        "activity" => Event::Activity { id: id()?, label: s(v, "label").map(str::trim).filter(|l| !l.is_empty()).map(str::to_owned) },
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn term() -> Value {
        json!({
            "id": "term-1", "title": "PowerShell", "shell": "powershell", "cwd": "C:\\p\\src", "startCwd": "C:\\p",
            "sessionId": "abc", "by": "model", "pid": 1234, "cols": 120, "rows": 30, "status": "running",
            "exitCode": null, "busy": true, "command": "npm run dev", "lastExitCode": 0, "integration": true,
            "createdAt": 1765900000000i64, "nouveau": "ignoré"
        })
    }

    #[test]
    fn terminal_object_of_the_contract() {
        let t = TermInfo::from_json(&term()).unwrap();
        assert_eq!(t.id, "term-1");
        assert_eq!(t.title, "PowerShell");
        assert_eq!((t.cols, t.rows), (120, 30));
        assert!(t.by_model && t.busy && t.integration && !t.exited);
        assert_eq!(t.command.as_deref(), Some("npm run dev"));
        assert_eq!(t.session_id.as_deref(), Some("abc"));
        assert_eq!(t.last_exit_code, Some(0));
        assert_eq!(t.exit_code, None);
        assert_eq!(t.cwd, "C:\\p\\src");
        // Tolérance : champs nuls, dossier courant absent, titre absent.
        let t = TermInfo::from_json(&json!({ "id": "term-2", "startCwd": "D:\\x", "status": "exited", "exitCode": 3, "sessionId": null })).unwrap();
        assert_eq!(t.cwd, "D:\\x");
        assert_eq!(t.title, "term-2");
        assert!(t.exited && !t.by_model);
        assert_eq!(t.exit_code, Some(3));
        assert_eq!(t.session_id, None);
        assert!(TermInfo::from_json(&json!({ "id": "../x" })).is_none());
        assert!(TermInfo::from_json(&json!({ "title": "x" })).is_none());
    }

    #[test]
    fn events_of_the_contract() {
        match parse_event(&json!({ "type": "hello", "available": true, "error": null, "terminals": [term()] })) {
            Some(Event::Hello { available: true, error: None, terminals }) => assert_eq!(terminals.len(), 1),
            other => panic!("{other:?}"),
        }
        assert_eq!(
            parse_event(&json!({ "type": "snapshot", "id": "term-1", "cols": 80, "rows": 24, "data": "\u{1b}[1mPS>" })),
            Some(Event::Snapshot { id: "term-1".into(), cols: 80, rows: 24, data: "\u{1b}[1mPS>".into() })
        );
        assert_eq!(parse_event(&json!({ "type": "output", "id": "term-1", "data": "a\r\n" })), Some(Event::Output { id: "term-1".into(), data: "a\r\n".into() }));
        assert!(matches!(parse_event(&json!({ "type": "created", "terminal": term() })), Some(Event::Created(t)) if t.id == "term-1"));
        assert!(matches!(parse_event(&json!({ "type": "updated", "terminal": term() })), Some(Event::Updated(_))));
        assert_eq!(parse_event(&json!({ "type": "exited", "id": "term-1", "exitCode": 1 })), Some(Event::Exited { id: "term-1".into(), exit_code: Some(1) }));
        assert_eq!(parse_event(&json!({ "type": "closed", "id": "term-1" })), Some(Event::Closed { id: "term-1".into() }));
        assert_eq!(parse_event(&json!({ "type": "clear", "id": "term-1" })), Some(Event::Clear { id: "term-1".into() }));
        assert_eq!(parse_event(&json!({ "type": "show", "id": "term-1" })), Some(Event::Show { id: "term-1".into() }));
        assert_eq!(
            parse_event(&json!({ "type": "activity", "id": "term-1", "label": "Exécute « npm run dev »" })),
            Some(Event::Activity { id: "term-1".into(), label: Some("Exécute « npm run dev »".into()) })
        );
        assert_eq!(parse_event(&json!({ "type": "activity", "id": "term-1", "label": null })), Some(Event::Activity { id: "term-1".into(), label: None }));
        // Disponibilité : absente = disponible ; refusée avec son explication.
        assert!(matches!(parse_event(&json!({ "type": "hello", "available": false, "error": "node-pty absent" })), Some(Event::Hello { available: false, error: Some(e), .. }) if e == "node-pty absent"));
    }

    #[test]
    fn invalid_events_are_ignored() {
        assert_eq!(parse_event(&json!({ "type": "output", "id": "../../x", "data": "a" })), None);
        assert_eq!(parse_event(&json!({ "type": "closed" })), None);
        assert_eq!(parse_event(&json!({ "type": "created", "terminal": { "title": "x" } })), None);
        assert_eq!(parse_event(&json!({ "type": "inconnu", "id": "term-1" })), None);
        assert_eq!(parse_event(&json!({})), None);
    }

    #[test]
    fn state_and_paths() {
        let st = State::from_json(&json!({
            "available": true, "error": null, "defaultShell": "powershell",
            "shells": [{ "id": "pwsh", "label": "PowerShell 7", "path": "C:\\pwsh.exe" }, { "id": "cmd", "label": "", "path": "cmd.exe" }, { "label": "sans id" }],
            "terminals": [term()], "view": { "open": true, "activeId": "term-1" }
        }));
        assert!(st.available);
        assert_eq!(st.shells.len(), 2);
        assert_eq!(st.shells[1].label, "cmd");
        assert_eq!(st.default_shell.as_deref(), Some("powershell"));
        assert_eq!((st.view_open, st.view_active.as_deref()), (Some(true), Some("term-1")));
        assert_eq!(tab_path("term-1", "input"), "/api/code/terminal/tabs/term-1/input");
        assert_eq!(tab_path("term-1", ""), "/api/code/terminal/tabs/term-1");
        assert!(valid_id("term-12") && !valid_id("term 1") && !valid_id(""));
    }
}
