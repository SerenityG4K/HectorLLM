//! Plan proposé en mode Plan (`PlanPrompt.jsx`, outil ExitPlanMode).
//! Approuver → mode `acceptEdits` ou `default` ; « Continuer à planifier » → refus avec
//! consigne, la session reste en mode Plan.
//! Clavier : 1-3 choisit, Échap ouvre « Continuer à planifier », ↑/↓ parcourt les options.

use egui::{Frame, Id, Margin, ScrollArea, Stroke, Ui};
use hector_code_model::{Agent, RequestResponse};
use hector_core::markdown::{self, MdStyle};
use hector_core::theme::*;

use super::*;

/// Index de « Continuer à planifier ».
pub(crate) const KEEP_PLANNING: usize = 2;

/// Les trois options, libellés adaptés à l'agent.
pub(crate) fn plan_options(agent: &Agent) -> [PromptOption; 3] {
    [
        // Hector : mode Auto (n° 25). Claude Code : son propre mode « accepter les modifications ».
        if agent.memory == hector_code_model::CLAUDE_AGENT.memory {
            PromptOption { label: "Approuver et accepter les modifications".into(), hint: format!("{} applique les modifications de fichiers sans redemander.", agent.name), hint_mono: false }
        } else {
            PromptOption { label: "Approuver en mode Auto".into(), hint: format!("{} applique les modifications de fichiers sans redemander ; ses autres actions sont jugées par le classifieur du mode Auto.", agent.name), hint_mono: false }
        },
        PromptOption { label: "Approuver (demander pour chaque modification)".into(), hint: "Chaque modification de fichier vous sera soumise.".into(), hint_mono: false },
        PromptOption { label: "Continuer à planifier".into(), hint: format!("Dites {} ce qu’il faut revoir dans le plan.", agent.to), hint_mono: false },
    ]
}

/// Réponse d'une option (None : ouvre la consigne).
pub(crate) fn plan_choice(i: usize) -> Option<RequestResponse> {
    match i {
        0 => Some(RequestResponse::Plan { approved: true, mode: Some("acceptEdits".into()), feedback: String::new() }),
        1 => Some(RequestResponse::Plan { approved: true, mode: Some("default".into()), feedback: String::new() }),
        _ => None,
    }
}

/// Refus avec consigne : la session reste en mode Plan.
pub(crate) fn keep_planning(feedback: &str) -> RequestResponse {
    RequestResponse::Plan { approved: false, mode: Some("plan".into()), feedback: feedback.trim().to_owned() }
}

pub(crate) fn card(ui: &mut Ui, view: &mut PromptView, plan: &str, agent: &Agent, base: Id) -> Option<RequestResponse> {
    let opts = plan_options(agent);
    let ids: Vec<Id> = (0..opts.len()).map(|i| base.with(("opt", i))).collect();
    let feedback_id = base.with("feedback");
    let mut response = None;
    let choose = |view: &mut PromptView, i: usize, response: &mut Option<RequestResponse>| match plan_choice(i) {
        Some(r) => *response = response.take().or(view.respond(r)),
        None => {
            view.feedback_open = true;
            view.focus_feedback = true;
        }
    };
    let g = gate(ui, view, &ids, &[feedback_id]);
    if !view.busy {
        for key in allowed_keys(ui, view, &g) {
            match key {
                PromptKey::Digit(d) if d <= opts.len() => {
                    consume(ui, key);
                    choose(view, d - 1, &mut response);
                }
                PromptKey::Escape => {
                    consume(ui, key);
                    choose(view, KEEP_PLANNING, &mut response);
                }
                PromptKey::Up | PromptKey::Down => {
                    consume(ui, key);
                    move_focus(ui, &ids, g.focus, if key == PromptKey::Down { 1 } else { -1 });
                }
                _ => {}
            }
        }
    }
    super::card(ui, view, ACCENT, &format!("Plan proposé par {}", agent.name), |ui, view| {
        head(ui, "list-checks", false, "Plan proposé", &[(format!("{} attend votre accord avant de modifier quoi que ce soit.", agent.name), false)]);
        let w = ui.available_width();
        let max = ui.ctx().content_rect().height() * 0.45;
        Frame::new().fill(*BG).stroke(Stroke::new(1.0, BORDER)).corner_radius(RADIUS_SM).inner_margin(Margin::symmetric(14, 10)).show(ui, |ui| {
            ui.set_width(w - 30.0);
            ScrollArea::vertical().id_salt(base.with("plan")).max_height(max).auto_shrink([false, true]).show(ui, |ui| {
                ui.set_width(ui.available_width());
                if plan.trim().is_empty() {
                    para(ui, "Le plan est vide.", false);
                } else {
                    markdown::show(ui, plan, &MdStyle { size: 14.0, color: *TEXT, line_height: 1.55, block_gap: 8.0, code_size: 12.5 });
                }
            });
        });
        para(ui, "Voulez-vous lancer ce plan ?", true);
        if let Some(i) = options(ui, &ids, &opts, !view.busy, view.feedback_open.then_some(KEEP_PLANNING)) {
            choose(view, i, &mut response);
        }
        if view.feedback_open {
            ui.scope(|ui| {
                ui.spacing_mut().item_spacing.y = 6.0;
                let (_, enter, escape) = feedback_box(ui, view, feedback_id, 3, "Qu’est-ce qui doit changer dans le plan ?", "Consigne pour revoir le plan");
                if enter {
                    response = response.take().or(view.respond(keep_planning(&view.feedback)));
                } else if escape {
                    view.feedback_open = false;
                    view.text_focus_prev = false;
                }
                match actions_row(ui, "Entrée : envoyer · Maj+Entrée : nouvelle ligne · Échap : retour", &[("Retour", false, !view.busy), ("Continuer à planifier", true, !view.busy)]) {
                    Some(0) => {
                        view.feedback_open = false;
                        view.text_focus_prev = false;
                        ui.memory_mut(|m| m.surrender_focus(feedback_id));
                    }
                    Some(_) => response = response.take().or(view.respond(keep_planning(&view.feedback))),
                    None => {}
                }
            });
        } else {
            view.text_focus_prev = false;
        }
        footer(
            ui,
            &[
                vec![FootPart::Key("1"), FootPart::Text("–".into()), FootPart::Key("3"), FootPart::Text("choisir".into())],
                vec![FootPart::Key("Échap"), FootPart::Text("continuer à planifier".into())],
            ],
        );
    });
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use hector_code_model::{CLAUDE_AGENT, HECTOR_AGENT};

    #[test]
    fn plan_responses() {
        assert_eq!(plan_choice(0), Some(RequestResponse::Plan { approved: true, mode: Some("acceptEdits".into()), feedback: String::new() }));
        assert_eq!(plan_choice(1).unwrap().to_json(), serde_json::json!({"approved":true,"mode":"default","feedback":""}));
        assert_eq!(plan_choice(KEEP_PLANNING), None);
        assert_eq!(keep_planning("  plus simple ").to_json(), serde_json::json!({"approved":false,"mode":"plan","feedback":"plus simple"}));
    }

    #[test]
    fn hints_name_the_agent() {
        assert_eq!(plan_options(&HECTOR_AGENT)[0].label, "Approuver en mode Auto");
        assert_eq!(plan_options(&HECTOR_AGENT)[0].hint, "Hector applique les modifications de fichiers sans redemander ; ses autres actions sont jugées par le classifieur du mode Auto.");
        assert_eq!(plan_options(&CLAUDE_AGENT)[0].label, "Approuver et accepter les modifications");
        assert_eq!(plan_options(&CLAUDE_AGENT)[0].hint, "Claude Code applique les modifications de fichiers sans redemander.");
        assert_eq!(plan_options(&CLAUDE_AGENT)[2].hint, "Dites à Claude Code ce qu’il faut revoir dans le plan.");
    }
}
