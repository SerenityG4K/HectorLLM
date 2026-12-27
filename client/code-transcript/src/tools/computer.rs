//! Contrôle de l'ordinateur (`docs/contrat-ordinateur.md` §7) : ComputerAccess (applis
//! autorisées et leur niveau), ComputerApps (fenêtres, applis, ouverture, premier plan,
//! écrans), ComputerReadScreen (arbre d'accessibilité d'une fenêtre), ComputerAction (captures
//! en vignette, clics, saisie, touches, défilement, presse-papiers).
//!
//! Lectures tolérantes du `display` de `server/utils/code/tools/computer.js` : champs absents,
//! nuls ou ajoutés ignorés ; sans `display`, la première ligne de la sortie.

use egui::{CornerRadius, CursorIcon, Image, Role, Sense, Stroke, StrokeKind, Ui, WidgetInfo};
use hector_code_model::ToolBlock;
use hector_code_model::format::{as_text, first_line, plural, truncate};
use hector_core::theme::*;
use serde_json::{Map, Value};

use super::*;
use crate::TranscriptAction;
use crate::common::*;
use crate::env::Env;
use crate::rich::Seg;
use crate::style::*;
use crate::tool::{Arg, GENERIC, Renderer, Status};

pub(crate) fn renderer(name: &str) -> Option<&'static Renderer> {
    Some(match name {
        "ComputerAccess" => &ACCESS,
        "ComputerApps" => &APPS,
        "ComputerReadScreen" => &READ_SCREEN,
        "ComputerAction" => &ACTION,
        _ => return None,
    })
}

const ACCESS: Renderer = Renderer { arg: Some(access_arg), result: access_result, waiting_text: Some("En attente de votre accord…"), ..GENERIC };
const APPS: Renderer = Renderer { arg: Some(apps_arg), result: apps_result, ..GENERIC };
const READ_SCREEN: Renderer = Renderer { arg: Some(read_arg), result: read_result, ..GENERIC };
const ACTION: Renderer = Renderer { arg: Some(action_arg), result: action_result, ..GENERIC };

// ---------------------------------------------------------------------------
// Lectures communes

fn text_of(m: &Map<String, Value>, key: &str) -> Option<String> {
    m.get(key).filter(|v| !v.is_null()).map(as_text).filter(|s| !s.is_empty())
}

fn dtext(b: &ToolBlock, key: &str) -> Option<String> {
    disp(b).and_then(|d| text_of(d, key))
}

fn itext(b: &ToolBlock, keys: &[&str]) -> Option<String> {
    pick_text(&b.input, keys).filter(|s| !s.is_empty())
}

fn quoted(s: &str, max: usize) -> String {
    format!("« {} »", truncate(s.trim(), max))
}

/// Fenêtre `{ title, exe }` : « Titre » (exe), ou l'exe seul.
fn window_text(v: Option<&Value>) -> Option<String> {
    let w = v?.as_object()?;
    let title = text_of(w, "title");
    let exe = text_of(w, "exe");
    match (title, exe) {
        (Some(t), Some(e)) => Some(format!("{} ({e})", quoted(&t, 50))),
        (Some(t), None) => Some(quoted(&t, 50)),
        (None, Some(e)) => Some(e),
        (None, None) => None,
    }
}

fn point(v: Option<&Value>) -> Option<String> {
    let a = v?.as_array()?;
    let (x, y) = (num(a.first())?, num(a.get(1))?);
    Some(format!("({}, {})", int(x), int(y)))
}

fn fallback(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock) {
    let text = first_line(out(b));
    if text.trim().is_empty() {
        result_line(ui, env, Tone::Muted, &[Seg::text("Terminé")]);
    } else {
        result_line(ui, env, Tone::Normal, &[Seg::Text(truncate(&text, 200))]);
    }
}

/// Niveau d'accès en français (`read`, `click`, `full`).
pub(crate) fn tier_label(tier: &str) -> &'static str {
    match tier {
        "read" => "lecture seule",
        "click" => "clic seulement",
        _ => "contrôle complet",
    }
}

/// Applis `[{ name, exe, tier }]` d'un display ou d'un aperçu : « Paint (contrôle complet) ».
pub(crate) fn apps_text(v: Option<&Value>) -> Vec<String> {
    v.and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_object)
                .filter_map(|o| {
                    let name = text_of(o, "name").or_else(|| text_of(o, "exe"))?;
                    Some(match text_of(o, "tier") {
                        Some(t) => format!("{name} ({})", tier_label(&t)),
                        None => name,
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

// ---------------------------------------------------------------------------
// ComputerAccess

fn access_arg(b: &ToolBlock, _: &Env<'_>) -> Option<Arg> {
    if truthy(b.input.get("list")) {
        return Some(Arg::Text("applis autorisées".into()));
    }
    let names = string_list(b.input.get("apps")).or_else(|| itext(b, &["apps"]).map(|s| vec![s]))?;
    (!names.is_empty()).then(|| Arg::Text(truncate(&names.join(", "), 80)))
}

fn access_result(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock, _: Status<'_>) {
    let Some(d) = disp(b) else { return fallback(ui, env, b) };
    if truthy(d.get("list")) {
        let granted = apps_text(d.get("granted"));
        if granted.is_empty() {
            return result_line(ui, env, Tone::Muted, &[Seg::text("Aucune appli autorisée dans cette session")]);
        }
        result_line(ui, env, Tone::Normal, &[Seg::Text(format!("Autorisées : {}", granted.join(", ")))]);
        return;
    }
    let apps = apps_text(d.get("apps"));
    let list = if apps.is_empty() { "les applis demandées".to_owned() } else { apps.join(", ") };
    match text_of(d, "decision").as_deref() {
        Some("deny") => {
            let mut segs = vec![Seg::Text(format!("Accès refusé : {list}"))];
            if let Some(f) = text_of(d, "feedback") {
                segs.push(Seg::Text(format!(" — {}", quoted(&f, 120))));
            }
            result_line(ui, env, Tone::Danger, &segs);
        }
        _ if truthy(d.get("already")) => result_line(ui, env, Tone::Normal, &[Seg::Text(format!("Déjà autorisées : {list}"))]),
        _ => result_line(ui, env, Tone::Normal, &[Seg::Text(format!("Accès accordé : {list}"))]),
    }
}

// ---------------------------------------------------------------------------
// ComputerApps

fn apps_arg(b: &ToolBlock, _: &Env<'_>) -> Option<Arg> {
    let action = itext(b, &["action"]).unwrap_or_else(|| "windows".into());
    let detail = match action.as_str() {
        "open" => itext(b, &["name", "app"]),
        "focus" => itext(b, &["window", "name", "title"]),
        "apps" => itext(b, &["query"]),
        _ => None,
    };
    Some(Arg::Text(match detail {
        Some(x) => format!("{action} {}", truncate(&x, 60)),
        None => action,
    }))
}

fn apps_result(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock, _: Status<'_>) {
    let Some(d) = disp(b) else { return fallback(ui, env, b) };
    let count = num(d.get("count")).map(int);
    let text = match text_of(d, "action").as_deref() {
        Some("windows") => match count {
            Some(0) => "Aucune fenêtre ouverte".to_owned(),
            Some(n) => plural(n, "fenêtre ouverte", "fenêtres ouvertes"),
            None => "Fenêtres ouvertes".into(),
        },
        Some("apps") => match count {
            Some(n) => plural(n, "appli installée", "applis installées"),
            None => "Applis installées".into(),
        },
        Some("open") => {
            let name = text_of(d, "name").unwrap_or_else(|| "L’appli".into());
            match window_text(d.get("window")) {
                Some(w) => format!("{name} ouverte : {w}"),
                None => format!("{name} lancée (fenêtre pas encore visible)"),
            }
        }
        Some("focus") => format!("Au premier plan : {}", window_text(d.get("window")).unwrap_or_else(|| "la fenêtre".into())),
        Some("displays") => {
            let list: Vec<String> = d
                .get("displays")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_object)
                        .map(|o| {
                            let (w, h) = (num(o.get("width")).map(int).unwrap_or(0), num(o.get("height")).map(int).unwrap_or(0));
                            let main = if truthy(o.get("primary")) { " (principal)" } else { "" };
                            format!("{} {w}×{h}{main}", text_of(o, "id").unwrap_or_default())
                        })
                        .collect()
                })
                .unwrap_or_default();
            if list.is_empty() { "Aucun écran signalé".into() } else { format!("Écrans : {}", list.join(", ")) }
        }
        _ => return fallback(ui, env, b),
    };
    result_line(ui, env, Tone::Normal, &[Seg::Text(text)]);
}

// ---------------------------------------------------------------------------
// ComputerReadScreen

fn read_arg(b: &ToolBlock, _: &Env<'_>) -> Option<Arg> {
    disp(b)
        .and_then(|d| window_text(d.get("window")))
        .or_else(|| itext(b, &["window", "app", "name", "title"]))
        .map(Arg::Text)
}

fn read_result(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock, _: Status<'_>) {
    let Some(d) = disp(b) else { return fallback(ui, env, b) };
    let count = num(d.get("count")).map(int).unwrap_or(0);
    let shown = num(d.get("shown")).map(int).unwrap_or(count);
    if count == 0 {
        return result_line(ui, env, Tone::Muted, &[Seg::text("Aucun élément accessible : capture d’écran à la place")]);
    }
    let what = if text_of(d, "filter").as_deref() == Some("all") { plural(count, "élément", "éléments") } else { plural(count, "élément interactif", "éléments interactifs") };
    let mut text = format!("{what} lus");
    if shown < count {
        text.push_str(&format!(" ({shown} montrés)"));
    }
    result_line(ui, env, Tone::Normal, &[Seg::Text(text)]);
}

// ---------------------------------------------------------------------------
// ComputerAction

fn action_of(b: &ToolBlock) -> String {
    dtext(b, "action").or_else(|| itext(b, &["action"])).unwrap_or_else(|| "screenshot".into())
}

fn action_arg(b: &ToolBlock, _: &Env<'_>) -> Option<Arg> {
    let action = action_of(b);
    let d = disp(b);
    let target = || {
        d.and_then(|d| text_of(d, "name"))
            .map(|n| quoted(&n, 50))
            .or_else(|| itext(b, &["ref"]))
            .or_else(|| point(b.input.get("coordinate")))
    };
    let detail = match action.as_str() {
        "left_click" | "right_click" | "middle_click" | "double_click" | "triple_click" | "mouse_move" => target(),
        // Texte saisi : celui du display (tronqué par le serveur).
        "type" | "set_value" => match d.and_then(|d| text_of(d, "text")) {
            Some(t) => Some(quoted(&t, 50)),
            None => pick_str(&b.input, &["text"]).map(|t| plural(t.chars().count() as i64, "caractère", "caractères")),
        },
        "key" | "hold_key" => d.and_then(|d| text_of(d, "keys")).or_else(|| itext(b, &["text"])),
        "scroll" => {
            let dir = d.and_then(|d| text_of(d, "direction")).or_else(|| itext(b, &["scroll_direction", "direction"])).unwrap_or_else(|| "down".into());
            let n = d.and_then(|d| num(d.get("amount"))).or_else(|| num(b.input.get("scroll_amount"))).map(int).unwrap_or(3);
            Some(format!("{dir} ×{n}"))
        }
        "zoom" => b.input.get("region").and_then(Value::as_array).map(|a| format!("[{}]", a.iter().map(as_text).collect::<Vec<_>>().join(", "))),
        "wait" => num(b.input.get("duration")).map(|s| format!("{s} s")),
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
        return shot(ui, env, b, d, img);
    }
    let on = |what: &str| -> String {
        match text_of(d, "name").map(|n| quoted(&n, 60)).or_else(|| point(d.get("coordinate"))) {
            Some(t) => format!("{what} sur {t}"),
            None => what.to_owned(),
        }
    };
    let text = match action.as_str() {
        "left_click" => on("Clic"),
        "right_click" => on("Clic droit"),
        "middle_click" => on("Clic du milieu"),
        "double_click" => on("Double clic"),
        "triple_click" => on("Triple clic"),
        "mouse_move" => on("Pointeur déplacé"),
        "type" => format!("Saisi {}", text_of(d, "text").map(|t| quoted(&t, 80)).unwrap_or_default()),
        "set_value" => format!("Valeur {} posée", text_of(d, "text").map(|t| quoted(&t, 80)).unwrap_or_default()),
        "key" => format!("Touches {}", text_of(d, "keys").unwrap_or_default()),
        "hold_key" => format!("Touches maintenues {}", text_of(d, "keys").unwrap_or_default()),
        "scroll" => format!(
            "Défilement {}",
            match text_of(d, "direction").as_deref() {
                Some("up") => "vers le haut",
                Some("left") => "vers la gauche",
                Some("right") => "vers la droite",
                _ => "vers le bas",
            }
        ),
        "left_click_drag" => "Glisser-déposer".into(),
        "wait" => "Attente terminée".into(),
        "cursor_position" => match point(d.get("coordinate")) {
            Some(p) => format!("Pointeur en {p}"),
            None => "Pointeur hors de la dernière capture".into(),
        },
        "read_clipboard" => match num(d.get("length")).map(int) {
            Some(0) | None => "Presse-papiers vide".into(),
            Some(n) => format!("Presse-papiers lu ({})", plural(n, "caractère", "caractères")),
        },
        "write_clipboard" => format!("Presse-papiers rempli ({})", plural(num(d.get("length")).map(int).unwrap_or(0), "caractère", "caractères")),
        other => format!("Action {other}"),
    };
    let mut segs = vec![Seg::Text(text)];
    if let Some(w) = window_text(d.get("foreground")) {
        segs.push(Seg::Text(format!(" · {w}")));
    }
    result_line(ui, env, Tone::Normal, &segs);
}

/// Capture ou zoom : vignette (clic : image complète), taille et fenêtre au premier plan.
fn shot(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock, d: &Map<String, Value>, img: &Map<String, Value>) {
    let kind = if action_of(b) == "zoom" { "Zoom" } else { "Capture" };
    let mut line = kind.to_owned();
    if let (Some(w), Some(h)) = (num(img.get("width")).map(int), num(img.get("height")).map(int)) {
        line.push_str(&format!(" {w}×{h}"));
    }
    if let Some(w) = window_text(d.get("foreground")) {
        line.push_str(&format!(" · {w}"));
    }
    result_line(ui, env, Tone::Normal, &[Seg::Text(line)]);
    let path = text_of(img, "path").filter(|_| !env.compact);
    let Some(thumb) = text_of(img, "thumb") else { return };
    let (key, bytes) = env.images.get(&thumb);
    let Some(bytes) = bytes else { return };
    let (resp, _) = indented(ui, COL, |ui| {
        let image = Image::from_bytes(format!("bytes://ct-desk/{key}.jpg"), egui::load::Bytes::Shared(bytes))
            .fit_to_original_size(1.0)
            .max_size(env.shot_size(ui.available_width()))
            .corner_radius(RADIUS_XS)
            .sense(if path.is_some() { Sense::click() } else { Sense::hover() });
        ui.add(image)
    });
    ui.painter().rect_stroke(resp.rect, CornerRadius::same(RADIUS_XS), Stroke::new(1.0, BORDER), StrokeKind::Inside);
    let label = format!("{kind} de l’écran");
    resp.widget_info(|| WidgetInfo::labeled(Role::Image, true, &label));
    if let Some(p) = path {
        let resp = resp.on_hover_cursor(CursorIcon::PointingHand).on_hover_text(format!("Ouvrir l’image complète : {p}"));
        if resp.clicked() {
            env.actions.push(TranscriptAction::OpenPath { path: p, line: None });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::env::test_env;
    use serde_json::json;

    fn block(name: &str, input: Value, display: Value) -> ToolBlock {
        ToolBlock { name: name.into(), input, display: (!display.is_null()).then_some(display), output: Some(String::new()), ..Default::default() }
    }

    fn arg_text(r: &Renderer, b: &ToolBlock) -> String {
        match r.arg.and_then(|f| f(b, &test_env())) {
            Some(Arg::Text(t) | Arg::Mono(t)) => t,
            _ => String::new(),
        }
    }

    #[test]
    fn every_computer_tool_has_a_renderer() {
        for n in ["ComputerAccess", "ComputerApps", "ComputerReadScreen", "ComputerAction"] {
            assert!(renderer(n).is_some(), "{n}");
        }
        assert!(renderer("BrowserAction").is_none());
    }

    #[test]
    fn header_arguments() {
        assert_eq!(arg_text(&ACCESS, &block("ComputerAccess", json!({"apps":["Paint","Calculatrice"]}), Value::Null)), "Paint, Calculatrice");
        assert_eq!(arg_text(&ACCESS, &block("ComputerAccess", json!({"list":true}), Value::Null)), "applis autorisées");
        assert_eq!(arg_text(&APPS, &block("ComputerApps", json!({"action":"open","name":"Paint"}), Value::Null)), "open Paint");
        assert_eq!(arg_text(&APPS, &block("ComputerApps", json!({}), Value::Null)), "windows");
        assert_eq!(arg_text(&READ_SCREEN, &block("ComputerReadScreen", json!({"app":"notepad"}), json!({"window":{"title":"Sans titre","exe":"notepad.exe"}}))), "« Sans titre » (notepad.exe)");
        assert_eq!(arg_text(&ACTION, &block("ComputerAction", json!({"action":"left_click","coordinate":[10.4,20]}), Value::Null)), "left_click (10, 20)");
        assert_eq!(arg_text(&ACTION, &block("ComputerAction", json!({"action":"left_click","ref":"ref_3"}), json!({"action":"left_click","name":"Enregistrer"}))), "left_click « Enregistrer »");
        assert_eq!(arg_text(&ACTION, &block("ComputerAction", json!({"action":"type","text":"bonjour"}), Value::Null)), "type 7 caractères");
        assert_eq!(arg_text(&ACTION, &block("ComputerAction", json!({"action":"key","text":"ctrl+s"}), json!({"action":"key","keys":"Ctrl+S"}))), "key Ctrl+S");
        assert_eq!(arg_text(&ACTION, &block("ComputerAction", json!({"action":"scroll","scroll_direction":"up","scroll_amount":5}), Value::Null)), "scroll up ×5");
        assert_eq!(arg_text(&ACTION, &block("ComputerAction", json!({}), Value::Null)), "screenshot");
    }

    #[test]
    fn tiers_and_app_lists() {
        assert_eq!(tier_label("read"), "lecture seule");
        assert_eq!(tier_label("click"), "clic seulement");
        assert_eq!(tier_label("full"), "contrôle complet");
        let v = json!([{"name":"Paint","exe":"mspaint.exe","tier":"full"},{"exe":"chrome.exe","tier":"read"},{"bad":1},3]);
        assert_eq!(apps_text(Some(&v)), vec!["Paint (contrôle complet)".to_owned(), "chrome.exe (lecture seule)".to_owned()]);
        assert!(apps_text(Some(&json!("x"))).is_empty());
        assert_eq!(window_text(Some(&json!({"exe":"code.exe"}))).as_deref(), Some("code.exe"));
        assert_eq!(window_text(Some(&json!(null))), None);
    }
}
