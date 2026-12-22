//! Navigateur intégré dans le Chat (contrat `docs/contrat-navigateur.md`, §3.4) : un navigateur
//! par discussion. La coquille possède le `Browser` ; le mode Chat lui annonce à chaque image la
//! discussion ouverte (session « chat-<id> », la même que celle du serveur, `utils/tools/browser.js`),
//! dessine son panneau dans une colonne de droite pleine hauteur et un bouton globe
//! « Navigateur » à côté du menu des outils.

use egui::{CornerRadius, CursorIcon, Frame, Response, Role, Sense, Ui, WidgetInfo, pos2, vec2};
use hector_browser::Browser;
use hector_core::theme::*;
use hector_core::widgets::focus_ring;
use hector_core::{icons, motion};

/// Préfixe des sessions du navigateur des discussions (`server/utils/tools/browser.js`).
pub const PREFIX: &str = "chat-";

/// Largeur laissée au moins au fil de la discussion à côté du navigateur.
const THREAD_MIN: f32 = 360.0;

/// Session du navigateur d'une discussion.
pub fn session_of(conversation: &str) -> String {
    format!("{PREFIX}{conversation}")
}

/// Colonne du navigateur (droite, pleine hauteur, redimensionnable ; largeur mémorisée et
/// partagée avec Hector Code).
pub fn column(ui: &mut Ui, browser: &mut Browser) {
    let avail = ui.available_width();
    let roomy = avail >= THREAD_MIN + hector_browser::MIN_WIDTH;
    let (min, max) = if roomy { (hector_browser::MIN_WIDTH, avail - THREAD_MIN) } else { ((avail / 2.0).floor(), (avail / 2.0).floor()) };
    let wanted = browser.width().clamp(min, max);
    let resp = egui::Panel::right("chat-browser")
        .resizable(roomy)
        .default_size(wanted)
        .size_range(min..=max)
        .frame(Frame::new().fill(*BG_ELEV))
        .show(ui, |ui| browser.pane(ui));
    if resp.inner.close {
        browser.set_open(false);
    }
    // Bord tiré par l'utilisateur : nouvelle largeur mémorisée (pas celle d'une fenêtre étroite).
    let width = resp.response.rect.width();
    if roomy && (width - wanted).abs() > 0.5 && ui.input(|i| i.pointer.primary_down()) {
        browser.set_width(width);
    }
}

/// Bouton « Navigateur » (globe) : ouvre ou ferme le panneau ; pastille qui pulse quand le
/// modèle agit dans une page.
pub fn button(ui: &mut Ui, open: bool, busy: bool) -> Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(30.0, 30.0), Sense::click());
    resp.widget_info(|| WidgetInfo::selected(Role::Button, true, open, "Navigateur"));
    let tip = if busy { "Navigateur de cette discussion\nHector agit dans une page" } else { "Navigateur de cette discussion" };
    let resp = resp.on_hover_text(tip).on_hover_cursor(CursorIcon::PointingHand);
    let hot = resp.hovered() || open;
    if hot {
        ui.painter().rect_filled(rect, CornerRadius::same(RADIUS_SM), BG_ELEV_2);
    }
    icons::paint_centered(ui, rect.center(), 15.0, "globe", if hot { TEXT } else { TEXT_DIM });
    if busy {
        let c = pos2(rect.right() - 6.0, rect.top() + 6.0);
        ui.painter().circle_filled(c, 4.5, BG_ELEV);
        ui.painter().circle_filled(c, 3.5, ACCENT_HOVER.gamma_multiply(pulse(ui)));
    }
    focus_ring(ui, &resp, RADIUS_SM);
    resp
}

/// Opacité de la pastille qui « respire » pendant que le modèle agit (animation continue :
/// `motion::ambient`, ≈ 30 images/s).
fn pulse(ui: &Ui) -> f32 {
    let t = ui.input(|i| i.time) as f32;
    motion::ambient(ui.ctx());
    0.55 + 0.45 * (0.5 + 0.5 * (t / 1.4 * std::f32::consts::TAU).cos())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_conversation_has_the_server_session_name() {
        assert_eq!(session_of("c-rich"), "chat-c-rich");
    }
}
