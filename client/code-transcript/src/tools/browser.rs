//! Navigateur intégré et serveurs de dev (contrat §2.6, §2.7 et §3.3) : BrowserNavigate,
//! BrowserReadPage, BrowserFind, BrowserAction (captures en vignette), BrowserFormInput,
//! BrowserPageText, BrowserListen, BrowserJavascript, BrowserConsole, BrowserNetwork,
//! BrowserResize, BrowserTabs, BrowserBatch (étapes imbriquées), PreviewStart/Stop/List/Logs.
//!
//! Lectures tolérantes des formes `display` du serveur (`server/utils/code/tools/browser.js`,
//! `preview.js`) : champs absents, nuls ou ajoutés ignorés ; sans `display`, la sortie texte.
//! Les adresses sont des liens vers le panneau du navigateur (`TranscriptAction::OpenUrl`).
//! Les textes saisis ne sont jamais repris des arguments (mot de passe) : seulement du
//! `display`, que le serveur masque (`••••`).

use egui::{CornerRadius, CursorIcon, Image, Role, Sense, Stroke, StrokeKind, Ui, WidgetInfo};
use hector_code_model::format::{as_text, first_line, fmt_int, format_bytes, plural, split_lines, truncate};
use hector_code_model::{ToolBlock, ToolStatus};
use hector_core::theme::*;
use serde_json::{Map, Value};

use super::agents::{children_box, live_children};
use super::files::{clock, read_range_text};
use super::*;
use crate::TranscriptAction;
use crate::common::*;
use crate::env::Env;
use crate::rich::{self, RichStyle, Seg};
use crate::style::*;
use crate::tool::{Arg, GENERIC, Renderer, Status};

pub(crate) fn renderer(name: &str) -> Option<&'static Renderer> {
    Some(match name {
        "BrowserNavigate" => &NAVIGATE,
        "BrowserReadPage" => &READ_PAGE,
        "BrowserFind" => &FIND,
        "BrowserAction" => &ACTION,
        "BrowserFormInput" => &FORM_INPUT,
        "BrowserPageText" => &PAGE_TEXT,
        "BrowserListen" => &LISTEN,
        "BrowserJavascript" => &JAVASCRIPT,
        "BrowserConsole" => &CONSOLE,
        "BrowserNetwork" => &NETWORK,
        "BrowserResize" => &RESIZE,
        "BrowserTabs" => &TABS,
        "BrowserBatch" => &BATCH,
        "PreviewStart" => &PREVIEW_START,
        "PreviewStop" => &PREVIEW_STOP,
        "PreviewList" => &PREVIEW_LIST,
        "PreviewLogs" => &PREVIEW_LOGS,
        _ => return None,
    })
}

const NAVIGATE: Renderer = Renderer { arg: Some(navigate_arg), badge: Some(headless_badge), title: Some(url_title), result: navigate_result, ..GENERIC };
const READ_PAGE: Renderer = Renderer { arg: Some(read_arg), result: read_result, ..GENERIC };
const FIND: Renderer = Renderer { arg: Some(find_arg), result: find_result, ..GENERIC };
const ACTION: Renderer = Renderer { arg: Some(action_arg), result: action_result, ..GENERIC };
const FORM_INPUT: Renderer = Renderer { arg: Some(form_arg), result: form_result, ..GENERIC };
const PAGE_TEXT: Renderer = Renderer { arg: Some(page_arg), result: page_text_result, ..GENERIC };
const LISTEN: Renderer = Renderer { arg: Some(page_arg), badge: Some(listen_range), live: Some(listen_live), result: listen_result, ..GENERIC };
const JAVASCRIPT: Renderer = Renderer { arg: Some(js_arg), mono: true, title: Some(js_title), result: js_result, result_on_error: Some(js_failed), ..GENERIC };
const CONSOLE: Renderer = Renderer { arg: Some(console_arg), result: console_result, ..GENERIC };
const NETWORK: Renderer = Renderer { arg: Some(network_arg), result: network_result, ..GENERIC };
const RESIZE: Renderer = Renderer { arg: Some(resize_arg), result: resize_result, ..GENERIC };
const TABS: Renderer = Renderer { arg: Some(tabs_arg), badge: Some(headless_badge), result: tabs_result, ..GENERIC };
const BATCH: Renderer = Renderer { arg: Some(batch_arg), body: Some(batch_body), result: batch_result, ..GENERIC };
const PREVIEW_START: Renderer = Renderer { arg: Some(preview_start_arg), result: preview_start_result, result_on_error: Some(preview_failed), ..GENERIC };
const PREVIEW_STOP: Renderer = Renderer { arg: Some(server_arg), result: preview_stop_result, ..GENERIC };
const PREVIEW_LIST: Renderer = Renderer { result: preview_list_result, ..GENERIC };
const PREVIEW_LOGS: Renderer = Renderer { arg: Some(server_arg), result: preview_logs_result, ..GENERIC };

// ---------------------------------------------------------------------------
// Lectures communes

/// Texte non vide d'un champ (nombre ou booléen compris).
fn text_of(m: &Map<String, Value>, key: &str) -> Option<String> {
    m.get(key).filter(|v| !v.is_null()).map(as_text).filter(|s| !s.is_empty())
}

fn dtext(b: &ToolBlock, key: &str) -> Option<String> {
    disp(b).and_then(|d| text_of(d, key))
}

fn itext(b: &ToolBlock, keys: &[&str]) -> Option<String> {
    pick_text(&b.input, keys).filter(|s| !s.is_empty())
}

/// Adresse courte : sans schéma ni barre finale (`https://ex.org/` → `ex.org`).
pub(crate) fn short_url(url: &str, max: usize) -> String {
    let u = url.trim();
    let lower = u.to_ascii_lowercase();
    let rest = if lower.starts_with("https://") {
        &u[8..]
    } else if lower.starts_with("http://") {
        &u[7..]
    } else {
        u
    };
    let rest = rest.strip_prefix("www.").unwrap_or(rest);
    let rest = if rest.matches('/').count() == 1 { rest.trim_end_matches('/') } else { rest };
    truncate(if rest.is_empty() { u } else { rest }, max)
}

/// Lien vers le panneau si l'adresse est web, sinon simple texte.
fn web(url: &str, text: String) -> Seg {
    let l = url.trim().to_ascii_lowercase();
    if l.starts_with("http://") || l.starts_with("https://") {
        Seg::Browse { text, href: url.trim().to_owned() }
    } else {
        Seg::Text(text)
    }
}

fn web_short(url: &str) -> Seg {
    web(url, short_url(url, 90))
}

/// Titre de page entre guillemets (« Titre »).
fn quoted(title: &str, max: usize) -> String {
    format!("« {} »", truncate(title.trim(), max))
}

/// Élément de page : `button « Envoyer »`.
fn element(role: Option<&str>, name: Option<&str>) -> String {
    let role = role.filter(|r| !r.is_empty()).unwrap_or("élément");
    match name.map(str::trim).filter(|n| !n.is_empty()) {
        Some(n) => format!("{role} {}", quoted(n, 60)),
        None => role.to_owned(),
    }
}

/// Domaine de l'adresse de la page (en-tête), si connu.
fn page_domain(b: &ToolBlock) -> Option<String> {
    let url = dtext(b, "url")?;
    let s = short_url(&url, 60);
    (!s.is_empty() && url != "about:blank").then(|| s.split('/').next().unwrap_or(&s).to_owned())
}

/// Ligne de repli : première ligne de la sortie.
fn fallback(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock) {
    let text = first_line(out(b));
    if text.trim().is_empty() {
        result_line(ui, env, Tone::Muted, &[Seg::text("Terminé")]);
    } else {
        result_line(ui, env, Tone::Normal, &[Seg::Text(truncate(&text, 200))]);
    }
}

fn headless_badge(b: &ToolBlock, _: &Env<'_>) -> Option<String> {
    (dstr(b, "backend") == Some("headless")).then(|| "sans fenêtre".to_owned())
}

fn url_title(b: &ToolBlock, _: &Env<'_>) -> Option<String> {
    dtext(b, "finalUrl").or_else(|| itext(b, &["url"]))
}

// ---------------------------------------------------------------------------
// BrowserNavigate

/// `back`, `forward`, `reload` (et leurs synonymes) en français.
fn history_word(url: &str) -> Option<&'static str> {
    Some(match url.trim().to_ascii_lowercase().as_str() {
        "back" | "previous" | "prev" => "page précédente",
        "forward" | "next" => "page suivante",
        "reload" | "refresh" => "actualiser",
        _ => return None,
    })
}

fn navigate_arg(b: &ToolBlock, _: &Env<'_>) -> Option<Arg> {
    let url = itext(b, &["url", "href"])?;
    Some(Arg::Text(history_word(&url).map(str::to_owned).unwrap_or_else(|| short_url(&url, 100))))
}

fn navigate_result(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock, _: Status<'_>) {
    let Some(d) = disp(b) else { return fallback(ui, env, b) };
    let url = text_of(d, "finalUrl").or_else(|| text_of(d, "url")).unwrap_or_default();
    let mut segs = Vec::new();
    match text_of(d, "action").as_deref() {
        Some("back") => segs.push(Seg::text("Page précédente : ")),
        Some("forward") => segs.push(Seg::text("Page suivante : ")),
        Some("reload") => segs.push(Seg::text("Page actualisée : ")),
        _ => {}
    }
    if let Some(t) = text_of(d, "title") {
        segs.push(Seg::Text(format!("{} · ", quoted(&t, 90))));
    }
    if url.is_empty() {
        segs.push(Seg::text("page vierge"));
    } else {
        segs.push(web_short(&url));
    }
    let status = num(d.get("status"));
    if let Some(s) = status.filter(|s| *s >= 400.0) {
        segs.push(Seg::Colored(format!(" · HTTP {}", int(s)), *DANGER_TEXT));
    }
    if truthy(d.get("loading")) {
        segs.push(Seg::Colored(" · chargement en cours".into(), *TEXT_DIM));
    }
    result_line(ui, env, Tone::Normal, &segs);
}

// ---------------------------------------------------------------------------
// BrowserReadPage, BrowserPageText

fn read_arg(b: &ToolBlock, _: &Env<'_>) -> Option<Arg> {
    let mut parts = Vec::new();
    if let Some(d) = page_domain(b) {
        parts.push(d);
    }
    if itext(b, &["filter"]).as_deref() == Some("interactive") {
        parts.push("éléments interactifs".into());
    }
    if let Some(r) = itext(b, &["ref_id", "refId", "ref"]) {
        parts.push(r);
    }
    (!parts.is_empty()).then(|| Arg::Text(parts.join(", ")))
}

fn read_result(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock, _: Status<'_>) {
    let Some(d) = disp(b) else { return fallback(ui, env, b) };
    let mut parts = Vec::new();
    if let Some(r) = num(d.get("refs")) {
        parts.push(plural(int(r), "élément repéré", "éléments repérés"));
    }
    if let Some(l) = num(d.get("lines")) {
        parts.push(plural(int(l), "ligne", "lignes"));
    }
    if let Some(c) = num(d.get("chars")) {
        parts.push(format!("{} caractères", fmt_int(int(c))));
    }
    let mut summary = if parts.is_empty() { "Arbre de la page lu".to_owned() } else { format!("Arbre de la page : {}", parts.join(" · ")) };
    if truthy(d.get("truncated")) {
        summary.push_str(" (tronqué)");
    }
    let text = out(b).to_owned();
    if text.trim().is_empty() {
        return result_line(ui, env, Tone::Normal, &[Seg::Text(summary)]);
    }
    result_details(ui, env, "tree", Tone::Normal, &summary, |ui, _| output_box(ui, "browser-tree", &text, OutputOpts::in_details()));
}

fn page_arg(b: &ToolBlock, _: &Env<'_>) -> Option<Arg> {
    page_domain(b).map(Arg::Text)
}

fn page_text_result(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock, _: Status<'_>) {
    let Some(d) = disp(b) else { return fallback(ui, env, b) };
    let mut summary = match text_of(d, "title") {
        Some(t) => quoted(&t, 90),
        None => "Texte de la page".into(),
    };
    if let Some(c) = num(d.get("chars")) {
        summary.push_str(&format!(" · {} caractères", fmt_int(int(c))));
    }
    if let Some(src) = text_of(d, "source") {
        let s = match src.as_str() {
            "article" => "article",
            "main" => "contenu principal",
            _ => "page entière",
        };
        summary.push_str(&format!(" ({s})"));
    }
    if truthy(d.get("truncated")) {
        summary.push_str(" · tronqué");
    }
    let text = out(b).to_owned();
    result_details(ui, env, "page-text", Tone::Normal, &summary, |ui, _| output_box(ui, "browser-text", &text, OutputOpts::in_details()));
}

// ---------------------------------------------------------------------------
// BrowserListen

fn listen_range(b: &ToolBlock, _: &Env<'_>) -> Option<String> {
    read_range_text(b)
}

/// Étape en cours : le son capté dans la page (ou son fichier chargé), puis reconnu.
fn listen_stage(b: &ToolBlock) -> Option<String> {
    let what = if dstr(b, "kind") == Some("audio") { "de l’audio" } else { "de la vidéo" };
    let step = match dstr(b, "stage")? {
        "load" => format!("Chargement {what}…"),
        "listen" => format!("Écoute {what}…"),
        "ad" => return Some("Publicité en cours : l’écoute attend la suite…".into()),
        "transcribe" => "Transcription…".into(),
        _ => return None,
    };
    let done = num(dget(b, "progress")).map(|p| int(p.clamp(0.0, 1.0) * 100.0)).filter(|p| *p > 0);
    Some(done.map_or_else(|| step.clone(), |p| format!("{step} {p} %")))
}

fn listen_live(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock, _: Status<'_>) {
    result_line(ui, env, Tone::Muted, &[Seg::Text(listen_stage(b).unwrap_or_else(|| "En cours…".into()))]);
}

/// Résumé d'une écoute : ce qui a été entendu, le passage, ce qui en est sorti.
fn listen_summary(d: &Map<String, Value>) -> String {
    let state = text_of(d, "state").unwrap_or_default();
    if state == "no_player" {
        return "Aucune vidéo ni aucun audio sur cette page".into();
    }
    let heard = !matches!(state.as_str(), "not_installed" | "unsupported");
    let what = match (truthy(d.get("live")), text_of(d, "kind").as_deref() == Some("audio"), heard) {
        (true, _, true) => "Direct écouté",
        (_, true, true) => "Audio écouté",
        (_, false, true) => "Vidéo écoutée",
        (_, true, false) => "Audio non écouté",
        (_, false, false) => "Vidéo non écoutée",
    };
    let length = num(d.get("durationMs")).map(|ms| clock(ms / 1000.0));
    let part = d.get("part").and_then(|p| num(p.get("start")).zip(num(p.get("end")))).filter(|(s, e)| heard && e > s);
    let range = match (part, length) {
        (Some((s, e)), Some(l)) => Some(format!("{}–{} sur {l}", clock(s), clock(e))),
        (Some((s, e)), None) => Some(format!("{}–{}", clock(s), clock(e))),
        (None, l) => l,
    };
    let speech = match state.as_str() {
        "ok" => Some("transcription"),
        "silent" => Some("aucune parole reconnue"),
        "no_audio" => Some("sans son"),
        "not_installed" => Some("reconnaissance vocale absente"),
        "unsupported" => Some("reconnaissance vocale indisponible ici"),
        _ => None,
    };
    [Some(what.to_owned()), text_of(d, "title").map(|t| quoted(&t, 90)), range, speech.map(str::to_owned), text_of(d, "stopped").map(|_| "écoute interrompue".to_owned())]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" · ")
}

fn listen_result(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock, _: Status<'_>) {
    let Some(d) = disp(b) else { return fallback(ui, env, b) };
    let summary = listen_summary(d);
    if text_of(d, "state").as_deref() == Some("ok") {
        let text = out(b).to_owned();
        result_details(ui, env, "listen", Tone::Normal, &summary, |ui, _| output_box(ui, "browser-listen", &text, OutputOpts::in_details()));
    } else {
        result_line(ui, env, Tone::Normal, &[Seg::Text(summary)]);
    }
    if text_of(d, "state").as_deref() == Some("not_installed") {
        result_line(ui, env, Tone::Muted, &[Seg::text("Pour écouter les vidéos, installez la reconnaissance vocale dans Réglages › Voix.")]);
    }
}

// ---------------------------------------------------------------------------
// BrowserFind

fn find_arg(b: &ToolBlock, _: &Env<'_>) -> Option<Arg> {
    itext(b, &["query", "q", "text"]).map(|q| Arg::Text(format!("\"{}\"", truncate(&q, 100))))
}

fn find_result(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock, _: Status<'_>) {
    let Some(d) = disp(b) else { return fallback(ui, env, b) };
    let matches: Vec<&Map<String, Value>> = d.get("matches").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_object).collect()).unwrap_or_default();
    let total = num(d.get("total")).map(int).unwrap_or(matches.len() as i64);
    if total == 0 && matches.is_empty() {
        return result_line(ui, env, Tone::Muted, &[Seg::text("Aucun élément trouvé")]);
    }
    let mut summary = plural(total, "élément trouvé", "éléments trouvés");
    if (matches.len() as i64) < total {
        summary.push_str(&format!(" ({} montrés)", matches.len()));
    }
    result_details(ui, env, "find", Tone::Normal, &summary, |ui, env| {
        stack(ui, 2.0, |ui| {
            for m in &matches {
                let r = text_of(m, "ref").unwrap_or_default();
                let segs = [Seg::Code(r), Seg::text(" "), Seg::Text(element(m.get("role").and_then(Value::as_str), m.get("name").and_then(Value::as_str)))];
                let (_, hit) = rich::show_hits(ui, &segs, RichStyle::new(RESULT, TEXT, LINE));
                if let Some(h) = hit {
                    env.hit(h);
                }
            }
        });
    });
}

// ---------------------------------------------------------------------------
// BrowserAction

fn action_of(b: &ToolBlock) -> String {
    dtext(b, "action").or_else(|| itext(b, &["action"])).unwrap_or_else(|| "screenshot".into())
}

fn target_name(b: &ToolBlock) -> Option<String> {
    disp(b).and_then(|d| d.get("target")).and_then(Value::as_object).and_then(|t| text_of(t, "name"))
}

/// Point `[x, y]` en texte « (x, y) ».
fn point(v: Option<&Value>) -> Option<String> {
    let a = v?.as_array()?;
    let (x, y) = (num(a.first())?, num(a.get(1))?);
    Some(format!("({}, {})", int(x), int(y)))
}

fn action_arg(b: &ToolBlock, _: &Env<'_>) -> Option<Arg> {
    let action = action_of(b);
    let d = disp(b);
    let detail = match action.as_str() {
        "left_click" | "right_click" | "double_click" | "triple_click" | "hover" | "scroll_to" => target_name(b)
            .map(|n| quoted(&n, 50))
            .or_else(|| itext(b, &["ref"]))
            .or_else(|| point(b.input.get("coordinate"))),
        // Texte saisi : celui du display (masqué pour un mot de passe), jamais celui des arguments.
        "type" => match d.and_then(|d| text_of(d, "text")) {
            Some(t) => Some(quoted(&t, 50)),
            None => pick_str(&b.input, &["text"]).map(|t| plural(t.chars().count() as i64, "caractère", "caractères")),
        },
        "key" => d.and_then(|d| text_of(d, "key")).or_else(|| itext(b, &["text"])),
        "scroll" => {
            let dir = d.and_then(|d| text_of(d, "direction")).or_else(|| itext(b, &["scroll_direction"])).unwrap_or_else(|| "down".into());
            let n = d.and_then(|d| num(d.get("amount"))).or_else(|| num(b.input.get("scroll_amount"))).map(int).unwrap_or(3);
            Some(format!("{dir} ×{n}"))
        }
        "zoom" => b.input.get("region").and_then(Value::as_array).map(|a| format!("[{}]", a.iter().map(as_text).collect::<Vec<_>>().join(", "))),
        "wait" => num(b.input.get("duration")).map(|s| format!("{} s", s)),
        "left_click_drag" => match (point(b.input.get("start_coordinate")), point(b.input.get("coordinate"))) {
            (Some(a), Some(z)) => Some(format!("{a} → {z}")),
            (None, Some(z)) => Some(format!("→ {z}")),
            _ => None,
        },
        _ => None,
    };
    Some(Arg::Text(match detail {
        Some(x) => format!("{action} {x}"),
        None => action,
    }))
}

fn action_result(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock, _: Status<'_>) {
    let Some(d) = disp(b) else { return fallback(ui, env, b) };
    let action = action_of(b);
    if let Some(img) = d.get("image").and_then(Value::as_object) {
        return shot(ui, env, b, img);
    }
    let target = target_name(b).map(|n| {
        let role = d.get("target").and_then(Value::as_object).and_then(|t| t.get("role")).and_then(Value::as_str);
        element(role, Some(&n))
    });
    let text = match action.as_str() {
        "left_click" => format!("Clic sur {}", target.unwrap_or_else(|| point(d.get("coordinate")).map(|p| format!("la page {p}")).unwrap_or_else(|| "la page".into()))),
        "right_click" => format!("Clic droit sur {}", target.unwrap_or_else(|| "la page".into())),
        "double_click" => format!("Double clic sur {}", target.unwrap_or_else(|| "la page".into())),
        "triple_click" => format!("Triple clic sur {}", target.unwrap_or_else(|| "la page".into())),
        "hover" => format!("Survol de {}", target.unwrap_or_else(|| "la page".into())),
        "scroll_to" => format!("{} amené à l’écran", target.unwrap_or_else(|| "Élément".into())),
        "type" => {
            let t = text_of(d, "text").map(|t| quoted(&t, 80)).unwrap_or_default();
            match target {
                Some(el) => format!("Saisi {t} dans {el}"),
                None => format!("Saisi {t}"),
            }
        }
        "key" => format!("Touche {}", text_of(d, "key").unwrap_or_default()),
        "scroll" => {
            let dir = match text_of(d, "direction").as_deref() {
                Some("up") => "vers le haut",
                Some("left") => "vers la gauche",
                Some("right") => "vers la droite",
                _ => "vers le bas",
            };
            format!("Défilement {dir}")
        }
        "left_click_drag" => "Glisser-déposer".into(),
        "wait" => "Attente terminée".into(),
        other => format!("Action {other}"),
    };
    let mut segs = vec![Seg::Text(text)];
    if truthy(d.get("navigated")) {
        if let Some(u) = text_of(d, "url") {
            segs.push(Seg::text(" → "));
            segs.push(web_short(&u));
        }
    }
    result_line(ui, env, Tone::Normal, &segs);
}

/// Capture : vignette (clic : image complète), taille et page.
fn shot(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock, img: &Map<String, Value>) {
    let (w, h) = (num(img.get("width")).map(int), num(img.get("height")).map(int));
    let kind = if action_of(b) == "zoom" { "Zoom" } else { "Capture" };
    let mut line = kind.to_owned();
    if let (Some(w), Some(h)) = (w, h) {
        line.push_str(&format!(" {w}×{h}"));
    }
    let mut segs = vec![Seg::Text(line)];
    if let Some(t) = dtext(b, "title") {
        segs.push(Seg::Text(format!(" · {}", quoted(&t, 80))));
    } else if let Some(u) = dtext(b, "url") {
        segs.push(Seg::text(" · "));
        segs.push(web_short(&u));
    }
    result_line(ui, env, Tone::Normal, &segs);
    let path = text_of(img, "path").filter(|_| !env.compact);
    let Some(thumb) = text_of(img, "thumb") else { return };
    let (key, bytes) = env.images.get(&thumb);
    let Some(bytes) = bytes else { return };
    let (resp, _) = indented(ui, COL, |ui| {
        let image = Image::from_bytes(format!("bytes://ct-shot/{key}.jpg"), egui::load::Bytes::Shared(bytes))
            .fit_to_original_size(1.0)
            .max_size(env.shot_size(ui.available_width()))
            .corner_radius(RADIUS_XS)
            .sense(if path.is_some() { Sense::click() } else { Sense::hover() });
        ui.add(image)
    });
    ui.painter().rect_stroke(resp.rect, CornerRadius::same(RADIUS_XS), Stroke::new(1.0, BORDER), StrokeKind::Inside);
    let label = format!("{kind} de la page");
    resp.widget_info(|| WidgetInfo::labeled(Role::Image, true, &label));
    if let Some(p) = path {
        let resp = resp.on_hover_cursor(CursorIcon::PointingHand).on_hover_text(format!("Ouvrir l’image complète : {p}"));
        if resp.clicked() {
            env.actions.push(TranscriptAction::OpenPath { path: p, line: None });
        }
    }
}

// ---------------------------------------------------------------------------
// BrowserFormInput

fn form_arg(b: &ToolBlock, _: &Env<'_>) -> Option<Arg> {
    let r = dtext(b, "ref").or_else(|| itext(b, &["ref", "element"]));
    let name = dtext(b, "name").map(|n| quoted(&n, 40));
    match (r, name) {
        (Some(r), Some(n)) => Some(Arg::Text(format!("{r} {n}"))),
        (r, n) => r.or(n).map(Arg::Text),
    }
}

fn form_result(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock, _: Status<'_>) {
    let Some(d) = disp(b) else { return fallback(ui, env, b) };
    let el = element(d.get("role").and_then(Value::as_str), d.get("name").and_then(Value::as_str));
    let value = d.get("value").filter(|v| !v.is_null());
    let text = match (text_of(d, "kind").as_deref(), value) {
        (Some("checkbox" | "radio"), Some(Value::Bool(true))) => format!("{el} cochée"),
        (Some("checkbox" | "radio"), Some(Value::Bool(false))) => format!("{el} décochée"),
        (_, Some(v)) => format!("{el} = {}", quoted(&as_text(v), 80)),
        (_, None) => format!("{el} rempli"),
    };
    result_line(ui, env, Tone::Normal, &[Seg::Text(text)]);
}

// ---------------------------------------------------------------------------
// BrowserJavascript

fn code_of(b: &ToolBlock) -> String {
    dtext(b, "code").or_else(|| itext(b, &["code", "text", "script", "expression"])).unwrap_or_default()
}

fn js_arg(b: &ToolBlock, _: &Env<'_>) -> Option<Arg> {
    let code = code_of(b);
    (!code.trim().is_empty()).then(|| Arg::Mono(truncate(&first_line(code.trim()), 100)))
}

fn js_title(b: &ToolBlock, _: &Env<'_>) -> Option<String> {
    Some(code_of(b)).filter(|c| !c.is_empty())
}

/// Échec signalé par le display (`isError` + `display.error`) : rendu du résultat.
fn js_failed(b: &ToolBlock) -> bool {
    dget(b, "error").is_some() || dstr(b, "type") == Some("error")
}

fn js_result(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock, _: Status<'_>) {
    let Some(d) = disp(b) else { return fallback(ui, env, b) };
    let code = code_of(b);
    let multi = split_lines(code.trim()).len() > 1 || code.chars().count() > 100;
    if let Some(err) = text_of(d, "error").or_else(|| (text_of(d, "type").as_deref() == Some("error")).then(|| text_of(d, "result").unwrap_or_else(|| "Erreur".into()))) {
        let head = truncate(&first_line(&err), 160);
        result_details(ui, env, "js-error", Tone::Danger, &format!("Erreur : {head}"), |ui, _| {
            pre_box(ui, "js-error", &err, PreKind::Error);
            if multi {
                code_view(ui, "js-code", &code, "javascript", 300.0);
            }
        });
        return;
    }
    let ty = text_of(d, "type").unwrap_or_default();
    let result = text_of(d, "result").unwrap_or_else(|| if ty == "undefined" { "undefined".into() } else { String::new() });
    let one_line = split_lines(result.trim()).len() <= 1 && result.chars().count() <= 120 && !multi;
    if one_line {
        let mut segs = vec![Seg::text("Résultat : "), Seg::Code(if result.is_empty() { "undefined".into() } else { result })];
        if !ty.is_empty() && ty != "undefined" {
            segs.push(Seg::Colored(format!(" ({ty})"), *TEXT_DIM));
        }
        return result_line(ui, env, Tone::Normal, &segs);
    }
    let summary = if ty.is_empty() { "Résultat".to_owned() } else { format!("Résultat ({ty})") };
    result_details(ui, env, "js-result", Tone::Normal, &summary, |ui, _| {
        output_box(ui, "js-result", &result, OutputOpts::in_details());
        if multi {
            code_view(ui, "js-code", &code, "javascript", 300.0);
        }
    });
}

// ---------------------------------------------------------------------------
// BrowserConsole, BrowserNetwork

fn console_arg(b: &ToolBlock, _: &Env<'_>) -> Option<Arg> {
    let mut parts = Vec::new();
    if truthy(b.input.get("onlyErrors")) {
        parts.push("erreurs".to_owned());
    }
    if let Some(p) = itext(b, &["pattern"]) {
        parts.push(format!("\"{}\"", truncate(&p, 40)));
    }
    (!parts.is_empty()).then(|| Arg::Text(parts.join(", ")))
}

fn level_color(level: &str) -> egui::Color32 {
    match level {
        "error" => *DANGER_TEXT,
        "warn" | "warning" => *WARN_TEXT,
        "debug" | "verbose" => *MUTED,
        _ => *TEXT,
    }
}

fn console_result(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock, _: Status<'_>) {
    let Some(d) = disp(b) else { return fallback(ui, env, b) };
    let entries: Vec<&Map<String, Value>> = d.get("entries").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_object).collect()).unwrap_or_default();
    if entries.is_empty() {
        return result_line(ui, env, Tone::Muted, &[Seg::text("Aucun message dans la console")]);
    }
    let errors = entries.iter().filter(|e| e.get("level").and_then(Value::as_str) == Some("error")).count() as i64;
    let total = num(d.get("total")).map(int).unwrap_or(entries.len() as i64).max(entries.len() as i64);
    let mut summary = plural(total, "message", "messages");
    if errors > 0 {
        summary.push_str(&format!(" dont {}", plural(errors, "erreur", "erreurs")));
    }
    let tone = if errors > 0 { Tone::Danger } else { Tone::Normal };
    result_details(ui, env, "console", tone, &summary, |ui, _| {
        stack(ui, 3.0, |ui| {
            for e in &entries {
                let level = e.get("level").and_then(Value::as_str).unwrap_or("log");
                let mut segs = vec![Seg::Colored(format!("[{level}] "), level_color(level)), Seg::Colored(truncate(&text_of(e, "text").unwrap_or_default(), 600), level_color(level))];
                let src = match (text_of(e, "url"), num(e.get("line"))) {
                    (Some(u), Some(l)) => Some(format!("{}:{}", short_url(&u, 60), int(l))),
                    (Some(u), None) => Some(short_url(&u, 60)),
                    _ => text_of(e, "source"),
                };
                if let Some(s) = src {
                    segs.push(Seg::Colored(format!("  {s}"), *TEXT_DIM));
                }
                rich::show(ui, &segs, RichStyle::new(MONO, TEXT, (MONO * 1.5).round()).mono());
            }
        });
    });
}

fn network_arg(b: &ToolBlock, _: &Env<'_>) -> Option<Arg> {
    itext(b, &["requestId"]).or_else(|| itext(b, &["urlPattern"]).map(|p| format!("\"{}\"", truncate(&p, 60)))).map(Arg::Text)
}

fn network_result(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock, _: Status<'_>) {
    let Some(d) = disp(b) else { return fallback(ui, env, b) };
    let requests: Vec<&Map<String, Value>> = d.get("requests").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_object).collect()).unwrap_or_default();
    // Corps d'une réponse (requestId donné).
    if let Some(body) = d.get("body").and_then(Value::as_object) {
        let mime = text_of(body, "mimeType").unwrap_or_else(|| "?".into());
        let mut summary = format!("Corps de la réponse ({mime})");
        if truthy(body.get("truncated")) {
            summary.push_str(" · tronqué");
        }
        let text = if truthy(body.get("base64")) { "(contenu binaire, non affiché)".to_owned() } else { text_of(body, "text").unwrap_or_default() };
        result_details(ui, env, "net-body", Tone::Normal, &summary, |ui, env| {
            for r in &requests {
                request_row(ui, env, r);
            }
            output_box(ui, "net-body", &text, OutputOpts::in_details().empty("(corps vide)"));
        });
        return;
    }
    if requests.is_empty() {
        return result_line(ui, env, Tone::Muted, &[Seg::text("Aucune requête")]);
    }
    let failed = requests.iter().filter(|r| truthy(r.get("failed")) || num(r.get("status")).is_some_and(|s| s >= 400.0)).count() as i64;
    let mut summary = plural(requests.len() as i64, "requête", "requêtes");
    if failed > 0 {
        summary.push_str(&format!(" dont {} en échec", fmt_int(failed)));
    }
    result_details(ui, env, "network", if failed > 0 { Tone::Warn } else { Tone::Normal }, &summary, |ui, env| {
        stack(ui, 3.0, |ui| {
            for r in &requests {
                request_row(ui, env, r);
            }
        });
    });
}

fn request_row(ui: &mut Ui, env: &mut Env<'_>, r: &Map<String, Value>) {
    let failed = truthy(r.get("failed"));
    let status = num(r.get("status"));
    let bad = failed || status.is_some_and(|s| s >= 400.0);
    let color = if bad { *DANGER_TEXT } else { *TEXT };
    let method = text_of(r, "method").unwrap_or_else(|| "GET".into());
    let code = if failed { "échec".to_owned() } else { status.map(|s| int(s).to_string()).unwrap_or_else(|| "…".into()) };
    let url = text_of(r, "url").unwrap_or_default();
    let mut segs = vec![Seg::Colored(format!("{method} {code} "), color), web(&url, short_url(&url, 90))];
    let mut extra = Vec::new();
    if let Some(t) = text_of(r, "type") {
        extra.push(t);
    }
    if let Some(s) = num(r.get("size")) {
        extra.push(format_bytes(s));
    }
    if let Some(ms) = num(r.get("durationMs")) {
        extra.push(format!("{} ms", fmt_int(int(ms))));
    }
    if !extra.is_empty() {
        segs.push(Seg::Colored(format!("  {}", extra.join(" · ")), *TEXT_DIM));
    }
    let (_, hit) = rich::show_hits(ui, &segs, RichStyle::new(RESULT, TEXT, LINE));
    if let Some(h) = hit {
        env.hit(h);
    }
}

// ---------------------------------------------------------------------------
// BrowserResize, BrowserTabs

fn resize_arg(b: &ToolBlock, _: &Env<'_>) -> Option<Arg> {
    if let Some(p) = itext(b, &["preset"]) {
        return Some(Arg::Text(p));
    }
    match (num(b.input.get("width")), num(b.input.get("height"))) {
        (Some(w), Some(h)) => Some(Arg::Text(format!("{}×{}", int(w), int(h)))),
        _ => itext(b, &["colorScheme"]).map(Arg::Text),
    }
}

fn resize_result(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock, _: Status<'_>) {
    let Some(d) = disp(b) else { return fallback(ui, env, b) };
    let mut parts = Vec::new();
    let desktop = text_of(d, "preset").as_deref() == Some("desktop");
    match (num(d.get("width")), num(d.get("height"))) {
        (Some(w), Some(h)) => parts.push(format!("{}×{}", int(w), int(h))),
        _ => {}
    }
    if desktop {
        parts.push("taille du panneau".into());
    } else if truthy(d.get("mobile")) {
        parts.push("mobile".into());
    }
    match text_of(d, "colorScheme").as_deref() {
        Some("dark") => parts.push("thème sombre".into()),
        Some("light") => parts.push("thème clair".into()),
        _ => {}
    }
    let text = if parts.is_empty() { "Affichage modifié".to_owned() } else { format!("Affichage : {}", parts.join(" · ")) };
    result_line(ui, env, Tone::Normal, &[Seg::Text(text)]);
}

fn tabs_arg(b: &ToolBlock, _: &Env<'_>) -> Option<Arg> {
    let action = itext(b, &["action"]).unwrap_or_else(|| "list".into());
    let detail = match action.as_str() {
        "create" => itext(b, &["url"]).map(|u| short_url(&u, 80)),
        "close" | "select" => itext(b, &["tabId"]),
        _ => None,
    };
    Some(Arg::Text(match detail {
        Some(x) => format!("{action} {x}"),
        None => action,
    }))
}

fn tabs_result(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock, _: Status<'_>) {
    let Some(d) = disp(b) else { return fallback(ui, env, b) };
    let tabs: Vec<&Map<String, Value>> = d.get("tabs").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_object).collect()).unwrap_or_default();
    let tab_id = text_of(d, "tabId");
    let find = |id: &str| tabs.iter().find(|t| t.get("tabId").and_then(Value::as_str) == Some(id)).copied();
    let summary = match text_of(d, "action").as_deref().unwrap_or("list") {
        "create" => match tab_id.as_deref().and_then(find).and_then(|t| text_of(t, "url")).filter(|u| u != "about:blank") {
            Some(u) => format!("Onglet ouvert : {}", short_url(&u, 80)),
            None => "Onglet vierge ouvert".into(),
        },
        "close" => format!("Onglet {} fermé", tab_id.clone().unwrap_or_default()).replace("  ", " "),
        "select" => format!("Onglet {} au premier plan", tab_id.clone().unwrap_or_default()).replace("  ", " "),
        _ if tabs.is_empty() => "Aucun onglet ouvert".into(),
        _ => plural(tabs.len() as i64, "onglet ouvert", "onglets ouverts"),
    };
    if tabs.is_empty() {
        return result_line(ui, env, Tone::Muted, &[Seg::Text(summary)]);
    }
    result_details(ui, env, "tabs", Tone::Normal, &summary, |ui, env| {
        stack(ui, 3.0, |ui| {
            for t in &tabs {
                let active = truthy(t.get("active"));
                let id = text_of(t, "tabId").unwrap_or_default();
                let url = text_of(t, "url").unwrap_or_default();
                let mut segs = vec![Seg::Colored(if active { "● ".into() } else { "○ ".into() }, if active { *ACCENT_HOVER } else { *MUTED }), Seg::Code(id)];
                if let Some(title) = text_of(t, "title") {
                    segs.push(Seg::Text(format!(" {}", quoted(&title, 60))));
                }
                segs.push(Seg::text(" "));
                segs.push(if url.is_empty() || url == "about:blank" { Seg::Colored("page vierge".into(), *TEXT_DIM) } else { web_short(&url) });
                let (_, hit) = rich::show_hits(ui, &segs, RichStyle::new(RESULT, TEXT, LINE));
                if let Some(h) = hit {
                    env.hit(h);
                }
            }
        });
    });
}

// ---------------------------------------------------------------------------
// BrowserBatch

fn steps_of(b: &ToolBlock) -> Vec<&Map<String, Value>> {
    dget(b, "steps").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_object).collect()).unwrap_or_default()
}

fn batch_arg(b: &ToolBlock, _: &Env<'_>) -> Option<Arg> {
    let n = b.input.get("actions").and_then(Value::as_array).map(Vec::len).unwrap_or(0);
    (n > 0).then(|| Arg::Text(plural(n as i64, "étape", "étapes")))
}

fn batch_body(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock, st: Status<'_>) {
    match st.status {
        ToolStatus::Waiting => result_line(ui, env, Tone::Waiting, &[Seg::text("En attente de votre autorisation…")]),
        ToolStatus::Running => live_children(ui, env, &b.children, "Exécution des étapes…"),
        ToolStatus::Denied => denied_result(ui, env, b),
        ToolStatus::Cancelled => cancelled_result(ui, env, b, None),
        ToolStatus::Error if disp(b).is_none() => error_result(ui, env, b),
        _ => batch_result(ui, env, b, st),
    }
}

fn batch_result(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock, _: Status<'_>) {
    let steps = steps_of(b);
    let planned = b.input.get("actions").and_then(Value::as_array).map(Vec::len).unwrap_or(steps.len());
    let stopped = truthy(dget(b, "stopped")) || steps.iter().any(|s| s.get("ok") == Some(&Value::Bool(false)));
    let done = steps.iter().filter(|s| s.get("ok") != Some(&Value::Bool(false))).count();
    let mut summary = if stopped {
        format!("Arrêt à l’étape {} sur {}", steps.len().max(1), planned.max(steps.len()))
    } else {
        format!("{} sur {}", plural(done as i64, "étape réussie", "étapes réussies"), planned.max(done))
    };
    if let Some(n) = num(dget(b, "images")).map(int).filter(|n| *n > 0) {
        summary.push_str(&format!(" · {}", plural(n, "capture", "captures")));
    }
    let tone = if stopped { Tone::Danger } else { Tone::Normal };
    if !b.children.is_empty() {
        result_details(ui, env, "batch", tone, &summary, |ui, env| children_box(ui, env, &b.children, false));
    } else if !steps.is_empty() {
        result_details(ui, env, "batch", tone, &summary, |ui, _| {
            stack(ui, 3.0, |ui| {
                for s in &steps {
                    let ok = s.get("ok") != Some(&Value::Bool(false));
                    let name = text_of(s, "name").unwrap_or_default();
                    let mut segs = vec![Seg::Colored(if ok { "✓ ".into() } else { "✗ ".into() }, if ok { *OK_TEXT } else { *DANGER_TEXT }), Seg::Text(name)];
                    if let Some(sum) = text_of(s, "summary") {
                        segs.push(Seg::Colored(format!(" ({})", truncate(&sum, 100)), *TEXT_DIM));
                    }
                    if let Some(e) = text_of(s, "error") {
                        segs.push(Seg::Colored(format!(" : {}", truncate(&first_line(&e), 200)), *DANGER_TEXT));
                    }
                    rich::show(ui, &segs, RichStyle::new(RESULT, TEXT, LINE));
                }
            });
        });
    } else {
        fallback(ui, env, b);
    }
}

// ---------------------------------------------------------------------------
// Serveurs de dev

fn preview_start_arg(b: &ToolBlock, _: &Env<'_>) -> Option<Arg> {
    itext(b, &["name"]).or_else(|| itext(b, &["url"]).map(|u| short_url(&u, 80))).map(Arg::Text)
}

fn server_arg(b: &ToolBlock, _: &Env<'_>) -> Option<Arg> {
    dtext(b, "name").map(|n| quoted(&n, 50)).or_else(|| itext(b, &["serverId"])).map(Arg::Text)
}

fn preview_failed(b: &ToolBlock) -> bool {
    dstr(b, "status") == Some("failed")
}

fn preview_start_result(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock, _: Status<'_>) {
    let Some(d) = disp(b) else { return fallback(ui, env, b) };
    let name = text_of(d, "name");
    let url = text_of(d, "url").unwrap_or_default();
    if text_of(d, "status").as_deref() == Some("failed") {
        let what = name.as_deref().map(|n| format!("Le serveur « {n} » n’a pas démarré")).unwrap_or_else(|| "Le serveur n’a pas démarré".into());
        let tail: Vec<String> = d.get("logTail").and_then(Value::as_array).map(|a| a.iter().map(as_text).collect()).unwrap_or_default();
        if tail.is_empty() {
            return result_line(ui, env, Tone::Danger, &[Seg::Text(what)]);
        }
        let text = tail.join("\n");
        return result_details(ui, env, "preview-failed", Tone::Danger, &what, |ui, _| output_box(ui, "preview-tail", &text, OutputOpts::in_details().danger(true)));
    }
    // Mode « url » : simple ouverture dans le navigateur (champs du serveur nuls).
    let Some(name) = name else {
        return result_line(ui, env, Tone::Normal, &[Seg::text("Ouvert dans le navigateur : "), web_short(&url)]);
    };
    let reused = truthy(d.get("reused"));
    let mut segs = vec![Seg::Text(format!("Serveur « {} » {} : ", truncate(&name, 60), if reused { "déjà lancé" } else { "prêt" })), web_short(&url)];
    if let Some(pid) = num(d.get("pid")) {
        segs.push(Seg::Colored(format!(" · pid {}", int(pid)), *TEXT_DIM));
    }
    if d.get("tabId").is_some_and(Value::is_null) {
        segs.push(Seg::Colored(" · page non ouverte".into(), *WARN_TEXT));
    }
    result_line(ui, env, Tone::Normal, &segs);
}

fn preview_stop_result(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock, _: Status<'_>) {
    let Some(d) = disp(b) else { return fallback(ui, env, b) };
    let name = text_of(d, "name").or_else(|| text_of(d, "serverId")).unwrap_or_else(|| "?".into());
    if truthy(d.get("stopped")) {
        result_line(ui, env, Tone::Normal, &[Seg::Text(format!("Serveur « {name} » arrêté"))]);
    } else {
        result_line(ui, env, Tone::Muted, &[Seg::Text(format!("Le serveur « {name} » ne tournait plus"))]);
    }
}

fn server_status(s: &str) -> (&'static str, Tone) {
    match s {
        "running" => ("en marche", Tone::Ok),
        "failed" => ("en échec", Tone::Danger),
        "starting" => ("démarrage", Tone::Waiting),
        _ => ("arrêté", Tone::Muted),
    }
}

fn preview_list_result(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock, _: Status<'_>) {
    let Some(d) = disp(b) else { return fallback(ui, env, b) };
    let servers: Vec<&Map<String, Value>> = d.get("servers").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_object).collect()).unwrap_or_default();
    let configs: Vec<String> = d.get("configurations").and_then(Value::as_array).map(|a| a.iter().map(as_text).filter(|s| !s.is_empty()).collect()).unwrap_or_default();
    let running = servers.iter().filter(|s| s.get("status").and_then(Value::as_str) == Some("running")).count() as i64;
    let mut summary = if servers.is_empty() { "Aucun serveur de dev lancé".to_owned() } else { format!("{} dont {} en marche", plural(servers.len() as i64, "serveur", "serveurs"), fmt_int(running)) };
    if !configs.is_empty() {
        summary.push_str(&format!(" · {}", plural(configs.len() as i64, "configuration", "configurations")));
    }
    if servers.is_empty() && configs.is_empty() {
        return result_line(ui, env, Tone::Muted, &[Seg::Text(summary)]);
    }
    result_details(ui, env, "preview-list", Tone::Normal, &summary, |ui, env| {
        stack(ui, 3.0, |ui| {
            for s in &servers {
                let (label, tone) = server_status(s.get("status").and_then(Value::as_str).unwrap_or(""));
                let url = text_of(s, "url").unwrap_or_default();
                let mut segs = vec![Seg::Code(text_of(s, "serverId").unwrap_or_default()), Seg::Text(format!(" « {} » ", text_of(s, "name").unwrap_or_default())), Seg::Colored(format!("{label} "), tone.color()), web_short(&url)];
                if let Some(pid) = num(s.get("pid")) {
                    segs.push(Seg::Colored(format!(" · pid {}", int(pid)), *TEXT_DIM));
                }
                let (_, hit) = rich::show_hits(ui, &segs, RichStyle::new(RESULT, TEXT, LINE));
                if let Some(h) = hit {
                    env.hit(h);
                }
            }
            if !configs.is_empty() {
                let text = format!("Configurations : {}", configs.join(", "));
                rich::show(ui, &[Seg::Colored(text, *TEXT_DIM)], RichStyle::new(RESULT, TEXT, LINE));
            }
        });
    });
}

fn preview_logs_result(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock, _: Status<'_>) {
    let Some(d) = disp(b) else { return fallback(ui, env, b) };
    let lines: Vec<String> = d.get("lines").and_then(Value::as_array).map(|a| a.iter().map(as_text).collect()).unwrap_or_default();
    let total = num(d.get("total")).map(int).unwrap_or(lines.len() as i64);
    if lines.is_empty() {
        let what = if truthy(d.get("filtered")) { "Aucune ligne ne correspond" } else { "Aucune sortie pour l’instant" };
        return result_line(ui, env, Tone::Muted, &[Seg::text(what)]);
    }
    let mut summary = format!("{} sur {}", plural(lines.len() as i64, "ligne", "lignes"), fmt_int(total));
    if truthy(d.get("filtered")) {
        summary.push_str(" (filtrées)");
    }
    let text = lines.join("\n");
    result_details(ui, env, "preview-logs", Tone::Normal, &summary, |ui, _| output_box(ui, "preview-logs", &text, OutputOpts::in_details().tail()));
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
    fn every_browser_and_preview_tool_has_a_renderer() {
        for n in ["BrowserNavigate", "BrowserReadPage", "BrowserFind", "BrowserAction", "BrowserFormInput", "BrowserPageText", "BrowserListen", "BrowserJavascript", "BrowserConsole", "BrowserNetwork", "BrowserResize", "BrowserTabs", "BrowserBatch", "PreviewStart", "PreviewStop", "PreviewList", "PreviewLogs"] {
            assert!(renderer(n).is_some(), "{n}");
        }
        assert!(renderer("WebFetch").is_none());
    }

    #[test]
    fn short_addresses() {
        assert_eq!(short_url("https://example.com/", 80), "example.com");
        assert_eq!(short_url("https://www.example.com/a/b?c=1", 80), "example.com/a/b?c=1");
        assert_eq!(short_url("http://localhost:5173/", 80), "localhost:5173");
        assert_eq!(short_url("about:blank", 80), "about:blank");
    }

    #[test]
    fn header_arguments() {
        assert_eq!(arg_text(&NAVIGATE, &block("BrowserNavigate", json!({"url":"https://example.com/"}), Value::Null, "")), "example.com");
        assert_eq!(arg_text(&NAVIGATE, &block("BrowserNavigate", json!({"url":"back"}), Value::Null, "")), "page précédente");
        let click = block("BrowserAction", json!({"action":"left_click","ref":"ref_3"}), json!({"action":"left_click","target":{"role":"button","name":"Envoyer"}}), "");
        assert_eq!(arg_text(&ACTION, &click), "left_click « Envoyer »");
        // Mot de passe : le texte saisi n'est jamais repris des arguments.
        let typed = block("BrowserAction", json!({"action":"type","text":"secret123"}), json!({"action":"type","text":"••••"}), "");
        assert_eq!(arg_text(&ACTION, &typed), "type « •••• »");
        let running = block("BrowserAction", json!({"action":"type","text":"secret123"}), Value::Null, "");
        assert_eq!(arg_text(&ACTION, &running), "type 9 caractères");
        assert_eq!(arg_text(&ACTION, &block("BrowserAction", json!({}), Value::Null, "")), "screenshot");
        assert_eq!(arg_text(&FIND, &block("BrowserFind", json!({"query":"bouton envoyer"}), Value::Null, "")), "\"bouton envoyer\"");
        assert_eq!(arg_text(&BATCH, &block("BrowserBatch", json!({"actions":[{},{},{}]}), Value::Null, "")), "3 étapes");
        assert_eq!(arg_text(&TABS, &block("BrowserTabs", json!({"action":"create","url":"https://ex.org/x"}), Value::Null, "")), "create ex.org/x");
        assert_eq!(arg_text(&PREVIEW_START, &block("PreviewStart", json!({"name":"web"}), Value::Null, "")), "web");
        assert_eq!(arg_text(&JAVASCRIPT, &block("BrowserJavascript", json!({"code":"document.title\n// x"}), Value::Null, "")), "document.title");
    }

    #[test]
    fn listening() {
        let stage = |d: Value| listen_stage(&block("BrowserListen", json!({}), d, ""));
        assert_eq!(stage(json!({"kind":"video","stage":"listen","progress":0.456})).as_deref(), Some("Écoute de la vidéo… 45 %"));
        assert_eq!(stage(json!({"kind":"audio","stage":"load","progress":null})).as_deref(), Some("Chargement de l’audio…"));
        assert_eq!(stage(json!({"kind":"video","stage":"ad"})).as_deref(), Some("Publicité en cours : l’écoute attend la suite…"));
        assert_eq!(stage(json!({"kind":"video","state":"ok"})), None);
        let summary = |d: Value| listen_summary(d.as_object().unwrap());
        assert_eq!(summary(json!({"kind":"video","title":"Recette","state":"ok","durationMs":151264,"part":null})), "Vidéo écoutée · « Recette » · 2:31 · transcription");
        assert_eq!(summary(json!({"kind":"video","title":"","state":"silent","durationMs":3725000,"part":{"start":60,"end":210.4},"stopped":"paused"})), "Vidéo écoutée · 1:00–3:30 sur 1:02:05 · aucune parole reconnue · écoute interrompue");
        assert_eq!(summary(json!({"kind":"audio","title":"Radio","state":"ok","live":true,"durationMs":null,"part":{"start":0,"end":60}})), "Direct écouté · « Radio » · 0:00–1:00 · transcription");
        assert_eq!(summary(json!({"kind":"audio","state":"not_installed","durationMs":35000,"part":{"start":0,"end":0}})), "Audio non écouté · 0:35 · reconnaissance vocale absente");
        assert_eq!(summary(json!({"tabId":"t1","state":"no_player"})), "Aucune vidéo ni aucun audio sur cette page");
        assert_eq!(listen_range(&block("BrowserListen", json!({"time":"12:30-"}), Value::Null, ""), &test_env()).as_deref(), Some("dès 12:30"));
    }

    #[test]
    fn tolerant_reads() {
        // Champs nuls du mode « url » de PreviewStart, erreur JavaScript signalée par le display.
        let b = block("PreviewStart", json!({"url":"http://localhost:3000"}), json!({"serverId":null,"name":null,"command":null,"url":"http://localhost:3000","port":null,"pid":null,"tabId":"t1","reused":false,"status":"running"}), "");
        assert!(disp(&b).and_then(|d| text_of(d, "name")).is_none());
        assert!(!preview_failed(&b));
        let js = block("BrowserJavascript", json!({"code":"x()"}), json!({"tabId":"t1","code":"x()","result":null,"type":"error","error":"ReferenceError: x is not defined"}), "");
        assert!(js_failed(&js));
        assert_eq!(headless_badge(&block("BrowserNavigate", json!({}), json!({"backend":"headless"}), ""), &test_env()).as_deref(), Some("sans fenêtre"));
        assert_eq!(element(Some("button"), Some(" Envoyer ")), "button « Envoyer »");
        assert_eq!(element(None, None), "élément");
    }
}
