//! Vue d'un onglet (contrat §3.3 et §3.4) : grille de l'émulateur dessinée cellule par
//! cellule, curseur, sélection, défilement, clavier (toutes les touches vont au shell
//! quand la vue a le focus), souris du programme et menu contextuel.
//!
//! Grille exacte : chaque passage de texte est posé à la colonne de sa première
//! cellule ; un passage ne contient que des caractères dont la police donne l'avance
//! d'une cellule. Caractères larges, glyphes de repli et caractères qui débordent sont
//! posés seuls, centrés dans leurs cellules (réduits s'ils sont trop larges) ; cadres et
//! blocs sont dessinés par `boxdraw`. Le dessin d'une image est gardé tant que
//! l'émulateur, le focus, le thème et la place n'ont pas changé.

use std::collections::HashMap;

use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line, Point, Side};
use alacritty_terminal::selection::SelectionType;
use alacritty_terminal::term::cell::{Cell, Flags};
use alacritty_terminal::term::color::Colors;
use alacritty_terminal::term::{TermMode, point_to_viewport};
use alacritty_terminal::vte::ansi::{Color, CursorShape, NamedColor, Rgb};
use egui::epaint::text::FontsView;
use egui::text::{LayoutJob, TextFormat};
use egui::{Color32, CornerRadius, CursorIcon, Event, EventFilter, FontId, Id, ImeEvent, Key, MouseWheelUnit, PointerButton, Pos2, Rect, Role, Sense, Shape, Stroke, StrokeKind, Ui, Vec2, WidgetInfo, pos2, vec2};
use hector_core::theme::{self, *};
use hector_core::{motion, widgets};

use crate::emu::Emu;
use crate::keys::{self, KeyMode, MouseButton};
use crate::{TerminalPanel, boxdraw};

/// Taille de la police du terminal (police monospace du thème).
pub const FONT_SIZE: f32 = 13.0;
/// Hauteur d'une ligne : hauteur de la police × ce facteur.
const LINE_FACTOR: f32 = 1.12;
/// Marge intérieure autour de la grille.
const PAD: Vec2 = vec2(8.0, 4.0);
/// Lignes d'historique par cran de molette (valeur d'origine de Windows).
const WHEEL_LINES: f32 = 3.0;
/// Bande de la barre de défilement, dans la marge droite de la grille.
const BAR_W: f32 = 10.0;
/// Hauteur minimale de la poignée.
const BAR_MIN: f32 = 28.0;
/// Atténuation du texte « dim » (SGR 2).
const DIM: f32 = 0.62;

/// Identifiant de la vue (focus clavier).
pub fn view_id() -> Id {
    Id::unique("hector-terminal-view")
}

/// Dimensions d'une cellule.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Metrics {
    pub cw: f32,
    pub ch: f32,
    /// Hauteur d'une ligne de la police (centrage vertical des glyphes).
    pub glyph_h: f32,
    pub ppp: f32,
}

impl Metrics {
    pub fn measure(ui: &Ui) -> Self {
        let font = font();
        let ppp = ui.ctx().pixels_per_point();
        let (cw, glyph_h) = ui.fonts_mut(|f| {
            // Avance de « M » ; sans police connue, largeur mise en page.
            let w = f.glyph_width(&font, 'M');
            let w = if w > 0.5 { w } else { f.layout_no_wrap("M".into(), font.clone(), Color32::PLACEHOLDER).size().x };
            (w, f.row_height(&font))
        });
        let ch = snap(glyph_h * LINE_FACTOR, ppp).max(glyph_h.ceil());
        Metrics { cw: cw.max(1.0), ch, glyph_h, ppp }
    }
}

fn font() -> FontId {
    mono(FONT_SIZE)
}

fn snap(v: f32, ppp: f32) -> f32 {
    (v * ppp).round() / ppp
}

/// Dessin gardé d'une image à l'autre.
struct Cached {
    key: CacheKey,
    origin: Pos2,
    shapes: Vec<Shape>,
}

#[derive(Clone, PartialEq)]
struct CacheKey {
    tab: String,
    generation: u64,
    focused: bool,
    theme: u32,
    metrics: [u32; 3],
}

/// État de la vue entre deux images.
#[derive(Default)]
pub(crate) struct ViewState {
    /// Taille de la grille à la dernière image (colonnes, lignes) : taille d'un nouvel onglet.
    pub last_grid: Option<(u16, u16)>,
    cache: Option<Cached>,
    /// Le caractère tient-il dans une cellule avec la police du terminal ?
    fits: HashMap<char, bool>,
    fits_key: u32,
    /// Couleurs rendues lisibles (texte, fond) → texte.
    readable: HashMap<(Color32, Color32), Color32>,
    /// Défilement de molette pas encore converti en lignes.
    wheel: f32,
    /// Focus à l'image précédente, et onglet concerné (mode 1004).
    had_focus: Option<String>,
    /// Bouton tenu, rapporté au programme (mode souris), et dernière cellule rapportée.
    held: Option<MouseButton>,
    last_cell: Option<(usize, usize)>,
    /// Glissement de sélection en cours.
    selecting: bool,
    /// Poignée de la barre de défilement tenue : distance du pointeur à son haut.
    grab: Option<f32>,
    /// Polices des écritures non latines (CJK, thaï…), chargées à la première rencontre.
    lazy_fonts: hector_core::fonts::LazyFonts,
}

impl ViewState {
    pub fn reset_pointer(&mut self) {
        self.held = None;
        self.last_cell = None;
        self.selecting = false;
        self.grab = None;
        self.wheel = 0.0;
    }
}

/// Grille en cellules de la zone `area`.
pub(crate) fn grid_size(area: Rect, m: &Metrics) -> (u16, u16) {
    let inner = area.shrink2(PAD);
    let cols = (inner.width() / m.cw).floor().max(1.0) as u16;
    let rows = (inner.height() / m.ch).floor().max(1.0) as u16;
    (cols, rows)
}

/// Dessine l'onglet `tab_id` dans `area` et traite sa saisie. `exited` : shell arrêté, la
/// grille garde sa taille (un émulateur agrandi à la relance reprendrait des lignes de
/// l'historique et ne serait plus aligné sur le pty) ; la vue montre alors la partie de
/// l'écran qui contient le curseur.
pub(crate) fn show(p: &mut TerminalPanel, ui: &mut Ui, area: Rect, tab_id: &str, title: &str, exited: bool) {
    ui.painter().rect_filled(area, CornerRadius::ZERO, *TERM_BG);
    let Some(emu) = p.emu(tab_id) else {
        let resp = ui.interact(area, view_id(), Sense::hover());
        resp.widget_info(|| WidgetInfo::labeled(Role::Terminal, true, format!("Terminal « {title} »")));
        widgets::spinner(&mut ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_center_size(area.center(), Vec2::splat(18.0)))), 16.0);
        return;
    };
    let m = Metrics::measure(ui);
    let (fit_cols, fit_rows) = grid_size(area, &m);
    let mut origin = pos2(snap(area.left() + PAD.x, m.ppp), snap(area.top() + PAD.y, m.ppp));
    let (cols, rows) = if exited {
        let (size, cursor_line, offset) = {
            let e = emu.lock();
            let content = e.term.renderable_content();
            (e.size(), content.cursor.point.line.0.max(0) as usize, content.display_offset)
        };
        // Lignes masquées en haut pour garder le curseur visible ; elles se découvrent en
        // remontant, sinon le début de l'historique resterait hors de vue.
        let hidden = hidden_rows(cursor_line, fit_rows as usize, offset);
        origin.y -= hidden as f32 * m.ch;
        (size.cols, size.rows)
    } else {
        p.view.last_grid = Some((fit_cols, fit_rows));
        p.note_grid(tab_id, fit_cols, fit_rows);
        let size = emu.lock().size();
        (size.cols, size.rows)
    };

    // --- Focus -------------------------------------------------------------------------
    let id = view_id();
    let resp = ui.interact(area, id, Sense::click_and_drag());
    let ctx = ui.ctx().clone();
    // Barre de défilement et bouton « Aller en bas », posés sur la vue : ils ne sont pas au
    // programme qui a pris la souris, et un clic dessus laisse le clavier au terminal (egui le
    // retire à un widget, au relâchement, dès que le clic tombe sur un autre).
    let strip = Rect::from_min_max(pos2(area.right() - BAR_W, area.top()), area.max);
    let jump_id = id.with("jump");
    let covers = [(emu.lock().history() > 0).then_some(strip), ctx.read_response(jump_id).map(|r| r.rect)];
    let on_cover = resp.contains_pointer() && ui.input(|i| (i.pointer.any_pressed() || i.pointer.any_click()) && i.pointer.interact_pos().is_some_and(|q| covers.iter().flatten().any(|r| r.contains(q))));
    if p.take_focus_request() || on_cover {
        resp.request_focus();
    }
    if resp.is_pointer_button_down_on() && !resp.has_focus() {
        resp.request_focus();
    }
    // Un appui ailleurs (hors du menu contextuel de la vue) rend le focus.
    let pressed_elsewhere = ui.input(|i| i.pointer.any_pressed()) && !resp.contains_pointer() && !egui::Popup::is_id_open(&ctx, egui::Popup::default_response_id(&resp));
    if resp.has_focus() && pressed_elsewhere {
        resp.surrender_focus();
    }
    let allowed = ctx.memory(|mem| mem.allows_interaction(ui.layer_id()));
    let focused = resp.has_focus() && allowed;
    if resp.has_focus() {
        ctx.memory_mut(|mem| mem.set_focus_lock_filter(id, EventFilter { tab: true, horizontal_arrows: true, vertical_arrows: true, escape: true }));
    }
    let mode = emu.lock().mode();
    // Mode focus (1004) : `ESC [ I` à la prise, `ESC [ O` à la perte du focus.
    let was = p.view.had_focus.as_deref() == Some(tab_id);
    if focused != was {
        if mode.contains(TermMode::FOCUS_IN_OUT) {
            if focused {
                p.send(tab_id, "\x1b[I");
            } else if let Some(prev) = p.view.had_focus.clone() {
                p.send(&prev, "\x1b[O");
            }
        }
        p.view.had_focus = focused.then(|| tab_id.to_owned());
    }

    // --- Clavier -------------------------------------------------------------------------
    if focused {
        keyboard(p, ui, &emu, tab_id, mode);
    }

    // --- Souris ---------------------------------------------------------------------------
    let shift = ui.input(|i| i.modifiers.shift);
    let report = mode.intersects(TermMode::MOUSE_MODE) && !shift;
    if allowed {
        mouse(p, ui, &resp, &emu, tab_id, origin, &m, cols, rows, mode, report, covers);
    }
    let bar = scroll_bar(p, ui, &emu, strip);
    if resp.hovered() {
        ctx.set_cursor_icon(if report { CursorIcon::Default } else { CursorIcon::Text });
    }

    // --- Dessin ---------------------------------------------------------------------------
    let shapes = {
        let mut e = emu.lock();
        if let Some(due) = e.flush_sync() {
            ctx.request_repaint_after(due.saturating_duration_since(std::time::Instant::now()));
        }
        let key = CacheKey { tab: tab_id.to_owned(), generation: e.generation(), focused, theme: theme::generation() + u32::from(theme::is_dark()) * 0x8000_0000, metrics: [m.cw.to_bits(), m.ch.to_bits(), m.ppp.to_bits()] };
        let reuse = p.view.cache.as_ref().is_some_and(|c| c.key == key);
        if !reuse {
            let fits_key = m.cw.to_bits() ^ m.ppp.to_bits().rotate_left(7);
            if p.view.fits_key != fits_key {
                p.view.fits.clear();
                p.view.fits_key = fits_key;
            }
            if p.view.readable.len() > 4096 {
                p.view.readable.clear();
            }
            let (fits, readable) = (&mut p.view.fits, &mut p.view.readable);
            let mut missing = String::new();
            let shapes = ui.fonts_mut(|f| paint_grid(f, &e, origin, &m, focused, fits, readable, &mut missing));
            p.view.cache = Some(Cached { key, origin, shapes });
            // Écriture sans police chargée : la police arrive à l'image suivante, la grille
            // est alors redessinée.
            if !missing.is_empty() && p.view.lazy_fonts.ensure(&ctx, &missing) {
                p.view.fits.clear();
                if let Some(c) = p.view.cache.as_mut() {
                    c.key.generation = c.key.generation.wrapping_sub(1);
                }
            }
        }
        let c = p.view.cache.as_ref().expect("dessin de la grille");
        let delta = origin - c.origin;
        let mut shapes = c.shapes.clone();
        if delta != Vec2::ZERO {
            for s in &mut shapes {
                s.translate(delta);
            }
        }
        // Zone de saisie de l'IME : la cellule du curseur.
        if focused {
            let content = e.term.renderable_content();
            if let Some(vp) = point_to_viewport(content.display_offset, content.cursor.point).filter(|v| v.line < rows as usize) {
                let r = Rect::from_min_size(origin + vec2(vp.column.0 as f32 * m.cw, vp.line as f32 * m.ch), vec2(m.cw, m.ch));
                ctx.output_mut(|o| o.ime = Some(egui::output::IMEOutput { purpose: egui::IMEPurpose::Terminal, rect: area, cursor_rect: r, should_interrupt_composition: false }));
            }
        }
        shapes
    };
    ui.painter().with_clip_rect(area.intersect(ui.clip_rect())).extend(shapes);
    if let Some((handle, color)) = bar {
        ui.painter().rect_filled(handle, CornerRadius::same((handle.width() / 2.0) as u8), color);
    }
    let away = emu.lock().display_offset() > 0;
    let room = area.with_max_x(strip.left());
    if widgets::jump_button(ui, jump_id, room, egui::Align2::RIGHT_BOTTOM, away, "Aller en bas") {
        emu.lock().scroll_to_bottom();
    }

    // --- Accessibilité ---------------------------------------------------------------------
    let label = format!("Terminal « {title} »");
    let shown = emu.clone();
    resp.widget_info(|| {
        let mut info = WidgetInfo::labeled(Role::Terminal, true, &label);
        info.current_text_value = Some(shown.lock().screen_text());
        info
    });

    // --- Menu contextuel (Maj+clic droit quand le programme a pris la souris) -------------------
    if !report {
        context_menu(p, &resp, &emu, tab_id);
    }
    if focused {
        // Contour discret : la vue a le focus clavier.
        ui.painter().rect_stroke(area.shrink(0.5), CornerRadius::ZERO, Stroke::new(1.0, ACCENT.gamma_multiply(0.55)), StrokeKind::Inside);
    }
}

/// Saisie clavier de la vue qui a le focus : toutes les touches vont au shell, sauf les
/// raccourcis du terminal (Ctrl+PageHaut/PageBas, Ctrl+Maj+C/V) et ceux de l'historique
/// (Maj+PageHaut/PageBas, Ctrl+Maj+Début/Fin/Haut/Bas), rendus au programme en plein écran.
fn keyboard(p: &mut TerminalPanel, ui: &mut Ui, emu: &crate::emu::SharedEmu, tab_id: &str, mode: TermMode) {
    let km = KeyMode { app_cursor: mode.contains(TermMode::APP_CURSOR) };
    let bracketed = mode.contains(TermMode::BRACKETED_PASTE);
    let has_selection = emu.lock().has_selection();
    let mut out = String::new();
    let mut copy = false;
    let mut paste = false;
    let mut tab_delta = 0;
    let mut scrolls: Vec<Scroll> = Vec::new();
    let has_history = !mode.contains(TermMode::ALT_SCREEN);
    ui.input_mut(|i| {
        let mut last = i.modifiers;
        let now = i.modifiers;
        i.events.retain(|e| match e {
            Event::Key { key, pressed, modifiers, .. } => {
                if !*pressed {
                    return true;
                }
                last = *modifiers;
                let m = *modifiers;
                match key {
                    Key::PageUp | Key::PageDown if m.ctrl && !m.shift && !m.alt => tab_delta += if *key == Key::PageUp { -1 } else { 1 },
                    Key::PageUp if has_history && m.shift && !m.ctrl && !m.alt => scrolls.push(Scroll::PageUp),
                    Key::PageDown if has_history && m.shift && !m.ctrl && !m.alt => scrolls.push(Scroll::PageDown),
                    Key::Home if has_history && m.ctrl && m.shift && !m.alt => scrolls.push(Scroll::Top),
                    Key::End if has_history && m.ctrl && m.shift && !m.alt => scrolls.push(Scroll::Bottom),
                    Key::ArrowUp if has_history && m.ctrl && m.shift && !m.alt => scrolls.push(Scroll::Delta(1)),
                    Key::ArrowDown if has_history && m.ctrl && m.shift && !m.alt => scrolls.push(Scroll::Delta(-1)),
                    Key::C if m.ctrl && m.shift => copy = true,
                    Key::V if m.ctrl && m.shift => paste = true,
                    _ => {
                        if let Some(s) = keys::key_bytes(*key, m, km) {
                            out.push_str(&s);
                        }
                    }
                }
                false
            }
            Event::Text(t) => {
                out.push_str(&keys::text_bytes(t, last));
                false
            }
            Event::Ime(ImeEvent::Commit(t)) => {
                out.push_str(t);
                false
            }
            Event::Ime(_) => false,
            Event::Copy => {
                if has_selection {
                    copy = true;
                } else {
                    out.push('\x03');
                }
                false
            }
            Event::Cut => {
                // Ctrl+X, ou Maj+Suppr (que Windows livre aussi comme « couper »).
                if now.shift && !now.ctrl {
                    out.push_str("\x1b[3;2~");
                } else {
                    out.push('\x18');
                }
                false
            }
            Event::Paste(t) => {
                out.push_str(&keys::paste_bytes(t, bracketed));
                false
            }
            _ => true,
        });
    });
    if copy {
        if let Some(text) = emu.lock().selection_text() {
            ui.ctx().copy_text(text);
        }
    }
    if paste {
        ui.ctx().send_viewport_cmd(egui::ViewportCommand::RequestPaste);
    }
    for s in scrolls {
        emu.lock().scroll(s);
    }
    if !out.is_empty() {
        {
            let mut e = emu.lock();
            e.scroll_to_bottom();
            e.clear_selection();
        }
        p.send(tab_id, &out);
    }
    if tab_delta != 0 {
        p.select_offset(tab_delta);
        p.focus_view_next();
    }
}

/// Lignes du haut masquées dans un shell arrêté dont l'écran dépasse la vue : le curseur
/// reste visible tant qu'on n'a pas remonté l'historique de `offset` lignes.
fn hidden_rows(cursor_line: usize, fit_rows: usize, offset: usize) -> usize {
    (cursor_line + 1).saturating_sub(fit_rows).saturating_sub(offset)
}

/// Poignée de la barre : haut et hauteur, dans une piste de `track` pixels.
fn bar_handle(track: f32, rows: usize, history: usize, offset: usize) -> (f32, f32) {
    let h = (track * rows as f32 / (rows + history).max(1) as f32).max(BAR_MIN).min(track);
    let above = history.saturating_sub(offset) as f32 / history.max(1) as f32;
    ((track - h) * above, h)
}

/// Barre de défilement de l'historique : fine et discrète, plus large sous le pointeur.
/// La poignée se tire ; un appui ailleurs sur la piste l'y amène. Traite la souris et
/// renvoie la poignée à peindre par-dessus la grille (rien sans historique).
fn scroll_bar(p: &mut TerminalPanel, ui: &mut Ui, emu: &crate::emu::SharedEmu, strip: Rect) -> Option<(Rect, Color32)> {
    let (history, rows) = {
        let e = emu.lock();
        (e.history(), e.size().rows as usize)
    };
    if history == 0 {
        p.view.grab = None;
        return None;
    }
    let track = strip.shrink2(vec2(0.0, 3.0));
    let id = view_id().with("scroll");
    // Pas d'arrêt de Tab ici : au clavier, l'historique a ses raccourcis.
    let resp = ui.interact(strip, id, Sense::CLICK | Sense::DRAG);
    resp.widget_info(|| WidgetInfo::labeled(Role::ScrollBar, true, "Défilement du terminal"));
    let held = resp.is_pointer_button_down_on() && ui.input(|i| i.pointer.primary_down());
    if let Some(pos) = resp.interact_pointer_pos().filter(|_| held) {
        let (top, h) = bar_handle(track.height(), rows, history, emu.lock().display_offset());
        let y = pos.y - track.top();
        let grab = *p.view.grab.get_or_insert(if (top..=top + h).contains(&y) { y - top } else { h / 2.0 });
        let span = track.height() - h;
        if span > 0.0 {
            let above = ((y - grab) / span).clamp(0.0, 1.0);
            emu.lock().scroll_to(((1.0 - above) * history as f32).round() as usize);
        }
    } else {
        p.view.grab = None;
    }
    let (top, h) = bar_handle(track.height(), rows, history, emu.lock().display_offset());
    let on = motion::hover(ui.ctx(), id, held || resp.hovered());
    let w = egui::lerp(4.0..=7.0, on);
    let handle = Rect::from_min_size(pos2(track.right() - 2.0 - w, track.top() + top), vec2(w, h));
    Some((handle, motion::mix(MUTED.gamma_multiply(0.55), MUTED, on)))
}

/// Cellule sous un point (colonne, ligne) et côté de la cellule, bornés à la grille.
fn cell_at(pos: Pos2, origin: Pos2, m: &Metrics, cols: u16, rows: u16) -> (usize, usize, Side) {
    let x = ((pos.x - origin.x) / m.cw).max(0.0);
    let y = ((pos.y - origin.y) / m.ch).max(0.0);
    let col = (x.floor() as usize).min(cols.saturating_sub(1) as usize);
    let row = (y.floor() as usize).min(rows.saturating_sub(1) as usize);
    let side = if x.fract() < 0.5 { Side::Left } else { Side::Right };
    (col, row, side)
}

#[allow(clippy::too_many_arguments)]
fn mouse(p: &mut TerminalPanel, ui: &mut Ui, resp: &egui::Response, emu: &crate::emu::SharedEmu, tab_id: &str, origin: Pos2, m: &Metrics, cols: u16, rows: u16, mode: TermMode, report: bool, covers: [Option<Rect>; 2]) {
    let hovered = resp.contains_pointer();
    let sgr = mode.contains(TermMode::SGR_MOUSE);
    let km = KeyMode { app_cursor: mode.contains(TermMode::APP_CURSOR) };
    let events: Vec<Event> = ui.input(|i| i.events.clone());
    let mut out = String::new();
    let mut wheel_lines = 0i32;
    for e in &events {
        match e {
            Event::MouseWheel { unit, delta, .. } if hovered => {
                let lines = match unit {
                    // Le programme qui a pris la souris reçoit un événement par cran.
                    MouseWheelUnit::Line => delta.y * if report { 1.0 } else { WHEEL_LINES },
                    MouseWheelUnit::Page => delta.y * rows as f32,
                    MouseWheelUnit::Point => delta.y / m.ch,
                };
                p.view.wheel += lines;
                let whole = p.view.wheel.trunc();
                p.view.wheel -= whole;
                wheel_lines += whole as i32;
            }
            Event::PointerButton { pos, button, pressed, modifiers } if report => {
                let inside = resp.rect.contains(*pos) && !covers.iter().flatten().any(|r| r.contains(*pos));
                let b = match button {
                    PointerButton::Primary => MouseButton::Left,
                    PointerButton::Secondary => MouseButton::Right,
                    PointerButton::Middle => MouseButton::Middle,
                    _ => continue,
                };
                if *pressed && !inside {
                    continue;
                }
                if !*pressed && p.view.held != Some(b) {
                    continue;
                }
                let (col, row, _) = cell_at(*pos, origin, m, cols, rows);
                if let Some(s) = keys::mouse_report(b, *pressed, false, col, row, *modifiers, sgr) {
                    out.push_str(&s);
                }
                p.view.held = if *pressed { Some(b) } else { None };
                p.view.last_cell = Some((col, row));
            }
            Event::PointerMoved(pos) if report && (hovered || p.view.held.is_some()) => {
                let any_motion = mode.contains(TermMode::MOUSE_MOTION);
                let drag = mode.contains(TermMode::MOUSE_DRAG) && p.view.held.is_some();
                if !(any_motion || drag) {
                    continue;
                }
                let (col, row, _) = cell_at(*pos, origin, m, cols, rows);
                if p.view.last_cell == Some((col, row)) {
                    continue;
                }
                p.view.last_cell = Some((col, row));
                let b = p.view.held.unwrap_or(MouseButton::None);
                let mods = ui.input(|i| i.modifiers);
                if let Some(s) = keys::mouse_report(b, true, true, col, row, mods, sgr) {
                    out.push_str(&s);
                }
            }
            _ => {}
        }
    }
    if wheel_lines != 0 {
        if report {
            let (col, row, _) = ui.input(|i| i.pointer.hover_pos()).map(|p| cell_at(p, origin, m, cols, rows)).unwrap_or((0, 0, Side::Left));
            let b = if wheel_lines > 0 { MouseButton::WheelUp } else { MouseButton::WheelDown };
            let mods = ui.input(|i| i.modifiers);
            for _ in 0..wheel_lines.unsigned_abs().min(20) {
                if let Some(s) = keys::mouse_report(b, true, false, col, row, mods, sgr) {
                    out.push_str(&s);
                }
            }
        } else if mode.contains(TermMode::ALT_SCREEN) && mode.contains(TermMode::ALTERNATE_SCROLL) {
            // Écran alternatif sans souris du programme : la molette envoie des flèches.
            out.push_str(&keys::wheel_arrows(wheel_lines.clamp(-20, 20), km));
        } else {
            emu.lock().scroll(Scroll::Delta(wheel_lines));
        }
    }
    if !out.is_empty() {
        p.send(tab_id, &out);
    }
    if report {
        p.view.selecting = false;
        return;
    }
    p.view.held = None;

    // Sélection : glisser, double-clic (mot), triple-clic (ligne).
    let pointer = ui.input(|i| i.pointer.interact_pos());
    if resp.triple_clicked() {
        if let Some(pos) = pointer {
            let (col, row, side) = cell_at(pos, origin, m, cols, rows);
            let mut e = emu.lock();
            let pt = e.point_at(row, col);
            e.start_selection(SelectionType::Lines, pt, side);
        }
    } else if resp.double_clicked() {
        if let Some(pos) = pointer {
            let (col, row, side) = cell_at(pos, origin, m, cols, rows);
            let mut e = emu.lock();
            let pt = e.point_at(row, col);
            e.start_selection(SelectionType::Semantic, pt, side);
        }
    } else if resp.drag_started_by(PointerButton::Primary) {
        if let Some(start) = ui.input(|i| i.pointer.press_origin()) {
            let (col, row, side) = cell_at(start, origin, m, cols, rows);
            let mut e = emu.lock();
            let pt = e.point_at(row, col);
            e.start_selection(SelectionType::Simple, pt, side);
            p.view.selecting = true;
        }
    } else if resp.clicked_by(PointerButton::Primary) {
        emu.lock().clear_selection();
    }
    if p.view.selecting && resp.dragged_by(PointerButton::Primary) {
        if let Some(pos) = pointer {
            let mut e = emu.lock();
            // Glissé au-dessus ou au-dessous de la grille : l'historique défile.
            if pos.y < origin.y {
                e.scroll(Scroll::Delta(1));
                ui.ctx().request_repaint();
            } else if pos.y > origin.y + rows as f32 * m.ch {
                e.scroll(Scroll::Delta(-1));
                ui.ctx().request_repaint();
            }
            let (col, row, side) = cell_at(pos, origin, m, cols, rows);
            let pt = e.point_at(row, col);
            e.update_selection(pt, side);
        }
    }
    if resp.drag_stopped() {
        p.view.selecting = false;
    }
}

fn context_menu(p: &mut TerminalPanel, resp: &egui::Response, emu: &crate::emu::SharedEmu, tab_id: &str) {
    let mut act = None;
    resp.context_menu(|ui| {
        ui.set_min_width(190.0);
        for (icon, label, a) in [("copy", "Copier", 0), ("paperclip", "Coller", 1), ("list-checks", "Tout sélectionner", 2), ("eraser", "Effacer", 3)] {
            if widgets::menu_item(ui, Some(icon), label, false).clicked() {
                act = Some(a);
                ui.close();
            }
        }
    });
    // egui rend le focus au clic sur le menu : il revient à la vue.
    if act.is_some() {
        p.focus_view_next();
    }
    match act {
        Some(0) => {
            if let Some(text) = emu.lock().selection_text() {
                resp.ctx.copy_text(text);
            }
        }
        Some(1) => {
            // Le collage arrive à l'image suivante (`Event::Paste`), la vue ayant le focus.
            resp.request_focus();
            resp.ctx.send_viewport_cmd(egui::ViewportCommand::RequestPaste);
        }
        Some(2) => emu.lock().select_all(),
        Some(3) => p.clear_tab(tab_id),
        _ => {}
    }
}

// ---------------------------------------------------------------------------
// Couleurs

fn rgb(c: Rgb) -> Color32 {
    theme::term_rgb(c.r, c.g, c.b)
}

/// Couleur d'une cellule : jetons du thème, palette 256 et vraies couleurs par les
/// fonctions de `hector_core::theme` ; couleurs redéfinies par le programme (OSC 4)
/// comprises.
fn resolve(c: Color, colors: &Colors) -> Color32 {
    match c {
        Color::Spec(v) => rgb(v),
        Color::Indexed(i) => colors[i as usize].map(rgb).unwrap_or_else(|| theme::term_indexed(i)),
        Color::Named(n) => {
            let idx = n as usize;
            match n {
                NamedColor::Foreground | NamedColor::BrightForeground | NamedColor::DimForeground => *TERM_FG,
                NamedColor::Background => *TERM_BG,
                NamedColor::Cursor => *TERM_CURSOR,
                _ if idx < 16 => colors[idx].map(rgb).unwrap_or(*TERM_ANSI[idx]),
                _ => {
                    let base = idx.saturating_sub(NamedColor::DimBlack as usize).min(7);
                    *TERM_ANSI[base]
                }
            }
        }
    }
}

fn readable(cache: &mut HashMap<(Color32, Color32), Color32>, fg: Color32, bg: Color32) -> Color32 {
    *cache.entry((fg, bg)).or_insert_with(|| theme::term_readable(fg, bg))
}

// ---------------------------------------------------------------------------
// Grille

/// Style d'un caractère.
#[derive(Clone, Copy, PartialEq)]
struct Style {
    fg: Color32,
    bold: bool,
    italic: bool,
    underline: bool,
    strike: bool,
}

impl Style {
    fn format(self, font: &FontId) -> TextFormat {
        TextFormat {
            font_id: font.clone(),
            color: self.fg,
            italics: self.italic,
            underline: if self.underline { Stroke::new(1.0, self.fg) } else { Stroke::NONE },
            strikethrough: if self.strike { Stroke::new(1.0, self.fg) } else { Stroke::NONE },
            ..TextFormat::default()
        }
    }
}

/// Segment d'une ligne : caractères consécutifs à l'avance d'une cellule, mis en page
/// en un seul texte (une section par style), posé à la colonne de sa première cellule.
/// Les glyphes d'une même police monospace tombent alors exactement sur leurs cellules.
struct Segment {
    col: usize,
    job: LayoutJob,
    last: Option<Style>,
    /// Cellules vides depuis le dernier caractère (espaces à écrire avant le suivant).
    blanks: usize,
    /// Gras simulé : mêmes positions, seuls les caractères gras sont écrits.
    bold: Option<(LayoutJob, usize)>,
}

impl Segment {
    fn new(col: usize) -> Self {
        Segment { col, job: LayoutJob::default(), last: None, blanks: 0, bold: None }
    }

    /// Texte ajouté à la dernière section si elle a ce style, sinon à une nouvelle.
    fn push(job: &mut LayoutJob, last: &mut Option<Style>, text: &str, style: Style, font: &FontId) {
        match job.sections.last_mut() {
            Some(sec) if *last == Some(style) => {
                job.text.push_str(text);
                sec.byte_range.end = egui::text::ByteIndex(job.text.len());
            }
            _ => {
                job.append(text, 0.0, style.format(font));
                *last = Some(style);
            }
        }
    }

    /// Caractère (et ses caractères de largeur nulle) de la cellule `col`.
    fn add(&mut self, col: usize, text: &str, style: Style, font: &FontId) {
        if self.blanks > 0 {
            // Espaces sans soulignement ni barré : le style précédent s'il n'en a pas.
            let plain = Style { underline: false, strike: false, ..self.last.unwrap_or(style) };
            Self::push(&mut self.job, &mut self.last, &" ".repeat(self.blanks), plain, font);
            self.blanks = 0;
        }
        Self::push(&mut self.job, &mut self.last, text, style, font);
        if style.bold {
            // Cellules sautées depuis le dernier caractère gras : espaces invisibles.
            let cells = col - self.col;
            let (job, done) = self.bold.get_or_insert_with(|| (LayoutJob::default(), 0));
            if cells > *done {
                let invisible = Style { fg: Color32::TRANSPARENT, bold: false, italic: false, underline: false, strike: false };
                let mut none = None;
                Self::push(job, &mut none, &" ".repeat(cells - *done), invisible, font);
            }
            let mut none = None;
            Self::push(job, &mut none, text, style, font);
            *done = cells + 1;
        }
    }

    fn finish(self, f: &mut FontsView<'_>, out: &mut Vec<Shape>, pos: Pos2, ppp: f32) {
        if self.job.text.is_empty() {
            return;
        }
        if let Some((bold, _)) = self.bold {
            // Gras simulé : la police monospace n'a pas de graisse grasse chargée.
            out.push(Shape::galley(pos + vec2(1.0 / ppp, 0.0), f.layout_job(bold), *TERM_FG));
        }
        out.push(Shape::galley(pos, f.layout_job(self.job), *TERM_FG));
    }
}

/// Formes de la grille (fonds, texte, cadres, curseur), posées à partir de `origin`.
pub(crate) fn paint_grid(
    f: &mut FontsView<'_>,
    e: &Emu,
    origin: Pos2,
    m: &Metrics,
    focused: bool,
    fits: &mut HashMap<char, bool>,
    readable_cache: &mut HashMap<(Color32, Color32), Color32>,
    missing: &mut String,
) -> Vec<Shape> {
    let font = font();
    let term = &e.term;
    let content = term.renderable_content();
    let colors = content.colors;
    let offset = content.display_offset;
    let selection = content.selection;
    let grid = term.grid();
    let cols = grid.columns();
    let rows = grid.screen_lines();
    let mut shapes: Vec<Shape> = Vec::with_capacity(rows * 6);
    let mut text_shapes: Vec<Shape> = Vec::with_capacity(rows * 8);

    // Curseur : forme (creux sans le focus), cellule de l'écran.
    let cursor_shape = match content.cursor.shape {
        CursorShape::Hidden => None,
        _ if !focused => Some(CursorShape::HollowBlock),
        s => Some(s),
    };
    let cursor = cursor_shape.and_then(|s| point_to_viewport(offset, content.cursor.point).filter(|v| v.line < rows).map(|v| (v.line, v.column.0, s)));
    let block_at = cursor.filter(|c| c.2 == CursorShape::Block).map(|c| (c.0, c.1));
    let x_of = |col: usize| snap(origin.x + col as f32 * m.cw, m.ppp);
    let glyph_dy = snap((m.ch - m.glyph_h) / 2.0, m.ppp);

    for r in 0..rows {
        let line = Line(r as i32 - offset as i32);
        let row = &grid[line];
        let top = origin.y + r as f32 * m.ch;
        // Fonds : passages de même couleur.
        let mut bg_run: Option<(usize, Color32)> = None;
        let mut open: Option<Segment> = None;
        let text_y = snap(top + glyph_dy, m.ppp);
        let mut col = 0;
        while col < cols {
            let cell: &Cell = &row[Column(col)];
            let flags = cell.flags;
            if flags.contains(Flags::WIDE_CHAR_SPACER) {
                col += 1;
                continue;
            }
            let wide = flags.contains(Flags::WIDE_CHAR);
            let span = if wide && col + 1 < cols { 2 } else { 1 };
            let point = Point::new(line, Column(col));
            let selected = selection.is_some_and(|s| s.contains(point));
            let default_bg = cell.bg == Color::Named(NamedColor::Background);
            let mut fg = resolve(cell.fg, colors);
            let mut bg = if default_bg { *TERM_BG } else { resolve(cell.bg, colors) };
            let mut plain_bg = default_bg;
            if flags.contains(Flags::INVERSE) {
                std::mem::swap(&mut fg, &mut bg);
                plain_bg = false;
            }
            if selected {
                bg = *TERM_SELECTION;
                plain_bg = false;
            }
            let under_cursor = block_at == Some((r, col));
            if under_cursor {
                bg = *TERM_CURSOR;
                fg = *TERM_BG;
                plain_bg = false;
            } else if !(fg == *TERM_FG && plain_bg) {
                fg = readable(readable_cache, fg, bg);
            }
            if flags.contains(Flags::DIM) && !under_cursor {
                fg = fg.gamma_multiply(DIM);
            }
            // Fond.
            let this_bg = (!plain_bg).then_some(bg);
            match (bg_run, this_bg) {
                (Some((_, c)), Some(b)) if c == b => {}
                (prev, next) => {
                    if let Some((start, c)) = prev {
                        shapes.push(Shape::rect_filled(Rect::from_min_max(pos2(x_of(start), top), pos2(x_of(col), top + m.ch)), CornerRadius::ZERO, c));
                    }
                    bg_run = next.map(|b| (col, b));
                }
            }
            // Texte.
            let style = Style {
                fg,
                bold: flags.contains(Flags::BOLD),
                italic: flags.contains(Flags::ITALIC),
                underline: flags.intersects(Flags::ALL_UNDERLINES),
                strike: flags.contains(Flags::STRIKEOUT),
            };
            let c = cell.c;
            let hidden = flags.contains(Flags::HIDDEN);
            let blank = (c == ' ' || c == '\t' || c == '\0' || hidden) && !style.underline && !style.strike;
            if blank || flags.contains(Flags::LEADING_WIDE_CHAR_SPACER) {
                if let Some(seg) = open.as_mut() {
                    seg.blanks += span;
                }
                col += span;
                continue;
            }
            let ch = if hidden { ' ' } else { c };
            // (`fits_cell` d'abord : il relève aussi les écritures sans police chargée.)
            let fits_one = fits_cell(f, &font, m, fits, missing, ch);
            let solo = wide || boxdraw::handles(ch) || !fits_one;
            if solo {
                if let Some(seg) = open.take() {
                    let x = x_of(seg.col);
                    seg.finish(f, &mut text_shapes, pos2(x, text_y), m.ppp);
                }
                let cell_rect = Rect::from_min_max(pos2(x_of(col), top), pos2(x_of(col + span), top + m.ch));
                if !boxdraw::paint(&mut text_shapes, cell_rect, ch, style.fg, m.ppp) {
                    let mut text = ch.to_string();
                    if let Some(z) = cell.zerowidth() {
                        text.extend(z.iter());
                    }
                    solo_glyph(f, &mut text_shapes, &font, cell_rect, &text, style, m, glyph_dy);
                }
                col += span;
                continue;
            }
            let mut text = String::with_capacity(4);
            text.push(ch);
            if let Some(z) = cell.zerowidth() {
                text.extend(z.iter());
            }
            open.get_or_insert_with(|| Segment::new(col)).add(col, &text, style, &font);
            col += span;
        }
        if let Some((start, c)) = bg_run {
            shapes.push(Shape::rect_filled(Rect::from_min_max(pos2(x_of(start), top), pos2(x_of(cols), top + m.ch)), CornerRadius::ZERO, c));
        }
        if let Some(seg) = open.take() {
            let x = x_of(seg.col);
            seg.finish(f, &mut text_shapes, pos2(x, text_y), m.ppp);
        }
    }

    // Curseur (le bloc plein est déjà dans les fonds et le texte).
    if let Some((r, c, shape)) = cursor {
        let wide = grid[Line(r as i32 - offset as i32)][Column(c)].flags.contains(Flags::WIDE_CHAR);
        let w = if wide { 2.0 } else { 1.0 } * m.cw;
        let cell = Rect::from_min_size(pos2(x_of(c), origin.y + r as f32 * m.ch), vec2(w, m.ch));
        let t = snap(2.0, m.ppp).max(1.0 / m.ppp);
        match shape {
            CursorShape::Block => {
                shapes.push(Shape::rect_filled(cell, CornerRadius::ZERO, *TERM_CURSOR));
            }
            CursorShape::Beam => text_shapes.push(Shape::rect_filled(Rect::from_min_size(cell.min, vec2(t, m.ch)), CornerRadius::ZERO, *TERM_CURSOR)),
            CursorShape::Underline => text_shapes.push(Shape::rect_filled(Rect::from_min_max(pos2(cell.left(), cell.bottom() - t), cell.max), CornerRadius::ZERO, *TERM_CURSOR)),
            _ => text_shapes.push(Shape::rect_stroke(cell.shrink(0.5), CornerRadius::ZERO, Stroke::new(1.0, *TERM_CURSOR), StrokeKind::Inside)),
        }
    }
    shapes.extend(text_shapes);
    shapes
}

fn job(text: &str, font: &FontId, s: Style) -> LayoutJob {
    let mut job = LayoutJob::default();
    job.append(text, 0.0, s.format(font));
    job
}

/// Le caractère a-t-il l'avance d'une cellule avec la police du terminal ?
/// Les caractères qu'aucune police chargée n'a sont ajoutés à `missing` (première
/// rencontre seulement).
fn fits_cell(f: &mut FontsView<'_>, font: &FontId, m: &Metrics, cache: &mut HashMap<char, bool>, missing: &mut String, c: char) -> bool {
    if c.is_ascii_graphic() {
        return true;
    }
    *cache.entry(c).or_insert_with(|| {
        if !f.has_glyph(font, c) {
            missing.push(c);
        }
        (f.glyph_width(font, c) - m.cw).abs() <= m.cw * 0.02
    })
}

/// Caractère posé seul, centré dans ses cellules (réduit s'il déborde).
#[allow(clippy::too_many_arguments)]
fn solo_glyph(f: &mut FontsView<'_>, out: &mut Vec<Shape>, font: &FontId, cell: Rect, text: &str, s: Style, m: &Metrics, glyph_dy: f32) {
    let mut g = f.layout_job(job(text, font, s));
    let room = cell.width();
    if g.size().x > room * 1.02 && g.size().x > 0.0 {
        let smaller = FontId::new(font.size * room / g.size().x, font.family.clone());
        g = f.layout_job(job(text, &smaller, s));
    }
    let x = snap(cell.left() + (room - g.size().x) / 2.0, m.ppp);
    let y = snap(cell.top() + glyph_dy + (m.glyph_h - g.size().y).max(0.0) / 2.0, m.ppp);
    if s.bold {
        out.push(Shape::galley(pos2(x + 1.0 / m.ppp, y), g.clone(), s.fg));
    }
    out.push(Shape::galley(pos2(x, y), g, s.fg));
}

impl TerminalPanel {
    /// Le focus revient à la vue à la prochaine image (onglet choisi, collage).
    pub(crate) fn focus_view_next(&mut self) {
        self.focus_view = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::epaint::TextShape;

    #[test]
    fn scroll_bar_handle_and_exited_rows() {
        // En bas, puis tout en haut ; jamais plus petite que le minimum ni hors de la piste.
        assert_eq!(bar_handle(400.0, 20, 60, 0), (300.0, 100.0));
        assert_eq!(bar_handle(400.0, 20, 60, 60), (0.0, 100.0));
        assert_eq!(bar_handle(400.0, 20, 9980, 0), (400.0 - BAR_MIN, BAR_MIN));
        assert_eq!(bar_handle(20.0, 20, 9980, 0), (0.0, 20.0));
        // Shell arrêté, 3 lignes de trop : masquées en bas, découvertes en remontant.
        assert_eq!([0, 1, 3, 50].map(|o| hidden_rows(22, 20, o)), [3, 2, 0, 0]);
        assert_eq!(hidden_rows(5, 20, 0), 0);
    }

    /// Formes de la grille d'un émulateur nourri de `bytes`, et dimensions des cellules.
    fn grid(bytes: &[u8], cols: u16, rows: u16, focused: bool) -> (Vec<Shape>, Metrics) {
        let ctx = egui::Context::default();
        // Polices de l'application (Cascadia Mono ou Consolas, repli Segoe UI) : appliquées
        // à l'image suivante.
        ctx.set_fonts(hector_core::fonts::definitions());
        let mut warm = ctx.run_ui(egui::RawInput::default(), |_| {});
        warm.textures_delta.clear();
        let mut out = None;
        let mut full = ctx.run_ui(egui::RawInput::default(), |ui| {
            let m = Metrics::measure(ui);
            let mut e = Emu::new(cols, rows);
            e.feed(bytes);
            let shapes = ui.fonts_mut(|f| paint_grid(f, &e, Pos2::ZERO, &m, focused, &mut HashMap::new(), &mut HashMap::new(), &mut String::new()));
            out = Some((shapes, m));
        });
        full.textures_delta.clear();
        out.expect("une image")
    }

    fn texts(shapes: &[Shape]) -> Vec<(String, Pos2, Color32)> {
        shapes
            .iter()
            .filter_map(|s| match s {
                Shape::Text(TextShape { pos, galley, fallback_color, .. }) => Some((galley.job.text.clone(), *pos, *fallback_color)),
                _ => None,
            })
            .collect()
    }

    /// Couleur du caractère `c` dans les textes dessinés (section qui le contient).
    fn color_of(shapes: &[Shape], c: char) -> Option<Color32> {
        shapes.iter().find_map(|s| match s {
            Shape::Text(TextShape { galley, .. }) => {
                let i = galley.job.text.find(c)?;
                galley.job.sections.iter().find(|sec| sec.byte_range.contains(&egui::text::ByteIndex(i))).map(|sec| sec.format.color).filter(|c| *c != Color32::TRANSPARENT)
            }
            _ => None,
        })
    }

    #[test]
    fn every_run_starts_at_its_column() {
        // Texte, caractère large, cadre, accent : chacun à sa colonne.
        let (shapes, m) = grid("ab日c─é xy".as_bytes(), 20, 2, false);
        let t = texts(&shapes);
        let x = |col: usize| snap(col as f32 * m.cw, m.ppp);
        let find = |s: &str| t.iter().find(|(text, _, _)| text == s).unwrap_or_else(|| panic!("« {s} » absent : {t:?}"));
        assert_eq!(find("ab").1.x, x(0));
        // Caractère large : centré sur ses deux cellules (colonnes 2 et 3).
        let (_, pos, _) = find("日");
        assert!(pos.x >= x(2) - 0.5 && pos.x < x(4), "日 à {pos:?}");
        assert_eq!(find("c").1.x, x(4));
        // Le cadre (colonne 5) est dessiné par le client : aucun texte « ─ ».
        assert!(t.iter().all(|(s, _, _)| !s.contains('─')));
        let arms: Vec<Rect> = shapes.iter().filter_map(|s| match s {
            Shape::Rect(r) if r.rect.height() < m.ch / 2.0 && r.rect.left() >= x(5) - 0.5 && r.rect.right() <= x(6) + 0.5 => Some(r.rect),
            _ => None,
        }).collect();
        let (left, right) = arms.iter().fold((f32::MAX, f32::MIN), |(l, r), a| (l.min(a.left()), r.max(a.right())));
        assert!((left - x(5)).abs() < 0.6 && (right - x(6)).abs() < 0.6, "trait horizontal du cadre d'un bord à l'autre : {arms:?}");
        // Espaces internes gardés dans un passage du même style.
        assert_eq!(find("é xy").1.x, x(6));
    }

    #[test]
    fn bold_keeps_the_columns() {
        // Gras simulé : second texte aux mêmes colonnes, décalé d'un pixel, gras seul visible.
        let (shapes, m) = grid(b"ab [1mcd[0m e", 20, 2, false);
        let t = texts(&shapes);
        let main = t.iter().find(|(s, _, _)| s == "ab cd e").expect("texte principal");
        let bold = t.iter().find(|(s, _, _)| s.trim() == "cd").expect("texte gras");
        assert_eq!(bold.0, "   cd", "gras aligné sur les mêmes cellules");
        assert!((bold.1.x - main.1.x - 1.0 / m.ppp).abs() < 0.01);
    }

    #[test]
    fn colors_come_from_the_theme() {
        // Rouge ANSI, palette 256, vraie couleur, inverse.
        let (shapes, _) = grid(b"\x1b[31mR\x1b[0m \x1b[38;5;21mB\x1b[0m \x1b[38;2;10;200;30mG\x1b[0m \x1b[7mI\x1b[0m", 20, 2, false);
        let color = |c: char| color_of(&shapes, c).unwrap_or_else(|| panic!("« {c} » absent"));
        let bg = *TERM_BG;
        assert_eq!(color('R'), theme::term_readable(*TERM_ANSI[1], bg));
        assert_eq!(color('B'), theme::term_readable(theme::term_indexed(21), bg));
        assert_eq!(color('G'), theme::term_readable(theme::term_rgb(10, 200, 30), bg));
        // Inverse : texte de la couleur du fond, sur un fond de la couleur du texte.
        assert_eq!(color('I'), theme::term_readable(*TERM_BG, *TERM_FG));
        // Une seule mise en page pour la ligne : quatre couleurs, quatre sections.
        let line = texts(&shapes).into_iter().find(|(t, _, _)| t.starts_with('R')).expect("ligne");
        assert_eq!(line.0, "R B G I");
        assert!(shapes.iter().any(|s| matches!(s, Shape::Rect(r) if r.fill == *TERM_FG)), "fond inversé");
    }

    #[test]
    fn cursor_follows_focus_and_visibility() {
        // Focus : bloc plein ; sans focus : contour creux ; caché : rien.
        let (focused, _) = grid(b"$ ", 10, 2, true);
        assert!(focused.iter().any(|s| matches!(s, Shape::Rect(r) if r.fill == *TERM_CURSOR)));
        let (blurred, _) = grid(b"$ ", 10, 2, false);
        assert!(blurred.iter().any(|s| matches!(s, Shape::Rect(r) if r.fill == Color32::TRANSPARENT && r.stroke.color == *TERM_CURSOR)));
        let (hidden, _) = grid(b"$ \x1b[?25l", 10, 2, true);
        assert!(!hidden.iter().any(|s| matches!(s, Shape::Rect(r) if r.fill == *TERM_CURSOR || r.stroke.color == *TERM_CURSOR)));
        // Barre (DECSCUSR 6).
        let (beam, m) = grid(b"$ \x1b[6 q", 10, 2, true);
        assert!(beam.iter().any(|s| matches!(s, Shape::Rect(r) if r.fill == *TERM_CURSOR && r.rect.width() < m.cw / 2.0)));
    }
}
