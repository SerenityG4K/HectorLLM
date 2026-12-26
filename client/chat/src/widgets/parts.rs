//! Briques des widgets du chat (CSS `.chat-widget …`) : paragraphes, tableaux,
//! onglets, pagination, boutons de copie, listes numérotées.

use egui::{Align, Color32, CursorIcon, Id, Label, Layout, Rect, Response, RichText, Role, Sense, Stroke, Ui, WidgetInfo, pos2, vec2};
use hector_core::theme::*;
use hector_core::motion;
use hector_core::widgets::{self, Btn, focus_ring};

use crate::paint;

/// Taille du texte courant des widgets.
pub const TEXT_SIZE: f32 = 14.5;
/// Liens et onglets actifs des widgets (CSS #945242).
pub const LINK: Tok = WAIT_TEXT;
/// Fond des cartes internes (CSS #f3f0e9).
pub const INNER: Tok = CODE_BG;

/// Paragraphe (retours à la ligne conservés, comme `white-space: pre-wrap`).
pub fn para(ui: &mut Ui, text: &str, color: impl Into<Color32>) -> Response {
    let color: Color32 = color.into();
    ui.add(Label::new(RichText::new(text).size(TEXT_SIZE).color(color).line_height(Some((TEXT_SIZE * 1.6).round()))).wrap().selectable(true))
}

pub fn strong_text(ui: &mut Ui, text: &str) -> Response {
    ui.add(Label::new(RichText::new(text).font(strong(TEXT_SIZE)).color(TEXT)).wrap().selectable(true))
}

pub fn small(ui: &mut Ui, text: &str, color: impl Into<Color32>) -> Response {
    let color: Color32 = color.into();
    ui.add(Label::new(RichText::new(text).size(13.0).color(color)).wrap())
}

/// Liste numérotée ou à puces : `marker` dans une gouttière, puis le contenu.
pub fn list_item(ui: &mut Ui, marker: &str, add: impl FnOnce(&mut Ui)) {
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let (rect, _) = ui.allocate_exact_size(vec2(18.0, (TEXT_SIZE * 1.6).round()), Sense::hover());
        ui.painter().text(pos2(rect.right(), rect.center().y), egui::Align2::RIGHT_CENTER, marker, body(TEXT_SIZE), *TEXT_DIM);
        ui.allocate_ui_with_layout(vec2(ui.available_width(), 0.0), Layout::top_down(Align::Min), |ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            add(ui);
        });
    });
}

/// Contenu d'une cellule de tableau.
#[derive(Clone, Debug)]
pub enum Cell {
    Text(String),
    Bold(String),
    Link(String, String),
}

impl Cell {
    fn text(&self) -> &str {
        match self {
            Cell::Text(t) | Cell::Bold(t) | Cell::Link(t, _) => t,
        }
    }
}

/// Tableau à colonnes égales, lignes séparées par un filet (CSS `.chat-widget table`).
pub fn table(ui: &mut Ui, head: &[Cell], rows: &[Vec<Cell>]) {
    let cols = head.len().max(rows.iter().map(Vec::len).max().unwrap_or(0));
    if cols == 0 {
        return;
    }
    let width = ui.available_width();
    let cw = (width / cols as f32).max(70.0);
    let total = cw * cols as f32;
    let font = |bold: bool| if bold { strong(13.0) } else { body(13.0) };
    let draw_row = |ui: &mut Ui, cells: &[Cell], header: bool| {
        let galleys: Vec<_> = (0..cols)
            .map(|i| {
                let cell = cells.get(i);
                let bold = header || matches!(cell, Some(Cell::Bold(_)));
                let color = if matches!(cell, Some(Cell::Link(..))) { LINK } else { TEXT };
                paint::wrapped(ui, cell.map(Cell::text).unwrap_or(""), font(bold), color, cw - 20.0)
            })
            .collect();
        let h = galleys.iter().map(|g| g.size().y).fold(0.0, f32::max) + 20.0;
        let (rect, _) = ui.allocate_exact_size(vec2(total, h), Sense::hover());
        for (i, g) in galleys.into_iter().enumerate() {
            let r = Rect::from_min_size(pos2(rect.left() + i as f32 * cw + 10.0, rect.top() + 10.0), vec2(cw - 20.0, g.size().y));
            let mut child = paint::child(ui, r, Layout::top_down(Align::Min));
            match cells.get(i) {
                Some(Cell::Link(t, url)) => {
                    let resp = child.add(Label::new(g).sense(Sense::click()));
                    let t = t.clone();
                    resp.widget_info(|| WidgetInfo::labeled(Role::Link, true, &t));
                    let resp = resp.on_hover_cursor(CursorIcon::PointingHand).on_hover_text(url);
                    if resp.clicked() {
                        if let Some(safe) = paint::safe_url(url) {
                            ui.ctx().open_url(egui::OpenUrl::new_tab(safe));
                        }
                    }
                }
                _ => {
                    child.add(Label::new(g).selectable(true));
                }
            }
        }
        ui.painter().hline(rect.left()..=rect.right(), rect.bottom() - 0.5, Stroke::new(1.0, BORDER));
    };
    egui::ScrollArea::horizontal().id_salt(ui.next_auto_id()).auto_shrink([false, true]).show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        ui.vertical(|ui| {
            if !head.is_empty() {
                draw_row(ui, head, true);
            }
            for r in rows {
                draw_row(ui, r, false);
            }
        });
    });
}

/// Onglets (CSS `.widget-tabs`) ; renvoie l'index choisi.
pub fn tabs(ui: &mut Ui, id: Id, labels: &[String], current: usize) -> usize {
    let mut chosen = current;
    let top = ui.cursor().top();
    let left = ui.cursor().left();
    let width = ui.available_width();
    egui::ScrollArea::horizontal().id_salt(id.with("scroll")).auto_shrink([false, true]).show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            for (i, label) in labels.iter().enumerate() {
                let active = i == current;
                let font = body(14.0);
                let galley = ui.fonts_mut(|f| f.layout_no_wrap(label.clone(), font, *TEXT));
                let (rect, resp) = ui.allocate_exact_size(vec2(galley.size().x + 24.0, galley.size().y + 18.0), Sense::click());
                resp.widget_info(|| WidgetInfo::selected(Role::Tab, true, active, label));
                let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
                let on = motion::toward(ui.ctx(), resp.id.with("on"), active, motion::BASE);
                let color = motion::mix(motion::mix(TEXT_DIM, TEXT, motion::hover(ui.ctx(), resp.id, resp.hovered())), LINK, on);
                ui.painter().galley(pos2(rect.left() + 12.0, rect.top() + 9.0), galley, color);
                if on > 0.0 {
                    // Le trait de l'onglet choisi s'ouvre depuis son milieu.
                    let half = rect.width() / 2.0 * on;
                    ui.painter().hline(rect.center().x - half..=rect.center().x + half, rect.bottom() - 1.0, Stroke::new(2.0, LINK));
                }
                focus_ring(ui, &resp, RADIUS_XS);
                if resp.clicked() {
                    chosen = i;
                }
            }
        });
    });
    let bottom = ui.cursor().top() - ui.spacing().item_spacing.y;
    ui.painter().hline(left..=left + width, bottom.max(top) - 0.5, Stroke::new(1.0, BORDER));
    ui.add_space(12.0);
    chosen
}

/// Pagination « Précédent · i / n · Suivant » (CSS `.widget-pager`).
pub fn pager(ui: &mut Ui, index: usize, count: usize) -> usize {
    let mut out = index;
    ui.add_space(6.0);
    let r = ui.available_rect_before_wrap();
    ui.painter().hline(r.left()..=r.right(), r.top(), Stroke::new(1.0, BORDER));
    ui.add_space(12.0);
    ui.horizontal(|ui| {
        if Btn::ghost("Précédent").small().enabled(index > 0).show(ui).clicked() {
            out = index.saturating_sub(1);
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if Btn::ghost("Suivant").small().enabled(index + 1 < count).show(ui).clicked() {
                out = (index + 1).min(count.saturating_sub(1));
            }
            ui.centered_and_justified(|ui| {
                ui.label(RichText::new(format!("{} / {}", index + 1, count)).size(13.0).color(TEXT));
            });
        });
    });
    out
}

/// Bouton « Copier » qui devient « Copié » (CSS `.btn-ghost.btn-sm`).
pub fn copy(ui: &mut Ui, id: Id, text: &str, label: &str) {
    let done: bool = ui.data(|d| d.get_temp(id).unwrap_or(false));
    if Btn::ghost(if done { "Copié" } else { label }).small().show(ui).clicked() {
        ui.ctx().copy_text(text.to_owned());
        ui.data_mut(|d| d.insert_temp(id, true));
    }
}

/// Bouton de choix (CSS `.widget-choice`).
pub fn choice(ui: &mut Ui, text: &str, selected: bool, enabled: bool, full_width: bool, min_height: f32) -> Response {
    let max_w = if full_width { ui.available_width() } else { (ui.available_width()).min(520.0) };
    let galley = paint::wrapped(ui, text, body(TEXT_SIZE), TEXT, max_w - 32.0);
    let w = if full_width { ui.available_width() } else { galley.size().x + 32.0 };
    let h = (galley.size().y + 24.0).max(min_height);
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(vec2(w, h), sense);
    resp.widget_info(|| WidgetInfo::selected(Role::Button, enabled, selected, text));
    let resp = if enabled { resp.on_hover_cursor(CursorIcon::PointingHand) } else { resp };
    let t = motion::hover(ui.ctx(), resp.id, selected || (enabled && resp.hovered()));
    let alpha = if enabled { 1.0 } else { 0.55 };
    let rest = (SURFACE.gamma_multiply(alpha), BORDER.gamma_multiply(alpha));
    let hot = (SURFACE.lerp_to_gamma(*ACCENT, 0.2).gamma_multiply(alpha), CHART_SERIES[0].gamma_multiply(alpha));
    widgets::tile(ui.painter(), rect, RADIUS_SM, rest, hot, t);
    let pos = if full_width { pos2(rect.center().x - galley.size().x / 2.0, rect.center().y - galley.size().y / 2.0) } else { pos2(rect.left() + 16.0, rect.center().y - galley.size().y / 2.0) };
    ui.painter().galley(pos, galley, TEXT.gamma_multiply(alpha));
    focus_ring(ui, &resp, RADIUS_SM);
    resp
}

/// Titre de section interne (CSS `.chat-widget h4`).
pub fn h4(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).font(strong(13.0)).color(TEXT_DIM));
}
