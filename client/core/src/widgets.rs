//! Composants partagés, dessinés à la main pour reproduire l'ancienne interface
//! (classes CSS `.btn`, `.switch`, `.field`, `.modal`, `.banner`…). Chaque widget
//! garde un contour de focus clavier visible et se décrit aux lecteurs d'écran.

use egui::{
    Align, Align2, Color32, CornerRadius, CursorIcon, FontId, Frame, Id, Layout, Margin, Rect, Response, Role, RichText,
    ScrollArea, Sense, Stroke, StrokeKind, TextEdit, Ui, Vec2, WidgetInfo, pos2, vec2,
};

use crate::{icons, motion};
use crate::theme::{self, *};

/// Les longues listes (fil d'une discussion, transcription d'Hector Code) peuvent-elles
/// sauter les éléments loin de la zone visible ? Oui, sauf quand l'arbre d'accessibilité est
/// construit (lecteur d'écran, client d'UI Automation, tests) : il doit alors contenir toute
/// la liste, qu'on parcourt sans faire défiler.
pub fn may_cull(ui: &Ui) -> bool {
    CULL_DESPITE_ACCESSIBILITY.load(std::sync::atomic::Ordering::Relaxed) || ui.ctx().accesskit_node_builder(ui.unique_id(), |_| ()).is_none()
}

static CULL_DESPITE_ACCESSIBILITY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Tests de charge : egui_kittest construit toujours l'arbre d'accessibilité ; ceci fait
/// sauter les éléments lointains comme l'application sans lecteur d'écran.
pub fn cull_despite_accessibility(on: bool) {
    CULL_DESPITE_ACCESSIBILITY.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// Bouton flottant d'une zone qui défile (« Aller en bas »), posé contre `anchor` à 14 px du
/// bord. Il monte en fondu quand l'utilisateur quitte le bas (`away`) et repart de même ; il
/// ne se clique que présent.
pub fn jump_button(ui: &mut Ui, id: Id, area: Rect, anchor: Align2, away: bool, label: &str) -> bool {
    let shown = motion::toward(ui.ctx(), id.with("shown"), away, motion::BASE);
    if shown <= 0.0 {
        return false;
    }
    let g = ui.fonts_mut(|f| f.layout_no_wrap(label.to_owned(), FontId::proportional(12.5), *TEXT));
    let w = 12.0 + 14.0 + 6.0 + g.size().x + 12.0;
    let rect = anchor.align_size_within_rect(vec2(w, 30.0), area.shrink(14.0));
    let resp = away.then(|| {
        let resp = ui.interact(rect, id, Sense::click());
        resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, label));
        resp.on_hover_cursor(CursorIcon::PointingHand)
    });
    let h = motion::hover(ui.ctx(), id, resp.as_ref().is_some_and(Response::hovered));
    let press = motion::press(ui.ctx(), id, resp.as_ref().is_some_and(Response::is_pointer_button_down_on));
    let ((), painted) = motion::record(ui, shown, |ui| {
        ui.painter().add(Elevation::Raised.shadow().as_shape(rect, CornerRadius::same(RADIUS_SM)));
        let face = Key::outlined(h).paint(ui.painter(), rect, press, true);
        icons::paint_centered(ui, pos2(rect.left() + 12.0 + 7.0, face.center().y), 14.0, "chevron-down", TEXT);
        ui.painter().galley(pos2(rect.left() + 32.0, face.center().y - g.size().y / 2.0), g, *TEXT);
    });
    painted.transform(ui.ctx(), motion::offset(vec2(0.0, 8.0 * (1.0 - shown))));
    let Some(resp) = resp else { return false };
    focus_ring(ui, &resp, RADIUS_SM);
    resp.clicked()
}

/// Contour de focus clavier, identique partout.
pub fn focus_ring(ui: &Ui, resp: &Response, radius: u8) {
    if resp.has_focus() {
        ui.painter().rect_stroke(resp.rect.expand(1.5), CornerRadius::same(radius), Stroke::new(2.0, ACCENT_HOVER), StrokeKind::Outside);
    }
}

fn dim(c: impl Into<Color32>, enabled: bool) -> Color32 {
    let c: Color32 = c.into();
    if enabled { c } else { c.gamma_multiply(0.45) }
}

/// Course d'une touche, en points : l'épaisseur de sa tranche au repos.
pub const KEY_TRAVEL: f32 = 2.0;

/// Dessin d'un bouton en relief, comme une touche de clavier : une face posée sur une
/// tranche nette. Enfoncée, la face descend jusqu'à couvrir la tranche ; rien ne s'étire.
/// C'est le relief de tous les boutons de l'application (les raccourcis montrés dans les
/// textes ont la même forme).
#[derive(Clone, Copy, Debug)]
pub struct Key {
    /// Couleur de la face (opaque : la tranche passe dessous).
    pub fill: Color32,
    pub stroke: Stroke,
    pub edge: Color32,
    pub radius: u8,
}

impl Key {
    /// Bouton principal (accent).
    pub fn primary(hover: f32) -> Self {
        Key { fill: motion::mix(ACCENT, ACCENT_HOVER, hover), stroke: Stroke::NONE, edge: *ACCENT_EDGE, radius: RADIUS_SM }
    }

    /// Bouton à contour, sur n'importe quelle surface.
    pub fn outlined(hover: f32) -> Self {
        Key { fill: motion::mix(SURFACE, BG_ELEV_2, hover), stroke: Stroke::new(1.0, BORDER), edge: *KEY_EDGE, radius: RADIUS_SM }
    }

    /// Bouton neutre plein.
    pub fn neutral(hover: f32) -> Self {
        Key { fill: motion::mix(BG_ELEV_2, BG_HOVER, hover), stroke: Stroke::NONE, edge: *KEY_EDGE, radius: RADIUS_SM }
    }

    /// Action destructrice : contour et tranche rouges.
    pub fn danger(hover: f32) -> Self {
        let over = SURFACE.blend(DANGER.gamma_multiply(0.12));
        Key { fill: motion::mix(SURFACE, over, hover), stroke: Stroke::new(1.0, DANGER), edge: *DANGER, radius: RADIUS_SM }
    }

    pub fn radius(mut self, radius: u8) -> Self {
        self.radius = radius;
        self
    }

    /// Enfoncement de la touche `resp` : sous le doigt, ou tant qu'elle est inactive (elle
    /// se relève quand elle devient utilisable).
    pub fn press(ui: &Ui, resp: &Response, enabled: bool) -> f32 {
        let down = motion::press(ui.ctx(), resp.id, enabled && resp.is_pointer_button_down_on());
        let up = motion::toward(ui.ctx(), resp.id.with("key-up"), enabled, motion::FAST);
        down.max(1.0 - up)
    }

    /// Dessine la touche dans `rect` et rend sa face, où se centre le contenu. `press`
    /// ([`Key::press`]) : 0 au repos, 1 enfoncée ; inactive, elle est pâlie.
    pub fn paint(&self, p: &egui::Painter, rect: Rect, press: f32, enabled: bool) -> Rect {
        let press = press.clamp(0.0, 1.0);
        let r = CornerRadius::same(self.radius);
        let face = Rect::from_min_max(rect.min, rect.max - vec2(0.0, KEY_TRAVEL)).translate(vec2(0.0, KEY_TRAVEL * press));
        if press < 1.0 {
            // Seul le bas de la tranche dépasse : elle part sous la face, à mi-hauteur, pour
            // ne pas border les coins du haut.
            p.rect_filled(Rect::from_min_max(pos2(rect.left(), rect.center().y), rect.max), r, self.edge);
        }
        p.rect(face, r, dim(self.fill, enabled), Stroke::new(self.stroke.width, dim(self.stroke.color, enabled)), StrokeKind::Inside);
        if enabled && self.stroke.width == 0.0 {
            // Arête éclairée : un filet en haut de la face, entre les arrondis.
            let inset = self.radius as f32 * 0.6;
            p.hline(face.left() + inset..=face.right() - inset, face.top() + 0.5, Stroke::new(1.0, SHEEN));
        }
        face
    }
}

/// Relief d'une carte ou d'un segment : l'ombre du niveau puis la surface, en une forme.
pub fn raised_shape(rect: Rect, radius: u8, fill: Color32, level: Elevation, alpha: f32) -> egui::Shape {
    let mut shadow = level.shadow();
    shadow.color = shadow.color.gamma_multiply(alpha);
    egui::Shape::Vec(vec![
        shadow.as_shape(rect, CornerRadius::same(radius)).into(),
        egui::epaint::RectShape::filled(rect, CornerRadius::same(radius), fill.gamma_multiply(alpha)).into(),
    ])
}

/// Élément choisi d'une liste (barres latérales, menus, réglages) : un fond et un repère
/// d'accent court, à gauche. `alpha` : opacité d'apparition.
pub fn selection_shape(rect: Rect, radius: u8, alpha: f32) -> egui::Shape {
    let h = (rect.height() - 16.0).clamp(8.0, 18.0);
    let mark = Rect::from_center_size(pos2(rect.left() + 3.5, rect.center().y), vec2(3.0, h));
    egui::Shape::Vec(vec![
        egui::epaint::RectShape::filled(rect, CornerRadius::same(radius), SELECTED.gamma_multiply(alpha)).into(),
        egui::epaint::RectShape::filled(mark, CornerRadius::same(2), ACCENT_HOVER.gamma_multiply(alpha)).into(),
    ])
}

/// Fond d'un élément plat sous le pointeur (ligne de liste, bouton sans contour) : il
/// arrive et part en fondu. `on` : survolé, ou tenu allumé. Renvoie l'éclairement (0 à 1),
/// pour accorder la couleur du contenu.
pub fn hover_wash(ui: &Ui, resp: &Response, rect: Rect, radius: u8, on: bool) -> f32 {
    let h = motion::hover(ui.ctx(), resp.id, on);
    if h > 0.0 && ui.is_rect_visible(rect) {
        ui.painter().rect_filled(rect, CornerRadius::same(radius), BG_ELEV_2.gamma_multiply(h));
    }
    h
}

/// Case cliquable à contour (fichier, réponse, choix) : fond et bord passent en fondu de
/// `rest` à `hot`, chacun donné par (fond, bord). `t` : 0 au repos, 1 allumée.
pub fn tile(p: &egui::Painter, rect: Rect, radius: u8, rest: (Color32, Color32), hot: (Color32, Color32), t: f32) {
    p.rect(rect, CornerRadius::same(radius), motion::mix(rest.0, hot.0, t), Stroke::new(1.0, motion::mix(rest.1, hot.1, t)), StrokeKind::Inside);
}

/// Style d'un bouton.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Bouton neutre (fond parchemin assombri).
    Neutral,
    /// Action principale (Powder Blush).
    Primary,
    /// Contour seul.
    Ghost,
    /// Action destructrice (contour rouge).
    Danger,
    /// Discret : fond seulement au survol.
    Subtle,
}

/// Bouton texte (avec icône facultative).
#[must_use]
pub struct Btn<'a> {
    label: &'a str,
    icon: Option<&'a str>,
    kind: Kind,
    small: bool,
    enabled: bool,
    tooltip: Option<&'a str>,
    min_width: f32,
    fill_width: bool,
}

impl<'a> Btn<'a> {
    pub fn new(label: &'a str) -> Self {
        Btn { label, icon: None, kind: Kind::Neutral, small: false, enabled: true, tooltip: None, min_width: 0.0, fill_width: false }
    }
    pub fn primary(label: &'a str) -> Self {
        Self::new(label).kind(Kind::Primary)
    }
    pub fn ghost(label: &'a str) -> Self {
        Self::new(label).kind(Kind::Ghost)
    }
    pub fn danger(label: &'a str) -> Self {
        Self::new(label).kind(Kind::Danger)
    }
    pub fn subtle(label: &'a str) -> Self {
        Self::new(label).kind(Kind::Subtle)
    }
    pub fn kind(mut self, kind: Kind) -> Self {
        self.kind = kind;
        self
    }
    pub fn icon(mut self, icon: &'a str) -> Self {
        self.icon = Some(icon);
        self
    }
    pub fn small(mut self) -> Self {
        self.small = true;
        self
    }
    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }
    pub fn tooltip(mut self, tip: &'a str) -> Self {
        self.tooltip = Some(tip);
        self
    }
    pub fn min_width(mut self, w: f32) -> Self {
        self.min_width = w;
        self
    }
    /// Occupe toute la largeur disponible.
    pub fn fill_width(mut self) -> Self {
        self.fill_width = true;
        self
    }

    pub fn show(self, ui: &mut Ui) -> Response {
        let (font, icon_size, pad_x, height) = if self.small {
            (body(13.0), 14.0, 10.0, 28.0)
        } else {
            (body(14.0), 16.0, 14.0, 34.0)
        };
        let font = if self.kind == Kind::Primary { FontId::new(font.size, semibold()) } else { font };
        let fg = match self.kind {
            Kind::Neutral | Kind::Ghost => *TEXT,
            Kind::Primary => *ON_ACCENT,
            Kind::Danger => *DANGER,
            Kind::Subtle => *TEXT_DIM,
        };
        let galley = ui.fonts_mut(|f| f.layout_no_wrap(self.label.to_owned(), font, Color32::PLACEHOLDER));
        let gap = if self.icon.is_some() && !self.label.is_empty() { 6.0 } else { 0.0 };
        let icon_w = if self.icon.is_some() { icon_size } else { 0.0 };
        let content_w = icon_w + gap + galley.size().x;
        let mut width = (content_w + 2.0 * pad_x).max(self.min_width);
        if self.fill_width {
            width = width.max(ui.available_width());
        }
        let sense = if self.enabled { Sense::click() } else { Sense::hover() };
        let (rect, resp) = ui.allocate_exact_size(vec2(width, height), sense);
        let label = self.label;
        let enabled = self.enabled;
        resp.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, label));
        let mut resp = if self.enabled { resp.on_hover_cursor(CursorIcon::PointingHand) } else { resp };
        if let Some(t) = self.tooltip {
            resp = resp.on_hover_text(t);
        }
        if ui.is_rect_visible(rect) {
            // Survol en fondu, appui qui enfonce la touche.
            let h = motion::hover(ui.ctx(), resp.id, self.enabled && resp.hovered());
            let pressed = Key::press(ui, &resp, enabled);
            let key = match self.kind {
                Kind::Neutral => Some(Key::neutral(h)),
                Kind::Primary => Some(Key::primary(h)),
                Kind::Ghost => Some(Key::outlined(h)),
                Kind::Danger => Some(Key::danger(h)),
                Kind::Subtle => None,
            };
            let face = match key {
                Some(key) => key.paint(ui.painter(), rect, pressed, enabled),
                None => {
                    if h > 0.0 {
                        ui.painter().rect_filled(rect, CornerRadius::same(RADIUS_SM), BG_ELEV_2.gamma_multiply(h));
                    }
                    rect.translate(vec2(0.0, if enabled { pressed } else { 0.0 }))
                }
            };
            let fg = if self.kind == Kind::Subtle { motion::mix(fg, TEXT, h) } else { fg };
            let mut x = face.center().x - content_w / 2.0;
            if let Some(icon) = self.icon {
                icons::paint(ui, Rect::from_min_size(pos2(x, face.center().y - icon_size / 2.0), Vec2::splat(icon_size)), icon, dim(fg, enabled));
                x += icon_size + gap;
            }
            let y = face.center().y - galley.size().y / 2.0;
            ui.painter().galley(pos2(x, y), galley, dim(fg, enabled));
        }
        focus_ring(ui, &resp, RADIUS_SM);
        resp
    }
}

/// Bouton carré portant une icône, décrit par une infobulle.
#[must_use]
pub struct IconBtn<'a> {
    icon: &'a str,
    tip: &'a str,
    label: Option<&'a str>,
    size: f32,
    icon_size: f32,
    active: bool,
    danger: bool,
    enabled: bool,
    color: Option<Color32>,
    dot: Option<(Color32, Color32)>,
}

impl<'a> IconBtn<'a> {
    pub fn new(icon: &'a str, tip: &'a str) -> Self {
        IconBtn { icon, tip, label: None, size: 30.0, icon_size: 16.0, active: false, danger: false, enabled: true, color: None, dot: None }
    }
    pub fn size(mut self, size: f32, icon_size: f32) -> Self {
        self.size = size;
        self.icon_size = icon_size;
        self
    }
    pub fn active(mut self, active: bool) -> Self {
        self.active = active;
        self
    }
    pub fn danger(mut self) -> Self {
        self.danger = true;
        self
    }
    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }
    pub fn color(mut self, color: impl Into<Color32>) -> Self {
        let color: Color32 = color.into();
        self.color = Some(color);
        self
    }
    /// Nom du bouton quand son infobulle en dit plus (l'infobulle sinon).
    pub fn label(mut self, label: &'a str) -> Self {
        self.label = Some(label);
        self
    }
    /// Pastille d'activité dans le coin, cernée de `ground` (la surface sous le bouton).
    pub fn dot(mut self, color: Option<Color32>, ground: impl Into<Color32>) -> Self {
        let ground: Color32 = ground.into();
        self.dot = color.map(|c| (c, ground));
        self
    }

    pub fn show(self, ui: &mut Ui) -> Response {
        let sense = if self.enabled { Sense::click() } else { Sense::hover() };
        let (rect, resp) = ui.allocate_exact_size(Vec2::splat(self.size), sense);
        let (label, enabled, active) = (self.label.unwrap_or(self.tip), self.enabled, self.active);
        resp.widget_info(|| WidgetInfo::selected(Role::Button, enabled, active, label));
        let resp = resp.on_hover_text(self.tip);
        let resp = if self.enabled { resp.on_hover_cursor(CursorIcon::PointingHand) } else { resp };
        if ui.is_rect_visible(rect) {
            let hovered = self.enabled && resp.hovered();
            let h = motion::hover(ui.ctx(), resp.id, hovered);
            let on = motion::toward(ui.ctx(), resp.id.with("active"), self.active, motion::BASE);
            let pressed = motion::press(ui.ctx(), resp.id, self.enabled && resp.is_pointer_button_down_on());
            let lit = h.max(on);
            if lit > 0.0 {
                let fill = if self.danger { motion::mix(BG_ELEV_2, DANGER.gamma_multiply(0.12), h) } else { *BG_ELEV_2 };
                ui.painter().rect_filled(rect, CornerRadius::same(RADIUS_SM), fill.gamma_multiply(lit));
            }
            let base = self.color.unwrap_or(*TEXT_DIM);
            let color = if self.danger { motion::mix(motion::mix(base, TEXT, on), DANGER, h) } else { motion::mix(base, TEXT, lit) };
            // Sans tranche, l'appui se lit au pictogramme, qui descend d'un point.
            icons::paint_centered(ui, rect.center() + vec2(0.0, pressed), self.icon_size, self.icon, dim(color, self.enabled));
            if let Some((color, ground)) = self.dot {
                let c = pos2(rect.right() - 6.0, rect.top() + 6.0);
                ui.painter().circle_filled(c, 4.5, ground);
                ui.painter().circle_filled(c, 3.5, color);
            }
        }
        focus_ring(ui, &resp, RADIUS_SM);
        resp
    }
}

/// Taille du bouton d'envoi d'une zone de saisie ; « Stop » a la même hauteur.
pub const SEND_SIZE: Vec2 = vec2(36.0, 32.0);

/// Bouton principal d'une zone de saisie : une touche d'accent avec son seul pictogramme.
/// `label` : son nom (« Envoyer », « Mettre en file »).
pub fn send_button(ui: &mut Ui, icon: &str, label: &str, tip: &str, enabled: bool) -> Response {
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(SEND_SIZE, sense);
    resp.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, label));
    let resp = resp.on_hover_text(tip);
    let resp = if enabled { resp.on_hover_cursor(CursorIcon::PointingHand) } else { resp };
    let h = motion::hover(ui.ctx(), resp.id, enabled && resp.hovered());
    let press = Key::press(ui, &resp, enabled);
    let face = Key::primary(h).paint(ui.painter(), rect, press, enabled);
    icons::paint_centered(ui, face.center(), 15.0, icon, dim(ON_ACCENT, enabled));
    focus_ring(ui, &resp, RADIUS_SM);
    resp
}

/// Largeur de [`stop_button`].
pub fn stop_width(ui: &Ui) -> f32 {
    ui.fonts_mut(|f| f.layout_no_wrap("Stop".into(), strong(13.0), *DANGER)).size().x + 14.0 + 6.0 + 22.0
}

/// « Stop », à gauche du bouton d'envoi pendant une réponse.
pub fn stop_button(ui: &mut Ui, tip: &str) -> Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(stop_width(ui), SEND_SIZE.y), Sense::click());
    resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, "Stop"));
    let resp = resp.on_hover_text(tip).on_hover_cursor(CursorIcon::PointingHand);
    let h = motion::hover(ui.ctx(), resp.id, resp.hovered());
    let press = Key::press(ui, &resp, true);
    let face = Key::danger(h).paint(ui.painter(), rect, press, true);
    let g = ui.fonts_mut(|f| f.layout_no_wrap("Stop".into(), strong(13.0), *DANGER));
    let x = face.center().x - (20.0 + g.size().x) / 2.0;
    icons::paint_centered(ui, pos2(x + 7.0, face.center().y), 14.0, "stop", DANGER);
    ui.painter().galley(pos2(x + 20.0, face.center().y - g.size().y / 2.0), g, *DANGER);
    focus_ring(ui, &resp, RADIUS_SM);
    resp
}

/// Raccourci : bouton-icône standard.
pub fn icon_button(ui: &mut Ui, icon: &str, tip: &str) -> Response {
    IconBtn::new(icon, tip).show(ui)
}

/// Interrupteur (CSS `.switch`). Renvoie la réponse ; `value` change au clic.
pub fn toggle(ui: &mut Ui, value: &mut bool, label: &str) -> Response {
    toggle_enabled(ui, value, label, true)
}

pub fn toggle_enabled(ui: &mut Ui, value: &mut bool, label: &str, enabled: bool) -> Response {
    let size = vec2(40.0, 22.0);
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, mut resp) = ui.allocate_exact_size(size, sense);
    if enabled && resp.clicked() {
        *value = !*value;
        resp.mark_changed();
    }
    let on = *value;
    resp.widget_info(|| WidgetInfo::selected(Role::Switch, enabled, on, label));
    let resp = if enabled { resp.on_hover_cursor(CursorIcon::PointingHand) } else { resp };
    if ui.is_rect_visible(rect) {
        // La couleur suit en douceur ; la poignée part sur un ressort raide et s'étire à
        // peine pendant sa course (et sous le doigt).
        let t = motion::toward(ui.ctx(), resp.id, on, motion::BASE);
        let k = motion::toward_eased(ui.ctx(), resp.id.with("knob"), on, 0.24, motion::firm);
        let pressed = motion::press(ui.ctx(), resp.id, enabled && resp.is_pointer_button_down_on());
        let track = BORDER.lerp_to_gamma(*ACCENT, t);
        ui.painter().rect_filled(rect, CornerRadius::same(11), dim(track, enabled));
        let x = rect.left() + 11.0 + k.clamp(-0.05, 1.05) * 18.0;
        // Étirement vers l'arrière de la course (ou vers l'intérieur sous le doigt).
        let travel = (1.0 - (2.0 * t - 1.0).abs()).max(0.0);
        let stretch = (3.0 * travel).max(3.0 * pressed);
        let (cy, half) = (rect.center().y, 8.0);
        let knob = if on {
            Rect::from_min_max(pos2(x - half - stretch, cy - half), pos2(x + half, cy + half))
        } else {
            Rect::from_min_max(pos2(x - half, cy - half), pos2(x + half + stretch, cy + half))
        };
        ui.painter().add(raised_shape(knob, 8, dim(KNOB, enabled), Elevation::Resting, 1.0));
    }
    focus_ring(ui, &resp, 11);
    resp
}

/// Ligne « titre + description + interrupteur » des réglages.
pub fn toggle_row(ui: &mut Ui, value: &mut bool, title: &str, description: &str) -> Response {
    toggle_row_enabled(ui, value, title, description, true)
}

pub fn toggle_row_enabled(ui: &mut Ui, value: &mut bool, title: &str, description: &str, enabled: bool) -> Response {
    let mut out = None;
    ui.horizontal_top(|ui| {
        let w = ui.available_width() - 52.0;
        ui.allocate_ui_with_layout(vec2(w.max(80.0), 0.0), Layout::top_down(Align::Min), |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            ui.add(egui::Label::new(RichText::new(title).font(strong(14.0)).color(dim(TEXT, enabled))).wrap());
            if !description.is_empty() {
                ui.add(egui::Label::new(RichText::new(description).size(13.0).color(TEXT_DIM)).wrap());
            }
        });
        ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
            out = Some(toggle_enabled(ui, value, title, enabled));
        });
    });
    out.expect("interrupteur dessiné")
}

/// Étiquette de champ.
pub fn field_label(ui: &mut Ui, text: &str) -> Response {
    ui.label(RichText::new(text).font(strong(13.0)).color(TEXT_DIM))
}

/// Titre de section dans une fenêtre.
pub fn section_title(ui: &mut Ui, text: &str) {
    ui.add_space(6.0);
    ui.label(RichText::new(text).font(strong(15.0)).color(TEXT));
    ui.add_space(4.0);
}

/// Texte d'aide discret, sur plusieurs lignes si besoin.
pub fn hint(ui: &mut Ui, text: impl Into<String>) -> Response {
    ui.add(egui::Label::new(RichText::new(text.into()).size(13.0).color(TEXT_DIM)).wrap())
}

/// Champ de saisie stylé (une ligne ou plusieurs).
#[must_use]
pub struct Input<'a> {
    value: &'a mut String,
    hint: &'a str,
    id_salt: Option<Id>,
    password: bool,
    rows: usize,
    width: Option<f32>,
    mono: bool,
    enabled: bool,
    fill: Color32,
    char_limit: Option<usize>,
}

impl<'a> Input<'a> {
    pub fn new(value: &'a mut String) -> Self {
        Input { value, hint: "", id_salt: None, password: false, rows: 1, width: None, mono: false, enabled: true, fill: *FIELD_BG, char_limit: None }
    }
    pub fn hint(mut self, hint: &'a str) -> Self {
        self.hint = hint;
        self
    }
    pub fn id_salt(mut self, salt: impl egui::AsIdSalt) -> Self {
        self.id_salt = Some(Id::unique(salt));
        self
    }
    pub fn password(mut self, password: bool) -> Self {
        self.password = password;
        self
    }
    /// Zone multiligne de `rows` lignes visibles.
    pub fn multiline(mut self, rows: usize) -> Self {
        self.rows = rows.max(2);
        self
    }
    pub fn width(mut self, w: f32) -> Self {
        self.width = Some(w);
        self
    }
    pub fn mono(mut self) -> Self {
        self.mono = true;
        self
    }
    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }
    pub fn fill(mut self, fill: impl Into<Color32>) -> Self {
        let fill: Color32 = fill.into();
        self.fill = fill;
        self
    }
    pub fn char_limit(mut self, n: usize) -> Self {
        self.char_limit = Some(n);
        self
    }

    pub fn show(self, ui: &mut Ui) -> Response {
        let width = self.width.unwrap_or_else(|| ui.available_width());
        let font = if self.mono { mono(13.0) } else { body(14.0) };
        let multiline = self.rows > 1;
        let mut edit = if multiline { TextEdit::multiline(self.value).desired_rows(self.rows) } else { TextEdit::singleline(self.value) };
        edit = edit
            .hint_text(RichText::new(self.hint).color(MUTED))
            .font(font)
            .text_color(*TEXT)
            .password(self.password)
            .interactive(self.enabled)
            .frame(Frame::NONE)
            .desired_width(width - 22.0);
        if let Some(id) = self.id_salt {
            edit = edit.id(id);
        }
        if let Some(n) = self.char_limit {
            edit = edit.char_limit(n);
        }
        let frame = Frame::new()
            .fill(dim(self.fill, self.enabled))
            .stroke(Stroke::new(1.0, BORDER))
            .corner_radius(RADIUS_SM)
            .inner_margin(Margin::symmetric(10, 7));
        let inner = frame.show(ui, |ui| {
            ui.set_width(width - 22.0);
            // Le thème impose 30 px aux widgets interactifs : un champ ferait 46 px avec sa
            // marge, le texte collé en haut. Le champ prend ici la hauteur de sa ligne (CSS : 36 px).
            ui.spacing_mut().interact_size.y = 0.0;
            ui.add(edit)
        });
        let resp = inner.inner;
        focus_glow(ui, inner.response.rect, RADIUS_SM, resp.id, resp.has_focus());
        resp
    }
}

/// Contour d'un champ qui prend le focus : le bord s'allume en douceur et un halo
/// d'accent s'étend autour (zones de saisie, recherche).
pub fn focus_glow(ui: &Ui, rect: Rect, radius: u8, id: Id, focused: bool) {
    let f = motion::toward(ui.ctx(), id.with("focus-glow"), focused, motion::BASE);
    if f <= 0.0 {
        return;
    }
    let p = ui.painter();
    p.rect_stroke(rect, CornerRadius::same(radius), Stroke::new(1.5, ACCENT_HOVER.gamma_multiply(f)), StrokeKind::Inside);
    let spread = 3.0 * f;
    p.rect_stroke(rect, CornerRadius::same(radius), Stroke::new(spread, ACCENT.gamma_multiply(0.24 * f)), StrokeKind::Outside);
}

/// Liste déroulante : renvoie vrai si la valeur a changé.
pub fn select<T: PartialEq + Clone>(ui: &mut Ui, id_salt: impl egui::AsIdSalt, current: &mut T, options: &[(T, String)], width: f32) -> bool {
    select_enabled(ui, id_salt, current, options, width, true)
}

pub fn select_enabled<T: PartialEq + Clone>(
    ui: &mut Ui,
    id_salt: impl egui::AsIdSalt,
    current: &mut T,
    options: &[(T, String)],
    width: f32,
    enabled: bool,
) -> bool {
    let label = options.iter().find(|(v, _)| v == current).map(|(_, l)| l.as_str()).unwrap_or("—").to_owned();
    let id = ui.make_persistent_id(id_salt);
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, _) = ui.allocate_exact_size(vec2(width, 34.0), sense);
    let resp = ui.interact(rect, id, sense);
    resp.widget_info(|| WidgetInfo::labeled(Role::ComboBox, enabled, &label));
    let resp = if enabled { resp.on_hover_cursor(CursorIcon::PointingHand) } else { resp };
    if ui.is_rect_visible(rect) {
        let h = motion::hover(ui.ctx(), id, enabled && resp.hovered());
        let open = motion::toward(ui.ctx(), id.with("open"), egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(&resp)), motion::BASE);
        let fill = motion::mix(FIELD_BG, BG_HOVER, h);
        ui.painter().rect(rect, CornerRadius::same(RADIUS_SM), dim(fill, enabled), Stroke::new(1.0, motion::mix(BORDER, ACCENT_HOVER, open * 0.8)), StrokeKind::Inside);
        let text_rect = Rect::from_min_max(rect.min + vec2(10.0, 0.0), rect.max - vec2(30.0, 0.0));
        let galley = ui.fonts_mut(|f| {
            let mut job = egui::text::LayoutJob::single_section(label.clone(), egui::TextFormat::simple(body(14.0), dim(TEXT, enabled)));
            job.wrap = egui::text::TextWrapping::truncate_at_width(text_rect.width());
            f.layout_job(job)
        });
        ui.painter().galley(pos2(text_rect.left(), rect.center().y - galley.size().y / 2.0), galley, *TEXT);
        // Le chevron se retourne quand la liste s'ouvre.
        icons::paint_rotated(ui, pos2(rect.right() - 16.0, rect.center().y), 14.0, "chevron-down", dim(TEXT_DIM, enabled), std::f32::consts::PI * open);
    }
    focus_ring(ui, &resp, RADIUS_SM);
    let mut changed = false;
    if enabled {
        egui::Popup::menu(&resp).width(width).frame(popup_frame()).show(|ui| {
            ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                for (value, text) in options {
                    let selected = value == current;
                    if menu_item_checked(ui, text, selected).clicked() {
                        if !selected {
                            *current = value.clone();
                            changed = true;
                        }
                        ui.close();
                    }
                }
            });
        });
    }
    changed
}

/// Cadre des menus et fenêtres surgissantes.
pub fn popup_frame() -> Frame {
    Frame::new()
        .fill(*BG_ELEV)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(RADIUS)
        .inner_margin(Margin::same(5))
        .shadow(Elevation::Floating.shadow())
}

/// Hauteur maximale d'un menu de suggestions : quatorze lignes.
const SUGGESTIONS_HEIGHT: f32 = 420.0;

/// Menu de suggestions d'une saisie (« @ », « / »), posé au-dessus de `anchor` et à sa largeur :
/// aussi haut que son contenu, dans la place libre au-dessus, puis défilant. `label` : son nom.
pub fn suggestions(ctx: &egui::Context, id: Id, anchor: Rect, label: &str, add: impl FnOnce(&mut Ui)) {
    let frame = popup_frame();
    let bottom = anchor.top() - 6.0;
    let room = (bottom - ctx.content_rect().top() - 8.0 - frame.total_margin().sum().y).clamp(120.0, SUGGESTIONS_HEIGHT);
    let before = egui::AreaState::load(ctx, id).and_then(|s| s.size);
    let area = egui::Area::new(id).order(egui::Order::Foreground).fixed_pos(pos2(anchor.left(), bottom)).pivot(egui::Align2::LEFT_BOTTOM).show(ctx, |ui| {
        let r = frame.show(ui, |ui| {
            ui.set_width(anchor.width() - 12.0);
            // egui borne une Area à sa hauteur de l'image précédente : ouvert sur « Recherche… »,
            // le menu restait à deux lignes.
            ui.set_max_height(room);
            ScrollArea::vertical().id_salt("suggestions").max_height(room).auto_shrink([false, true]).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                add(ui);
            });
        });
        r.response.widget_info(|| WidgetInfo::labeled(Role::ListBox, true, label));
    });
    // Posé par le bas : l'image où sa hauteur change est refaite avant d'être montrée.
    if before.is_some_and(|s| (s.y - area.response.rect.height()).abs() > 0.5) {
        ctx.request_discard("hauteur du menu de suggestions");
    }
}

/// Élément de menu (icône facultative ; rouge si destructeur).
pub fn menu_item(ui: &mut Ui, icon: Option<&str>, label: &str, danger: bool) -> Response {
    // Un libellé plus long que le menu l'élargit : il n'en déborde jamais.
    let text_w = ui.fonts_mut(|f| f.layout_no_wrap(label.to_owned(), body(14.0), Color32::PLACEHOLDER).size().x);
    let width = ui.available_width().max(160.0).max(10.0 + if icon.is_some() { 26.0 } else { 0.0 } + text_w + 12.0);
    let (rect, resp) = ui.allocate_exact_size(vec2(width, 32.0), Sense::click());
    resp.widget_info(|| WidgetInfo::labeled(Role::MenuItem, true, label));
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    if ui.is_rect_visible(rect) {
        let h = motion::hover(ui.ctx(), resp.id, resp.hovered() || resp.has_focus());
        if h > 0.0 {
            let fill = if danger { DANGER.gamma_multiply(0.1) } else { *BG_ELEV_2 };
            ui.painter().rect_filled(rect, CornerRadius::same(RADIUS_XS), fill.gamma_multiply(h));
        }
        let color = if danger { DANGER } else { TEXT };
        let mut x = rect.left() + 10.0;
        if let Some(icon) = icon {
            icons::paint_centered(ui, pos2(x + 8.0, rect.center().y), 15.0, icon, *color);
            x += 26.0;
        }
        ui.painter().text(pos2(x, rect.center().y), Align2::LEFT_CENTER, label, body(14.0), *color);
    }
    resp
}

/// Élément de menu avec coche (listes de choix).
pub fn menu_item_checked(ui: &mut Ui, label: &str, checked: bool) -> Response {
    let width = ui.available_width().max(120.0);
    let galley = ui.fonts_mut(|f| f.layout(label.to_owned(), body(14.0), *TEXT, width - 40.0));
    let h = (galley.size().y + 12.0).max(32.0);
    let (rect, resp) = ui.allocate_exact_size(vec2(width, h), Sense::click());
    resp.widget_info(|| WidgetInfo::selected(Role::MenuItemCheckBox, true, checked, label));
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    if ui.is_rect_visible(rect) {
        let h = motion::hover(ui.ctx(), resp.id, resp.hovered() || resp.has_focus());
        if h > 0.0 {
            ui.painter().rect_filled(rect, CornerRadius::same(RADIUS_XS), BG_ELEV_2.gamma_multiply(h));
        }
        ui.painter().galley(pos2(rect.left() + 10.0, rect.center().y - galley.size().y / 2.0), galley, *TEXT);
        if checked {
            // La coche se pose à l'ouverture de la liste.
            let k = motion::firm(motion::appear(ui.ctx(), resp.id.with("check"), 0.04, motion::BASE));
            icons::paint_centered(ui, pos2(rect.right() - 16.0, rect.center().y), 14.0 * k.max(0.0), "check", TEXT);
        }
    }
    resp
}

/// Contrôle segmenté (Chat | Code, onglets courts). Renvoie vrai si la valeur change.
pub fn segmented<T: PartialEq + Clone>(ui: &mut Ui, current: &mut T, options: &[(T, &str, Option<&str>)]) -> bool {
    let mut changed = false;
    let font = body(13.5);
    let widths: Vec<f32> = options
        .iter()
        .map(|(_, l, icon)| {
            let w = ui.fonts_mut(|f| f.layout_no_wrap((*l).to_owned(), font.clone(), *TEXT).size().x);
            w + if icon.is_some() { 20.0 } else { 0.0 } + 22.0
        })
        .collect();
    let total: f32 = widths.iter().sum::<f32>() + 6.0;
    let (outer, _) = ui.allocate_exact_size(vec2(total, 32.0), Sense::hover());
    ui.painter().rect_filled(outer, CornerRadius::same(RADIUS_SM + 2), BG_ELEV_2);
    // Pastille du segment choisi : elle glisse d'un segment à l'autre (sous les libellés).
    let glide_id = ui.scope_id().with(("segmented", options.iter().map(|o| o.1).collect::<Vec<_>>()));
    let mut glide = motion::Glide::begin(ui, glide_id).origin(outer.min);
    let mut x = outer.left() + 3.0;
    for ((value, label, icon), w) in options.iter().zip(widths) {
        let rect = Rect::from_min_size(pos2(x, outer.top() + 3.0), vec2(w, outer.height() - 6.0));
        x += w;
        let resp = ui.interact(rect, ui.scope_id().with(("segment", *label)), Sense::click());
        if resp.clicked() && value != current {
            *current = value.clone();
            changed = true;
        }
        let selected = value == current;
        resp.widget_info(|| WidgetInfo::selected(Role::Tab, true, selected, *label));
        let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
        if selected {
            glide.set_target(rect);
        }
        let h = motion::hover(ui.ctx(), resp.id, resp.hovered() && !selected);
        if h > 0.0 {
            ui.painter().rect_filled(rect, CornerRadius::same(RADIUS_SM), BG_HOVER.gamma_multiply(h));
        }
        let s = motion::toward(ui.ctx(), resp.id.with("selected"), selected, motion::BASE);
        let color = motion::mix(TEXT_DIM, TEXT, s);
        let f = if selected { FontId::new(font.size, semibold()) } else { font.clone() };
        let galley = ui.fonts_mut(|fo| fo.layout_no_wrap((*label).to_owned(), f, color));
        let content = galley.size().x + if icon.is_some() { 20.0 } else { 0.0 };
        let mut cx = rect.center().x - content / 2.0;
        if let Some(i) = icon {
            icons::paint_centered(ui, pos2(cx + 7.0, rect.center().y), 14.0, i, color);
            cx += 20.0;
        }
        ui.painter().galley(pos2(cx, rect.center().y - galley.size().y / 2.0), galley, color);
        focus_ring(ui, &resp, RADIUS_SM);
    }
    glide.finish(ui, |r, a| raised_shape(r, RADIUS_SM, *RAISED, Elevation::Resting, a));
    changed
}

/// Type de bandeau.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Info,
    Warn,
    Error,
    Ok,
}

impl Tone {
    pub fn colors(self) -> (Color32, Color32, Color32) {
        match self {
            Tone::Info => (*BG_ELEV_2, *BORDER, *TEXT),
            Tone::Warn => (*WARN_BG, *WARN_BORDER, *WARN_TEXT),
            Tone::Error => (*ERROR_BG, *ERROR_BORDER, *DANGER_TEXT),
            Tone::Ok => (*ADD_BG, *ADD_STRONG, *OK_TEXT),
        }
    }
}

/// Bandeau d'information ; renvoie vrai si l'utilisateur l'a fermé.
pub fn banner(ui: &mut Ui, tone: Tone, text: &str, dismissible: bool) -> bool {
    let (bg, border, fg) = tone.colors();
    let mut closed = false;
    // Entrée : fondu et montée, à chaque apparition du bandeau.
    let t = motion::appear(ui.ctx(), Id::unique(("banner", text)), 0.0, motion::ENTER);
    let e = motion::ease::emphasized(t);
    motion::Entrance::rise(e, t * 1.6, 8.0).show(ui, |ui| banner_body(ui, tone, text, dismissible, (bg, border, fg), &mut closed));
    closed
}

fn banner_body(ui: &mut Ui, tone: Tone, text: &str, dismissible: bool, (bg, border, fg): (Color32, Color32, Color32), closed: &mut bool) {
    Frame::new()
        .fill(bg)
        .stroke(Stroke::new(1.0, border))
        .corner_radius(RADIUS_SM)
        .inner_margin(Margin::symmetric(14, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            // Icône et bouton alignés sur la première ligne du texte, quelle que soit sa longueur.
            ui.horizontal_top(|ui| {
                let icon = match tone {
                    Tone::Error | Tone::Warn => "alert",
                    Tone::Ok => "check",
                    Tone::Info => "sparkles",
                };
                let line = ui.fonts_mut(|f| f.row_height(&body(14.0)));
                let (slot, _) = ui.allocate_exact_size(vec2(16.0, line), Sense::hover());
                icons::paint_centered(ui, slot.center(), 16.0, icon, fg);
                let w = ui.available_width() - if dismissible { 34.0 } else { 0.0 };
                ui.allocate_ui_with_layout(vec2(w, line), Layout::top_down(Align::Min), |ui| {
                    ui.add(egui::Label::new(RichText::new(text).size(14.0).color(fg)).wrap().selectable(true));
                });
                if dismissible {
                    ui.add_space((ui.available_width() - 24.0).max(0.0));
                    if IconBtn::new("x", "Fermer").size(24.0, 14.0).color(fg).show(ui).clicked() {
                        *closed = true;
                    }
                }
            });
        });
}

/// Étiquette courte (badge).
pub fn badge(ui: &mut Ui, text: &str, fg: impl Into<Color32>, bg: impl Into<Color32>) -> Response {
    let fg: Color32 = fg.into();
    let bg: Color32 = bg.into();
    let font = body(11.5);
    let galley = ui.fonts_mut(|f| f.layout_no_wrap(text.to_owned(), font, fg));
    let size = galley.size() + vec2(12.0, 4.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::hover());
    ui.painter().rect_filled(rect, CornerRadius::same(RADIUS_XS), bg);
    ui.painter().galley(rect.center() - galley.size() / 2.0, galley, fg);
    resp
}

/// Indicateur d'activité discret.
pub fn spinner(ui: &mut Ui, size: f32) -> Response {
    motion::spinner(ui, size, ACCENT_HOVER)
}

/// Cadre de carte, posée sur le fond.
pub fn card() -> Frame {
    Frame::new().fill(*BG_ELEV).stroke(Stroke::new(1.0, BORDER)).corner_radius(RADIUS).inner_margin(Margin::same(14)).shadow(Elevation::Resting.shadow())
}

/// Carte de choix exclusive (moteur, mode…). Renvoie la réponse du clic.
pub fn choice_card(ui: &mut Ui, selected: bool, icon: Option<&str>, title: &str, description: &str) -> Response {
    let width = ui.available_width();
    let id = ui.next_auto_id();
    let s = motion::toward(ui.ctx(), id.with("selected"), selected, motion::BASE);
    let dot = motion::toward_eased(ui.ctx(), id.with("dot"), selected, motion::BASE, motion::firm);
    let stroke = if selected { Stroke::new(1.5, motion::mix(BORDER, ACCENT_HOVER, s)) } else { Stroke::new(1.0, motion::mix(BORDER, ACCENT_HOVER, s)) };
    let fill = motion::mix(BG_ELEV, ACCENT.gamma_multiply(0.14), s);
    let inner = Frame::new().fill(fill).stroke(stroke).corner_radius(RADIUS).inner_margin(Margin::symmetric(12, 10)).show(ui, |ui| {
        // Le cadre compte aussi l'épaisseur de son contour : sans elle, la carte
        // déborderait de 2 à 3 px (et la carte choisie serait plus large).
        ui.set_width(width - 24.0 - 2.0 * stroke.width);
        ui.horizontal_top(|ui| {
            let (ring, _) = ui.allocate_exact_size(Vec2::splat(18.0), Sense::hover());
            ui.painter().circle_stroke(ring.center(), 7.0, Stroke::new(1.5, motion::mix(MUTED, ACCENT_HOVER, s)));
            if dot > 0.01 {
                ui.painter().circle_filled(ring.center(), 4.0 * dot, ACCENT_HOVER);
            }
            if let Some(i) = icon {
                icons::show(ui, i, 16.0, TEXT);
            }
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                ui.label(RichText::new(title).font(strong(14.0)));
                if !description.is_empty() {
                    ui.add(egui::Label::new(RichText::new(description).size(13.0).color(TEXT_DIM)).wrap());
                }
            });
        });
    });
    let resp = ui.interact(inner.response.rect, id, Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
    resp.widget_info(|| WidgetInfo::selected(Role::RadioButton, true, selected, title));
    focus_ring(ui, &resp, RADIUS);
    resp
}

/// Case à cocher avec libellé.
pub fn checkbox(ui: &mut Ui, value: &mut bool, label: &str) -> Response {
    let galley = ui.fonts_mut(|f| f.layout(label.to_owned(), body(14.0), *TEXT, (ui.available_width() - 28.0).max(40.0)));
    let size = vec2(24.0 + galley.size().x, galley.size().y.max(20.0));
    let (rect, mut resp) = ui.allocate_exact_size(size, Sense::click());
    if resp.clicked() {
        *value = !*value;
        resp.mark_changed();
    }
    let on = *value;
    resp.widget_info(|| WidgetInfo::selected(Role::CheckBox, true, on, label));
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    let bx = Rect::from_min_size(pos2(rect.left(), rect.top() + (galley.size().y.max(20.0) - 16.0) / 2.0), Vec2::splat(16.0));
    let h = motion::hover(ui.ctx(), resp.id, resp.hovered());
    let k = motion::toward_eased(ui.ctx(), resp.id.with("check"), on, motion::BASE, motion::firm);
    if k < 1.0 {
        ui.painter().rect(bx, CornerRadius::same(4), SURFACE, Stroke::new(1.0, motion::mix(BORDER, MUTED, h)), StrokeKind::Inside);
    }
    if k > 0.01 {
        let fb = Rect::from_center_size(bx.center(), Vec2::splat(16.0 * k));
        ui.painter().rect_filled(fb, CornerRadius::same((4.0 * k.min(1.0)) as u8), ACCENT_HOVER);
        icons::paint(ui, fb.shrink(2.0 * k.min(1.0)), "check", CHECK_FG);
    }
    ui.painter().galley(pos2(rect.left() + 24.0, rect.top() + (size.y - galley.size().y) / 2.0), galley, *TEXT);
    focus_ring(ui, &resp, 4);
    resp
}

/// Bouton « copier » : copie `text` et affiche une coche pendant 1,5 s.
pub fn copy_button(ui: &mut Ui, text: &str, tip: &str) -> Response {
    let id = ui.next_auto_id().with("copied");
    let now = ui.input(|i| i.time);
    let copied_at: Option<f64> = ui.data(|d| d.get_temp(id));
    let copied = copied_at.is_some_and(|t| now - t < 1.5);
    let (resp, painted) = motion::record(ui, 1.0, |ui| IconBtn::new(if copied { "check" } else { "copy" }, if copied { "Copié" } else { tip }).size(28.0, 15.0).show(ui));
    if let Some(at) = copied_at.filter(|_| copied) {
        let k = motion::firm(motion::progress(ui.ctx(), at, 0.0, motion::BASE));
        painted.transform(ui.ctx(), motion::scale_about(resp.rect.center(), motion::lerp(0.7, 1.0, k)));
    }
    if resp.clicked() {
        ui.ctx().copy_text(text.to_owned());
        ui.data_mut(|d| d.insert_temp(id, now));
    }
    if copied {
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(300));
    }
    resp
}

/// État vide centré (icône, titre, texte).
pub fn empty_state(ui: &mut Ui, icon: &str, title: &str, text: &str) {
    ui.vertical_centered(|ui| {
        ui.add_space(8.0);
        icons::show(ui, icon, 28.0, MUTED);
        ui.add_space(6.0);
        ui.label(RichText::new(title).font(strong(16.0)));
        if !text.is_empty() {
            ui.add_space(2.0);
            ui.add(egui::Label::new(RichText::new(text).size(14.0).color(TEXT_DIM)).wrap());
        }
    });
}

/// Fenêtre modale (CSS `.modal` : en-tête, corps défilant, pied).
pub struct Dialog<'a> {
    id: Id,
    title: String,
    width: f32,
    closable: bool,
    _marker: std::marker::PhantomData<&'a ()>,
}

/// Contenu d'une fenêtre modale.
pub struct DialogUi<'u> {
    pub ui: &'u mut Ui,
    max_body: f32,
    close: bool,
}

impl DialogUi<'_> {
    /// Corps défilant de la fenêtre.
    pub fn body<R>(&mut self, add: impl FnOnce(&mut Ui) -> R) -> R {
        let max = self.max_body;
        // Une fenêtre modale (Area) borne son contenu à sa taille de l'image précédente :
        // le corps ne pourrait jamais grandir. On lui donne un rectangle à sa taille maximale ;
        // la zone défilante se réduit ensuite à son contenu (auto_shrink vertical).
        let rect = Rect::from_min_size(self.ui.cursor().min, vec2(self.ui.available_width(), max + 36.0));
        self.ui
            .scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
                Frame::new()
                    .inner_margin(Margin::same(18))
                    .show(ui, |ui| ScrollArea::vertical().id_salt("dialog-body").max_height(max).auto_shrink([false, true]).show(ui, add).inner)
                    .inner
            })
            .inner
    }

    /// Corps sans marge ni défilement (mises en page à colonnes).
    pub fn raw<R>(&mut self, add: impl FnOnce(&mut Ui, f32) -> R) -> R {
        let max = self.max_body + 36.0;
        add(self.ui, max)
    }

    /// Pied de la fenêtre : boutons alignés à droite (ajoutés de droite à gauche).
    pub fn footer<R>(&mut self, add: impl FnOnce(&mut Ui) -> R) -> R {
        let rect = self.ui.available_rect_before_wrap();
        self.ui.painter().hline(rect.x_range(), rect.top(), Stroke::new(1.0, BORDER));
        Frame::new()
            .inner_margin(Margin::symmetric(18, 14))
            .show(self.ui, |ui| {
                ui.set_width(ui.available_width());
                // Une rangée (comme `ui.horizontal`), pas `with_layout` : celui-ci prend toute
                // la hauteur disponible, c'est-à-dire la taille de la fenêtre à l'image
                // précédente, et une fenêtre dont le contenu rapetisse (formulaire → liste)
                // garderait sa hauteur, le pied flottant au milieu du vide.
                let row = vec2(ui.available_width(), ui.spacing().interact_size.y);
                ui.allocate_ui_with_layout(row, Layout::right_to_left(Align::Center), add).inner
            })
            .inner
    }

    /// Demande la fermeture.
    pub fn close(&mut self) {
        self.close = true;
    }
}

impl<'a> Dialog<'a> {
    pub fn new(id: impl egui::AsIdSalt, title: impl Into<String>) -> Self {
        Dialog { id: Id::unique(id), title: title.into(), width: 560.0, closable: true, _marker: Default::default() }
    }
    pub fn width(mut self, w: f32) -> Self {
        self.width = w;
        self
    }
    /// Sans bouton de fermeture ni fermeture par Échap (assistant obligatoire…).
    pub fn closable(mut self, closable: bool) -> Self {
        self.closable = closable;
        self
    }

    /// Affiche la fenêtre ; renvoie vrai si elle doit se fermer.
    pub fn show(self, ctx: &egui::Context, add: impl FnOnce(&mut DialogUi<'_>)) -> bool {
        let screen = ctx.content_rect();
        let width = self.width.min(screen.width() * 0.94);
        let max_body = (screen.height() * 0.86 - 130.0).max(120.0);
        let frame = Frame::new()
            .fill(*BG_ELEV)
            .stroke(Stroke::new(1.0, BORDER))
            .corner_radius(RADIUS)
            .shadow(Elevation::Modal.shadow());
        let title = self.title;
        let closable = self.closable;
        let mut close = false;
        let resp = egui::Modal::new(self.id).frame(frame).backdrop_color(*SCRIM).show(ctx, |ui| {
            ui.set_width(width);
            ui.spacing_mut().item_spacing.y = 8.0;
            // En-tête
            Frame::new().inner_margin(Margin { left: 18, right: 12, top: 12, bottom: 12 }).show(ui, |ui| {
                ui.set_width(width - 30.0);
                ui.horizontal(|ui| {
                    truncated_label(ui, &title, strong(18.0), TEXT, width - 80.0);
                    if closable {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if icon_button(ui, "x", "Fermer").clicked() {
                                close = true;
                            }
                        });
                    }
                });
            });
            let r = ui.available_rect_before_wrap();
            ui.painter().hline(r.x_range(), r.top(), Stroke::new(1.0, BORDER));
            let mut d = DialogUi { ui, max_body, close: false };
            add(&mut d);
            if d.close {
                close = true;
            }
            // Hector Buddy vient se poser sur la fenêtre (trait du cadre compris).
            let outer = d.ui.min_rect().expand(1.0);
            crate::buddy::on_window(d.ui, Id::unique(("dialog-buddy", &title)), outer);
        });
        if closable && resp.should_close() {
            close = true;
        }
        close
    }
}

/// Fenêtre de confirmation. `Some(true)` : confirmé ; `Some(false)` : annulé.
pub fn confirm(ctx: &egui::Context, id: impl egui::AsIdSalt, title: &str, text: &str, confirm_label: &str, danger: bool) -> Option<bool> {
    let mut answer = None;
    let close = Dialog::new(id, title).width(440.0).show(ctx, |d| {
        d.body(|ui| {
            ui.add(egui::Label::new(RichText::new(text).size(14.5)).wrap());
        });
        d.footer(|ui| {
            let btn = if danger { Btn::danger(confirm_label) } else { Btn::primary(confirm_label) };
            if btn.show(ui).clicked() {
                answer = Some(true);
            }
            if Btn::ghost("Annuler").show(ui).clicked() {
                answer = Some(false);
            }
        });
    });
    if close && answer.is_none() {
        answer = Some(false);
    }
    answer
}

/// Libellé tronqué à une ligne avec infobulle du texte complet.
pub fn truncated_label(ui: &mut Ui, text: &str, font: FontId, color: impl Into<Color32>, max_width: f32) -> Response {
    let color: Color32 = color.into();
    let galley = ui.fonts_mut(|f| {
        let mut job = egui::text::LayoutJob::single_section(text.to_owned(), egui::TextFormat::simple(font, color));
        job.wrap = egui::text::TextWrapping::truncate_at_width(max_width);
        f.layout_job(job)
    });
    let truncated = galley.elided;
    let (rect, resp) = ui.allocate_exact_size(galley.size(), Sense::hover());
    ui.painter().galley(rect.min, galley, color);
    if truncated { resp.on_hover_text(text) } else { resp }
}

/// Rectangles (relatifs au texte) couverts par une plage de caractères.
pub fn range_rects(galley: &egui::Galley, range: &std::ops::Range<usize>) -> Vec<Rect> {
    use egui::text::CharIndex;
    let mut out = Vec::new();
    let mut start = 0usize;
    for row in &galley.rows {
        let n = row.char_count_excluding_newline().0;
        let (a, b) = (range.start.max(start), range.end.min(start + n));
        if a < b {
            let x0 = row.pos.x + row.x_offset(CharIndex(a - start));
            let x1 = row.pos.x + row.x_offset(CharIndex(b - start));
            out.push(Rect::from_x_y_ranges(x0..=x1, row.min_y()..=row.max_y()));
        }
        start += row.char_count_including_newline().0;
    }
    out
}

/// Marque d'un passage de code en ligne dans un `LayoutJob` (voir [`inline_code`]).
const CODE_MARK: f32 = 2.5;

/// Style d'un passage de code en ligne : chasse fixe, sur un fond arrondi que dessine
/// [`text_with_code`]. (Le `background` d'egui part du haut des lettres et non de la
/// ligne : avec une hauteur de ligne imposée, il pendait sous le texte.)
pub fn inline_code(mut format: egui::TextFormat, size: f32) -> egui::TextFormat {
    format.font_id = mono(size);
    format.background = Color32::TRANSPARENT;
    format.expand_bg = CODE_MARK;
    format
}

/// Affiche un texte mis en page, avec le fond de ses passages de code ([`inline_code`]).
pub fn text_with_code(ui: &mut Ui, galley: std::sync::Arc<egui::Galley>, label: impl FnOnce(egui::Label) -> egui::Label) -> Response {
    let sections = &galley.job.sections;
    if sections.iter().all(|s| s.format.expand_bg != CODE_MARK) {
        return ui.add(label(egui::Label::new(galley)));
    }
    let slot = ui.painter().add(egui::Shape::Noop);
    let resp = ui.add(label(egui::Label::new(galley.clone())));
    let mut chips = Vec::new();
    let text = &galley.job.text;
    let (mut byte, mut chars) = (0usize, 0usize);
    for s in sections.iter().filter(|s| s.format.expand_bg == CODE_MARK) {
        let (from, to) = (s.byte_range.start.0, s.byte_range.end.0);
        chars += text[byte..from].chars().count();
        let end = chars + text[from..to].chars().count();
        let height = s.format.font_id.size * 1.16 + 3.0;
        for r in range_rects(&galley, &(chars..end)) {
            // Moins d'une lettre : l'espace fine du bord, restée seule en fin de ligne.
            if r.width() < s.format.font_id.size * 0.5 {
                continue;
            }
            let chip = Rect::from_center_size(r.center(), vec2(r.width() + 2.0, height)).translate(resp.rect.min.to_vec2());
            chips.push(egui::Shape::rect_filled(chip, CornerRadius::same(RADIUS_XS - 1), BG_ELEV_2));
        }
        (byte, chars) = (to, end);
    }
    ui.painter().set(slot, egui::Shape::Vec(chips));
    resp
}

/// Touche d'un raccourci clavier montré dans un texte, dessinée dans `rect` : la même forme
/// que les boutons, en petit. `accent` : le choix par défaut d'une liste d'options.
pub fn kbd(ui: &Ui, rect: Rect, text: &str, size: f32, color: impl Into<Color32>, accent: bool) {
    let color: Color32 = color.into();
    let (stroke, edge) = if accent { (ACCENT, ACCENT_EDGE) } else { (BORDER, KEY_EDGE) };
    let p = ui.painter();
    let r = CornerRadius::same(RADIUS_XS);
    p.rect_filled(Rect::from_min_max(pos2(rect.left(), rect.center().y), rect.max), r, edge);
    let face = Rect::from_min_max(rect.min, rect.max - vec2(0.0, 1.0));
    p.rect(face, r, SURFACE, Stroke::new(1.0, stroke), StrokeKind::Inside);
    let g = ui.fonts_mut(|f| f.layout_no_wrap(text.to_owned(), mono(size), color));
    p.galley(face.center() - g.size() / 2.0, g, color);
}

/// Séparateur horizontal fin.
pub fn divider(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().hline(rect.x_range(), rect.center().y, Stroke::new(1.0, BORDER));
}

/// Applique le thème (raccourci).
pub fn apply_theme(ctx: &egui::Context) {
    theme::apply(ctx);
}

/// Contour arrondi en pointillé (élément pas encore envoyé : file d'attente du chat et
/// d'Hector Code, zone de dépôt). `radius` en points, borné par la taille du rectangle.
pub fn dashed_round_rect(ui: &Ui, rect: Rect, radius: f32, stroke: Stroke) {
    let r = radius.min(rect.width() / 2.0).min(rect.height() / 2.0).max(0.0);
    let mut pts: Vec<egui::Pos2> = Vec::new();
    let corners = [
        (egui::pos2(rect.right() - r, rect.top() + r), -90.0_f32),
        (egui::pos2(rect.right() - r, rect.bottom() - r), 0.0),
        (egui::pos2(rect.left() + r, rect.bottom() - r), 90.0),
        (egui::pos2(rect.left() + r, rect.top() + r), 180.0),
    ];
    for (c, start) in corners {
        for k in 0..=6 {
            let a = (start + 90.0 * k as f32 / 6.0).to_radians();
            pts.push(egui::pos2(c.x + r * a.cos(), c.y + r * a.sin()));
        }
    }
    if let Some(first) = pts.first().copied() {
        pts.push(first);
    }
    ui.painter().extend(egui::Shape::dashed_line(&pts, stroke, 4.0, 3.0));
}
