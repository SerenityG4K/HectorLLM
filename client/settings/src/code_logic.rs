//! Onglet « Hector Code » : brouillon et validation (reprise de `CodeSettings.jsx`).
//!
//! La fenêtre garde un BROUILLON (champs texte tels que saisis) : [`code_draft_from`] le
//! construit depuis les réglages, [`code_from_draft`] le valide et rend l'objet `code`
//! COMPLET à envoyer (le serveur fusionne `code` superficiellement : permissions,
//! projectRules et hooks sont remplacés en entier). Le serveur refuse toute clé
//! inconnue : seules ses clés sont envoyées.

use hector_core::JsonExt;
use hector_core::gateway::{GatewayState, GatewayStatus};
use serde_json::{Map, Value, json};

use crate::agent_logic::{AgentDraft, agent_draft_from, agent_into};

pub const HOOK_EVENTS: &[&str] = &["PreToolUse", "PostToolUse", "UserPromptSubmit", "Stop", "SessionStart"];

/// Modes de permission : identifiant, libellé, aide.
pub const MODES: &[(&str, &str, &str)] = &[
    (
        "default",
        "Normal",
        "Lectures libres dans les dossiers de travail. Hector demande avant chaque modification de fichier, chaque commande qui n’est pas en lecture seule et chaque lecture de page web.",
    ),
    (
        "acceptEdits",
        "Auto",
        "Les modifications de fichiers dans les dossiers de travail sont appliquées sans demander. Les autres actions qui demanderaient votre accord sont jugées par un classifieur (modèle ci-dessous) : il autorise ce qui est sûr et dans la demande, et vous demande le reste, comme en mode Normal. Un second modèle peut vérifier chacun de ses verdicts.",
    ),
    ("plan", "Plan (lecture seule)", "Hector explore le projet sans rien modifier, puis soumet un plan à votre approbation."),
    ("bypassPermissions", "Sans permissions", "Tout est autorisé sans demander, sauf les règles « Toujours refuser »."),
];

pub const HOOKS_PLACEHOLDER: &str = r#"{
  "PostToolUse": [
    {
      "matcher": "Edit|Write",
      "hooks": [{ "type": "command", "command": "npx prettier --check .", "timeout": 60 }]
    }
  ]
}"#;

// Miroir de codeDefaults() (server/utils/code/settings.js).
const DEFAULT_MAX_CALLS: f64 = 150.0;
const DEFAULT_COMPACT: f64 = 0.8;
const DEFAULT_BASH_MS: f64 = 120_000.0;

/// Brouillon éditable de `settings.code`.
#[derive(Clone, Debug, PartialEq)]
pub struct CodeDraft {
    pub default_mode: String,
    pub temperature: String,
    pub max_turn_tool_calls: String,
    pub auto_compact: bool,
    pub compact_percent: String,
    pub web_search: bool,
    pub web_fetch: bool,
    pub bash_timeout_sec: String,
    pub allow_text: String,
    pub deny_text: String,
    pub hooks_text: String,
    pub project_rules: Map<String, Value>,
    pub recent_dirs: Vec<String>,
    /// Chemin du binaire Claude Code (vide = détection automatique).
    pub claude_code_path: String,
    /// Outils de l'agent : tâches, réveil, tâches planifiées, LSP, MCP, workflow.
    pub agent: AgentDraft,
    /// Mode orchestrateur : un agent extérieur pilote les sessions par MCP (`code.orchestrator`).
    pub orchestrator: bool,
    /// Terminal intégré et outils Terminal* (`code.terminal`). None : le serveur ne connaît
    /// pas ce réglage (serveur plus ancien) ; il n'est alors ni affiché ni envoyé.
    pub terminal: Option<bool>,
    /// Shell des nouveaux onglets (`code.terminalShell` : `auto`, identifiant d'un shell
    /// proposé par le serveur ou chemin d'un exécutable). None : réglage inconnu du serveur.
    pub terminal_shell: Option<String>,
    /// Contrôle de l'ordinateur, outils Computer* (`code.computerUse`). None : réglage inconnu
    /// du serveur, ni affiché ni envoyé.
    pub computer_use: Option<bool>,
    /// Modèle du classifieur du mode Auto (`code.autoModeModel`, n° 25 des essais Qwen4) :
    /// `Some(None)` = modèle de la session, `Some(Some((fournisseur, modèle)))`. None : le
    /// serveur ne connaît pas ce réglage ; il n'est alors ni affiché ni envoyé.
    pub auto_mode_model: Option<Option<(String, String)>>,
    /// Modèle qui vérifie chaque verdict du classifieur (`code.autoModeVerifierModel`) :
    /// `Some(None)` = aucune vérification, `Some(Some((fournisseur, modèle)))`. None : le
    /// serveur ne connaît pas ce réglage ; il n'est alors ni affiché ni envoyé.
    pub auto_mode_verifier: Option<Option<(String, String)>>,
}

/// Choix d'un modèle lu dans les réglages : `{ providerId, model }` non vides, sinon None.
fn model_choice(v: &Value) -> Option<(String, String)> {
    let o = v.as_object()?;
    let (p, m) = (o.get("providerId")?.as_str()?.trim(), o.get("model")?.as_str()?.trim());
    (!p.is_empty() && !m.is_empty()).then(|| (p.to_owned(), m.to_owned()))
}

/// Valeur d'un choix du sélecteur du modèle du mode Auto (vide : modèle de la session).
pub fn auto_model_key(choice: &Option<(String, String)>) -> String {
    match choice {
        Some((p, m)) => format!("{p}\u{1f}{m}"),
        None => String::new(),
    }
}

/// Choix correspondant à une valeur du sélecteur.
pub fn auto_model_from_key(key: &str) -> Option<(String, String)> {
    let (p, m) = key.split_once('\u{1f}')?;
    (!p.is_empty() && !m.is_empty()).then(|| (p.to_owned(), m.to_owned()))
}

/// Choix du sélecteur : « Modèle de la session », chaque modèle des fournisseurs
/// (`(fournisseur, libellé du fournisseur, modèle)`), puis le choix enregistré s'il n'en fait
/// pas partie (fournisseur hors ligne).
pub fn auto_model_options(models: &[(String, String, String)], current: &Option<(String, String)>) -> Vec<(String, String)> {
    model_options("Modèle de la session", models, current)
}

/// Libellé du choix « pas de vérification » du sélecteur du modèle de vérification.
pub const NO_VERIFIER: &str = "Aucune vérification";

/// Choix du sélecteur du modèle de vérification : « Aucune vérification », puis comme
/// [`auto_model_options`].
pub fn verifier_model_options(models: &[(String, String, String)], current: &Option<(String, String)>) -> Vec<(String, String)> {
    model_options(NO_VERIFIER, models, current)
}

/// Choix vide (`first`), modèles des fournisseurs, puis le choix enregistré hors liste.
fn model_options(first: &str, models: &[(String, String, String)], current: &Option<(String, String)>) -> Vec<(String, String)> {
    let mut out = vec![(String::new(), first.to_owned())];
    for (pid, label, model) in models {
        out.push((auto_model_key(&Some((pid.clone(), model.clone()))), format!("{} · {model}", if label.is_empty() { pid } else { label })));
    }
    if let Some((p, m)) = current {
        let key = auto_model_key(current);
        if !out.iter().any(|(k, _)| *k == key) {
            out.push((key, format!("{p} · {m}")));
        }
    }
    out
}

/// Choix « automatique » du shell du terminal.
pub const TERMINAL_SHELL_AUTO: &str = "auto";

/// Shells proposés pour le terminal : « Automatique », ceux du serveur (`GET
/// /api/code/terminal/state`), puis la valeur enregistrée si elle n'en fait pas partie
/// (chemin d'un exécutable).
pub fn terminal_shell_options(server: &[(String, String)], current: &str) -> Vec<(String, String)> {
    let mut out = vec![(TERMINAL_SHELL_AUTO.to_owned(), "Automatique".to_owned())];
    for (id, label) in server {
        if id != TERMINAL_SHELL_AUTO && !out.iter().any(|(i, _)| i == id) {
            out.push((id.clone(), if label.trim().is_empty() { id.clone() } else { label.clone() }));
        }
    }
    let current = current.trim();
    if !current.is_empty() && !out.iter().any(|(i, _)| i == current) {
        out.push((current.to_owned(), current.to_owned()));
    }
    out
}

/// Nombre affiché comme le ferait `String(n)` en JavaScript.
pub fn js_number(n: f64) -> String {
    if n.fract() == 0.0 && n.abs() < 1e15 { format!("{}", n as i64) } else { format!("{n}") }
}

fn strings(v: Option<&Value>) -> Vec<String> {
    v.and_then(Value::as_array).map(|a| a.iter().filter_map(|s| s.as_str().map(str::to_owned)).collect()).unwrap_or_default()
}

/// Brouillon à partir de `settings.code` (valeurs par défaut pour ce qui manque).
pub fn code_draft_from(code: Option<&Value>) -> CodeDraft {
    let empty = Value::Object(Map::new());
    let c = code.filter(|v| v.is_object()).unwrap_or(&empty);
    let number = |key: &str, fallback: f64| c.get(key).and_then(Value::as_f64).filter(|f| f.is_finite()).unwrap_or(fallback);
    let permissions = c.get("permissions").filter(|v| v.is_object());
    let hooks = c.get("hooks").filter(|v| v.as_object().is_some_and(|m| !m.is_empty()));
    let mode = c.str_of("defaultMode");
    CodeDraft {
        default_mode: if MODES.iter().any(|(id, _, _)| *id == mode) { mode.to_owned() } else { "default".into() },
        temperature: c.get("temperature").and_then(Value::as_f64).map(js_number).unwrap_or_default(),
        max_turn_tool_calls: js_number(number("maxTurnToolCalls", DEFAULT_MAX_CALLS)),
        auto_compact: c.get("autoCompact") != Some(&Value::Bool(false)),
        compact_percent: js_number((number("compactThreshold", DEFAULT_COMPACT) * 1000.0).round() / 10.0),
        web_search: c.get("webSearch") != Some(&Value::Bool(false)),
        web_fetch: c.get("webFetch") != Some(&Value::Bool(false)),
        bash_timeout_sec: js_number((number("bashTimeoutMs", DEFAULT_BASH_MS) / 100.0).round() / 10.0),
        allow_text: strings(permissions.and_then(|p| p.get("allow"))).join("\n"),
        deny_text: strings(permissions.and_then(|p| p.get("deny"))).join("\n"),
        hooks_text: hooks.map(|h| serde_json::to_string_pretty(h).unwrap_or_default()).unwrap_or_default(),
        project_rules: c.get("projectRules").and_then(Value::as_object).cloned().unwrap_or_default(),
        recent_dirs: strings(c.get("recentDirs")),
        claude_code_path: c.str_of("claudeCodePath").to_owned(),
        agent: agent_draft_from(c),
        orchestrator: c.get("orchestrator") == Some(&Value::Bool(true)),
        terminal: c.get("terminal").and_then(Value::as_bool),
        computer_use: c.get("computerUse").and_then(Value::as_bool),
        terminal_shell: c.get("terminalShell").and_then(Value::as_str).map(|s| if s.trim().is_empty() { TERMINAL_SHELL_AUTO.to_owned() } else { s.trim().to_owned() }),
        auto_mode_model: c.get("autoModeModel").map(model_choice),
        auto_mode_verifier: c.get("autoModeVerifierModel").map(model_choice),
    }
}

/// Nombre décimal positif saisi (virgule acceptée, « ,5 » ou « 1. » compris).
/// `None` : champ vide ; `Some(Err)` : saisie invalide.
pub fn parse_decimal(text: &str) -> Option<Result<f64, ()>> {
    let s = text.trim().replacen(',', ".", 1);
    if s.is_empty() {
        return None;
    }
    let (int, frac) = match s.split_once('.') {
        Some((a, b)) => (a, Some(b)),
        None => (s.as_str(), None),
    };
    let digits = |p: &str| p.bytes().all(|b| b.is_ascii_digit());
    let ok = digits(int) && frac.is_none_or(digits) && !(int.is_empty() && frac.is_none_or(str::is_empty));
    Some(if ok { s.parse::<f64>().map_err(|_| ()) } else { Err(()) })
}

/// Règle de permission : `Outil` ou `Outil(spécificateur)`.
fn valid_rule(rule: &str) -> bool {
    let (name, rest) = match rule.find('(') {
        Some(i) => (&rule[..i], Some(&rule[i..])),
        None => (rule, None),
    };
    let mut chars = name.chars();
    let name_ok = chars.next().is_some_and(|c| c.is_ascii_alphabetic()) && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    let rest_ok = rest.is_none_or(|r| r.len() >= 3 && r.ends_with(')'));
    name_ok && rest_ok
}

/// Règles saisies une par ligne (lignes vides ignorées, doublons retirés).
pub fn parse_rules(text: &str, what: &str) -> Result<Vec<String>, String> {
    let mut rules: Vec<String> = Vec::new();
    for (i, line) in text.split('\n').enumerate() {
        let rule = line.trim();
        if rule.is_empty() {
            continue;
        }
        if rule.chars().count() > 1000 {
            return Err(format!("{what}, ligne {} : règle trop longue (1000 caractères au plus).", i + 1));
        }
        if !valid_rule(rule) {
            return Err(format!("{what}, ligne {} : « {rule} » n’est pas une règle valide (format : Outil ou Outil(spécificateur)).", i + 1));
        }
        if !rules.iter().any(|r| r == rule) {
            rules.push(rule.to_owned());
        }
    }
    if rules.len() > 500 {
        return Err(format!("{what} : 500 règles au plus."));
    }
    Ok(rules)
}

fn is_integer(v: &Value) -> Option<i64> {
    v.as_i64().or_else(|| v.as_f64().filter(|f| f.fract() == 0.0 && f.is_finite()).map(|f| f as i64))
}

/// Hooks saisis en JSON → (hooks, nombre de commandes). Contrôle local ; le serveur revalide.
pub fn parse_hooks(text: &str) -> Result<(Value, usize), String> {
    let src = text.trim();
    if src.is_empty() {
        return Ok((json!({}), 0));
    }
    let value: Value = serde_json::from_str(src).map_err(|e| format!("JSON invalide : {e}"))?;
    let Some(map) = value.as_object() else {
        return Err("Les hooks doivent être un objet JSON de la forme { \"PreToolUse\": [ … ] }.".into());
    };
    let mut count = 0;
    for (event, matchers) in map {
        if !HOOK_EVENTS.contains(&event.as_str()) {
            return Err(format!("Événement de hook inconnu : {event}. Attendus : {}.", HOOK_EVENTS.join(", ")));
        }
        let Some(matchers) = matchers.as_array() else {
            return Err(format!("{event} doit être une liste d’objets {{ \"matcher\", \"hooks\" }}."));
        };
        if matchers.len() > 50 {
            return Err(format!("{event} : 50 entrées au plus."));
        }
        for m in matchers {
            let Some(hooks) = m.as_object().and_then(|o| o.get("hooks")).and_then(Value::as_array) else {
                return Err(format!("{event} : chaque entrée doit contenir une liste « hooks »."));
            };
            match m.get("matcher") {
                None => {}
                Some(Value::String(s)) => {
                    if !s.is_empty() && fancy_regex::Regex::new(s).is_err() {
                        return Err(format!("{event} : le matcher « {s} » n’est pas une expression régulière valide."));
                    }
                }
                Some(_) => return Err(format!("{event} : « matcher » doit être une chaîne.")),
            }
            for h in hooks {
                let command = h.get("command").and_then(Value::as_str);
                if h.get("type").and_then(Value::as_str) != Some("command") || command.is_none_or(|c| c.trim().is_empty()) {
                    return Err(format!("{event} : chaque hook doit avoir la forme {{ \"type\": \"command\", \"command\": \"…\" }}."));
                }
                if command.is_some_and(|c| c.chars().count() > 4000) {
                    return Err(format!("{event} : commande de hook trop longue (4000 caractères au plus)."));
                }
                if let Some(t) = h.get("timeout") {
                    if !is_integer(t).is_some_and(|t| (1..=600).contains(&t)) {
                        return Err(format!("{event} : « timeout » doit être un nombre entier de secondes entre 1 et 600."));
                    }
                }
                count += 1;
            }
        }
    }
    Ok((value, count))
}

/// Valide le brouillon et rend l'objet `code` complet à envoyer (ou un message d'erreur).
pub fn code_from_draft(d: &CodeDraft) -> Result<Value, String> {
    let temperature = match parse_decimal(&d.temperature) {
        None => None,
        Some(Ok(t)) if (0.0..=2.0).contains(&t) => Some(t),
        Some(_) => return Err("La température doit être comprise entre 0 et 2 (ou vide pour reprendre la température globale).".into()),
    };
    let calls = d.max_turn_tool_calls.trim();
    let max_calls = if !calls.is_empty() && calls.bytes().all(|b| b.is_ascii_digit()) { calls.parse::<u64>().ok() } else { None };
    let Some(max_calls) = max_calls.filter(|n| (1..=2000).contains(n)) else {
        return Err("Le nombre maximal d’appels d’outils par demande doit être un entier entre 1 et 2000.".into());
    };
    let Some(Ok(percent)) = parse_decimal(&d.compact_percent).filter(|p| p.is_ok_and(|p| (30.0..=98.0).contains(&p))) else {
        return Err("Le seuil de compaction doit être compris entre 30 et 98 %.".into());
    };
    let Some(Ok(seconds)) = parse_decimal(&d.bash_timeout_sec).filter(|s| s.is_ok_and(|s| (1.0..=600.0).contains(&s))) else {
        return Err("Le délai des commandes doit être compris entre 1 et 600 secondes.".into());
    };
    let allow = parse_rules(&d.allow_text, "Toujours autoriser")?;
    let deny = parse_rules(&d.deny_text, "Toujours refuser")?;
    let (hooks, _) = parse_hooks(&d.hooks_text).map_err(|e| format!("Hooks : {e}"))?;
    let path = d.claude_code_path.trim();
    if path.chars().count() > 4096 || path.contains(['\r', '\n', '\0']) {
        return Err("Chemin de Claude Code invalide.".into());
    }
    let mut code = json!({
        "defaultMode": d.default_mode,
        "temperature": temperature,
        "maxTurnToolCalls": max_calls,
        "autoCompact": d.auto_compact,
        "compactThreshold": (percent * 10.0).round() / 1000.0,
        "webSearch": d.web_search,
        "webFetch": d.web_fetch,
        "bashTimeoutMs": (seconds * 1000.0).round() as i64,
        "permissions": { "allow": allow, "deny": deny },
        "projectRules": d.project_rules,
        "recentDirs": d.recent_dirs,
        "hooks": hooks,
        "claudeCodePath": path,
        "orchestrator": d.orchestrator,
    });
    if let Value::Object(m) = &mut code {
        agent_into(&d.agent, m)?;
        // Terminal : seulement si le serveur connaît ces réglages (il refuse les clés inconnues).
        if let Some(on) = d.terminal {
            m.insert("terminal".into(), on.into());
        }
        if let Some(on) = d.computer_use {
            m.insert("computerUse".into(), on.into());
        }
        let choice_value = |choice: &Option<(String, String)>| match choice {
            Some((p, model)) => json!({ "providerId": p, "model": model }),
            None => Value::Null,
        };
        if let Some(choice) = &d.auto_mode_model {
            m.insert("autoModeModel".into(), choice_value(choice));
        }
        if let Some(choice) = &d.auto_mode_verifier {
            m.insert("autoModeVerifierModel".into(), choice_value(choice));
        }
        if let Some(shell) = &d.terminal_shell {
            let shell = shell.trim();
            if shell.is_empty() || shell.chars().count() > 4096 || shell.contains(['\r', '\n', '\0']) {
                return Err("Shell du terminal invalide.".into());
            }
            m.insert("terminalShell".into(), shell.into());
        }
    }
    Ok(code)
}

/// État d'une zone de règles sous le champ (« 2 règles. », « Aucune règle. » ou l'erreur).
pub fn rules_status(text: &str, what: &str) -> Result<String, String> {
    parse_rules(text, what).map(|r| match r.len() {
        0 => "Aucune règle.".to_owned(),
        1 => "1 règle.".to_owned(),
        n => format!("{n} règles."),
    })
}

/// État de la zone des hooks.
pub fn hooks_status(text: &str) -> Result<String, String> {
    parse_hooks(text).map(|(_, n)| match n {
        0 => "Aucun hook.".to_owned(),
        1 => "JSON valide : 1 hook.".to_owned(),
        n => format!("JSON valide : {n} hooks."),
    })
}

/// « 2 dossiers mémorisés. »
pub fn recent_dirs_text(n: usize) -> String {
    match n {
        0 => "Aucun dossier mémorisé.".into(),
        1 => "1 dossier mémorisé.".into(),
        n => format!("{n} dossiers mémorisés."),
    }
}

// --- Mode orchestrateur (passerelle MCP du client) ----------------------------------

/// Port saisi pour la passerelle : entier de 1024 à 65535.
pub fn parse_port(text: &str) -> Result<u16, String> {
    let t = text.trim();
    let port = if !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit()) { t.parse::<u32>().ok() } else { None };
    port.filter(|p| (1024..=65535).contains(p)).map(|p| p as u16).ok_or_else(|| "Le port doit être un nombre entier entre 1024 et 65535.".to_owned())
}

/// Port imposé par la variable d'environnement `HECTOR_MCP_PORT` (même lecture que
/// `hector_core::gateway::configured_port`) : la préférence est alors sans effet.
pub fn env_port(value: Option<&str>) -> Option<u16> {
    value.and_then(|v| v.trim().parse::<u16>().ok()).filter(|p| *p > 0)
}

/// Ton de l'état de la passerelle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GatewayTone {
    Listening,
    Off,
    Error,
}

/// État de la passerelle à afficher : « En écoute sur le port 3002 », « Désactivé » ou l'erreur.
pub fn gateway_state_text(s: &GatewayStatus) -> (GatewayTone, String) {
    match &s.state {
        GatewayState::Listening if s.port > 0 => (GatewayTone::Listening, format!("En écoute sur le port {}", s.port)),
        GatewayState::Listening => (GatewayTone::Listening, "En écoute".into()),
        GatewayState::Off => (GatewayTone::Off, "Désactivé".into()),
        GatewayState::Error(e) if e.trim().is_empty() => (GatewayTone::Error, "La passerelle n’a pas pu démarrer.".into()),
        GatewayState::Error(e) => (GatewayTone::Error, e.trim().to_owned()),
    }
}

/// Différence entre le brouillon et le réglage enregistré, à rappeler sous l'état.
pub fn gateway_pending_text(draft_on: bool, saved_on: bool) -> Option<&'static str> {
    match (draft_on, saved_on) {
        (true, false) => Some("La passerelle s’ouvrira quand vous aurez cliqué sur «\u{a0}Enregistrer\u{a0}»."),
        (false, true) => Some("La passerelle se fermera quand vous aurez cliqué sur «\u{a0}Enregistrer\u{a0}»."),
        _ => None,
    }
}

/// Temps écoulé (« à l’instant », « il y a 12 s », « il y a 3 min », « il y a 2 h »…).
pub fn ago(now_ms: i64, then_ms: i64) -> String {
    let s = (now_ms - then_ms).max(0) / 1000;
    match s {
        0..=4 => "à l’instant".into(),
        5..=59 => format!("il y a {s} s"),
        60..=3599 => format!("il y a {} min", s / 60),
        3600..=86_399 => format!("il y a {} h", s / 3600),
        _ => hector_core::util::relative_time(then_ms),
    }
}

/// Activité de la passerelle : (libellé, valeur). Vide tant qu'aucun agent ne s'est manifesté.
pub fn gateway_activity(s: &GatewayStatus, now_ms: i64) -> Vec<(&'static str, String)> {
    let mut rows = Vec::new();
    if let Some(c) = s.client.as_deref().map(str::trim).filter(|c| !c.is_empty()) {
        rows.push(("Dernier agent", c.to_owned()));
    }
    if let Some(t) = s.last_activity_ms {
        rows.push(("Dernière activité", ago(now_ms, t)));
    }
    if s.requests > 0 {
        rows.push(("Requêtes relayées", hector_core::util::format_int(s.requests.min(i64::MAX as u64) as i64)));
    }
    if let Some(t) = s.last_tool.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
        rows.push(("Dernier outil", t.to_owned()));
    }
    rows
}

/// Commande du pont stdio (chemin entre guillemets s'il contient une espace).
pub fn stdio_command(exe: &str) -> String {
    let exe = if exe.contains(' ') { format!("\"{exe}\"") } else { exe.to_owned() };
    format!("{exe} {}", hector_core::gateway::STDIO_ARG)
}

/// Retire une règle d'un projet (le projet disparaît s'il n'en a plus).
pub fn remove_project_rule(rules: &mut Map<String, Value>, root: &str, rule: &str) {
    let Some(entry) = rules.get(root).cloned() else { return };
    let allow: Vec<Value> = entry.arr_of("allow").iter().filter(|r| r.as_str() != Some(rule)).cloned().collect();
    if allow.is_empty() {
        rules.remove(root);
    } else {
        let mut e = entry.as_object().cloned().unwrap_or_default();
        e.insert("allow".into(), Value::Array(allow));
        rules.insert(root.to_owned(), Value::Object(e));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_mode_model_only_when_the_server_knows_it() {
        // Serveur sans ce réglage : rien n'est envoyé.
        let d = code_draft_from(None);
        assert_eq!(d.auto_mode_model, None);
        assert!(code_from_draft(&d).unwrap().get("autoModeModel").is_none());
        // Modèle de la session (null) ; modèle choisi.
        let mut d = code_draft_from(Some(&json!({ "autoModeModel": null })));
        assert_eq!(d.auto_mode_model, Some(None));
        assert_eq!(code_from_draft(&d).unwrap()["autoModeModel"], Value::Null);
        d.auto_mode_model = Some(Some(("lmstudio".into(), "qwen3-4b".into())));
        assert_eq!(code_from_draft(&d).unwrap()["autoModeModel"], json!({ "providerId": "lmstudio", "model": "qwen3-4b" }));
        assert_eq!(code_draft_from(Some(&json!({ "autoModeModel": { "providerId": "a", "model": "m" } }))).auto_mode_model, Some(Some(("a".into(), "m".into()))));
        assert_eq!(code_draft_from(Some(&json!({ "autoModeModel": { "providerId": "", "model": "m" } }))).auto_mode_model, Some(None));
        // Sélecteur : modèle de la session, modèles des fournisseurs, choix enregistré hors liste.
        let models = vec![("lmstudio".to_owned(), "LM Studio".to_owned(), "qwen3-4b".to_owned())];
        let current = Some(("ollama".to_owned(), "phi4".to_owned()));
        let opts = auto_model_options(&models, &current);
        assert_eq!(opts.iter().map(|(_, l)| l.as_str()).collect::<Vec<_>>(), ["Modèle de la session", "LM Studio · qwen3-4b", "ollama · phi4"]);
        assert_eq!(auto_model_from_key(&opts[1].0), Some(("lmstudio".into(), "qwen3-4b".into())));
        assert_eq!(auto_model_from_key(&opts[0].0), None);
        assert_eq!(auto_model_key(&current), opts[2].0);
    }

    #[test]
    fn verifier_model_only_when_the_server_knows_it() {
        // Serveur sans ce réglage : rien n'est envoyé.
        let d = code_draft_from(Some(&json!({ "autoModeModel": null })));
        assert_eq!(d.auto_mode_verifier, None);
        assert!(code_from_draft(&d).unwrap().get("autoModeVerifierModel").is_none());
        // Aucune vérification (null) ; modèle choisi ; choix incomplet lu comme « aucune ».
        let mut d = code_draft_from(Some(&json!({ "autoModeVerifierModel": null })));
        assert_eq!(d.auto_mode_verifier, Some(None));
        assert_eq!(code_from_draft(&d).unwrap()["autoModeVerifierModel"], Value::Null);
        d.auto_mode_verifier = Some(Some(("llamacpp".into(), "decideur-9b".into())));
        let code = code_from_draft(&d).unwrap();
        assert_eq!(code["autoModeVerifierModel"], json!({ "providerId": "llamacpp", "model": "decideur-9b" }));
        assert!(code.get("autoModeModel").is_none(), "chaque réglage seulement si le serveur le connaît");
        assert_eq!(code_draft_from(Some(&json!({ "autoModeVerifierModel": { "providerId": "a", "model": "m" } }))).auto_mode_verifier, Some(Some(("a".into(), "m".into()))));
        assert_eq!(code_draft_from(Some(&json!({ "autoModeVerifierModel": { "providerId": "a", "model": " " } }))).auto_mode_verifier, Some(None));
        // Sélecteur : « Aucune vérification » d'abord, puis les modèles et le choix hors liste.
        let models = vec![("lmstudio".to_owned(), "LM Studio".to_owned(), "qwen3-4b".to_owned())];
        let opts = verifier_model_options(&models, &Some(("ollama".to_owned(), "phi4".to_owned())));
        assert_eq!(opts.iter().map(|(_, l)| l.as_str()).collect::<Vec<_>>(), [NO_VERIFIER, "LM Studio · qwen3-4b", "ollama · phi4"]);
        assert_eq!(auto_model_from_key(&opts[0].0), None);
    }

    #[test]
    fn terminal_settings_only_when_the_server_knows_them() {
        // Serveur sans terminal : rien n'est envoyé.
        let d = code_draft_from(None);
        assert_eq!((d.terminal, d.terminal_shell.as_deref(), d.computer_use), (None, None, None));
        let code = code_from_draft(&d).unwrap();
        assert!(code.get("terminal").is_none() && code.get("terminalShell").is_none() && code.get("computerUse").is_none());
        // Contrôle de l'ordinateur : repris et renvoyé si le serveur le connaît.
        let mut c = code_draft_from(Some(&json!({ "computerUse": true })));
        assert_eq!(c.computer_use, Some(true));
        c.computer_use = Some(false);
        assert_eq!(code_from_draft(&c).unwrap()["computerUse"], json!(false));
        // Serveur avec terminal : valeurs reprises et renvoyées.
        let mut d = code_draft_from(Some(&json!({ "terminal": true, "terminalShell": "pwsh" })));
        assert_eq!((d.terminal, d.terminal_shell.as_deref()), (Some(true), Some("pwsh")));
        d.terminal = Some(false);
        let code = code_from_draft(&d).unwrap();
        assert_eq!((code["terminal"].clone(), code["terminalShell"].clone()), (json!(false), json!("pwsh")));
        d.terminal_shell = Some("C:\\x\nrm".into());
        assert!(code_from_draft(&d).is_err());
        assert_eq!(code_draft_from(Some(&json!({ "terminalShell": "" }))).terminal_shell.as_deref(), Some("auto"));
        // Choix proposés : automatique, shells du serveur, chemin enregistré.
        let server = vec![("pwsh".to_owned(), "PowerShell 7".to_owned()), ("cmd".to_owned(), "".to_owned())];
        let opts = terminal_shell_options(&server, "C:\\Git\\bin\\bash.exe");
        assert_eq!(opts.iter().map(|(i, _)| i.as_str()).collect::<Vec<_>>(), ["auto", "pwsh", "cmd", "C:\\Git\\bin\\bash.exe"]);
        assert_eq!(opts[2].1, "cmd");
        assert_eq!(terminal_shell_options(&server, "pwsh").len(), 3);
    }

    #[test]
    fn draft_round_trips_defaults() {
        let d = code_draft_from(None);
        assert_eq!(d.default_mode, "default");
        assert_eq!(d.temperature, "");
        assert_eq!(d.max_turn_tool_calls, "150");
        assert_eq!(d.compact_percent, "80");
        assert_eq!(d.bash_timeout_sec, "120");
        let code = code_from_draft(&d).unwrap();
        assert_eq!(code["compactThreshold"], json!(0.8));
        assert_eq!(code["bashTimeoutMs"], json!(120000));
        assert_eq!(code["maxTurnToolCalls"], json!(150));
        assert_eq!(code["temperature"], Value::Null);
        assert_eq!(code["hooks"], json!({}));
        assert_eq!(code["claudeCodePath"], json!(""));
    }

    #[test]
    fn draft_reads_existing_values() {
        let c = json!({
            "defaultMode": "plan", "temperature": 0.3, "maxTurnToolCalls": 40, "autoCompact": false,
            "compactThreshold": 0.755, "webSearch": false, "bashTimeoutMs": 2500,
            "permissions": {"allow": ["Bash(npm test:*)", "Edit"], "deny": ["Read(**/.env)"]},
            "hooks": {"Stop": [{"hooks": [{"type": "command", "command": "echo fin"}]}]},
            "projectRules": {"C:/p": {"allow": ["Edit"]}}, "recentDirs": ["C:/p", 3],
            "claudeCodePath": "C:/outils/claude.exe", "inconnu": true
        });
        let d = code_draft_from(Some(&c));
        assert_eq!(d.default_mode, "plan");
        assert_eq!(d.temperature, "0.3");
        assert!(!d.auto_compact && !d.web_search && d.web_fetch);
        assert_eq!(d.compact_percent, "75.5");
        assert_eq!(d.bash_timeout_sec, "2.5");
        assert_eq!(d.allow_text, "Bash(npm test:*)\nEdit");
        assert_eq!(d.recent_dirs, vec!["C:/p".to_owned()]);
        assert!(d.hooks_text.contains("\"Stop\""));
        let code = code_from_draft(&d).unwrap();
        assert_eq!(code["compactThreshold"], json!(0.755));
        assert_eq!(code["bashTimeoutMs"], json!(2500));
        assert_eq!(code["claudeCodePath"], json!("C:/outils/claude.exe"));
        assert!(code.get("inconnu").is_none(), "seules les clés du serveur sont envoyées");
        let unknown = code_draft_from(Some(&json!({"defaultMode": "yolo"})));
        assert_eq!(unknown.default_mode, "default");
    }

    #[test]
    fn numbers_are_validated() {
        let ok = code_draft_from(None);
        let bad = |f: &dyn Fn(&mut CodeDraft)| {
            let mut d = ok.clone();
            f(&mut d);
            code_from_draft(&d).unwrap_err()
        };
        assert!(bad(&|d| d.temperature = "2,5".into()).starts_with("La température"));
        assert!(bad(&|d| d.temperature = "abc".into()).starts_with("La température"));
        assert!(bad(&|d| d.max_turn_tool_calls = "0".into()).contains("entre 1 et 2000"));
        assert!(bad(&|d| d.max_turn_tool_calls = "12.5".into()).contains("entre 1 et 2000"));
        assert!(bad(&|d| d.compact_percent = "99".into()).contains("30 et 98"));
        assert!(bad(&|d| d.bash_timeout_sec = "".into()).contains("1 et 600"));
        let mut d = ok.clone();
        d.temperature = ",5".into();
        d.compact_percent = "90,5".into();
        let code = code_from_draft(&d).unwrap();
        assert_eq!(code["temperature"], json!(0.5));
        assert_eq!(code["compactThreshold"], json!(0.905));
        assert_eq!(parse_decimal("1."), Some(Ok(1.0)));
        assert_eq!(parse_decimal("."), Some(Err(())));
        assert_eq!(parse_decimal("-1"), Some(Err(())));
        assert_eq!(parse_decimal("  "), None);
    }

    #[test]
    fn rules_are_parsed_line_by_line() {
        assert_eq!(parse_rules("Bash(npm test:*)\n\n  Edit  \nEdit\nWebFetch(domain:github.com)", "X").unwrap(), ["Bash(npm test:*)", "Edit", "WebFetch(domain:github.com)"]);
        assert_eq!(
            parse_rules("Edit\n1Bash", "Toujours autoriser").unwrap_err(),
            "Toujours autoriser, ligne 2 : « 1Bash » n’est pas une règle valide (format : Outil ou Outil(spécificateur))."
        );
        assert!(parse_rules("Bash()", "X").is_err());
        assert!(parse_rules("Bash(x", "X").is_err());
        assert!(parse_rules("Bash(a)(b)", "X").is_ok());
        assert!(parse_rules("mcp__srv-1_x(y)", "X").is_ok());
        assert_eq!(rules_status("", "X").unwrap(), "Aucune règle.");
        assert_eq!(rules_status("A\nB", "X").unwrap(), "2 règles.");
    }

    #[test]
    fn hooks_are_checked() {
        assert_eq!(parse_hooks("  ").unwrap().1, 0);
        let (h, n) = parse_hooks(HOOKS_PLACEHOLDER).unwrap();
        assert_eq!(n, 1);
        assert!(h["PostToolUse"].is_array());
        assert!(parse_hooks("{").unwrap_err().starts_with("JSON invalide : "));
        assert!(parse_hooks("[]").unwrap_err().starts_with("Les hooks doivent"));
        assert!(parse_hooks(r#"{"Avant": []}"#).unwrap_err().starts_with("Événement de hook inconnu : Avant."));
        assert!(parse_hooks(r#"{"Stop": {}}"#).unwrap_err().contains("doit être une liste"));
        assert!(parse_hooks(r#"{"Stop": [{"matcher": "("}]}"#).unwrap_err().contains("chaque entrée"));
        assert!(parse_hooks(r#"{"Stop": [{"matcher": "(", "hooks": []}]}"#).unwrap_err().contains("expression régulière"));
        assert!(parse_hooks(r#"{"Stop": [{"matcher": "(?=Edit)Edit", "hooks": []}]}"#).is_ok(), "anticipation acceptée comme en JS");
        assert!(parse_hooks(r#"{"Stop": [{"matcher": 3, "hooks": []}]}"#).unwrap_err().contains("chaîne"));
        assert!(parse_hooks(r#"{"Stop": [{"hooks": [{"type": "url", "command": "x"}]}]}"#).unwrap_err().contains("la forme"));
        assert!(parse_hooks(r#"{"Stop": [{"hooks": [{"type": "command", "command": "x", "timeout": 0}]}]}"#).unwrap_err().contains("timeout"));
        assert_eq!(parse_hooks(r#"{"Stop": [{"hooks": [{"type": "command", "command": "x", "timeout": 60.0}, {"type": "command", "command": "y"}]}]}"#).unwrap().1, 2);
        assert_eq!(hooks_status("").unwrap(), "Aucun hook.");
        let mut d = code_draft_from(None);
        d.hooks_text = "{".into();
        assert!(code_from_draft(&d).unwrap_err().starts_with("Hooks : JSON invalide"));
    }

    #[test]
    fn orchestrator_flag_round_trips() {
        assert!(!code_draft_from(None).orchestrator, "désactivé par défaut");
        assert_eq!(code_from_draft(&code_draft_from(None)).unwrap()["orchestrator"], json!(false));
        let d = code_draft_from(Some(&json!({"orchestrator": true})));
        assert!(d.orchestrator);
        assert_eq!(code_from_draft(&d).unwrap()["orchestrator"], json!(true));
        assert!(!code_draft_from(Some(&json!({"orchestrator": "oui"}))).orchestrator, "seul un vrai booléen l’active");
    }

    #[test]
    fn gateway_port_is_validated() {
        assert_eq!(parse_port(" 3002 "), Ok(3002));
        assert_eq!(parse_port("1024"), Ok(1024));
        assert_eq!(parse_port("65535"), Ok(65535));
        for bad in ["", "80", "1023", "65536", "99999999999", "30a2", "-3002", "3002.5"] {
            assert_eq!(parse_port(bad), Err("Le port doit être un nombre entier entre 1024 et 65535.".into()), "« {bad} »");
        }
        assert_eq!(env_port(Some(" 4555 ")), Some(4555));
        assert_eq!(env_port(Some("0")), None);
        assert_eq!(env_port(Some("x")), None);
        assert_eq!(env_port(None), None);
        assert_eq!(stdio_command(r"C:\Program Files\HectorLLM\HectorLLM.exe"), r#""C:\Program Files\HectorLLM\HectorLLM.exe" --mcp-stdio"#);
        assert_eq!(stdio_command(r"C:\HectorLLM\HectorLLM.exe"), r"C:\HectorLLM\HectorLLM.exe --mcp-stdio");
    }

    #[test]
    fn gateway_status_in_french() {
        let mut s = GatewayStatus::default();
        assert_eq!(gateway_state_text(&s), (GatewayTone::Off, "Désactivé".into()));
        assert!(gateway_activity(&s, 0).is_empty(), "aucun agent connecté");
        s.state = GatewayState::Listening;
        s.port = 3002;
        assert_eq!(gateway_state_text(&s), (GatewayTone::Listening, "En écoute sur le port 3002".into()));
        s.state = GatewayState::Error("Le port 3002 est déjà utilisé : choisissez-en un autre.".into());
        assert_eq!(gateway_state_text(&s).0, GatewayTone::Error);
        assert!(gateway_state_text(&s).1.starts_with("Le port 3002 est déjà utilisé"));
        s.state = GatewayState::Error(" ".into());
        assert_eq!(gateway_state_text(&s).1, "La passerelle n’a pas pu démarrer.");

        let now = 1_800_000_000_000;
        s.client = Some("Claude Code 2.1.4".into());
        s.last_activity_ms = Some(now - 12_000);
        s.requests = 12_345;
        s.last_tool = Some("send_message".into());
        assert_eq!(
            gateway_activity(&s, now),
            vec![
                ("Dernier agent", "Claude Code 2.1.4".to_owned()),
                ("Dernière activité", "il y a 12 s".to_owned()),
                ("Requêtes relayées", "12\u{202F}345".to_owned()),
                ("Dernier outil", "send_message".to_owned()),
            ]
        );
        assert_eq!(ago(now, now - 2_000), "à l’instant");
        assert_eq!(ago(now, now + 5_000), "à l’instant", "horloge en avance");
        assert_eq!(ago(now, now - 125_000), "il y a 2 min");
        assert_eq!(ago(now, now - 3 * 3_600_000), "il y a 3 h");
        assert_eq!(gateway_pending_text(true, false).map(|t| t.contains("s’ouvrira")), Some(true));
        assert_eq!(gateway_pending_text(false, true).map(|t| t.contains("se fermera")), Some(true));
        assert_eq!(gateway_pending_text(true, true), None);
    }

    #[test]
    fn project_rules_can_be_removed() {
        let mut rules = json!({"C:/a": {"allow": ["Edit", "Bash"]}, "C:/b": {"allow": ["Edit"]}}).as_object().cloned().unwrap();
        remove_project_rule(&mut rules, "C:/a", "Edit");
        assert_eq!(rules["C:/a"], json!({"allow": ["Bash"]}));
        remove_project_rule(&mut rules, "C:/b", "Edit");
        assert!(!rules.contains_key("C:/b"));
        assert_eq!(recent_dirs_text(2), "2 dossiers mémorisés.");
        assert_eq!(js_number(0.25), "0.25");
        assert_eq!(js_number(3.0), "3");
    }
}
