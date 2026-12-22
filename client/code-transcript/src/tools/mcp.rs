//! Outils MCP : `mcp__serveur__outil` (en-tête « serveur · outil », contenu texte en
//! Markdown ou brut, images remplacées par un repère « [image] » — jamais chargées),
//! ListMcpResourcesTool et ReadMcpResourceTool ; McpConfig (serveurs ajoutés, modifiés, retirés,
//! testés par le modèle, `server/utils/code/tools/mcpConfig.js`).

use std::collections::BTreeMap;

use egui::Ui;
use hector_code_model::ToolBlock;
use hector_code_model::format::{as_text, first_line, plural, split_lines, truncate};
use hector_core::theme::*;
use serde_json::Value;

use super::*;
use crate::common::*;
use crate::env::Env;
use crate::rich::{self, RichStyle, Seg};
use crate::style::*;
use crate::tool::{Arg, GENERIC, Renderer, Status, raw_arg};

pub(crate) fn renderer(name: &str) -> Option<&'static Renderer> {
    if name.starts_with("mcp__") {
        return Some(&MCP);
    }
    Some(match name {
        "ListMcpResourcesTool" => &LIST_RES,
        "ReadMcpResourceTool" => &READ_RES,
        "McpConfig" => &CONFIG,
        _ => return None,
    })
}

const MCP: Renderer = Renderer { name: Some(mcp_name), arg: Some(mcp_arg), title: Some(mcp_title), result: mcp_result, result_on_error: Some(has_content), ..GENERIC };
const LIST_RES: Renderer = Renderer { arg: Some(server_arg), result: list_result, ..GENERIC };
const CONFIG: Renderer = Renderer { name: Some(config_name), arg: Some(config_arg), live: Some(config_live), result: config_result, waiting_text: Some("En attente de votre accord…"), ..GENERIC };
const READ_RES: Renderer = Renderer { arg: Some(uri_arg), mono: true, badge: Some(server_badge), result: read_result, ..GENERIC };

/// (serveur, outil) d'un nom `mcp__serveur__outil`.
pub(crate) fn split_mcp_name(name: &str) -> Option<(String, String)> {
    let rest = name.strip_prefix("mcp__")?;
    let (server, tool) = rest.split_once("__")?;
    (!server.is_empty() && !tool.is_empty()).then(|| (server.to_owned(), tool.to_owned()))
}

fn mcp_parts(b: &ToolBlock) -> (String, String) {
    let parsed = split_mcp_name(&b.name).unwrap_or_default();
    let server = dstr(b, "server").filter(|s| !s.is_empty()).map(str::to_owned).unwrap_or(parsed.0);
    let tool = dstr(b, "tool").filter(|s| !s.is_empty()).map(str::to_owned).unwrap_or(parsed.1);
    (server, tool)
}

fn mcp_name(b: &ToolBlock, _: &Env<'_>) -> Option<String> {
    let (server, tool) = mcp_parts(b);
    match (server.is_empty(), tool.is_empty()) {
        (false, false) => Some(format!("{server} · {tool}")),
        _ => None,
    }
}

fn mcp_arg(b: &ToolBlock, _: &Env<'_>) -> Option<Arg> {
    raw_arg(b).map(Arg::Text)
}

fn mcp_title(b: &ToolBlock, _: &Env<'_>) -> Option<String> {
    let args = match &b.input {
        Value::Object(o) if o.is_empty() => String::new(),
        Value::Null => String::new(),
        v => serde_json::to_string_pretty(v).unwrap_or_default(),
    };
    Some(if args.is_empty() { b.name.clone() } else { format!("{}\n\n{}", b.name, truncate(&args, 1000)) })
}

fn has_content(b: &ToolBlock) -> bool {
    dget(b, "content").is_some_and(Value::is_array)
}

/// Bloc de contenu MCP.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum McpBlock {
    Text(String),
    /// Image (jamais chargée) : type MIME.
    Image(String),
    Audio(String),
    /// Ressource : adresse, type MIME, texte éventuel.
    Resource { uri: String, mime: String, text: String },
    Other(String),
}

pub(crate) fn blocks_of(v: Option<&Value>) -> Vec<McpBlock> {
    let Some(Value::Array(a)) = v else { return Vec::new() };
    a.iter()
        .filter_map(|c| {
            let o = c.as_object()?;
            let s = |k: &str| o.get(k).map(as_text).unwrap_or_default();
            Some(match o.get("type").and_then(Value::as_str).unwrap_or_default() {
                "text" => McpBlock::Text(s("text")),
                "image" => McpBlock::Image(s("mimeType")),
                "audio" => McpBlock::Audio(s("mimeType")),
                "resource" | "resource_link" => {
                    let r = o.get("resource").and_then(Value::as_object);
                    let rs = |k: &str| r.and_then(|r| r.get(k)).map(as_text).filter(|t| !t.is_empty()).unwrap_or_else(|| s(k));
                    McpBlock::Resource { uri: rs("uri"), mime: rs("mimeType"), text: rs("text") }
                }
                other => McpBlock::Other(other.to_owned()),
            })
        })
        .collect()
}

/// Forme d'un texte rendu par un outil.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TextKind {
    /// Une ligne courte.
    Line,
    Json,
    Markdown,
    /// Texte brut (police mono, repliable).
    Plain,
}

pub(crate) fn text_kind(text: &str) -> TextKind {
    let t = text.trim();
    if (t.starts_with('{') || t.starts_with('[')) && serde_json::from_str::<Value>(t).is_ok() {
        return TextKind::Json;
    }
    let lines = split_lines(t);
    if lines.len() <= 1 && t.chars().count() <= 200 {
        return TextKind::Line;
    }
    let md_line = |l: &str| {
        let l = l.trim_start();
        l.starts_with("# ")
            || l.starts_with("## ")
            || l.starts_with("### ")
            || l.starts_with("- ")
            || l.starts_with("* ")
            || l.starts_with("> ")
            || l.starts_with("```")
            || (l.starts_with('|') && l.ends_with('|'))
            || l.split_once(". ").is_some_and(|(n, _)| !n.is_empty() && n.len() <= 3 && n.bytes().all(|c| c.is_ascii_digit()))
    };
    if lines.iter().any(|l| md_line(l)) || t.contains("**") || t.contains("](") {
        TextKind::Markdown
    } else {
        TextKind::Plain
    }
}

/// Texte d'un outil : une ligne, du JSON indenté, du Markdown ou du texte brut.
fn text_view(ui: &mut Ui, env: &mut Env<'_>, salt: usize, text: &str, error: bool) {
    let t = text.trim();
    if t.is_empty() {
        return;
    }
    match text_kind(t) {
        TextKind::Line => result_line(ui, env, if error { Tone::Danger } else { Tone::Normal }, &[Seg::Text(t.to_owned())]),
        TextKind::Json => {
            let pretty = serde_json::from_str::<Value>(t).ok().and_then(|v| serde_json::to_string_pretty(&v).ok()).unwrap_or_else(|| t.to_owned());
            result_block(ui, env, |ui, _| output_box(ui, ("mcp-json", salt), &pretty, OutputOpts::preview(8).danger(error)));
        }
        TextKind::Markdown if !error => result_block(ui, env, |ui, env| boxed_markdown(ui, env, ("mcp-md", salt), t, 320.0)),
        _ => result_block(ui, env, |ui, _| output_box(ui, ("mcp-text", salt), t, OutputOpts::preview(8).danger(error))),
    }
}

/// Repère d'un contenu non textuel (jamais chargé).
fn marker(ui: &mut Ui, env: &mut Env<'_>, what: &str, detail: &str) {
    let mut segs = vec![Seg::Code(what.to_owned())];
    if !detail.is_empty() {
        segs.push(Seg::Text(format!(" {detail}")));
    }
    result_line(ui, env, Tone::Muted, &segs);
}

fn content_view(ui: &mut Ui, env: &mut Env<'_>, blocks: &[McpBlock], error: bool) {
    for (i, c) in blocks.iter().enumerate() {
        match c {
            McpBlock::Text(t) => text_view(ui, env, i, t, error),
            McpBlock::Image(m) => marker(ui, env, "[image]", m),
            McpBlock::Audio(m) => marker(ui, env, "[audio]", m),
            McpBlock::Resource { uri, mime, text } => {
                let detail = if mime.is_empty() { uri.clone() } else { format!("{uri} ({mime})") };
                marker(ui, env, "[ressource]", &truncate(&detail, 200));
                text_view(ui, env, 1000 + i, text, error);
            }
            McpBlock::Other(t) => marker(ui, env, &format!("[{}]", if t.is_empty() { "contenu" } else { t }), ""),
        }
    }
}

fn mcp_result(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock, st: Status<'_>) {
    let error = truthy(dget(b, "isError")) || *st.status == hector_code_model::ToolStatus::Error;
    let blocks: Vec<McpBlock> = blocks_of(dget(b, "content")).into_iter().filter(|c| !matches!(c, McpBlock::Text(t) if t.trim().is_empty())).collect();
    if blocks.is_empty() {
        // Sans display (bloc en cours, ancienne session) : rendu générique de la sortie.
        if super::disp(b).is_none() {
            return (GENERIC.result)(ui, env, b, st);
        }
        let text = hector_code_model::format::strip_saved_output_hint(out(b));
        if text.trim().is_empty() {
            let (tone, t) = if error { (Tone::Danger, "Échec de l’outil") } else { (Tone::Muted, "Terminé (aucun contenu)") };
            return result_line(ui, env, tone, &[Seg::text(t)]);
        }
        return text_view(ui, env, 0, &text, error);
    }
    if error && !blocks.iter().any(|c| matches!(c, McpBlock::Text(_))) {
        result_line(ui, env, Tone::Danger, &[Seg::text("Échec de l’outil")]);
    }
    content_view(ui, env, &blocks, error);
}

// --- Ressources -------------------------------------------------------------------

fn server_arg(b: &ToolBlock, _: &Env<'_>) -> Option<Arg> {
    pick_text(&b.input, &["server", "server_name"]).filter(|s| !s.is_empty()).map(Arg::Text)
}

fn server_badge(b: &ToolBlock, _: &Env<'_>) -> Option<String> {
    dstr(b, "server").map(str::to_owned).or_else(|| pick_text(&b.input, &["server", "server_name"])).filter(|s| !s.is_empty())
}

fn uri_arg(b: &ToolBlock, _: &Env<'_>) -> Option<Arg> {
    dstr(b, "uri").map(str::to_owned).or_else(|| pick_text(&b.input, &["uri", "url"])).filter(|s| !s.is_empty()).map(|u| Arg::Text(truncate(&u, 120)))
}

/// Ressource listée.
#[derive(Clone, Debug, PartialEq, Default)]
pub(crate) struct Resource {
    pub server: String,
    pub uri: String,
    pub name: String,
    pub mime: String,
    pub description: String,
}

pub(crate) fn resources_of(b: &ToolBlock) -> Option<Vec<Resource>> {
    let a = dget(b, "resources")?.as_array()?;
    Some(
        a.iter()
            .filter_map(Value::as_object)
            .map(|o| {
                let s = |k: &str| o.get(k).map(as_text).unwrap_or_default();
                Resource { server: s("server"), uri: s("uri"), name: s("name"), mime: s("mimeType"), description: s("description") }
            })
            .filter(|r| !r.uri.is_empty() || !r.name.is_empty())
            .collect(),
    )
}

fn list_result(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock, st: Status<'_>) {
    let Some(list) = resources_of(b) else { return (GENERIC.result)(ui, env, b, st) };
    if list.is_empty() {
        return result_line(ui, env, Tone::Muted, &[Seg::text("Aucune ressource")]);
    }
    let mut by_server: BTreeMap<&str, Vec<&Resource>> = BTreeMap::new();
    for r in &list {
        by_server.entry(r.server.as_str()).or_default().push(r);
    }
    let mut label = plural(list.len() as i64, "ressource", "ressources");
    if by_server.len() > 1 {
        label.push_str(&format!(" · {}", plural(by_server.len() as i64, "serveur", "serveurs")));
    }
    result_details(ui, env, "resources", Tone::Normal, &label, |ui, _| {
        stack(ui, 8.0, |ui| {
            for (server, items) in &by_server {
                stack(ui, 2.0, |ui| {
                    if by_server.len() > 1 && !server.is_empty() {
                        ui.label(egui::RichText::new(*server).font(strong(RESULT)).color(TEXT));
                    }
                    for r in items {
                        let mut segs = Vec::new();
                        if !r.name.is_empty() {
                            segs.push(Seg::Text(r.name.clone()));
                            segs.push(Seg::text("  "));
                        }
                        segs.push(Seg::Code(truncate(&r.uri, 160)));
                        if !r.mime.is_empty() {
                            segs.push(Seg::Colored(format!("  {}", r.mime), *TEXT_DIM));
                        }
                        if !r.description.trim().is_empty() {
                            segs.push(Seg::Colored(format!(" — {}", truncate(&first_line(&r.description), 160)), *TEXT_DIM));
                        }
                        rich::show(ui, &segs, RichStyle::new(RESULT, TEXT, LINE));
                    }
                });
            }
        });
    });
}

fn read_result(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock, st: Status<'_>) {
    let Some(contents) = dget(b, "contents").and_then(Value::as_array) else { return (GENERIC.result)(ui, env, b, st) };
    if contents.is_empty() {
        return result_line(ui, env, Tone::Muted, &[Seg::text("Ressource vide")]);
    }
    for (i, c) in contents.iter().filter_map(Value::as_object).enumerate() {
        let s = |k: &str| c.get(k).map(as_text).unwrap_or_default();
        match c.get("text").map(as_text).filter(|t| !t.trim().is_empty()) {
            Some(t) => text_view(ui, env, i, &t, false),
            None => marker(ui, env, "[contenu binaire]", &s("mimeType")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn connector_config_name_and_signin() {
        let env = crate::env::test_env();
        let b = ToolBlock { name: "McpConfig".into(), input: json!({"action":"add","scope":"connector","name":"Wiki"}), display: Some(json!({"signin":{"name":"Wiki","url":"https://auth.example.com/authorize?x=1","open":true}})), ..Default::default() };
        assert_eq!(config_name(&b, &env).as_deref(), Some("Connecteurs"));
        assert_eq!(signin_of(&b), Some(("Wiki".into(), "https://auth.example.com/authorize?x=1".into(), true)));
        let other = ToolBlock { name: "McpConfig".into(), input: json!({"action":"add","name":"notes"}), display: Some(json!({"signin":{"url":"javascript:alert(1)"}})), ..Default::default() };
        assert_eq!(config_name(&other, &env).as_deref(), Some("Serveurs MCP"));
        assert_eq!(signin_of(&other), None, "seules les adresses web s'ouvrent");
    }

    #[test]
    fn mcp_names_and_blocks() {
        assert_eq!(split_mcp_name("mcp__github__search_issues"), Some(("github".into(), "search_issues".into())));
        assert_eq!(split_mcp_name("mcp__mon-serveur__outil__x"), Some(("mon-serveur".into(), "outil__x".into())));
        assert_eq!(split_mcp_name("mcp__seul"), None);
        let b = ToolBlock { name: "mcp__fs__read".into(), display: Some(json!({"server":"Fichiers","tool":"read","content":[]})), ..Default::default() };
        assert_eq!(mcp_name(&b, &crate::env::test_env()).as_deref(), Some("Fichiers · read"));
        let blocks = blocks_of(Some(&json!([
            {"type":"text","text":"Bonjour"},
            {"type":"image","mimeType":"image/png","data":"AAAA"},
            {"type":"resource","uri":"file:///a.txt","mimeType":"text/plain"},
            {"type":"resource","resource":{"uri":"mem://x","text":"contenu"}},
            {"type":"bizarre"}
        ])));
        assert_eq!(blocks[1], McpBlock::Image("image/png".into()));
        assert_eq!(blocks[2], McpBlock::Resource { uri: "file:///a.txt".into(), mime: "text/plain".into(), text: String::new() });
        assert_eq!(blocks[3], McpBlock::Resource { uri: "mem://x".into(), mime: String::new(), text: "contenu".into() });
        assert_eq!(blocks[4], McpBlock::Other("bizarre".into()));
    }

    #[test]
    fn text_kinds() {
        assert_eq!(text_kind("{\"a\": 1}"), TextKind::Json);
        assert_eq!(text_kind("Trois tickets ouverts."), TextKind::Line);
        assert_eq!(text_kind("# Titre\n\nUn paragraphe."), TextKind::Markdown);
        assert_eq!(text_kind("1. un\n2. deux"), TextKind::Markdown);
        assert_eq!(text_kind("ligne a\nligne b\nligne c"), TextKind::Plain);
        assert_eq!(text_kind("[pas du json"), TextKind::Line);
    }

    #[test]
    fn resources_listed() {
        let b = ToolBlock { display: Some(json!({"resources":[{"server":"docs","uri":"docs://a","name":"A","mimeType":"text/markdown","description":"Doc A"},{"server":"docs","uri":""}]})), ..Default::default() };
        let r = resources_of(&b).unwrap();
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].mime, "text/markdown");
    }
}

// ---------------------------------------------------------------------------
// McpConfig

/// État d'un serveur MCP en français (comme la commande /mcp).
pub(crate) fn mcp_status_label(status: &str) -> &'static str {
    match status {
        "connected" => "connecté",
        "disconnected" => "non connecté",
        "error" => "erreur",
        "pending" => "en attente d’approbation",
        "disabled" => "désactivé",
        "connecting" => "connexion…",
        "needs_auth" => "connexion au compte requise",
        "removed" => "retiré",
        _ => "état inconnu",
    }
}

fn config_name(b: &ToolBlock, _: &Env<'_>) -> Option<String> {
    let connector = b.input.get("scope").and_then(Value::as_str) == Some("connector") || dstr(b, "scope") == Some("connector");
    Some(if connector { "Connecteurs" } else { "Serveurs MCP" }.into())
}

/// Page de connexion d'un compte (`display.signin` d'une progression) : ouverte une fois
/// d'elle-même quand elle suit un accord, toujours accessible par le lien.
pub(crate) fn signin_of(b: &ToolBlock) -> Option<(String, String, bool)> {
    let s = dget(b, "signin")?;
    let url = s.get("url").and_then(Value::as_str).filter(|u| u.starts_with("https://") || u.starts_with("http://"))?;
    let name = s.get("name").and_then(Value::as_str).unwrap_or("le service");
    Some((name.to_owned(), url.to_owned(), s.get("open").and_then(Value::as_bool).unwrap_or(false)))
}

fn config_live(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock, _: Status<'_>) {
    let Some((name, url, open)) = signin_of(b) else {
        return result_line(ui, env, Tone::Muted, &[Seg::text("En cours…")]);
    };
    if open {
        let id = egui::Id::unique(("mcp-config-signin", &b.id));
        if !ui.data(|d| d.get_temp::<bool>(id).unwrap_or(false)) {
            ui.data_mut(|d| d.insert_temp(id, true));
            ui.ctx().open_url(egui::OpenUrl::new_tab(&url));
        }
    }
    let lead = if open { format!("Connectez votre compte {name} dans la page ouverte de votre navigateur — ") } else { format!("Connectez votre compte {name} : ") };
    result_line(ui, env, Tone::Waiting, &[Seg::Text(lead), Seg::Url { text: if open { "la rouvrir".into() } else { "ouvrir la page de connexion".into() }, href: url }]);
}

fn config_arg(b: &ToolBlock, _: &Env<'_>) -> Option<Arg> {
    let action = b.input.get("action").and_then(Value::as_str).unwrap_or("list");
    let name = b.input.get("name").and_then(Value::as_str).filter(|n| !n.is_empty());
    let verb = match action {
        "add" => "ajouter",
        "update" => "modifier",
        "remove" => "retirer",
        "enable" => "activer",
        "disable" => "désactiver",
        "test" => "tester",
        _ => return Some(Arg::Text("liste".into())),
    };
    Some(Arg::Text(match name {
        Some(n) => format!("{verb} {}", truncate(n, 60)),
        None => verb.into(),
    }))
}

fn config_result(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock, _: Status<'_>) {
    let Some(d) = disp(b) else {
        let text = first_line(out(b));
        return result_line(ui, env, Tone::Muted, &[Seg::Text(if text.trim().is_empty() { "Terminé".into() } else { truncate(&text, 160) })]);
    };
    let get = |k: &str| d.get(k).and_then(Value::as_str).filter(|s| !s.is_empty());
    let action = get("action").unwrap_or("list");
    if action == "list" {
        let servers = d.get("servers").and_then(Value::as_array).cloned().unwrap_or_default();
        if servers.is_empty() {
            return result_line(ui, env, Tone::Muted, &[Seg::text("Aucun serveur MCP")]);
        }
        let items: Vec<String> = servers
            .iter()
            .filter_map(|s| {
                let name = s.get("name")?.as_str()?;
                Some(format!("{name} ({})", mcp_status_label(s.get("status").and_then(Value::as_str).unwrap_or(""))))
            })
            .collect();
        let head = format!("{} serveur{} : ", items.len(), if items.len() > 1 { "s" } else { "" });
        return result_line(ui, env, Tone::Normal, &[Seg::Text(format!("{head}{}", truncate(&items.join(", "), 200)))]);
    }
    let name = get("name").unwrap_or("serveur");
    if get("decision") == Some("deny") {
        return result_line(ui, env, Tone::Danger, &[Seg::Text(format!("Changement refusé : {name}"))]);
    }
    let done = match action {
        "add" => "Ajouté",
        "update" => "Modifié",
        "remove" => "Retiré",
        "enable" => "Activé",
        "disable" => "Désactivé",
        _ => "Testé",
    };
    let status = get("status").unwrap_or("");
    let tools = d.get("tools").and_then(Value::as_u64).unwrap_or(0);
    match status {
        "connected" => result_line(ui, env, Tone::Normal, &[Seg::Text(format!("{done} : {name} · connecté · {}", plural(tools as i64, "outil", "outils")))]),
        "error" => {
            let why = get("error").map(|e| format!(" — {}", truncate(e, 160))).unwrap_or_default();
            result_line(ui, env, Tone::Danger, &[Seg::Text(format!("{done} : {name} · échec de la connexion{why}"))]);
        }
        "" | "removed" => result_line(ui, env, Tone::Normal, &[Seg::Text(format!("{done} : {name}"))]),
        s => result_line(ui, env, Tone::Normal, &[Seg::Text(format!("{done} : {name} · {}", mcp_status_label(s)))]),
    }
}
