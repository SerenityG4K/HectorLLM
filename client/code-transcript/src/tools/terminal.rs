//! Terminal intégré (contrat `docs/contrat-terminal.md` §3.5 et §4) : TerminalRun,
//! TerminalRead, TerminalTabs.
//!
//! Lectures tolérantes des formes `display` du serveur (`server/utils/code/tools/terminal.js`) :
//! champs absents, nuls ou ajoutés ignorés ; sans `display`, la sortie texte. La sortie
//! d'une commande est du texte brut (séquences d'échappement retirées par le serveur,
//! et par précaution ici), en police mono, repliable, fin seulement. « Voir dans le
//! terminal » ouvre le panneau sur l'onglet (`TranscriptAction::OpenTerminal`).
//! Le terminal sert surtout aux TUI : TerminalTabs « keys » (touches nommées : `sequence`
//! lisible, « ↓ ×3 · Entrée ») et « send » montrent l'écran que le modèle a vu ensuite ;
//! TerminalRead d'un écran (`screen`) se résume « Écran lu ».

use egui::{Ui, vec2};
use hector_code_model::ToolBlock;
use hector_core::theme::*;
use hector_code_model::format::{as_text, first_line, format_duration, normalize_terminal, plural, split_lines, truncate};
use serde_json::{Map, Value};

use super::*;
use crate::TranscriptAction;
use crate::common::*;
use crate::env::Env;
use crate::rich::{self, RichStyle, Seg};
use crate::style::*;
use crate::tool::{Arg, GENERIC, Renderer, Status};

pub(crate) fn renderer(name: &str) -> Option<&'static Renderer> {
    Some(match name {
        "TerminalRun" => &RUN,
        "TerminalRead" => &READ,
        "TerminalTabs" => &TABS,
        _ => return None,
    })
}

const RUN: Renderer = Renderer {
    arg: Some(run_arg),
    mono: true,
    badge: Some(run_badge),
    title: Some(run_title),
    tone_error: Some(run_failed),
    live: Some(run_live),
    result: run_result,
    result_on_error: Some(has_display),
    ..GENERIC
};
const READ: Renderer = Renderer { arg: Some(read_arg), result: read_result, ..GENERIC };
const TABS: Renderer = Renderer { arg: Some(tabs_arg), result: tabs_result, ..GENERIC };

/// Caractères de sortie montrés au plus dans un bloc (le serveur en envoie ≤ 4 000).
const OUTPUT_MAX: usize = 4000;

// ---------------------------------------------------------------------------
// Lectures communes

fn text_of(m: &Map<String, Value>, key: &str) -> Option<String> {
    m.get(key).filter(|v| !v.is_null()).map(as_text).map(|s| s.trim().to_owned()).filter(|s| !s.is_empty())
}

fn dtext(b: &ToolBlock, key: &str) -> Option<String> {
    disp(b).and_then(|d| text_of(d, key))
}

fn itext(b: &ToolBlock, key: &str) -> Option<String> {
    b.input.get(key).filter(|v| !v.is_null()).map(as_text).map(|s| s.trim().to_owned()).filter(|s| !s.is_empty())
}

fn has_display(b: &ToolBlock) -> bool {
    disp(b).is_some()
}

/// Onglet visé : `display.tabId`, sinon l'argument.
fn tab_id(b: &ToolBlock) -> Option<String> {
    dtext(b, "tabId").or_else(|| itext(b, "tabId")).filter(|t| t.len() <= 64 && t.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_'))
}

/// « « PowerShell » » : titre de l'onglet entre guillemets.
fn quoted(title: &str) -> String {
    format!("« {} »", truncate(title, 60))
}

/// Libellé d'un onglet : titre, sinon identifiant.
fn tab_label(m: &Map<String, Value>) -> String {
    text_of(m, "title").map(|t| quoted(&t)).or_else(|| text_of(m, "tabId")).unwrap_or_else(|| "onglet".into())
}

/// Texte brut d'une sortie (séquences d'échappement retirées, fin seulement).
fn plain(text: &str) -> String {
    let t = normalize_terminal(text);
    let t = t.trim_end_matches(['\n', ' ']);
    let n = t.chars().count();
    if n > OUTPUT_MAX { t.chars().skip(n - OUTPUT_MAX).collect() } else { t.to_owned() }
}

/// Ligne de résultat suivie du bouton « Voir dans le terminal ».
fn line_with_open(ui: &mut Ui, env: &mut Env<'_>, tone: Tone, segs: &[Seg], tab: Option<&str>) {
    let (hit, row) = indented(ui, COL, |ui| {
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 0.0);
            let (_, hit) = rich::show_hits(ui, segs, RichStyle::new(RESULT, tone.color(), LINE));
            if let Some(id) = tab.filter(|_| !env.compact) {
                ui.add_space(-6.0);
                ui.vertical(|ui| {
                    ui.add_space(-2.0);
                    open_button(ui, env, id);
                });
            }
            hit
        })
        .inner
    });
    paint_elbow(ui.painter(), row.left_top() + vec2(0.0, 3.0));
    if let Some(h) = hit {
        env.hit(h);
    }
}

/// « Voir dans le terminal » : panneau du terminal ouvert sur l'onglet.
fn open_button(ui: &mut Ui, env: &mut Env<'_>, tab: &str) {
    let id = ui.make_persistent_id(("ct-terminal-open", tab));
    if action_button(ui, id, "square-terminal", Some("Voir dans le terminal"), "Ouvrir le panneau du terminal sur cet onglet", true, true).clicked() {
        env.actions.push(TranscriptAction::OpenTerminal { tab_id: tab.to_owned() });
    }
}

/// Libellé d'une touche pour l'utilisateur (« ↓ », « Entrée », « Ctrl+C », « Maj+Tab ») à
/// partir du nom canonique du serveur (`server/utils/code/terminal/keys.js`).
pub(crate) fn key_label(name: &str) -> String {
    let mut mods: Vec<&str> = Vec::new();
    let mut rest = name;
    loop {
        if let Some(r) = rest.strip_prefix("Ctrl+") {
            mods.push("Ctrl");
            rest = r;
        } else if let Some(r) = rest.strip_prefix("Alt+") {
            mods.push("Alt");
            rest = r;
        } else if let Some(r) = rest.strip_prefix("Shift+") {
            mods.push("Maj");
            rest = r;
        } else {
            break;
        }
    }
    let base = match rest {
        "Up" => "↑",
        "Down" => "↓",
        "Left" => "←",
        "Right" => "→",
        "Enter" => "Entrée",
        "Escape" => "Échap",
        "Backspace" => "Retour arrière",
        "Delete" => "Suppr",
        "Insert" => "Inser",
        "Space" => "Espace",
        "Home" => "Origine",
        "End" => "Fin",
        "PageUp" => "Page préc.",
        "PageDown" => "Page suiv.",
        other => other,
    };
    if mods.is_empty() { base.to_owned() } else { format!("{}+{base}", mods.join("+")) }
}

/// Suite de touches lisible (« ↓ ×3 · Entrée · « mon-projet » ») : `sequence` du `display`
/// ou de l'aperçu d'une demande (`[{ key, repeat? } | { text }]`).
pub(crate) fn sequence_text(seq: &Value) -> Option<String> {
    let parts: Vec<String> = seq
        .as_array()?
        .iter()
        .filter_map(|it| {
            let o = it.as_object()?;
            if let Some(k) = o.get("key").and_then(Value::as_str) {
                let label = key_label(k);
                Some(match o.get("repeat").and_then(Value::as_u64).filter(|n| *n > 1) {
                    Some(n) => format!("{label} ×{n}"),
                    None => label,
                })
            } else {
                o.get("text").map(as_text).map(|t| format!("« {} »", truncate(&first_line(&t), 60)))
            }
        })
        .collect();
    (!parts.is_empty()).then(|| parts.join(" · "))
}

/// Touches telles que le modèle les a données (`keys` de l'entrée), sans `display`.
fn input_keys(b: &ToolBlock) -> Option<String> {
    let list: Vec<String> = match b.input.get("keys")? {
        Value::Array(a) => a.iter().map(as_text).collect(),
        other => vec![as_text(other)],
    };
    let s = list.into_iter().filter(|x| !x.trim().is_empty()).collect::<Vec<_>>().join(" ");
    (!s.is_empty()).then(|| truncate(&first_line(&s), 80))
}

/// Sortie repliable, fin seulement.
fn output(ui: &mut Ui, env: &mut Env<'_>, salt: &str, text: &str, truncated: bool, danger: bool) {
    let text = if truncated && !text.is_empty() { format!("… (début de la sortie omis)\n{text}") } else { text.to_owned() };
    result_block(ui, env, |ui, _| output_box(ui, salt, &text, OutputOpts::preview(8).tail().danger(danger).empty("(aucune sortie)")));
}

// ---------------------------------------------------------------------------
// TerminalRun

fn command(b: &ToolBlock) -> String {
    dtext(b, "command").or_else(|| itext(b, "command")).unwrap_or_default()
}

fn run_arg(b: &ToolBlock, _: &Env<'_>) -> Option<Arg> {
    let cmd = command(b);
    if cmd.is_empty() {
        return None;
    }
    let head = truncate(&first_line(&cmd), 160);
    Some(Arg::Text(if split_lines(&cmd).len() > 1 && !head.ends_with('…') { format!("{head} …") } else { head }))
}

fn run_badge(b: &ToolBlock, _: &Env<'_>) -> Option<String> {
    let new_tab = disp(b).and_then(|d| d.get("newTab")).map_or_else(|| truthy(b.input.get("newTab")), |v| truthy(Some(v)));
    new_tab.then(|| "nouvel onglet".to_owned())
}

fn run_title(b: &ToolBlock, _: &Env<'_>) -> Option<String> {
    let cmd = command(b);
    let cwd = dtext(b, "cwd").or_else(|| itext(b, "cwd"));
    Some(match cwd {
        Some(c) => format!("{cmd}\n\nDossier : {c}"),
        None => cmd,
    })
}

/// Code de sortie non nul, ou échec signalé par le `display`.
fn run_failed(b: &ToolBlock) -> bool {
    let Some(d) = disp(b) else { return false };
    d.get("status").and_then(Value::as_str) == Some("error") || num(d.get("exitCode")).is_some_and(|c| c != 0.0)
}

fn run_live(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock, _: Status<'_>) {
    let live = b.live_output.as_deref().map(plain).unwrap_or_default();
    let tab = tab_id(b);
    line_with_open(ui, env, Tone::Muted, &[Seg::text("Exécution dans le terminal…")], tab.as_deref());
    if !live.trim().is_empty() {
        result_block(ui, env, |ui, _| output_box(ui, "terminal-live", &live, OutputOpts::preview(8).tail().follow()));
    }
}

fn run_result(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock, _: Status<'_>) {
    let Some(d) = disp(b) else {
        let text = plain(out(b));
        if text.trim().is_empty() {
            return result_line(ui, env, Tone::Muted, &[Seg::text("Terminé")]);
        }
        return result_block(ui, env, |ui, _| output_box(ui, "terminal-out", &text, OutputOpts::preview(8).tail()));
    };
    let tab = tab_id(b);
    let status = d.get("status").and_then(Value::as_str).unwrap_or("done");
    let code = num(d.get("exitCode")).map(int);
    let duration = num(d.get("durationMs")).map(format_duration).filter(|s| !s.is_empty());
    let (tone, mut head) = match status {
        "running" => {
            let wait = num(b.input.get("timeout")).map(|s| format!(" après {} s", int(s))).unwrap_or_default();
            (Tone::Waiting, format!("Toujours en cours{wait}"))
        }
        "error" => (Tone::Danger, text_of(d, "error").map(|e| format!("Échec : {}", truncate(&first_line(&e), 160))).unwrap_or_else(|| "Échec".into())),
        _ => match code {
            Some(0) => (Tone::Ok, "Terminé (code 0)".to_owned()),
            Some(c) => (Tone::Danger, format!("Code de sortie {c}")),
            None => (Tone::Normal, "Terminé".to_owned()),
        },
    };
    head.push_str(&format!(" · onglet {}", tab_label(d)));
    if let Some(t) = duration.filter(|_| status != "running") {
        head.push_str(&format!(" · {t}"));
    }
    let mut segs = vec![Seg::Text(head)];
    if d.get("integration") == Some(&Value::Bool(false)) {
        segs.push(Seg::Colored(" · sans intégration du shell".into(), *TEXT_DIM));
    }
    line_with_open(ui, env, tone, &segs, tab.as_deref());
    let text = plain(&text_of(d, "output").unwrap_or_default());
    let truncated = truthy(d.get("truncated"));
    if !text.is_empty() || status != "running" {
        output(ui, env, "terminal-out", &text, truncated, tone == Tone::Danger);
    }
}

// ---------------------------------------------------------------------------
// TerminalRead

fn read_arg(b: &ToolBlock, _: &Env<'_>) -> Option<Arg> {
    let tab = dtext(b, "title").map(|t| quoted(&t)).or_else(|| itext(b, "tabId"));
    let lines = itext(b, "lines").filter(|l| l != "200");
    Some(Arg::Text(match (tab, lines) {
        (Some(t), Some(l)) => format!("{t}, {l} lignes"),
        (Some(t), None) => t,
        (None, Some(l)) => format!("{l} lignes"),
        (None, None) => return None,
    }))
}

fn read_result(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock, _: Status<'_>) {
    let Some(d) = disp(b) else {
        let text = plain(out(b));
        return result_block(ui, env, |ui, _| output_box(ui, "terminal-read", &text, OutputOpts::preview(6).tail()));
    };
    let tab = tab_id(b);
    let mut head = format!("Onglet {}", tab_label(d));
    let tone = if truthy(d.get("exited")) {
        head.push_str(" · shell arrêté");
        Tone::Muted
    } else if truthy(d.get("busy")) {
        if let Some(c) = text_of(d, "command") {
            head.push_str(&format!(" · en cours : {}", truncate(&first_line(&c), 80)));
        } else {
            head.push_str(" · commande en cours");
        }
        Tone::Waiting
    } else {
        if let Some(c) = num(d.get("lastExitCode")).map(int) {
            head.push_str(&format!(" · dernier code {c}"));
        }
        Tone::Normal
    };
    let mut segs = vec![Seg::Text(head)];
    if let Some(cwd) = text_of(d, "cwd") {
        segs.push(Seg::Colored(format!(" · {}", truncate(&cwd, 80)), *TEXT_DIM));
    }
    line_with_open(ui, env, tone, &segs, tab.as_deref());
    let text = plain(&text_of(d, "text").unwrap_or_default());
    let n = num(d.get("lines")).map(int).unwrap_or(split_lines(&text).len() as i64);
    if text.trim().is_empty() {
        return result_line(ui, env, Tone::Muted, &[Seg::text("Écran vide")]);
    }
    // Écran visible (programme plein écran, ou lecture d'écran demandée) : pas des lignes.
    let summary = if truthy(d.get("screen")) { "Écran lu".to_owned() } else { format!("{} lue{}", plural(n, "ligne", "lignes"), if n > 1 { "s" } else { "" }) };
    let truncated = truthy(d.get("truncated"));
    result_details(ui, env, ("terminal-read", b.id.as_str()), Tone::Normal, &summary, |ui, _| {
        let text = if truncated { format!("… (début omis)\n{text}") } else { text.clone() };
        output_box(ui, "terminal-read-text", &text, OutputOpts::in_details().tail());
    });
}

// ---------------------------------------------------------------------------
// TerminalTabs

fn action_of(b: &ToolBlock) -> String {
    dtext(b, "action").or_else(|| itext(b, "action")).unwrap_or_else(|| "list".into())
}

fn tabs_arg(b: &ToolBlock, _: &Env<'_>) -> Option<Arg> {
    let action = action_of(b);
    let detail = match action.as_str() {
        "send" => itext(b, "text").map(|t| truncate(&first_line(&t), 80)),
        "keys" => disp(b).and_then(|d| d.get("sequence")).and_then(sequence_text).or_else(|| input_keys(b)),
        "open" => itext(b, "title").or_else(|| itext(b, "shell")).or_else(|| itext(b, "cwd")),
        _ => itext(b, "tabId"),
    };
    Some(Arg::Text(match detail {
        Some(d) => format!("{action} {d}"),
        None => action,
    }))
}

fn tabs_list(d: &Map<String, Value>) -> Vec<&Map<String, Value>> {
    d.get("tabs").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_object).collect()).unwrap_or_default()
}

/// Titre d'un onglet de la liste, par son identifiant.
fn title_in(tabs: &[&Map<String, Value>], id: &str) -> Option<String> {
    tabs.iter().find(|t| t.get("tabId").and_then(Value::as_str) == Some(id)).and_then(|t| text_of(t, "title"))
}

fn tabs_result(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock, _: Status<'_>) {
    let Some(d) = disp(b) else {
        let text = first_line(out(b));
        return result_line(ui, env, Tone::Normal, &[Seg::Text(if text.trim().is_empty() { "Terminé".into() } else { truncate(&text, 200) })]);
    };
    let tabs = tabs_list(d);
    let tab = tab_id(b);
    let name = tab.as_deref().and_then(|id| title_in(&tabs, id)).map(|t| quoted(&t)).or_else(|| tab.clone()).unwrap_or_else(|| "onglet".into());
    let action = action_of(b);
    let (summary, show_tab) = match action.as_str() {
        "open" => (format!("Onglet ouvert : {name}"), true),
        "select" => (format!("Onglet affiché : {name}"), true),
        "interrupt" => (format!("Commande interrompue dans {name}"), true),
        "send" => (format!("Texte envoyé à {name}"), true),
        "keys" => (format!("Touches envoyées à {name}"), true),
        "close" => (format!("Onglet {name} fermé"), false),
        _ => (if tabs.is_empty() { "Aucun onglet ouvert".to_owned() } else { plural(tabs.len() as i64, "onglet", "onglets") }, false),
    };
    if action != "list" || tabs.is_empty() {
        let open = if show_tab { tab.as_deref() } else { None };
        line_with_open(ui, env, if tabs.is_empty() && action == "list" { Tone::Muted } else { Tone::Normal }, &[Seg::Text(summary)], open);
        // Saisie : l'écran que le modèle a vu ensuite (menu, programme plein écran…).
        let screen = plain(&text_of(d, "screen").unwrap_or_default());
        if matches!(action.as_str(), "keys" | "send") && !screen.trim().is_empty() {
            let label = if truthy(d.get("fullScreen")) { "Écran du programme après la saisie" } else { "Écran après la saisie" };
            result_details(ui, env, ("terminal-screen", b.id.as_str()), Tone::Normal, label, |ui, _| {
                output_box(ui, "terminal-screen-text", &screen, OutputOpts::in_details());
            });
        }
        return;
    }
    result_details(ui, env, ("terminal-tabs", b.id.as_str()), Tone::Normal, &summary, |ui, env| {
        stack(ui, 3.0, |ui| {
            for t in &tabs {
                let active = truthy(t.get("active"));
                let mut segs = vec![Seg::Colored(if active { "● ".into() } else { "○ ".into() }, if active { *ACCENT_HOVER } else { *MUTED }), Seg::Code(text_of(t, "tabId").unwrap_or_default()), Seg::Text(format!(" {}", tab_label(t)))];
                if let Some(s) = text_of(t, "shell") {
                    segs.push(Seg::Colored(format!(" {s}"), *TEXT_DIM));
                }
                if truthy(t.get("exited")) {
                    segs.push(Seg::Colored(" · arrêté".into(), *MUTED));
                } else if truthy(t.get("busy")) {
                    let c = text_of(t, "command").map(|c| format!(" · en cours : {}", truncate(&first_line(&c), 60))).unwrap_or_else(|| " · commande en cours".into());
                    segs.push(Seg::Colored(c, *WAIT_TEXT));
                }
                if t.get("by").and_then(Value::as_str) == Some("model") {
                    segs.push(Seg::Colored(format!(" · ouvert par {}", env.agent.name), *TEXT_DIM));
                }
                if let Some(cwd) = text_of(t, "cwd") {
                    segs.push(Seg::Colored(format!(" · {}", truncate(&cwd, 70)), *TEXT_DIM));
                }
                rich::show(ui, &segs, RichStyle::new(RESULT, TEXT, LINE));
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::env::test_env;
    use serde_json::json;

    fn block(name: &str, input: Value, display: Value, output: &str) -> ToolBlock {
        ToolBlock { name: name.into(), input, display: (!display.is_null()).then_some(display), output: Some(output.into()), ..Default::default() }
    }

    fn arg_text(r: &Renderer, b: &ToolBlock) -> String {
        match r.arg.and_then(|f| f(b, &test_env())) {
            Some(Arg::Text(t) | Arg::Mono(t)) => t,
            _ => String::new(),
        }
    }

    #[test]
    fn every_terminal_tool_has_a_renderer() {
        for n in ["TerminalRun", "TerminalRead", "TerminalTabs"] {
            assert!(renderer(n).is_some(), "{n}");
        }
        assert!(renderer("Bash").is_none());
    }

    #[test]
    fn header_arguments() {
        assert_eq!(arg_text(&RUN, &block("TerminalRun", json!({"command":"npm run dev"}), Value::Null, "")), "npm run dev");
        assert_eq!(arg_text(&RUN, &block("TerminalRun", json!({"command":"echo a\necho b"}), Value::Null, "")), "echo a …");
        assert_eq!(arg_text(&READ, &block("TerminalRead", json!({"tabId":"term-2"}), Value::Null, "")), "term-2");
        assert_eq!(arg_text(&READ, &block("TerminalRead", json!({}), json!({"title":"PowerShell"}), "")), "« PowerShell »");
        assert_eq!(arg_text(&READ, &block("TerminalRead", json!({"lines": 50}), Value::Null, "")), "50 lignes");
        assert_eq!(arg_text(&TABS, &block("TerminalTabs", json!({}), Value::Null, "")), "list");
        assert_eq!(arg_text(&TABS, &block("TerminalTabs", json!({"action":"send","text":"q\n"}), Value::Null, "")), "send q");
        assert_eq!(arg_text(&TABS, &block("TerminalTabs", json!({"action":"interrupt","tabId":"term-3"}), Value::Null, "")), "interrupt term-3");
        // Touches : suite du display, sinon celle de l'entrée.
        let d = json!({"action":"keys","tabId":"term-3","sequence":[{"key":"Down","repeat":3},{"key":"Enter"},{"text":"y"}]});
        assert_eq!(arg_text(&TABS, &block("TerminalTabs", json!({"action":"keys","keys":["Down*3","Enter","y"]}), d, "")), "keys ↓ ×3 · Entrée · « y »");
        assert_eq!(arg_text(&TABS, &block("TerminalTabs", json!({"action":"keys","keys":["Escape",":wq","Enter"]}), Value::Null, "")), "keys Escape :wq Enter");
        assert_eq!(arg_text(&TABS, &block("TerminalTabs", json!({"action":"keys","keys":"Ctrl+C"}), Value::Null, "")), "keys Ctrl+C");
    }

    #[test]
    fn key_labels() {
        assert_eq!(key_label("Down"), "↓");
        assert_eq!(key_label("Enter"), "Entrée");
        assert_eq!(key_label("Escape"), "Échap");
        assert_eq!(key_label("Shift+Tab"), "Maj+Tab");
        assert_eq!(key_label("Ctrl+C"), "Ctrl+C");
        assert_eq!(key_label("Ctrl+Shift+Up"), "Ctrl+Maj+↑");
        assert_eq!(key_label("Alt+x"), "Alt+x");
        assert_eq!(key_label("F5"), "F5");
        assert_eq!(key_label("PageDown"), "Page suiv.");
        assert_eq!(sequence_text(&json!([{"key":"Escape"},{"text":":wq\nignoré"},{"key":"Enter"}])).as_deref(), Some("Échap · « :wq » · Entrée"));
        assert_eq!(sequence_text(&json!([])), None);
        assert_eq!(sequence_text(&json!("Down")), None, "forme inattendue ignorée");
    }

    #[test]
    fn tolerant_reads() {
        let b = block("TerminalRun", json!({"command":"npm test","newTab":true}), json!({"tabId":"term-4","status":"done","exitCode":1,"output":"\u{1b}[31mFAIL\u{1b}[0m x","newTab":null}), "");
        assert!(run_failed(&b));
        assert_eq!(run_badge(&b, &test_env()), None, "newTab nul dans le display : pas de badge");
        assert_eq!(tab_id(&b).as_deref(), Some("term-4"));
        assert_eq!(plain("\u{1b}[31mFAIL\u{1b}[0m x\r\n\n"), "FAIL x");
        let b = block("TerminalRun", json!({"command":"npm run dev","newTab":true}), Value::Null, "");
        assert_eq!(run_badge(&b, &test_env()).as_deref(), Some("nouvel onglet"));
        assert!(!run_failed(&b));
        let bad = block("TerminalRead", json!({"tabId":"../x"}), Value::Null, "");
        assert_eq!(tab_id(&bad), None, "identifiant invalide jamais remonté");
        let long: String = "a".repeat(OUTPUT_MAX + 10);
        assert_eq!(plain(&long).chars().count(), OUTPUT_MAX);
    }
}
