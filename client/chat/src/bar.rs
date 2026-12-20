//! Rangée sous la zone de saisie : modèle actif en lecture seule (modifiable dans les
//! Réglages ; un nuage signale un fournisseur cloud, les messages quittent la machine),
//! raisonnement de la discussion (niveau, conservation) et jauge de contexte.

use egui::{Role, Sense, Ui, WidgetInfo};
use hector_core::reasoning::{self, ButtonOut, ButtonView, Options, Setting};
use hector_core::theme::*;
use hector_core::{JsonExt, Shared, icons, providers};

use crate::meter;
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
        model,
        cloud_vendor: provider.filter(|p| providers::is_cloud(p)).map(providers::vendor),
    }
}

/// Dessine la rangée ; renvoie ce que l'utilisateur a fait du raisonnement.
pub fn show(ui: &mut Ui, info: &ModelInfo, r: &Reasoning<'_>, tokens: i64, context: Option<i64>) -> ButtonOut {
    let mut out = ButtonOut::default();
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = GAP;
        let meter_w = meter::width(ui, tokens, context);
        match &info.model {
            Some(model) => {
                let label = &info.provider_label;
                if let Some(vendor) = &info.cloud_vendor {
                    let tip = format!("Fournisseur cloud : vos messages sont envoyés à {vendor}");
                    let r = icons::show(ui, "cloud", 14.0, TEXT_DIM);
                    r.widget_info(|| WidgetInfo::labeled(Role::Image, true, "Fournisseur cloud"));
                    r.on_hover_text(tip);
                }
                // Le modèle se tronque pour laisser leur place au raisonnement et à la jauge.
                let effort_w = reasoning::button_width(ui, &r.level_label);
                let room = (ui.available_width() - effort_w - meter_w - 4.0 * GAP).max(80.0);
                let p = paint::one_line(ui, label, strong(13.0), TEXT_DIM, (room * 0.45).max(40.0));
                let m = paint::one_line(ui, model, body(13.0), TEXT_DIM, (room - p.size().x - 16.0).max(40.0));
                let resp = ui
                    .horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        let (rect, _) = ui.allocate_exact_size(p.size(), Sense::hover());
                        ui.painter().galley(rect.min, p, *TEXT_DIM);
                        ui.label(egui::RichText::new("·").size(13.0).color(MUTED));
                        let (rect, resp) = ui.allocate_exact_size(m.size(), Sense::hover());
                        let name = model.clone();
                        resp.widget_info(|| WidgetInfo::labeled(Role::Label, true, &name));
                        ui.painter().galley(rect.min, m, *TEXT_DIM);
                    })
                    .response;
                resp.on_hover_text(format!("Modèle actif : {label} · {model}\nModifiable dans les Réglages"));
                let (scope_tip, foot) = if r.has_conversation {
                    ("Pour cette discussion ; les prochaines reprennent ce choix.", "Vaut pour cette discussion, dès la prochaine réponse ; les nouvelles discussions reprennent votre dernier choix.")
                } else {
                    ("Pour la prochaine discussion.", "Aucune discussion ouverte : ce choix vaudra pour la prochaine.")
                };
                let view = ButtonView { options: r.options, current: r.current, level_label: &r.level_label, preserve_label: &r.preserve_label, scope_tip, foot };
                out = reasoning::button(ui, &view);
            }
            None => {
                ui.label(egui::RichText::new("Aucun modèle sélectionné — ouvrez les Réglages").size(13.0).color(MUTED));
            }
        }
        ui.add_space((ui.available_width() - meter_w - GAP).max(GAP));
        meter::show(ui, tokens, context);
    });
    out
}
