//! Encart de raisonnement repliable (`Reasoning.jsx`) : « Hector réfléchit… 3,4 s »
//! chronométré en direct pendant le `<think>`, puis « A réfléchi pendant 6,3 s »,
//! replié en une ligne sobre. Un message rechargé (non chronométré) affiche
//! simplement « Raisonnement ».
//!
//! Mouvement : pendant la réflexion, un reflet balaie le libellé ; l'encart se déplie et
//! se replie en douceur (hauteur, fond, chevron qui pivote).

use std::collections::HashMap;

use egui::{CursorIcon, Frame, Id, Margin, Role, Sense, Stroke, Ui, WidgetInfo, pos2, vec2};
use hector_core::markdown::{self, MdStyle};
use hector_core::theme::*;
use hector_core::widgets::focus_ring;
use hector_core::{icons, motion, util};

/// Chronomètres des réflexions, par message (temps de l'interface, en secondes).
#[derive(Default)]
pub struct Clocks {
    map: HashMap<String, (f64, Option<f64>)>,
}

impl Clocks {
    /// Met à jour le chronomètre d'un message ; renvoie la durée écoulée.
    pub fn track(&mut self, msg: &str, thinking: bool, now: f64) -> Option<f64> {
        if thinking {
            let entry = self.map.entry(msg.to_owned()).or_insert((now, None));
            if entry.1.is_some() {
                // Nouvelle réflexion sur le même message (régénération).
                *entry = (now, None);
            }
            Some(now - entry.0)
        } else {
            let entry = self.map.get_mut(msg)?;
            let end = *entry.1.get_or_insert(now);
            Some(end - entry.0)
        }
    }

    /// Oublie un chronomètre (réponse remise à zéro).
    pub fn reset(&mut self, msg: &str) {
        self.map.remove(msg);
    }
}

/// Libellé de l'en-tête.
pub fn label(thinking: bool, seconds: Option<f64>) -> String {
    let dur = seconds.map(util::format_duration);
    match (thinking, dur) {
        (true, Some(d)) => format!("Hector réfléchit… {d}"),
        (true, None) => "Hector réfléchit…".into(),
        (false, Some(d)) => format!("A réfléchi pendant {d}"),
        (false, None) => "Raisonnement".into(),
    }
}

/// Dessine l'encart.
pub fn show(ui: &mut Ui, msg_id: &str, text: &str, thinking: bool, seconds: Option<f64>) {
    if text.is_empty() && !thinking {
        return;
    }
    let open_id = Id::unique(("reasoning-open", msg_id));
    let mut open = ui.data(|d| d.get_temp::<bool>(open_id).unwrap_or(false));
    // Pendant la réflexion l'encart reste ouvert pour suivre en direct.
    let expanded = open || thinking;
    let width = ui.available_width();
    ui.add_space(6.0);
    // Le fond et le bord de la carte suivent le dépliage.
    let o = motion::toward(ui.ctx(), open_id.with("card"), expanded, motion::BASE);
    let frame = Frame::new().fill(BG_ELEV_2.gamma_multiply(o)).stroke(Stroke::new(1.0, BORDER.gamma_multiply(o))).corner_radius(RADIUS);
    frame.show(ui, |ui| {
        ui.set_width(width - 2.0);
        ui.spacing_mut().item_spacing.y = 0.0;
        let lbl = label(thinking, seconds);
        let (rect, resp) = ui.allocate_exact_size(vec2(width - 2.0, 30.0), Sense::click());
        resp.widget_info(|| WidgetInfo::selected(Role::Button, true, expanded, &lbl));
        let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
        if resp.clicked() {
            open = !open;
            ui.data_mut(|d| d.insert_temp(open_id, open));
        }
        let h = motion::hover(ui.ctx(), resp.id, resp.hovered());
        let color = motion::mix(TEXT_DIM, TEXT, h);
        let x = rect.left() + 10.0 + 15.0 + 6.0;
        let galley = if thinking {
            // Un reflet d'accent balaie le libellé tant que le modèle réfléchit.
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
            motion::shimmer(ui, &lbl, body(12.5), color, ACCENT_HOVER, 1.8)
        } else {
            ui.painter().layout_no_wrap(lbl.clone(), body(12.5), color)
        };
        // Le chevron pivote d'un quart de tour à l'ouverture.
        let turn = motion::toward(ui.ctx(), open_id.with("chevron"), expanded, motion::BASE);
        icons::paint_rotated(ui, pos2(rect.left() + 10.0 + 7.5, rect.center().y), 15.0, "chevron-right", TEXT_DIM.gamma_multiply(0.6), std::f32::consts::FRAC_PI_2 * turn);
        ui.painter().galley(pos2(x, rect.center().y - galley.size().y / 2.0), galley, color);
        focus_ring(ui, &resp, RADIUS);
        // Pas de défilement interne : l'encart grandit avec le raisonnement (c'est le fil
        // qui défile, et il suit le bas pendant la réflexion en direct).
        motion::reveal(ui, open_id.with("body"), expanded && !text.is_empty(), |ui| {
            Frame::new().inner_margin(Margin { left: 12, right: 12, top: 2, bottom: 10 }).show(ui, |ui| {
                let style = MdStyle { size: 12.5, color: *TEXT_DIM, line_height: 1.55, block_gap: 8.0, code_size: 12.0 };
                ui.set_width(ui.available_width());
                markdown::show(ui, text, &style);
            });
        });
    });
    ui.add_space(10.0);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_follow_the_react_component() {
        assert_eq!(label(true, None), "Hector réfléchit…");
        assert_eq!(label(true, Some(3.42)), "Hector réfléchit… 3,4 s");
        assert_eq!(label(false, Some(6.3)), "A réfléchi pendant 6,3 s");
        assert_eq!(label(false, None), "Raisonnement");
    }

    #[test]
    fn clock_runs_while_thinking_then_freezes() {
        let mut c = Clocks::default();
        assert_eq!(c.track("m", false, 1.0), None, "message historique");
        assert_eq!(c.track("m", true, 10.0), Some(0.0));
        assert_eq!(c.track("m", true, 12.5), Some(2.5));
        assert_eq!(c.track("m", false, 16.3), Some(16.3 - 10.0));
        assert_eq!(c.track("m", false, 30.0), Some(16.3 - 10.0), "figé");
        c.reset("m");
        assert_eq!(c.track("m", false, 31.0), None);
    }
}
