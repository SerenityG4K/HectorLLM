//! Onglet « Mises à jour » des réglages : version de l'application, dernière version
//! publiée sur GitHub et ses notes, téléchargement (avancement, vérification de
//! l'empreinte), installation au redémarrage, recherche automatique au démarrage.
//! L'état vit dans `Shared::update` (`hector_core::update::UpdateStore`) : la recherche du
//! démarrage et cet onglet voient la même chose.

use egui::{Align, Layout, Margin, RichText, Stroke, Ui, vec2};
use hector_core::markdown::{self, MdStyle};
use hector_core::shared::{Request, Shared};
use hector_core::theme::*;
use hector_core::update::{self, DownloadState, Install};
use hector_core::widgets::{self, Btn};

use crate::ui;

/// Relit l'état à l'ouverture de l'onglet (une fois par ouverture).
#[derive(Default)]
pub struct UpdateTab {
    loaded: bool,
}

impl UpdateTab {
    pub fn show(&mut self, ui: &mut Ui, shared: &mut Shared) {
        let (api, ctx) = (shared.api.clone(), shared.ctx.clone());
        if !self.loaded {
            self.loaded = true;
            if shared.update.status.is_none() {
                shared.update.refresh(&ctx, &api);
            }
        }
        ui::h3(ui, "Mises à jour", true);
        let repo = shared.update.status.as_ref().map(|s| s.repo.clone()).filter(|r| !r.is_empty()).unwrap_or_else(|| "github.com".into());
        ui::desc(ui, &format!("HectorLLM {} · les nouvelles versions sont publiées sur GitHub (`{repo}`). Une mise à jour est téléchargée, vérifiée par son empreinte SHA-256, puis installée au redémarrage ; vos discussions et réglages ne sont pas touchés.", update::VERSION));
        ui.add_space(16.0);

        let busy = shared.update.busy();
        let status = shared.update.status.clone();
        widgets::card().inner_margin(Margin::symmetric(18, 16)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 8.0;
            self.state(ui, shared, status.as_ref(), busy);
        });

        if let Some(e) = shared.update.error.clone() {
            ui.add_space(10.0);
            ui::error_line(ui, &format!("Le serveur local n’a pas répondu : {e}"), 13.0);
        }

        if let Some(notes) = status.as_ref().and_then(|s| s.latest.as_ref()).filter(|l| !l.notes.trim().is_empty() && status.as_ref().is_some_and(|s| s.available)) {
            ui::h3(ui, &format!("Nouveautés de la version {}", notes.version), false);
            markdown::show(ui, &notes.notes, &MdStyle::default());
        }

        ui::h3(ui, "Recherche automatique", false);
        let mut auto = shared.prefs.bool(update::AUTO_PREF).unwrap_or(true);
        if ui::switch_row(
            ui,
            &mut auto,
            "Rechercher les mises à jour au démarrage",
            "Au plus une fois toutes les 12 heures, HectorLLM demande à GitHub quelle est sa dernière version. Seule cette question part : ni vos discussions ni vos réglages.",
        ) {
            shared.prefs.set(update::AUTO_PREF, auto);
        }
    }

    fn state(&mut self, ui: &mut Ui, shared: &mut Shared, status: Option<&update::Status>, busy: bool) {
        let (api, ctx) = (shared.api.clone(), shared.ctx.clone());
        let checking = busy && status.is_none_or(|s| !s.state.busy());
        let Some(s) = status else {
            line(ui, "refresh", if checking { "Lecture de l’état des mises à jour…" } else { "État des mises à jour inconnu." }, TEXT_DIM);
            return;
        };
        let latest = s.latest.as_ref();
        match s.state {
            DownloadState::Downloading | DownloadState::Verifying | DownloadState::Extracting => {
                let v = latest.map_or_else(String::new, |l| format!(" {}", l.version));
                let label = match s.state {
                    DownloadState::Downloading => match s.progress() {
                        Some(p) => format!("Téléchargement de la version{v}… {} %", (p * 100.0).round() as i64),
                        None => format!("Téléchargement de la version{v}…"),
                    },
                    DownloadState::Verifying => "Vérification de l’empreinte SHA-256…".to_owned(),
                    _ => "Décompression…".to_owned(),
                };
                line(ui, "download", &label, TEXT);
                progress_bar(ui, if s.state == DownloadState::Downloading { s.progress() } else { None });
            }
            DownloadState::Ready => {
                let v = latest.map_or("", |l| l.version.as_str());
                line(ui, "check", &format!("La version {v} est prête : elle s’installe au redémarrage d’HectorLLM."), TEXT);
                match update::install() {
                    Install::Packaged(_) => {
                        ui.add_space(4.0);
                        if Btn::primary("Redémarrer et mettre à jour").show(ui).clicked() {
                            if let Some(dir) = s.staged.clone() {
                                shared.request(Request::ApplyUpdate(dir));
                            }
                        }
                    }
                    Install::Development => dev_note(ui),
                }
            }
            DownloadState::Idle | DownloadState::Error => {
                if let Some(e) = &s.download_error {
                    ui::error_line(ui, e, 13.0);
                }
                if let Some(e) = &s.error {
                    ui::error_line(ui, e, 13.0);
                } else if s.available {
                    let l = latest.expect("version disponible");
                    let size = if l.size > 0 { format!(" ({})", hector_core::util::format_bytes(l.size)) } else { String::new() };
                    line(ui, "download", &format!("La version {} est disponible{size}.", l.version), TEXT);
                } else if latest.is_none() && s.checked_at.is_some() {
                    line(ui, "check", "Aucune version n’est encore publiée.", TEXT_DIM);
                } else if s.checked_at.is_some() {
                    line(ui, "check", &format!("HectorLLM est à jour (version {}).", update::VERSION), TEXT);
                } else {
                    line(ui, "refresh", "Aucune recherche faite depuis le lancement.", TEXT_DIM);
                }
                if let Some(at) = s.checked_at {
                    ui.label(RichText::new(format!("Dernière recherche : {}", hector_core::util::relative_time(at))).size(12.5).color(TEXT_DIM));
                }
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 10.0;
                    if s.available && s.error.is_none() {
                        match update::install() {
                            Install::Packaged(_) => {
                                if Btn::primary("Télécharger la mise à jour").enabled(!busy).show(ui).clicked() {
                                    shared.update.download(&ctx, &api);
                                }
                            }
                            Install::Development => {}
                        }
                    }
                    let label = if checking || s.checking { "Recherche…" } else { "Rechercher des mises à jour" };
                    if Btn::ghost(label).enabled(!busy && !s.checking).show(ui).clicked() {
                        shared.update.check(&ctx, &api, false);
                    }
                    if let Some(l) = latest.filter(|l| !l.url.is_empty()) {
                        if ui::external_link(ui, "Voir sur GitHub", &l.url).clicked() {}
                    }
                });
                if s.available && matches!(update::install(), Install::Development) {
                    dev_note(ui);
                }
            }
        }
    }
}

/// Copie compilée depuis les sources : prévenue, jamais remplacée.
fn dev_note(ui: &mut Ui) {
    ui.add_space(4.0);
    ui::notice(ui, "code", "Cette copie d’HectorLLM est compilée depuis les sources : elle se met à jour depuis le dépôt (git pull, puis compilation). La version installée, elle, se met à jour d’ici.", true);
}

/// Ligne d'état : icône et texte.
fn line(ui: &mut Ui, icon: &str, text: &str, color: impl Into<egui::Color32>) {
    let color: egui::Color32 = color.into();
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        hector_core::icons::show(ui, icon, 16.0, color);
        let w = ui.available_width();
        ui.allocate_ui_with_layout(vec2(w, 0.0), Layout::top_down(Align::Min), |ui| {
            ui.add(egui::Label::new(RichText::new(text).size(14.0).color(color)).wrap());
        });
    });
}

/// Barre d'avancement (`None` : indéterminée, un reflet qui glisse).
fn progress_bar(ui: &mut Ui, value: Option<f32>) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width().min(420.0), 6.0), egui::Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, 3.0, *BG_ELEV_2);
    match value {
        Some(v) => {
            let t = hector_core::motion::toward_eased(ui.ctx(), egui::Id::unique("update-progress"), true, 0.3, hector_core::motion::ease::out_cubic);
            let w = rect.width() * v.clamp(0.0, 1.0) * t.max(0.999);
            p.rect_filled(egui::Rect::from_min_size(rect.min, vec2(w.max(6.0), rect.height())), 3.0, *ACCENT);
        }
        None => {
            let time = ui.input(|i| i.time);
            let x = ((time * 0.8).fract() as f32) * (rect.width() + 120.0) - 120.0;
            let bar = egui::Rect::from_min_size(egui::pos2(rect.left() + x, rect.top()), vec2(120.0, rect.height())).intersect(rect);
            p.rect_filled(bar, 3.0, *ACCENT);
            hector_core::motion::ambient(ui.ctx());
        }
    }
    p.rect_stroke(rect, 3.0, Stroke::new(1.0, BORDER), egui::StrokeKind::Inside);
}
