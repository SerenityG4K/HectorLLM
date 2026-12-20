//! Petites aides de dessin propres au chat (textes tronqués, boutons discrets
//! révélés au survol, liens).

use egui::text::{LayoutJob, TextFormat, TextWrapping};
use egui::{Color32, CornerRadius, CursorIcon, FontId, Galley, Pos2, Rect, Response, Role, Sense, Ui, WidgetInfo, vec2};
use hector_core::theme::*;
use hector_core::{icons, motion};
use hector_core::widgets::focus_ring;
use std::sync::Arc;

/// Mise en page d'une ligne tronquée à `max_width` (avec « … »).
pub fn one_line(ui: &Ui, text: &str, font: FontId, color: impl Into<Color32>, max_width: f32) -> Arc<Galley> {
    let color: Color32 = color.into();
    let mut job = LayoutJob::single_section(text.to_owned(), TextFormat::simple(font, color));
    job.wrap = TextWrapping::truncate_at_width(max_width.max(1.0));
    ui.fonts_mut(|f| f.layout_job(job))
}

/// Texte avec retour à la ligne, de largeur maximale `width`.
pub fn wrapped(ui: &Ui, text: &str, font: FontId, color: impl Into<Color32>, width: f32) -> Arc<Galley> {
    let color: Color32 = color.into();
    ui.fonts_mut(|f| f.layout(text.to_owned(), font, color, width.max(1.0)))
}

/// Sous-`Ui` posé dans un rectangle déjà réservé (n'avance pas le curseur du parent).
pub fn child(ui: &mut Ui, rect: Rect, layout: egui::Layout) -> Ui {
    ui.new_child(egui::UiBuilder::new().max_rect(rect).layout(layout))
}

/// Dessine une galerie centrée verticalement à partir de `left`.
pub fn galley_left_center(ui: &Ui, left: f32, center_y: f32, galley: Arc<Galley>, color: impl Into<Color32>) {
    let color: Color32 = color.into();
    let pos = Pos2::new(left, center_y - galley.size().y / 2.0);
    ui.painter().galley(pos, galley, color);
}

/// Bouton-icône discret (barre d'actions des messages, épingle…) : il reste
/// cliquable même invisible, comme un bouton CSS en `opacity: 0`.
pub struct Ghost<'a> {
    pub icon: &'a str,
    /// Libellé lu par les lecteurs d'écran (et cherché par les tests).
    pub label: &'a str,
    /// Infobulle (par défaut : le libellé).
    pub tip: Option<&'a str>,
    pub icon_size: f32,
    pub visible: bool,
    pub enabled: bool,
    pub color: Color32,
    pub hover_color: Color32,
    pub hover_fill: Option<Color32>,
    pub radius: u8,
}

impl<'a> Ghost<'a> {
    pub fn new(icon: &'a str, label: &'a str) -> Self {
        Ghost {
            icon,
            label,
            tip: None,
            icon_size: 15.0,
            visible: true,
            enabled: true,
            color: *MUTED,
            hover_color: *TEXT,
            hover_fill: Some(*BG_ELEV_2),
            radius: RADIUS_SM,
        }
    }

    pub fn show_at(self, ui: &mut Ui, rect: Rect, id: egui::Id) -> Response {
        let sense = if self.enabled { Sense::click() } else { Sense::hover() };
        let resp = ui.interact(rect, id, sense);
        let (label, enabled) = (self.label, self.enabled);
        resp.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, label));
        let resp = if self.visible || resp.has_focus() { resp.on_hover_text(self.tip.unwrap_or(self.label)) } else { resp };
        let resp = if self.enabled { resp.on_hover_cursor(CursorIcon::PointingHand) } else { resp };
        // Apparition et survol en fondu ; l'icône s'enfonce un peu sous le doigt.
        let shown = motion::toward(ui.ctx(), id.with("ghost-visible"), self.visible || resp.has_focus(), 0.16);
        if shown > 0.0 && ui.is_rect_visible(rect) {
            let hovered = self.enabled && resp.hovered();
            let h = motion::hover(ui.ctx(), id, hovered);
            let pressed = motion::press(ui.ctx(), id, self.enabled && resp.is_pointer_button_down_on());
            let ((), painted) = motion::record(ui, shown, |ui| {
                if let Some(fill) = self.hover_fill.filter(|_| h > 0.0) {
                    ui.painter().rect_filled(rect, CornerRadius::same(self.radius), fill.gamma_multiply(h));
                }
                let mut color = motion::mix(self.color, self.hover_color, h);
                if !self.enabled {
                    color = color.gamma_multiply(0.4);
                }
                icons::paint_centered(ui, rect.center(), self.icon_size, self.icon, color);
            });
            let s = motion::lerp(0.86, 1.0, shown) - 0.1 * pressed;
            painted.transform(ui.ctx(), motion::scale_about(rect.center(), s));
        }
        focus_ring(ui, &resp, self.radius);
        resp
    }
}

/// Lien cliquable (texte souligné) ; ouvre l'URL http(s) dans le navigateur.
pub fn link(ui: &mut Ui, text: &str, url: &str, size: f32, color: impl Into<Color32>) -> Response {
    let color: Color32 = color.into();
    let resp = text_button(ui, text, size, color, true);
    let resp = resp.on_hover_text(url);
    if resp.clicked() {
        if let Some(safe) = safe_url(url) {
            ui.ctx().open_url(egui::OpenUrl::new_tab(safe));
        }
    }
    resp
}

/// Texte cliquable (souligné ou non), avec rôle de lien.
pub fn text_button(ui: &mut Ui, text: &str, size: f32, color: impl Into<Color32>, underline: bool) -> Response {
    let color: Color32 = color.into();
    let width = ui.available_width().max(20.0);
    let galley = wrapped(ui, text, body(size), color, width);
    let (rect, resp) = ui.allocate_exact_size(galley.size(), Sense::click());
    let label = text.to_owned();
    resp.widget_info(|| WidgetInfo::labeled(Role::Link, true, &label));
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    let c = if resp.hovered() { *TEXT } else { color };
    if underline {
        for row in &galley.rows {
            let y = rect.top() + row.rect().bottom() - 1.5;
            ui.painter().hline(rect.left() + row.rect().left()..=rect.left() + row.rect().right(), y, egui::Stroke::new(1.0, c.gamma_multiply(0.6)));
        }
    }
    ui.painter().galley(rect.min, galley, c);
    focus_ring(ui, &resp, 4);
    resp
}

/// URL http(s) sans identifiants, sinon `None` (comme `safeLink` du JSX).
pub fn safe_url(value: &str) -> Option<String> {
    let v = value.trim();
    let lower = v.to_ascii_lowercase();
    let rest = lower.strip_prefix("https://").or_else(|| lower.strip_prefix("http://"))?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') || v.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return None;
    }
    Some(v.to_owned())
}

/// Petite pastille ronde de chargement : trois points qui ondulent l'un après l'autre,
/// grossissent au sommet de leur vague et prennent la teinte de l'accent.
pub fn typing_dots(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(vec2(34.0, 27.0), Sense::hover());
    let t = ui.input(|i| i.time) as f32;
    for k in 0..3 {
        let phase = ((t - k as f32 * 0.16) / 1.25).rem_euclid(1.0);
        // Vague en cloche sur les 55 premiers pour cent du cycle, puis repos.
        let lift = if motion::enabled() && phase < 0.55 { (std::f32::consts::PI * phase / 0.55).sin().powi(2) } else { 0.0 };
        let c = Pos2::new(rect.left() + 3.5 + k as f32 * 11.0, rect.center().y - 5.5 * lift);
        let color = motion::mix(MUTED.gamma_multiply(0.55), ACCENT_HOVER, lift);
        ui.painter().circle_filled(c, 3.2 + 0.8 * lift, color);
    }
    motion::ambient(ui.ctx());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plain_web_links_are_safe() {
        assert_eq!(safe_url("https://example.org/a?b"), Some("https://example.org/a?b".into()));
        assert_eq!(safe_url(" http://exemple.fr "), Some("http://exemple.fr".into()));
        assert_eq!(safe_url("javascript:alert(1)"), None);
        assert_eq!(safe_url("https://user:pw@example.org"), None);
        assert_eq!(safe_url("file:///C:/x"), None);
        assert_eq!(safe_url("https://"), None);
    }
}
