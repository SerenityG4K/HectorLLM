//! Rangée sous la zone de saisie : bouton du modèle actif, qui ouvre le menu des modèles
//! (`hector_core::model_menu` ; un nuage signale un fournisseur cloud, les messages quittent la
//! machine), raisonnement de la discussion (niveau, conservation) et jauge de contexte.

use egui::{CursorIcon, Rect, Response, Role, Sense, Ui, WidgetInfo, pos2, vec2};
use hector_core::model_menu::short_name;
use hector_core::reasoning::{self, ButtonOut, ButtonView, Options, Setting};
use hector_core::theme::*;
use hector_core::widgets::{focus_ring, hover_wash};
use hector_core::{JsonExt, Shared, icons, providers};

use crate::meter::{self, Fit};
use crate::paint;

/// Raisonnement montré dans la rangée.
pub struct Reasoning<'a> {
    /// None : lecture des niveaux du modèle en cours.
    pub options: Option<&'a Options>,
    pub current: &'a Setting,
    pub level_label: String,
    pub preserve_label: String,
    /// Une discussion est ouverte (sinon le choix vaut pour la prochaine).
    pub has_conversation: bool,
}

const GAP: f32 = 8.0;
/// Largeur du bouton du modèle : au plus, puis tronqué jusqu'à MODEL_MIN avant que la jauge ne
/// se raccourcisse ; MODEL_FLOOR en dernier recours.
const MODEL_MAX: f32 = 340.0;
const MODEL_MIN: f32 = 130.0;
const MODEL_FLOOR: f32 = 72.0;

/// Modèle actif, lu dans les réglages.
pub struct ModelInfo {
    pub provider_label: String,
    pub model: Option<String>,
    /// Fournisseur cloud : à qui les messages sont envoyés.
    pub cloud_vendor: Option<String>,
}

/// Modèle actif et son fournisseur.
pub fn model_info(shared: &Shared) -> ModelInfo {
    let (provider_id, model) = shared.active_model();
    let provider = provider_id.as_deref().and_then(|id| shared.providers.find(id));
    ModelInfo {
        provider_label: provider.map(|p| p.str_of("label").trim()).filter(|l| !l.is_empty()).map(str::to_owned).or_else(|| provider_id.clone()).unwrap_or_default(),
        model: model.filter(|_| provider_id.is_some()),
        cloud_vendor: provider.filter(|p| providers::is_cloud(p)).map(providers::vendor),
    }
}

/// Ce que l'utilisateur a fait dans la rangée.
pub struct Out {
    /// Ouvrir ou fermer le menu des modèles.
    pub toggle_menu: bool,
    /// Bouton du modèle (le menu s'ouvre contre lui).
    pub model_rect: Rect,
    pub reasoning: ButtonOut,
}

impl Default for Out {
    fn default() -> Self {
        Out { toggle_menu: false, model_rect: Rect::NOTHING, reasoning: ButtonOut::default() }
    }
}

/// Dessine la rangée. À l'étroit, la jauge se raccourcit et le nom du modèle se tronque : rien
/// ne déborde.
pub fn show(ui: &mut Ui, info: &ModelInfo, menu_open: bool, r: &Reasoning<'_>, tokens: i64, context: Option<i64>) -> Out {
    let mut out = Out::default();
    let width = ui.available_width();
    let effort_w = if info.model.is_some() { reasoning::button_width(ui, &r.level_label) + GAP } else { 0.0 };
    let fixed = |ui: &Ui, fit| effort_w + GAP + meter::width_fit(ui, tokens, context, fit);
    let fit = [Fit::Full, Fit::Short].into_iter().find(|f| MODEL_MIN + fixed(ui, *f) <= width).unwrap_or(Fit::Ring);
    let room = (width - fixed(ui, fit)).max(MODEL_FLOOR);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        let resp = model_button(ui, info, menu_open, room.min(MODEL_MAX));
        out.toggle_menu = resp.clicked();
        out.model_rect = resp.rect;
        if info.model.is_some() {
            ui.add_space(GAP);
            let (scope_tip, foot) = if r.has_conversation {
                ("Pour cette discussion ; les prochaines reprennent ce choix.", "Vaut pour cette discussion, dès la prochaine réponse ; les nouvelles discussions reprennent votre dernier choix.")
            } else {
                ("Pour la prochaine discussion.", "Aucune discussion ouverte : ce choix vaudra pour la prochaine.")
            };
            let view = ButtonView { options: r.options, current: r.current, level_label: &r.level_label, preserve_label: &r.preserve_label, scope_tip, foot };
            out.reasoning = reasoning::button(ui, &view);
        }
        let meter_w = meter::width_fit(ui, tokens, context, fit);
        ui.add_space((ui.available_width() - meter_w).max(GAP));
        meter::show_fit(ui, tokens, context, fit);
    });
    out
}

/// Bouton du modèle : fournisseur (s'il tient) et nom court, l'identifiant entier dans
/// l'infobulle. Plat au repos : la rangée se lit comme une ligne d'état.
fn model_button(ui: &mut Ui, info: &ModelInfo, open: bool, max: f32) -> Response {
    // Avant le texte : marge, icône. Après : chevron, marge.
    const LEFT: f32 = 10.0 + 14.0 + 6.0;
    const RIGHT: f32 = 6.0 + 13.0 + 10.0;
    let room = max - LEFT - RIGHT;
    let name = match &info.model {
        Some(m) => paint::one_line(ui, short_name(m), body(13.0), TEXT, room),
        None => paint::one_line(ui, "Choisir un modèle", body(13.0), MUTED, room),
    };
    let provider = info.model.as_ref().filter(|_| !info.provider_label.is_empty()).map(|_| {
        let label = paint::one_line(ui, &info.provider_label, strong(13.0), TEXT_DIM, f32::INFINITY);
        (label, paint::one_line(ui, " · ", body(13.0), MUTED, f32::INFINITY))
    });
    // À l'étroit, le nom du modèle passe avant celui du fournisseur.
    let provider = provider.filter(|(p, dot)| p.size().x + dot.size().x + name.size().x <= room);
    let text_w = name.size().x + provider.as_ref().map_or(0.0, |(p, dot)| p.size().x + dot.size().x);
    let (rect, resp) = ui.allocate_exact_size(vec2(LEFT + text_w + RIGHT, reasoning::BUTTON_HEIGHT), Sense::click());
    let (label, mut tip) = match &info.model {
        Some(m) if info.provider_label.is_empty() => (format!("Modèle : {m}"), format!("Modèle actif : {m}")),
        Some(m) => (format!("Modèle : {} · {m}", info.provider_label), format!("Modèle actif : {} · {m}", info.provider_label)),
        None => ("Choisir un modèle".to_owned(), "Aucun modèle choisi".to_owned()),
    };
    if let Some(vendor) = &info.cloud_vendor {
        tip.push_str(&format!("\nFournisseur cloud : vos messages sont envoyés à {vendor}"));
    }
    tip.push_str("\nCliquer pour changer");
    resp.widget_info(|| WidgetInfo::selected(Role::Button, true, open, &label));
    let resp = resp.on_hover_text(tip).on_hover_cursor(CursorIcon::PointingHand);
    hover_wash(ui, &resp, rect, RADIUS_SM, resp.hovered() || open);
    let cy = rect.center().y;
    let icon = if info.cloud_vendor.is_some() { "cloud" } else { "bot" };
    icons::paint_centered(ui, pos2(rect.left() + 10.0 + 7.0, cy), 14.0, icon, TEXT_DIM);
    let mut x = rect.left() + LEFT;
    for galley in provider.into_iter().flat_map(|(p, dot)| [p, dot]).chain([name]) {
        let w = galley.size().x;
        paint::galley_left_center(ui, x, cy, galley, TEXT);
        x += w;
    }
    icons::paint_centered(ui, pos2(rect.right() - 10.0 - 6.5, cy), 13.0, "chevron-down", MUTED);
    focus_ring(ui, &resp, RADIUS_SM);
    resp
}
