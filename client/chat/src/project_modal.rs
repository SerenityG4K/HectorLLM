//! Édition d'un projet (`ProjectModal.jsx`) : nom et contexte partagé
//! (instructions injectées comme message système dans toutes ses discussions).

use egui::{Align, Layout};
use hector_core::theme::*;
use hector_core::widgets::{self, Btn, Dialog, Input};

use crate::model::Project;

/// Décision prise dans la fenêtre.
#[derive(Debug, PartialEq)]
pub enum Outcome {
    Save { name: String, context: String },
    Delete,
    Close,
}

pub struct ProjectModal {
    pub id: String,
    name: String,
    context: String,
    focus: bool,
}

/// Nom enregistré (« Projet » si vide).
pub fn clean_name(name: &str) -> String {
    let n = name.trim();
    if n.is_empty() { "Projet".into() } else { n.to_owned() }
}

impl ProjectModal {
    pub fn new(p: &Project) -> Self {
        ProjectModal { id: p.id.clone(), name: p.name.clone(), context: p.context.clone(), focus: true }
    }

    pub fn show(&mut self, ctx: &egui::Context) -> Option<Outcome> {
        let mut out = None;
        let close = Dialog::new(("project-modal", &self.id), "Projet").width(560.0).show(ctx, |d| {
            d.body(|ui| {
                widgets::field_label(ui, "Nom du projet");
                ui.add_space(4.0);
                let r = Input::new(&mut self.name).id_salt(("project-name", &self.id)).show(ui).accessible_name("Nom du projet");
                if self.focus {
                    r.request_focus();
                    self.focus = false;
                }
                ui.add_space(14.0);
                widgets::field_label(ui, "Contexte partagé");
                ui.add_space(4.0);
                Input::new(&mut self.context)
                    .hint("Instructions / contexte commun à toutes les discussions de ce projet (ex. ton, rôle, informations de référence)…")
                    .id_salt(("project-context", &self.id))
                    .multiline(8)
                    .show(ui)
                    .accessible_name("Contexte partagé");
                ui.add_space(8.0);
                ui.add(egui::Label::new(egui::RichText::new("Ce contexte est ajouté en tête de chaque discussion du projet (message système). Laisser vide pour aucun contexte.").size(12.0).color(MUTED)).wrap());
            });
            d.footer(|ui| {
                if Btn::primary("Enregistrer").show(ui).clicked() {
                    out = Some(Outcome::Save { name: clean_name(&self.name), context: self.context.clone() });
                }
                if Btn::ghost("Annuler").show(ui).clicked() {
                    out = Some(Outcome::Close);
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    if Btn::danger("Supprimer").icon("trash").show(ui).clicked() {
                        out = Some(Outcome::Delete);
                    }
                });
            });
        });
        if close && out.is_none() {
            out = Some(Outcome::Close);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_name_falls_back() {
        assert_eq!(clean_name("  "), "Projet");
        assert_eq!(clean_name(" Thèse "), "Thèse");
    }
}
