//! Petites aides de dessin du mode Code : textes tronqués, boutons discrets
//! révélés au survol, pastilles, touches de clavier, point « en cours ».

use std::sync::Arc;

use egui::text::{LayoutJob, TextFormat, TextWrapping};
use egui::{Color32, CornerRadius, CursorIcon, FontId, Galley, Pos2, Rect, Response, Role, Sense, Stroke, StrokeKind, Ui, WidgetInfo, pos2, vec2};
use hector_core::theme::*;
use hector_core::{icons, motion};
use hector_core::widgets::{focus_ring, hover_wash};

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

/// Largeur d'un texte sur une ligne.
pub fn text_width(ui: &Ui, text: &str, font: FontId) -> f32 {
    ui.fonts_mut(|f| f.layout_no_wrap(text.to_owned(), font, *TEXT).size().x)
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

/// Bouton-icône discret (barre des sessions…) : il reste cliquable même invisible,
/// comme un bouton CSS en `opacity: 0`.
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
            hover_color: *ACCENT,
            hover_fill: Some(*BG_ELEV_2),
            radius: RADIUS_XS,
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
        let shown = motion::toward(ui.ctx(), id.with("ghost-visible"), self.visible || resp.has_focus(), motion::FAST);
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
            painted.transform(ui.ctx(), motion::offset(vec2(0.0, pressed)));
        }
        focus_ring(ui, &resp, self.radius);
        resp
    }
}

/// Point pulsant « en cours » (CSS `.code-busy-dot`).
pub fn busy_dot(ui: &Ui, center: Pos2) {
    let t = ui.input(|i| i.time);
    motion::ripple_dot(ui.painter(), center, 4.0, *ACCENT_HOVER, t);
    motion::ambient(ui.ctx());
}

/// État d'une session signalé par sa pastille (barre latérale).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Status {
    /// A fini un tour pendant que l'utilisateur était ailleurs (bleu).
    Finished,
    /// Travaille (gris).
    Working,
    /// Attend une action de l'utilisateur : autorisation, question, plan (orange).
    Waiting,
}

impl Status {
    /// Libellé lu par les lecteurs d'écran.
    pub fn label(self) -> &'static str {
        match self {
            Status::Finished => "Terminée",
            Status::Working => "En cours",
            Status::Waiting => "En attente",
        }
    }
}

/// Pastille d'état : grise qui émet une onde (la session travaille), orange qui respire
/// (une action de l'utilisateur l'attend), bleue fixe qui éclot à son arrivée (la session
/// a fini). `id` : apparition de la pastille bleue.
pub fn status_dot(ui: &Ui, center: Pos2, status: Status, id: egui::Id) {
    let t = ui.input(|i| i.time);
    let p = ui.painter();
    match status {
        Status::Working => {
            motion::ripple_dot(p, center, 4.0, *STATUS_BUSY, t);
            motion::ambient(ui.ctx());
        }
        Status::Waiting => {
            if motion::enabled() {
                let k = motion::breathe(t, 1.3, 0.0);
                p.circle_filled(center, 4.0 + 2.5 * k, STATUS_WAIT.gamma_multiply(0.28 * k));
                motion::ambient(ui.ctx());
            }
            p.circle_filled(center, 4.0, STATUS_WAIT);
        }
        Status::Finished => {
            let e = motion::firm(motion::appear(ui.ctx(), id, 0.0, motion::BASE));
            p.circle_filled(center, 4.0 * e.max(0.0), STATUS_DONE);
        }
    }
}

/// Opacité d'un texte qui « respire » (CSS `pulse-dim`).
pub fn pulse(ui: &Ui) -> f32 {
    let t = ui.input(|i| i.time) as f32;
    ui.ctx().request_repaint_after(std::time::Duration::from_millis(50));
    0.55 + 0.45 * (0.5 + 0.5 * (t / 1.4 * std::f32::consts::TAU).cos())
}

/// Touche de clavier (CSS `kbd`) : renvoie sa largeur.
pub fn kbd(ui: &mut Ui, text: &str) -> Response {
    let w = (text_width(ui, text, mono(11.5)) + 10.0).max(20.0);
    let (rect, resp) = ui.allocate_exact_size(vec2(w, 20.0), Sense::hover());
    hector_core::widgets::kbd(ui, rect, text, 11.5, TEXT, false);
    resp
}

/// Morceau d'une ligne de texte enrichie.
#[derive(Clone, Copy, Debug)]
pub enum Part<'a> {
    Text(&'a str),
    Kbd(&'a str),
    Mono(&'a str),
}

/// Ligne de texte avec touches (`<kbd>`) et code, qui passe à la ligne si besoin.
pub fn rich_line(ui: &mut Ui, parts: &[Part<'_>], size: f32, color: impl Into<Color32>) {
    let color: Color32 = color.into();
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(0.0, 2.0);
        for p in parts {
            match p {
                Part::Text(t) => {
                    for (i, word) in t.split(' ').enumerate() {
                        if i > 0 {
                            ui.add_space(text_width(ui, " ", body(size)));
                        }
                        if !word.is_empty() {
                            ui.label(egui::RichText::new(word).size(size).color(color));
                        }
                    }
                }
                Part::Kbd(k) => {
                    kbd(ui, k);
                }
                Part::Mono(m) => {
                    ui.label(egui::RichText::new(*m).font(mono(size - 1.0)).color(TEXT));
                }
            }
        }
    });
}

/// Texte cliquable souligné (CSS `.code-linklike`).
/// Fond d'une ligne à choisir (dossier récent, fichier de mémoire) : éclairée au survol,
/// cernée d'accent une fois choisie, en fondu.
pub fn pick_ground(ui: &Ui, resp: &Response, rect: Rect, selected: bool, enabled: bool) {
    hover_wash(ui, resp, rect, RADIUS_SM, selected || (enabled && resp.hovered()));
    let on = motion::toward(ui.ctx(), resp.id.with("picked"), selected, motion::BASE);
    if on > 0.0 {
        ui.painter().rect_stroke(rect, CornerRadius::same(RADIUS_SM), Stroke::new(1.0, ACCENT.gamma_multiply(on)), StrokeKind::Inside);
    }
}

pub fn link_like(ui: &mut Ui, text: &str, size: f32, color: impl Into<Color32>) -> Response {
    let color: Color32 = color.into();
    let galley = ui.fonts_mut(|f| f.layout_no_wrap(text.to_owned(), body(size), color));
    let (rect, resp) = ui.allocate_exact_size(galley.size(), Sense::click());
    let label = text.to_owned();
    resp.widget_info(|| WidgetInfo::labeled(Role::Link, true, &label));
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    let c = motion::mix(color, TEXT, motion::hover(ui.ctx(), resp.id, resp.hovered()));
    ui.painter().hline(rect.x_range(), rect.bottom() - 1.0, Stroke::new(1.0, c.gamma_multiply(0.7)));
    ui.painter().galley(rect.min, galley, c);
    focus_ring(ui, &resp, RADIUS_XS);
    resp
}

/// Titre en dégradé (CSS : linear-gradient #c17b65 → taupe), comme la marque.
pub fn gradient_title(ui: &mut Ui, text: &str, font: FontId) -> Response {
    let n = text.chars().count().max(2) as f32 - 1.0;
    let mut job = LayoutJob::default();
    for (i, ch) in text.chars().enumerate() {
        let color = ACCENT_HOVER.lerp_to_gamma(*TEXT, i as f32 / n);
        job.append(&ch.to_string(), 0.0, TextFormat::simple(font.clone(), color));
    }
    let galley = ui.fonts_mut(|f| f.layout_job(job));
    let (rect, resp) = ui.allocate_exact_size(galley.size(), Sense::hover());
    let label = text.to_owned();
    resp.widget_info(|| WidgetInfo::labeled(Role::Heading, true, &label));
    ui.painter().galley(rect.min, galley, *TEXT);
    resp
}

/// Contour en pointillés d'un rectangle arrondi (CSS `border-style: dashed`).
pub fn dashed_round_rect(ui: &Ui, rect: Rect, radius: f32, stroke: Stroke) {
    hector_core::widgets::dashed_round_rect(ui, rect, radius, stroke);
}

/// Clé de mise en page d'une fenêtre modale. Le contenu d'une fenêtre (`widgets::Dialog`)
/// ne peut pas dépasser la taille qu'elle avait à l'image précédente : quand ce qui
/// est montré change (étape, chargement…), une nouvelle clé lui fait reprendre sa
/// taille depuis zéro.
pub fn layout_key(h: impl std::hash::Hash) -> u64 {
    use std::hash::Hasher;
    let mut s = std::collections::hash_map::DefaultHasher::new();
    h.hash(&mut s);
    s.finish()
}

/// Fine ligne horizontale de toute la largeur.
pub fn rule(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().hline(rect.x_range(), rect.center().y, Stroke::new(1.0, BORDER));
}

/// Message d'erreur (CSS `.error-text` : icône + texte rouge).
pub fn error_text(ui: &mut Ui, text: &str) {
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        hector_core::icons::show(ui, "alert", 15.0, DANGER);
        let r = ui.add(egui::Label::new(egui::RichText::new(text).size(13.5).color(DANGER)).wrap());
        r.widget_info(|| WidgetInfo::labeled(Role::Alert, true, text));
    });
}

/// Indication discrète centrée (CSS `.empty-hint`).
pub fn empty_hint(ui: &mut Ui, text: &str) {
    let width = ui.available_width();
    let galley = wrapped(ui, text, body(13.0), MUTED, (width - 24.0).max(40.0));
    let (rect, resp) = ui.allocate_exact_size(vec2(width, galley.size().y + 24.0), Sense::hover());
    resp.widget_info(|| WidgetInfo::labeled(Role::Label, true, text));
    ui.painter().galley(pos2(rect.center().x - galley.size().x / 2.0, rect.top() + 12.0), galley, *MUTED);
}
