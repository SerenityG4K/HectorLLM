//! Détail d'un appel `run_code` (code JavaScript exécuté dans un bac à sable par le serveur,
//! `server/utils/tools/code.js`) : code replié, ce qu'il a imprimé, sa valeur, sa durée, ou
//! l'échec en français. Les fichiers produits ont leurs cartes sous l'encart, comme ceux de
//! `create_file`. Tout est du texte : rien de ce que le code imprime n'est interprété.

use egui::{CursorIcon, Frame, Id, Label, Margin, RichText, Role, ScrollArea, Sense, Stroke, Ui, WidgetInfo, pos2, vec2};
use hector_core::markdown::{self, MdStyle};
use hector_core::theme::*;
use hector_core::util::{format_duration, plural};
use hector_core::widgets::focus_ring;
use hector_core::{JsonExt, icons, motion};
use serde_json::Value;

use super::text;

/// Code envoyé par le modèle (le serveur accepte ces noms pour l'argument).
pub fn code(event: &Value) -> Option<&str> {
    let args = event.get("arguments")?;
    ["code", "script", "js", "javascript", "source"].iter().find_map(|k| args.opt_str(k))
}

/// Durée d'exécution (« 12 ms », « 1,4 s »).
pub fn duration(ms: f64) -> String {
    if ms < 1000.0 { format!("{} ms", ms.max(0.0).round() as i64) } else { format_duration(ms / 1000.0) }
}

/// Échec en français. Le texte de `error` est écrit pour le modèle ; `run` en donne les
/// morceaux. Le message de JavaScript, lui, est montré tel quel.
pub fn failure(event: &Value) -> Option<String> {
    let raw = event.opt_str("error")?;
    let Some(run) = event.get("run").filter(|r| r.is_object()) else { return Some(raw.to_owned()) };
    if run.bool_of("python") {
        return Some("Le modèle a écrit du Python : seul le JavaScript s’exécute ici.".to_owned());
    }
    Some(match run.str_of("stopped") {
        "timeout" => format!("Code arrêté au bout de {} : il ne finissait pas.", duration(run.f64_of("durationMs").unwrap_or(0.0))),
        "memory" => "Code arrêté : il utilisait trop de mémoire.".to_owned(),
        "output" => "Code arrêté : il produisait trop de données.".to_owned(),
        "pending" => "Le code attendait une réponse qui ne vient jamais.".to_owned(),
        "" => {
            let message = run.opt_str("error").unwrap_or(raw);
            match run.f64_of("line").filter(|l| *l >= 1.0) {
                Some(line) => format!("Ligne {} : {message}", line as i64),
                None => message.to_owned(),
            }
        }
        _ => "Le code s’est arrêté sans donner de résultat.".to_owned(),
    })
}

/// Bloc Markdown du code : la clôture est plus longue que toute suite d'accents graves du code.
fn fenced(code: &str) -> String {
    let longest = code.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(longest.max(2) + 1);
    format!("{fence}javascript\n{}\n{fence}", code.trim_end())
}

pub fn detail(ui: &mut Ui, event: &Value, base: Id) {
    if let Some(code) = code(event) {
        let python = event.get("run").is_some_and(|r| r.bool_of("python"));
        folded_code(ui, code, if python { "Code" } else { "Code JavaScript" }, base.with("code"));
    }
    if let Some(e) = failure(event) {
        text(ui, &e, *DANGER);
    }
    let result = event.get("result").unwrap_or(&Value::Null);
    let run = event.get("run").unwrap_or(&Value::Null);
    if let Some(out) = result.opt_str("output").or_else(|| run.opt_str("output")).map(str::trim_end).filter(|s| !s.is_empty()) {
        block(ui, "Sortie", out, base.with("output"));
    }
    if let Some(value) = result.opt_str("result") {
        block(ui, "Résultat", value, base.with("value"));
    }
    if let Some(ms) = result.f64_of("durationMs") {
        let cut = if result.bool_of("truncated") { " · Sortie coupée : trop longue pour le modèle" } else { "" };
        ui.add(Label::new(RichText::new(format!("Exécuté en {}{cut}", duration(ms))).size(12.0).color(MUTED)).wrap());
    }
}

/// Le code, replié au départ : la réponse d'abord.
fn folded_code(ui: &mut Ui, code: &str, name: &str, id: Id) {
    let mut open: bool = ui.data(|d| d.get_temp(id).unwrap_or(false));
    let label = format!("{name} · {}", plural(code.trim_end().lines().count() as i64, "ligne", "lignes"));
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 24.0), Sense::click());
        resp.widget_info(|| WidgetInfo::selected(Role::Button, true, open, &label));
        let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
        if resp.clicked() {
            open = !open;
            ui.data_mut(|d| d.insert_temp(id, open));
        }
        let color = motion::mix(TEXT_DIM, TEXT, motion::hover(ui.ctx(), resp.id, resp.hovered()));
        let turn = motion::toward(ui.ctx(), id.with("chevron"), open, motion::BASE);
        icons::paint_rotated(ui, pos2(rect.left() + 7.0, rect.center().y), 14.0, "chevron-right", color, std::f32::consts::FRAC_PI_2 * turn);
        ui.painter().text(pos2(rect.left() + 20.0, rect.center().y), egui::Align2::LEFT_CENTER, &label, body(13.0), color);
        focus_ring(ui, &resp, RADIUS_XS);
        motion::reveal(ui, id.with("body"), open, |ui| {
            ui.add_space(6.0);
            ScrollArea::vertical().id_salt(id.with("scroll")).max_height(360.0).auto_shrink([false, true]).show(ui, |ui| {
                markdown::show(ui, &fenced(code), &MdStyle::compact(14.0));
            });
        });
    });
}

/// Texte à chasse fixe titré, borné en hauteur, sélectionnable.
fn block(ui: &mut Ui, title: &str, content: &str, id: Id) {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 4.0;
        ui.label(RichText::new(title).font(strong(12.0)).color(TEXT_DIM));
        let width = ui.available_width();
        Frame::new().fill(*CODE_BG).stroke(Stroke::new(1.0, BORDER)).corner_radius(RADIUS_SM).inner_margin(Margin::symmetric(10, 8)).show(ui, |ui| {
            ui.set_width(width - 22.0);
            ScrollArea::vertical().id_salt(id).max_height(260.0).auto_shrink([false, true]).show(ui, |ui| {
                ui.add(Label::new(RichText::new(content).font(mono(12.5)).color(TEXT)).wrap().selectable(true));
            });
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn code_is_found_under_every_accepted_name() {
        assert_eq!(code(&json!({"arguments": {"code": "1 + 1"}})), Some("1 + 1"));
        assert_eq!(code(&json!({"arguments": {"script": "2"}})), Some("2"));
        assert_eq!(code(&json!({"arguments": {}})), None);
        assert_eq!(code(&json!({})), None);
    }

    #[test]
    fn durations_are_readable() {
        assert_eq!(duration(0.4), "0 ms");
        assert_eq!(duration(12.0), "12 ms");
        assert_eq!(duration(1400.0), "1,4 s");
    }

    #[test]
    fn failures_are_told_in_french() {
        assert_eq!(failure(&json!({"status": "success"})), None);
        // Refus avant l'exécution : le texte de l'erreur, sans morceaux.
        assert_eq!(failure(&json!({"error": "put the JavaScript in \"code\""})).as_deref(), Some("put the JavaScript in \"code\""));
        let run = |run: Value| failure(&json!({"error": "for the model", "run": run})).unwrap();
        assert_eq!(run(json!({"stopped": "", "error": "TypeError: x is null", "line": 3})), "Ligne 3 : TypeError: x is null");
        assert_eq!(run(json!({"stopped": "", "error": "Error: non", "line": 0})), "Error: non");
        assert_eq!(run(json!({"stopped": "timeout", "durationMs": 20001})), "Code arrêté au bout de 20,0 s : il ne finissait pas.");
        assert_eq!(run(json!({"stopped": "memory"})), "Code arrêté : il utilisait trop de mémoire.");
        assert_eq!(run(json!({"python": true, "error": "SyntaxError: x"})), "Le modèle a écrit du Python : seul le JavaScript s’exécute ici.");
        assert_eq!(run(json!({"stopped": "crash"})), "Le code s’est arrêté sans donner de résultat.");
    }

    #[test]
    fn a_fence_in_the_code_does_not_close_the_block() {
        assert_eq!(fenced("a\n"), "```javascript\na\n```");
        assert_eq!(fenced("const s = \"```\""), "````javascript\nconst s = \"```\"\n````");
    }
}
