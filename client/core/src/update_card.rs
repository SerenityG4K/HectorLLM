//! Carte de mise à jour, au bas des deux barres latérales (Chat et Code) : la nouvelle
//! version et « Installer », puis l'avancement jusqu'au redémarrage. L'état et ses étapes
//! sont dans `crate::update` ; l'onglet « Mises à jour » des réglages montre les mêmes.

use egui::{Id, Label, Margin, RichText, Stroke, Ui, pos2, vec2};

use crate::shared::{Request, SettingsTab, Shared};
use crate::theme::*;
use crate::update::Stage;
use crate::widgets::{self, Btn, IconBtn};
use crate::{icons, motion};

fn height_id() -> Id {
    Id::unique("update-card-height")
}

/// Hauteur à laisser à la carte sous la liste (celle de sa dernière image, 0 sans carte).
pub fn reserved(ui: &Ui) -> f32 {
    ui.data(|d| d.get_temp(height_id())).unwrap_or(0.0)
}

/// Dessine la carte s'il y a une mise à jour à proposer ou en cours.
pub fn show(ui: &mut Ui, shared: &mut Shared) {
    let top = ui.cursor().top();
    let stage = shared.update.stage();
    let quiet = matches!(stage, Stage::None | Stage::Unsupported) || shared.update.is_hidden();
    if !quiet {
        let version = shared.update.latest().map(|l| l.version.clone()).unwrap_or_default();
        let t = motion::appear(ui.ctx(), Id::unique("update-card"), 0.0, motion::ENTER);
        motion::Entrance::rise(motion::ease::emphasized(t), t * 1.6, 10.0).show(ui, |ui| {
            egui::Frame::new().inner_margin(Margin { left: 8, right: 8, top: 4, bottom: 8 }).show(ui, |ui| {
                widgets::card().corner_radius(RADIUS_SM).inner_margin(Margin { left: 12, right: 8, top: 8, bottom: 10 }).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                    body(ui, shared, &stage, &version);
                });
            });
        });
    }
    // La liste au-dessus laisse cette place dès l'image suivante ; celle où la hauteur change
    // est refaite avant d'être montrée.
    let height = ui.cursor().top() - top;
    if (height - reserved(ui)).abs() > 0.5 {
        ui.data_mut(|d| d.insert_temp(height_id(), height));
        ui.ctx().request_discard("hauteur de la carte de mise à jour");
    }
}

fn body(ui: &mut Ui, shared: &mut Shared, stage: &Stage, version: &str) {
    let (api, ctx) = (shared.api.clone(), shared.ctx.clone());
    let failed = matches!(stage, Stage::Failed(_));
    let title = match stage {
        Stage::Downloading(Some(p)) => format!("Téléchargement… {} %", percent(*p)),
        Stage::Downloading(None) => "Téléchargement…".to_owned(),
        Stage::Verifying => "Vérification…".to_owned(),
        Stage::Extracting => "Préparation…".to_owned(),
        Stage::Waiting(_) => format!("Version {version} prête"),
        Stage::Countdown(n) => format!("Redémarrage dans {n} s"),
        Stage::Restarting => "Redémarrage…".to_owned(),
        Stage::Failed(_) => "Mise à jour impossible".to_owned(),
        Stage::Open => format!("Version {version} installée"),
        _ => format!("Version {version} disponible"),
    };
    // Titre, et de quoi masquer la carte.
    let closable = !matches!(stage, Stage::Restarting | Stage::Countdown(_));
    ui.horizontal(|ui| {
        ui.set_min_height(24.0);
        let (icon, color) = if failed { ("alert", *DANGER) } else { ("download", *ACCENT_HOVER) };
        icons::show(ui, icon, 15.0, color);
        let width = ui.available_width() - if closable { 24.0 + 6.0 } else { 0.0 };
        ui.allocate_ui_with_layout(vec2(width, 24.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
            ui.set_min_width(width);
            ui.add(Label::new(RichText::new(title).font(strong(13.5)).color(TEXT)).truncate());
        });
        if closable && IconBtn::new("x", "Plus tard").size(24.0, 13.0).show(ui).clicked() {
            shared.update.later();
        }
    });
    match stage {
        Stage::Available => {
            buttons(ui, |ui| {
                if Btn::primary("Installer").small().tooltip("Télécharge la mise à jour, la vérifie, puis rouvre HectorLLM").show(ui).clicked() {
                    shared.update.install(&ctx, &api);
                }
                if Btn::subtle("Nouveautés").small().show(ui).clicked() {
                    shared.request(Request::OpenSettings(SettingsTab::Updates));
                }
            });
        }
        Stage::Open => {
            text(ui, "Cette fenêtre est une copie plus ancienne, compilée depuis les sources.");
            buttons(ui, |ui| {
                if Btn::primary(&format!("Ouvrir la {version}")).small().show(ui).clicked() {
                    shared.update.install(&ctx, &api);
                }
            });
        }
        Stage::Downloading(p) => progress_bar(ui, *p),
        Stage::Verifying | Stage::Extracting | Stage::Restarting => progress_bar(ui, None),
        Stage::Waiting(activity) => {
            text(ui, &activity.reason());
            buttons(ui, |ui| {
                if Btn::ghost("Installer maintenant").small().tooltip("Sans attendre : ce qui travaille encore est interrompu").show(ui).clicked() {
                    shared.update.install_now();
                }
            });
        }
        Stage::Countdown(_) => {
            buttons(ui, |ui| {
                if Btn::primary("Maintenant").small().show(ui).clicked() {
                    shared.update.install_now();
                }
                if Btn::subtle("Plus tard").small().show(ui).clicked() {
                    shared.update.later();
                }
            });
        }
        Stage::Failed(e) => {
            text(ui, e);
            buttons(ui, |ui| {
                if Btn::ghost("Réessayer").small().show(ui).clicked() {
                    shared.update.install(&ctx, &api);
                }
            });
        }
        Stage::None | Stage::Unsupported => {}
    }
}

fn text(ui: &mut Ui, s: &str) {
    ui.add(Label::new(RichText::new(s).size(12.5).color(TEXT_DIM)).wrap());
}

fn buttons(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        add(ui);
    });
}

/// Avancement en pourcentage entier.
pub fn percent(p: f32) -> i64 {
    (p * 100.0).round() as i64
}

/// Barre d'avancement (`None` : durée inconnue, un reflet qui glisse).
pub fn progress_bar(ui: &mut Ui, value: Option<f32>) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width().min(420.0), 6.0), egui::Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, 3.0, *BG_ELEV_2);
    match value {
        Some(v) => {
            let w = rect.width() * v.clamp(0.0, 1.0);
            p.rect_filled(egui::Rect::from_min_size(rect.min, vec2(w.max(6.0), rect.height())), 3.0, *ACCENT);
        }
        None => {
            let time = ui.input(|i| i.time);
            let x = ((time * 0.8).fract() as f32) * (rect.width() + 120.0) - 120.0;
            let bar = egui::Rect::from_min_size(pos2(rect.left() + x, rect.top()), vec2(120.0, rect.height())).intersect(rect);
            p.rect_filled(bar, 3.0, *ACCENT);
            motion::ambient(ui.ctx());
        }
    }
    p.rect_stroke(rect, 3.0, Stroke::new(1.0, BORDER), egui::StrokeKind::Inside);
}
