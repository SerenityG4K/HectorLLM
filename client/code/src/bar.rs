//! Rangée sous la zone de saisie (avant dans l'en-tête de `CodeHeader.jsx`) : bouton du
//! modèle de la session, qui ouvre le menu des modèles (et sa section du raisonnement),
//! bouton du raisonnement (niveau, conservation : `hector_core::reasoning`) et compteur
//! de jetons ; entre les deux, un mot d'aide quand il tient.

use egui::{Align2, CursorIcon, Rect, Response, Role, Sense, Ui, WidgetInfo, pos2, vec2};
use hector_core::icons;
use hector_core::reasoning::{self, ButtonOut, ButtonView, Options, Setting};
use hector_core::theme::*;
use hector_core::widgets::{focus_ring, hover_wash};

use crate::complete::Hint;
use crate::meter;
use crate::model_menu::EffectiveModel;
use crate::paint;

/// Écart entre les éléments de la rangée.
pub const GAP: f32 = 8.0;
/// Le bouton du modèle se tronque jusqu'à cette largeur.
const MODEL_MIN: f32 = 130.0;
/// Largeur du bouton du modèle au plus.
const MODEL_MAX: f32 = 340.0;
/// En dernier recours (rangée très étroite), le bouton du modèle descend jusqu'ici.
const MODEL_FLOOR: f32 = 72.0;

/// Raisonnement de la session.
pub struct BarReasoning {
    /// None : lecture des niveaux du modèle en cours.
    pub options: Option<Options>,
    pub current: Setting,
    pub level_label: String,
    pub preserve_label: String,
}

/// Ce que la rangée doit montrer.
pub struct BarView {
    pub effective: EffectiveModel,
    pub provider_label: String,
    pub remote: bool,
    /// Libellé du modèle d'une session Claude Code.
    pub claude_label: String,
    pub menu_open: bool,
    pub tokens: i64,
    pub context: Option<i64>,
    /// None : session Claude Code (pas de réglage du raisonnement).
    pub reasoning: Option<BarReasoning>,
}

/// Ce que l'utilisateur a demandé dans la rangée.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BarOut {
    /// Ouvrir ou fermer le menu des modèles.
    pub toggle_menu: bool,
    /// Bouton du modèle (ancre du menu des modèles).
    pub model_rect: Option<Rect>,
    pub reasoning: ButtonOut,
}

/// Texte d'infobulle du bouton du modèle.
pub fn model_tooltip(v: &BarView) -> String {
    let e = &v.effective;
    if e.claude {
        return format!(
            "Moteur Claude Code · abonnement : le Claude Code officiel de cette machine, avec votre compte Claude.\nModèle : {}\nCliquer pour changer (/model)",
            v.claude_label
        );
    }
    match &e.model {
        Some(m) => format!(
            "Modèle de la session : {}{m}{}\nCliquer pour changer (/model)",
            if v.provider_label.is_empty() { String::new() } else { format!("{} · ", v.provider_label) },
            if e.is_default { " (modèle actif par défaut)" } else { "" }
        ),
        None => "Choisir le modèle de la session (/model)".into(),
    }
}

/// Morceaux du bouton du modèle : (fournisseur, modèle, « par défaut »).
fn model_parts(v: &BarView) -> (Option<String>, Option<String>, bool) {
    let e = &v.effective;
    if e.claude {
        return (Some("Claude Code".into()), Some(v.claude_label.clone()), false);
    }
    match &e.model {
        Some(m) => ((!v.provider_label.is_empty()).then(|| v.provider_label.clone()), Some(m.clone()), e.is_default),
        None => (None, None, false),
    }
}

/// Largeur du bouton du modèle, texte entier.
fn model_natural(ui: &Ui, v: &BarView) -> f32 {
    let (p, m, d) = model_parts(v);
    let mut w = 10.0 + 14.0 + 6.0;
    if let Some(p) = &p {
        w += paint::text_width(ui, p, strong(13.0)) + 6.0 + paint::text_width(ui, "·", body(13.0)) + 6.0;
    }
    w += match &m {
        Some(m) => paint::text_width(ui, m, body(13.0)),
        None => paint::text_width(ui, "Choisir un modèle", body(13.0)),
    };
    if d {
        w += 6.0 + paint::text_width(ui, "(par défaut)", body(12.0));
    }
    w + 6.0 + 13.0 + 10.0
}

/// Largeur voulue du bouton du modèle (texte entier, 340 px au plus).
fn model_width(ui: &Ui, v: &BarView) -> f32 {
    model_natural(ui, v).min(MODEL_MAX)
}

/// Largeur des éléments autres que le modèle (raisonnement, compteur sous cette forme, écarts).
fn fixed_width(ui: &Ui, v: &BarView, fit: meter::Fit) -> f32 {
    let effort = v.reasoning.as_ref().map_or(0.0, |r| reasoning::button_width(ui, &r.level_label) + GAP);
    effort + 2.0 * GAP + meter::width_fit(ui, v.tokens, v.context, fit)
}

/// Forme du compteur qui tient dans `width` à côté d'un bouton du modèle tronqué à
/// MODEL_MIN (anneau seul en dernier recours).
fn meter_fit(ui: &Ui, v: &BarView, width: f32) -> meter::Fit {
    [meter::Fit::Full, meter::Fit::Short].into_iter().find(|f| MODEL_MIN + fixed_width(ui, v, *f) <= width).unwrap_or(meter::Fit::Ring)
}

/// Mot d'aide dans la place libre `room` : entier ou absent (l'infobulle dit la suite).
pub fn hint_line(ui: &mut Ui, hint: &Hint, room: f32) {
    let g = paint::one_line(ui, &hint.text, body(12.0), MUTED, f32::INFINITY);
    if g.size().x > room {
        return;
    }
    let (rect, resp) = ui.allocate_exact_size(vec2(g.size().x, 20.0), Sense::hover());
    resp.widget_info(|| WidgetInfo::labeled(Role::Label, true, &hint.text));
    if !hint.tip.is_empty() {
        resp.on_hover_text(&hint.tip);
    }
    paint::galley_left_center(ui, rect.left(), rect.center().y, g, MUTED);
}

/// Dessine la rangée dans `width` : modèle et raisonnement à gauche, compteur à droite,
/// aide entre les deux. Le compteur se raccourcit, puis le bouton du modèle se tronque,
/// pour ne jamais déborder.
pub fn show(ui: &mut Ui, v: &BarView, width: f32, hint: &Hint) -> BarOut {
    let mut out = BarOut::default();
    let fit = meter_fit(ui, v, width);
    let fixed = fixed_width(ui, v, fit);
    let model_w = model_width(ui, v).min((width - fixed).max(MODEL_FLOOR));
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        let resp = model_button(ui, v, model_w);
        if resp.clicked() {
            out.toggle_menu = true;
        }
        out.model_rect = Some(resp.rect);
        if let Some(r) = &v.reasoning {
            ui.add_space(GAP);
            let scope_tip = "Pour cette session ; les nouvelles sessions reprennent ce choix.";
            let foot = "Vaut pour cette session, dès le prochain appel du modèle ; les nouvelles sessions reprennent votre dernier choix.";
            let view = ButtonView { options: r.options.as_ref(), current: &r.current, level_label: &r.level_label, preserve_label: &r.preserve_label, scope_tip, foot };
            out.reasoning = reasoning::button(ui, &view);
        }
        let meter_w = meter::width_fit(ui, v.tokens, v.context, fit);
        ui.add_space(GAP);
        hint_line(ui, hint, ui.available_width() - meter_w - 2.0 * GAP);
        ui.add_space((ui.available_width() - meter_w).max(GAP));
        meter::show_fit(ui, v.tokens, v.context, fit);
    });
    out
}

fn model_button(ui: &mut Ui, v: &BarView, width: f32) -> Response {
    let (provider, model, is_default) = model_parts(v);
    let (rect, resp) = ui.allocate_exact_size(vec2(width, reasoning::BUTTON_HEIGHT), Sense::click());
    let visible = match (&provider, &model) {
        (Some(p), Some(m)) => format!("{p} · {m}{}", if is_default { " (par défaut)" } else { "" }),
        (None, Some(m)) => format!("{m}{}", if is_default { " (par défaut)" } else { "" }),
        _ => "Choisir un modèle".into(),
    };
    let label = format!("Modèle de la session : {visible}");
    let open = v.menu_open;
    resp.widget_info(|| WidgetInfo::selected(Role::Button, true, open, &label));
    let resp = resp.on_hover_text(model_tooltip(v)).on_hover_cursor(CursorIcon::PointingHand);
    // Plat au repos : la rangée se lit comme une ligne d'état, pas comme des boutons.
    hover_wash(ui, &resp, rect, RADIUS_SM, resp.hovered() || open);
    let cy = rect.center().y;
    let mut x = rect.left() + 10.0;
    let icon = if v.remote || v.effective.claude { "cloud" } else { "bot" };
    icons::paint_centered(ui, pos2(x + 7.0, cy), 14.0, icon, TEXT_DIM);
    x += 14.0 + 6.0;
    let caret_x = rect.right() - 10.0 - 6.5;
    icons::paint_centered(ui, pos2(caret_x, cy), 13.0, "chevron-down", MUTED);
    let end = caret_x - 6.5 - 6.0;
    // À l'étroit, le nom du modèle passe avant celui du fournisseur (que dit l'infobulle).
    let provider = provider.filter(|_| model.is_none() || model_natural(ui, v) <= width + 0.5);
    match (&provider, &model) {
        (_, None) => {
            let g = paint::one_line(ui, "Choisir un modèle", body(13.0), MUTED, end - x);
            paint::galley_left_center(ui, x, cy, g, MUTED);
        }
        (p, Some(m)) => {
            if let Some(p) = p {
                let g = paint::one_line(ui, p, strong(13.0), TEXT_DIM, end - x);
                let w = g.size().x;
                paint::galley_left_center(ui, x, cy, g, TEXT_DIM);
                x += w + 6.0;
                ui.painter().text(pos2(x, cy), Align2::LEFT_CENTER, "·", body(13.0), *MUTED);
                x += paint::text_width(ui, "·", body(13.0)) + 6.0;
            }
            let default_w = if is_default { paint::text_width(ui, "(par défaut)", body(12.0)) + 6.0 } else { 0.0 };
            let g = paint::one_line(ui, m, body(13.0), TEXT, (end - x - default_w).max(20.0));
            let w = g.size().x;
            paint::galley_left_center(ui, x, cy, g, TEXT);
            if is_default && x + w + default_w <= end + 1.0 {
                ui.painter().text(pos2(x + w + 6.0, cy), Align2::LEFT_CENTER, "(par défaut)", body(12.0), *MUTED);
            }
        }
    }
    focus_ring(ui, &resp, RADIUS_SM);
    resp
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(effective: EffectiveModel) -> BarView {
        BarView { effective, provider_label: "LM Studio".into(), remote: false, claude_label: String::new(), menu_open: false, tokens: 0, context: None, reasoning: None }
    }

    #[test]
    fn model_tooltips() {
        let v = view(EffectiveModel { provider_id: Some("lm".into()), model: Some("qwen".into()), is_default: true, claude: false });
        assert_eq!(model_tooltip(&v), "Modèle de la session : LM Studio · qwen (modèle actif par défaut)\nCliquer pour changer (/model)");
        assert_eq!(model_parts(&v), (Some("LM Studio".into()), Some("qwen".into()), true));
        let v = view(EffectiveModel::default());
        assert_eq!(model_tooltip(&v), "Choisir le modèle de la session (/model)");
        assert_eq!(model_parts(&v), (None, None, false));
        let v = BarView { claude_label: "Opus".into(), ..view(EffectiveModel { claude: true, ..Default::default() }) };
        assert!(model_tooltip(&v).contains("Modèle : Opus"));
        assert_eq!(model_parts(&v).0.as_deref(), Some("Claude Code"));
    }
}
