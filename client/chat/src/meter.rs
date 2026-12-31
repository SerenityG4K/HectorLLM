//! Compteur de jetons de la discussion par rapport à la fenêtre de contexte, avec
//! un petit anneau de progression (`TokenMeter.jsx`, inspiré de LM Studio).

use egui::epaint::PathShape;
use egui::{Color32, Role, Sense, Stroke, Ui, WidgetInfo, pos2, vec2};
use hector_core::theme::*;
use hector_core::util::{format_dec, format_int};

/// Textes du compteur.
#[derive(Clone, Debug, PartialEq)]
pub struct MeterText {
    /// Fraction utilisée (0 si le contexte est inconnu).
    pub fraction: f32,
    pub strong: String,
    pub dim: String,
    pub tooltip: String,
    pub known: bool,
}

pub fn texts(tokens: i64, context: Option<i64>) -> MeterText {
    let tokens = tokens.max(0);
    match context.filter(|c| *c > 0) {
        Some(ctx) => {
            let pct = (tokens as f64 / ctx as f64).min(1.0);
            let used = format_dec(pct * 100.0, 1);
            let left = format_dec(100.0 - pct * 100.0, 1);
            MeterText {
                fraction: pct as f32,
                strong: format_int(tokens),
                dim: format!(" / {} tokens · {} %", format_int(ctx), used),
                tooltip: format!("Conversation : {} tokens / {} de contexte — {} % utilisé ({} % restant)", format_int(tokens), format_int(ctx), used, left),
                known: true,
            }
        }
        None => MeterText {
            fraction: 0.0,
            strong: format_int(tokens),
            dim: " tokens".into(),
            tooltip: format!("Conversation : {} tokens (taille de contexte inconnue)", format_int(tokens)),
            known: false,
        },
    }
}

/// Couleur de l'anneau selon le remplissage.
pub fn ring_color(fraction: f32) -> Color32 {
    if fraction < 0.7 {
        *ACCENT
    } else if fraction < 0.9 {
        *METER_WARN
    } else {
        *DANGER
    }
}

/// Forme du compteur selon la place : texte complet, pourcentage seul, anneau seul
/// (le texte complet reste dans l'infobulle et le libellé accessible).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fit {
    Full,
    Short,
    Ring,
}

/// Texte fort et texte atténué montrés pour cette forme.
fn shown(t: &MeterText, fit: Fit) -> (String, String) {
    match fit {
        Fit::Full => (t.strong.clone(), t.dim.clone()),
        Fit::Short if t.known => (format!("{} %", format_dec(t.fraction as f64 * 100.0, 1)), String::new()),
        Fit::Short => (t.strong.clone(), String::new()),
        Fit::Ring => (String::new(), String::new()),
    }
}

/// Largeur du compteur sous cette forme.
pub fn width_fit(ui: &Ui, tokens: i64, context: Option<i64>, fit: Fit) -> f32 {
    let (a, b) = shown(&texts(tokens, context), fit);
    if a.is_empty() && b.is_empty() {
        return 22.0;
    }
    let w = |s: &str, font| ui.fonts_mut(|f| f.layout_no_wrap(s.to_owned(), font, Color32::PLACEHOLDER).size().x);
    22.0 + 8.0 + w(&a, strong(12.0)) + w(&b, body(12.0))
}

/// Dessine le compteur sous cette forme.
pub fn show_fit(ui: &mut Ui, tokens: i64, context: Option<i64>, fit: Fit) {
    let t = texts(tokens, context);
    let (a, b) = shown(&t, fit);
    let strong_g = ui.fonts_mut(|f| f.layout_no_wrap(a, strong(12.0), *TEXT));
    let dim_g = ui.fonts_mut(|f| f.layout_no_wrap(b, body(12.0), *MUTED));
    let size = vec2(width_fit(ui, tokens, context, fit), 22.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::hover());
    let label = format!("{}{}", t.strong, t.dim);
    resp.widget_info(|| WidgetInfo::labeled(Role::Meter, true, &label));
    resp.on_hover_text(&t.tooltip);
    let center = pos2(rect.left() + 11.0, rect.center().y);
    let r = (22.0 - 3.0) / 2.0;
    ui.painter().circle_stroke(center, r, Stroke::new(3.0, BORDER));
    if t.known && t.fraction > 0.0 {
        // Arc depuis midi, dans le sens des aiguilles d'une montre.
        let steps = (48.0 * t.fraction).ceil().max(2.0) as usize;
        let start = -std::f32::consts::FRAC_PI_2;
        let sweep = std::f32::consts::TAU * t.fraction;
        let points = (0..=steps).map(|i| {
            let a = start + sweep * i as f32 / steps as f32;
            pos2(center.x + r * a.cos(), center.y + r * a.sin())
        });
        ui.painter().add(PathShape::line(points.collect(), Stroke::new(3.0, ring_color(t.fraction))));
    }
    let x = rect.left() + 30.0;
    let cy = rect.center().y;
    let sw = strong_g.size().x;
    ui.painter().galley(pos2(x, cy - strong_g.size().y / 2.0), strong_g, *TEXT);
    ui.painter().galley(pos2(x + sw, cy - dim_g.size().y / 2.0), dim_g, *MUTED);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn texts_follow_the_react_meter() {
        let t = texts(1234, Some(32768));
        assert_eq!(t.strong, "1\u{202F}234");
        assert_eq!(t.dim, " / 32\u{202F}768 tokens · 3,8 %");
        assert!(t.tooltip.contains("96,2 % restant"));
        let t = texts(50, None);
        assert_eq!(t.dim, " tokens");
        assert!(t.tooltip.ends_with("(taille de contexte inconnue)"));
        assert_eq!(texts(10, Some(5)).fraction, 1.0);
    }

    #[test]
    fn shorter_forms_when_space_runs_out() {
        let t = texts(230, Some(32768));
        assert_eq!(shown(&t, Fit::Full), ("230".to_owned(), " / 32\u{202F}768 tokens · 0,7 %".to_owned()));
        assert_eq!(shown(&t, Fit::Short), ("0,7 %".to_owned(), String::new()));
        assert_eq!(shown(&t, Fit::Ring), (String::new(), String::new()));
        assert_eq!(shown(&texts(42, None), Fit::Short), ("42".to_owned(), String::new()), "contexte inconnu : le nombre de jetons");
    }

    #[test]
    fn ring_turns_amber_then_red() {
        assert_eq!(ring_color(0.5), ACCENT);
        assert_eq!(ring_color(0.8), METER_WARN);
        assert_eq!(ring_color(0.95), DANGER);
    }
}
