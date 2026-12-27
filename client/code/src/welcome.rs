//! Accueil du mode Code sans session ouverte (`CodeEmpty` de `CodeWorkspace.jsx`) :
//! présentation, « Ouvrir un dossier », dossiers récents, raccourcis utiles.
//!
//! Mouvement : Hector Buddy grimpe sur son îlot (la touche du logo se relève quand il est
//! masqué), le titre monte lettre à lettre, puis chaque bloc arrive en fondu, juste après le
//! précédent.

use egui::{CornerRadius, Frame, Margin, Rect, RichText, ScrollArea, Sense, Stroke, Ui, pos2, vec2};
use hector_core::buddy;
use hector_core::theme::*;
use hector_core::widgets::{self, Btn};
use hector_core::motion::{self, Entrance};
use hector_core::icons;

use crate::new_session::recent_item;
use crate::paint::{self, Part};

/// Ce que l'utilisateur a demandé sur l'accueil.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WelcomeAction {
    New,
    /// Nouvelle session sans dossier.
    NewScratch,
    OpenDir(String),
    OpenSettings,
}

pub const LEAD: &str = "Un agent de programmation qui travaille dans vos dossiers avec le modèle de votre choix : il explore le code, le modifie, lance les commandes et vérifie son travail, en vous demandant l’autorisation quand il le faut.";

pub fn show(ui: &mut Ui, recent: &[String], has_model: bool, sessions: usize) -> Vec<WelcomeAction> {
    let mut out = Vec::new();
    let top = (ui.available_height() * 0.10).max(24.0);
    ScrollArea::vertical().id_salt("code-welcome").auto_shrink([false, false]).show(ui, |ui| {
        let avail = ui.available_width();
        let col = (avail - 48.0).clamp(240.0, 520.0);
        ui.add_space(top);
        ui.horizontal_top(|ui| {
            ui.add_space(((avail - col) / 2.0).max(0.0));
            ui.vertical(|ui| {
                ui.set_width(col);
                ui.spacing_mut().item_spacing.y = 14.0;
                ui.vertical_centered(|ui| {
                    ui.spacing_mut().item_spacing.y = 14.0;
                    // Hector Buddy sur son îlot ; la touche du logo quand il est masqué.
                    if !buddy::hero(ui, egui::Id::unique("code-welcome-buddy"), buddy::HERO, &buddy::Scene::default()) {
                        logo(ui);
                    }
                    let title = motion::cascade(ui, egui::Id::unique("code-welcome-title"), "Hector Code", heavy(30.0), |i, n| ACCENT_HOVER.lerp_to_gamma(*TEXT, i as f32 / (n.max(2) - 1) as f32), 0.06);
                    title.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Heading, true, "Hector Code"));
                    stage(ui, 0, |ui| {
                        ui.add(egui::Label::new(RichText::new(LEAD).size(14.5).color(TEXT_DIM).line_height(Some(23.0))).wrap().halign(egui::Align::Center));
                    });
                    stage(ui, 1, |ui| {
                        ui.allocate_ui_with_layout(vec2(2.0 * 190.0 + 10.0, 34.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            ui.spacing_mut().item_spacing.x = 10.0;
                            if Btn::primary("Ouvrir un dossier").icon("folder-open").min_width(190.0).show(ui).clicked() {
                                out.push(WelcomeAction::New);
                            }
                            let tip = "Une session qui travaille dans un espace vide, à elle seule (effacé avec elle) : pour une question, un essai, un script jetable";
                            if Btn::ghost("Session sans dossier").icon("folder-dashed").min_width(190.0).tooltip(tip).show(ui).clicked() {
                                out.push(WelcomeAction::NewScratch);
                            }
                        });
                    });
                    if !has_model {
                        stage(ui, 2, |ui| no_model(ui, &mut out));
                    }
                });
                if !recent.is_empty() {
                    stage(ui, 3, |ui| ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 6.0;
                        widgets::field_label(ui, "Dossiers récents");
                        ui.spacing_mut().item_spacing.y = 2.0;
                        for d in recent.iter().take(6) {
                            if recent_item(ui, d, false, true, d).clicked() {
                                out.push(WelcomeAction::OpenDir(d.clone()));
                            }
                        }
                    }));
                }
                stage(ui, 4, tips);
                if sessions > 0 {
                    ui.vertical_centered(|ui| {
                        ui.label(RichText::new("Ou reprenez une session dans la barre latérale.").size(13.0).color(MUTED));
                    });
                }
                ui.add_space(24.0);
            });
        });
    });
    out
}

/// Bloc de l'accueil qui arrive à son tour (`rank`) : fondu et montée.
fn stage<R>(ui: &mut Ui, rank: usize, add: impl FnOnce(&mut Ui) -> R) -> R {
    let t = motion::appear(ui.ctx(), egui::Id::unique(("code-welcome-stage", rank)), 0.12 + 0.04 * rank as f32, motion::ENTER);
    Entrance::rise(motion::ease::emphasized(t), (t * 1.8).min(1.0), 8.0).show(ui, add)
}

/// Logo : une grosse touche, la forme de tous les boutons de l'application. Elle apparaît
/// enfoncée et se relève.
fn logo(ui: &mut Ui) {
    const EDGE: f32 = 5.0;
    let (rect, _) = ui.allocate_exact_size(vec2(60.0, 60.0 + EDGE), Sense::hover());
    let t = motion::appear(ui.ctx(), egui::Id::unique("code-welcome-logo"), 0.04, motion::ENTER);
    let up = motion::firm(t);
    let r = CornerRadius::same(RADIUS_LG);
    let face = Rect::from_min_size(rect.min, vec2(60.0, 60.0)).translate(vec2(0.0, EDGE * (1.0 - up)));
    let p = ui.painter();
    p.add(Elevation::Raised.shadow().as_shape(rect, r));
    p.rect_filled(Rect::from_min_max(pos2(rect.left(), rect.center().y), rect.max), r, ACCENT_EDGE);
    p.rect_filled(face, r, ACCENT);
    p.hline(face.left() + 9.0..=face.right() - 9.0, face.top() + 0.5, Stroke::new(1.0, SHEEN));
    icons::paint_centered(ui, face.center(), 30.0, "square-terminal", ON_ACCENT);
}

fn no_model(ui: &mut Ui, out: &mut Vec<WelcomeAction>) {
    let lead = "Aucun modèle actif : ";
    let link = "choisissez-en un dans les Réglages";
    let w = 14.0 + 5.0 + paint::text_width(ui, lead, body(13.0)) + paint::text_width(ui, link, body(13.0)) + paint::text_width(ui, ".", body(13.0));
    ui.allocate_ui_with_layout(vec2(w, 20.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        icons::show(ui, "alert", 14.0, DANGER);
        ui.add_space(5.0);
        ui.label(RichText::new(lead).size(13.0).color(DANGER));
        if paint::link_like(ui, link, 13.0, DANGER).clicked() {
            out.push(WelcomeAction::OpenSettings);
        }
        ui.label(RichText::new(".").size(13.0).color(DANGER));
    });
}

/// Encadré des raccourcis (CSS `.code-empty-tips`).
fn tips(ui: &mut Ui) {
    Frame::new()
        .fill(*BG_ELEV)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(RADIUS_SM)
        .inner_margin(Margin::symmetric(16, 12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 6.0;
            paint::rich_line(ui, &[Part::Kbd("/init"), Part::Text(" fait analyser le projet et rédiger un HECTOR.md")], 13.0, TEXT_DIM);
            paint::rich_line(
                ui,
                &[Part::Kbd("@"), Part::Text(" mentionne un fichier, une session, une fenêtre…, "), Part::Kbd("!"), Part::Text(" lance une commande, "), Part::Kbd("#"), Part::Text(" retient une note")],
                13.0,
                TEXT_DIM,
            );
            paint::rich_line(ui, &[Part::Kbd("Maj"), Part::Text("+"), Part::Kbd("Tab"), Part::Text(" change le mode de permission (Normal, Auto, Plan)")], 13.0, TEXT_DIM);
        });
}
