//! Paramètres d'inférence (`InferenceSettings.jsx`, sous « Fournisseurs & modèle »).
//!
//! Interrupteur « Laisser le serveur du modèle gérer les paramètres » : HectorLLM n'envoie
//! alors rien (température, top P…). Sinon, seules les valeurs renseignées sont envoyées.
//! Chaque champ garde un brouillon : on peut taper « 0, » ou vider le champ sans que la
//! valeur saute ; elle n'est reprise que lorsqu'elle est valide.

use std::collections::{HashMap, HashSet};

use egui::{Label, RichText, Ui, vec2};
use hector_core::theme::*;
use serde_json::Value;

use crate::draft::{PARAMS, Param, param_value, parse_param, set};
use crate::ui;

#[derive(Default)]
pub struct InferenceUi {
    drafts: HashMap<&'static str, String>,
    invalid: HashSet<&'static str>,
}

fn shown(v: Option<&Value>) -> String {
    v.and_then(Value::as_f64).map(crate::code_logic::js_number).unwrap_or_default()
}

impl InferenceUi {
    /// Dessine la section ; renvoie vrai si `generation` a changé.
    pub fn show(&mut self, ui: &mut Ui, generation: &mut Value) -> bool {
        let mut changed = false;
        ui::h3(ui, "Paramètres d’inférence", false);
        let mut server = generation.get("managedBy").and_then(Value::as_str) != Some("app");
        if ui::switch_row(
            ui,
            &mut server,
            "Laisser le serveur du modèle gérer les paramètres",
            "Activé par défaut : HectorLLM n’envoie aucun paramètre (température, top P, longueur maximale…) et n’en change jamais en cours de route. Ce sont les réglages du modèle dans LM Studio ou Ollama (ou les défauts de l’API cloud) qui s’appliquent, pour le chat comme pour Hector Code. Désactivez-le pour imposer vos propres valeurs.",
        ) {
            set(generation, "managedBy", Value::from(if server { "server" } else { "app" }));
            changed = true;
        }
        if !server {
            ui::sub_block(ui, |ui| {
                for (i, p) in PARAMS.iter().enumerate() {
                    let row = |ui: &mut Ui, this: &mut Self, generation: &mut Value| this.field(ui, p, generation);
                    let r = if i == 0 {
                        ui.add_space(6.0);
                        let r = ui::setting_body(ui, p.label, p.desc, vec2(90.0, 30.0), true, |ui| row(ui, self, generation));
                        ui.add_space(14.0);
                        r
                    } else {
                        ui::setting_row(ui, p.label, p.desc, vec2(90.0, 30.0), true, |ui| row(ui, self, generation))
                    };
                    changed |= r;
                }
                ui.add(
                    Label::new(
                        RichText::new("Champ vide = non envoyé (le serveur applique sa valeur). Chaque fournisseur ne transmet que ce qu’il accepte : l’API Claude, par exemple, ignore la température sur ses modèles récents.")
                            .size(12.5)
                            .color(TEXT_DIM),
                    )
                    .wrap(),
                );
            });
        }
        changed
    }

    fn field(&mut self, ui: &mut Ui, p: &'static Param, generation: &mut Value) -> bool {
        let value = shown(generation.get(p.key));
        let invalid = self.invalid.contains(p.key);
        let draft = self.drafts.entry(p.key).or_insert_with(|| value.clone());
        let resp = ui::number_field(ui, draft, p.label, 90.0, "—", true, invalid);
        let resp = if invalid {
            let kind = if p.integer { "entier " } else { "" };
            resp.on_hover_text(format!("Valeur attendue : {kind}entre {} et {}", crate::code_logic::js_number(p.min), crate::code_logic::js_number(p.max)))
        } else {
            resp
        };
        let mut changed = false;
        if resp.changed() {
            match parse_param(draft, p) {
                Ok(n) => {
                    self.invalid.remove(p.key);
                    set(generation, p.key, param_value(n, p));
                    changed = true;
                }
                Err(()) => {
                    self.invalid.insert(p.key);
                }
            }
        } else if !resp.has_focus() && !invalid && *draft != value {
            // Valeur changée ailleurs, ou champ quitté : on réaffiche la valeur retenue.
            *draft = value;
        }
        changed
    }
}
