//! En-tête épuré (`ChatHeader.jsx`) : badge du projet d'une discussion rattachée à un
//! projet. Le modèle actif, le raisonnement et la jauge de contexte sont sous la zone de
//! saisie (`bar.rs`).

use egui::{CornerRadius, Role, Sense, Stroke, StrokeKind, Ui, WidgetInfo, pos2, vec2};
use hector_core::icons;
use hector_core::theme::*;

use crate::paint;

/// Dessine le contenu de l'en-tête (le cadre est posé par l'appelant).
pub fn show(ui: &mut Ui, project_name: &str) {
    ui.allocate_ui_with_layout(vec2(ui.available_width(), 23.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
        project_badge(ui, project_name);
    });
}

/// Pastille « dossier + nom » d'une discussion rattachée à un projet.
fn project_badge(ui: &mut Ui, name: &str) {
    let font = strong(12.0);
    let galley = paint::one_line(ui, name, font, ACCENT_HOVER, 220.0);
    let size = vec2(10.0 + 13.0 + 5.0 + galley.size().x + 10.0, 22.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::hover());
    let n = name.to_owned();
    resp.widget_info(|| WidgetInfo::labeled(Role::Label, true, &n));
    resp.on_hover_text("Discussion rattachée à un projet (contexte partagé actif)");
    let p = ui.painter();
    p.rect(rect, CornerRadius::same(RADIUS_XS), ACCENT.gamma_multiply(0.18), Stroke::new(1.0, ACCENT), StrokeKind::Inside);
    icons::paint_centered(ui, pos2(rect.left() + 10.0 + 6.5, rect.center().y), 13.0, "folder", ACCENT_HOVER);
    paint::galley_left_center(ui, rect.left() + 10.0 + 13.0 + 5.0, rect.center().y, galley, ACCENT_HOVER);
}
