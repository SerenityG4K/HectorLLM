//! Onglet « Mises à jour » des réglages : version de l'application, dernière version
//! publiée sur GitHub et ses notes, installation d'un clic (téléchargement, attente de ce
//! qui travaille, redémarrage), recherche automatique.
//! L'état vit dans `Shared::update` (`hector_core::update::UpdateStore`) : cet onglet et la
//! carte des barres latérales (`hector_core::update_card`) montrent la même chose.

use egui::{Align, Layout, Margin, RichText, Ui, vec2};
use hector_core::markdown::{self, MdStyle};
use hector_core::shared::Shared;
use hector_core::theme::*;
use hector_core::update::{self, Install, Stage};
use hector_core::update_card::{percent, progress_bar};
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
        ui::desc(ui, &format!("HectorLLM {} · les nouvelles versions sont publiées sur GitHub (`{repo}`). Une mise à jour s’installe d’ici : elle est téléchargée, vérifiée par son empreinte SHA-256, puis HectorLLM se ferme et se rouvre dans sa nouvelle version. Vos discussions et réglages ne sont pas touchés.", update::VERSION));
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
            "Rechercher les mises à jour automatiquement",
            "À l’ouverture puis au plus une fois toutes les 12 heures, HectorLLM demande à GitHub quelle est sa dernière version. Seule cette question part : ni vos discussions ni vos réglages.",
        ) {
            shared.prefs.set(update::AUTO_PREF, auto);
        }
    }

    fn state(&mut self, ui: &mut Ui, shared: &mut Shared, status: Option<&update::Status>, busy: bool) {
        let (api, ctx) = (shared.api.clone(), shared.ctx.clone());
        let Some(s) = status else {
            line(ui, "refresh", if busy { "Lecture de l’état des mises à jour…" } else { "État des mises à jour inconnu." }, TEXT_DIM);
            return;
        };
        let latest = s.latest.as_ref();
        let v = latest.map_or("", |l| l.version.as_str());
        let stage = shared.update.stage();
        // Parcours en cours : son étape, et de quoi le presser ou le remettre.
        match &stage {
            Stage::Downloading(p) => {
                line(ui, "download", &p.map_or_else(|| format!("Téléchargement de la version {v}…"), |p| format!("Téléchargement de la version {v}… {} %", percent(p))), TEXT);
                progress_bar(ui, *p);
                return;
            }
            Stage::Verifying | Stage::Extracting => {
                line(ui, "download", if stage == Stage::Verifying { "Vérification de l’empreinte SHA-256…" } else { "Préparation des fichiers…" }, TEXT);
                progress_bar(ui, None);
                return;
            }
            Stage::Restarting => {
                line(ui, "check", "HectorLLM se ferme, puis se rouvre dans sa nouvelle version…", TEXT);
                progress_bar(ui, None);
                return;
            }
            Stage::Waiting(_) | Stage::Countdown(_) => {
                let text = match &stage {
                    Stage::Waiting(a) => format!("La version {v} est prête. {}", a.reason()),
                    Stage::Countdown(n) => format!("La version {v} est prête : redémarrage dans {n} s."),
                    _ => unreachable!("étape filtrée au-dessus"),
                };
                line(ui, "check", &text, TEXT);
                buttons(ui, |ui| {
                    if Btn::primary("Installer maintenant").show(ui).clicked() {
                        shared.update.install_now();
                    }
                    if Btn::ghost("Plus tard").show(ui).clicked() {
                        shared.update.later();
                    }
                });
                return;
            }
            Stage::None | Stage::Available | Stage::Open | Stage::Unsupported | Stage::Failed(_) => {}
        }
        if let Stage::Failed(e) = &stage {
            ui::error_line(ui, e, 13.0);
        }
        if let Some(e) = &s.error {
            ui::error_line(ui, e, 13.0);
        }
        if s.available {
            let size = latest.filter(|l| l.size > 0).map(|l| format!(" ({})", hector_core::util::format_bytes(l.size))).unwrap_or_default();
            if stage == Stage::Open {
                line(ui, "check", &format!("La version {v} est déjà installée. Cette fenêtre est une copie plus ancienne, compilée depuis les sources."), TEXT);
            } else {
                line(ui, "download", &format!("La version {v} est disponible{size}."), TEXT);
            }
        } else if s.error.is_none() {
            if latest.is_none() && s.checked_at.is_some() {
                line(ui, "check", "Aucune version n’est encore publiée.", TEXT_DIM);
            } else if s.checked_at.is_some() {
                line(ui, "check", &format!("HectorLLM est à jour (version {}).", update::VERSION), TEXT);
            } else {
                line(ui, "refresh", "Aucune recherche faite depuis le lancement.", TEXT_DIM);
            }
        }
        if let Some(at) = s.checked_at {
            ui.label(RichText::new(format!("Dernière recherche : {}", hector_core::util::relative_time(at))).size(12.5).color(TEXT_DIM));
        }
        buttons(ui, |ui| {
            let label = match stage {
                Stage::Available => Some("Installer la mise à jour".to_owned()),
                Stage::Failed(_) => Some("Réessayer".to_owned()),
                Stage::Open => Some(format!("Ouvrir la version {v}")),
                _ => None,
            };
            if let Some(label) = label {
                if Btn::primary(&label).show(ui).clicked() {
                    shared.update.install(&ctx, &api);
                }
            }
            let label = if s.checking || busy { "Recherche…" } else { "Rechercher des mises à jour" };
            if Btn::ghost(label).enabled(!busy && !s.checking).show(ui).clicked() {
                shared.update.check(&ctx, &api);
            }
            if let Some(l) = latest.filter(|l| !l.url.is_empty()) {
                ui::external_link(ui, "Voir sur GitHub", &l.url);
            }
        });
        // Copie compilée depuis les sources : jamais remplacée, la version publiée va à côté.
        let note = match (&stage, shared.update.place()) {
            (Stage::Available | Stage::Failed(_), Install::Source(Some(dir))) => format!("Cette copie d’HectorLLM est compilée depuis les sources. La version publiée s’installe à côté, dans {}, et c’est elle qui s’ouvrira ; vos sources ne changent pas.", dir.display()),
            (Stage::Unsupported, _) => "Cette copie d’HectorLLM est compilée depuis les sources, et son dépôt est introuvable : téléchargez la version publiée sur GitHub.".to_owned(),
            _ => return,
        };
        ui.add_space(4.0);
        ui::notice(ui, "code", &note, true);
    }
}

/// Rangée de boutons sous une ligne d'état.
fn buttons(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        add(ui);
    });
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
