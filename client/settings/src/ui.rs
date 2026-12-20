//! Éléments d'interface propres aux réglages, sur le modèle des classes CSS
//! d'origine : `.modal-body h3`, `.setting-row`, `.setting-number`, `.pv-notice`,
//! `.pv-badge`, `.pv-glyph`, `.pv-chip`, `.pv-linklike`, `details > summary`…
//! Les couleurs et rayons viennent tous de `hector_core::theme`.

use egui::text::{LayoutJob, TextFormat};
use egui::{
    Align, Color32, CornerRadius, CursorIcon, Frame, Label, Layout, Margin, Rect, Response, RichText, Role, ScrollArea, Sense, Stroke,
    StrokeKind, TextEdit, Ui, Vec2, WidgetInfo, pos2, vec2,
};
use hector_core::icons;
use hector_core::theme::*;
use hector_core::widgets::{self, focus_ring};

use crate::provider_logic::{Choice, Group};

/// Titre de section : en lettres ordinaires, plus grand et contrasté que le texte
/// (les petites capitales grises d'origine se lisaient mal), bien détaché de la section
/// précédente.
pub fn h3(ui: &mut Ui, text: &str, first: bool) {
    if !first {
        ui.add_space(30.0);
    }
    ui.label(RichText::new(text).font(strong(16.0)).color(TEXT));
    ui.add_space(10.0);
}

/// Taille et longueur de ligne des descriptions de réglages.
const DESC_SIZE: f32 = 13.5;
/// Au-delà, une ligne se lit mal : la description s'arrête à cette largeur.
const READING_MAX: f32 = 600.0;

/// Texte d'aide discret (`.muted.hint-text`).
pub fn muted_hint(ui: &mut Ui, text: &str) {
    ui.add_space(8.0);
    ui.add(Label::new(RichText::new(text).size(12.5).color(TEXT_DIM).line_height(Some(18.0))).wrap());
}

/// Paragraphe secondaire (`.setting-desc`, `.pv-help`).
pub fn desc(ui: &mut Ui, text: &str) -> Response {
    let w = ui.available_width().min(READING_MAX);
    ui.allocate_ui_with_layout(vec2(w, 0.0), Layout::top_down(Align::Min), |ui| ui.add(Label::new(rich(text, DESC_SIZE, TEXT_DIM)).wrap())).inner
}

/// Texte avec des segments `code` entre accents graves (rendus en chasse fixe).
pub fn rich(text: &str, size: f32, color: impl Into<Color32>) -> LayoutJob {
    let color: Color32 = color.into();
    let mut job = LayoutJob::default();
    let normal = TextFormat { font_id: body(size), color, line_height: Some((size * 1.5).round()), ..Default::default() };
    let code = TextFormat { font_id: mono(size * 0.92), color: *TEXT, background: *BG_ELEV_2, line_height: Some((size * 1.5).round()), ..Default::default() };
    for (i, part) in text.split('`').enumerate() {
        if !part.is_empty() {
            job.append(part, 0.0, if i % 2 == 1 { code.clone() } else { normal.clone() });
        }
    }
    job
}

/// Message d'erreur précédé d'une icône (`.error-text`).
pub fn error_line(ui: &mut Ui, text: &str, size: f32) {
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        ui.add_space(0.0);
        icons::show(ui, "alert", 15.0, DANGER);
        let w = ui.available_width();
        ui.allocate_ui_with_layout(vec2(w, 0.0), Layout::top_down(Align::Min), |ui| {
            ui.add(Label::new(RichText::new(text).size(size).color(DANGER)).wrap().selectable(true));
        });
    });
}

/// Message de réussite (`.pv-status`).
pub fn status_line(ui: &mut Ui, text: &str) {
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        icons::show(ui, "check", 14.0, ACCENT_HOVER);
        let w = ui.available_width();
        ui.allocate_ui_with_layout(vec2(w, 0.0), Layout::top_down(Align::Min), |ui| {
            ui.add(Label::new(RichText::new(text).size(13.0).color(TEXT)).wrap());
        });
    });
}

/// Avertissement (`.pv-notice`) : teinte d'accent, ou neutre (`soft`).
pub fn notice(ui: &mut Ui, icon: &str, text: &str, soft: bool) {
    let (fill, stroke, icon_color) =
        if soft { (*BG_ELEV_2, *BORDER, TEXT_DIM) } else { (ACCENT.gamma_multiply(0.16), ACCENT.gamma_multiply(0.7), ACCENT_HOVER) };
    Frame::new()
        .fill(fill)
        .stroke(Stroke::new(1.0, stroke))
        .corner_radius(RADIUS_SM)
        .inner_margin(Margin::symmetric(11, 9))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                icons::show(ui, icon, 15.0, icon_color);
                let w = ui.available_width();
                ui.allocate_ui_with_layout(vec2(w, 0.0), Layout::top_down(Align::Min), |ui| {
                    ui.add(Label::new(RichText::new(text).size(12.5).color(TEXT).line_height(Some(18.0))).wrap());
                });
            });
        });
}

/// Avertissement de danger (`.cs-warning`).
pub fn danger_notice(ui: &mut Ui, text: &str) {
    Frame::new()
        .fill(DANGER.gamma_multiply(0.08))
        .stroke(Stroke::new(1.0, DANGER.gamma_multiply(0.4)))
        .corner_radius(RADIUS_SM)
        .inner_margin(Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                icons::show(ui, "alert", 15.0, DANGER);
                let w = ui.available_width();
                ui.allocate_ui_with_layout(vec2(w, 0.0), Layout::top_down(Align::Min), |ui| {
                    ui.add(Label::new(RichText::new(text).size(12.5).color(DANGER_TEXT).line_height(Some(18.0))).wrap());
                });
            });
        });
}

/// Ligne de réglage (`.setting-row`) : filet supérieur, titre et description à gauche,
/// contrôle de taille `ctrl` à droite (en haut, ou centré verticalement).
pub fn setting_row<R>(ui: &mut Ui, title: &str, description: &str, ctrl: Vec2, centered: bool, control: impl FnOnce(&mut Ui) -> R) -> R {
    let full = ui.available_rect_before_wrap();
    ui.painter().hline(full.x_range(), full.top(), Stroke::new(1.0, BORDER));
    ui.add_space(16.0);
    let r = setting_body(ui, title, description, ctrl, centered, control);
    ui.add_space(16.0);
    r
}

/// Ligne de réglage sans filet (première ligne d'un sous-bloc, réglages du formulaire).
pub fn setting_body<R>(ui: &mut Ui, title: &str, description: &str, ctrl: Vec2, centered: bool, control: impl FnOnce(&mut Ui) -> R) -> R {
    let width = ui.available_width();
    // Le texte garde une longueur de ligne lisible ; le contrôle reste au bord droit.
    let gap = 24.0;
    let text_w = (width - ctrl.x - gap).max(80.0);
    let read_w = text_w.min(READING_MAX);
    let title_h = ui.fonts_mut(|f| f.layout(title.to_owned(), strong(14.5), *TEXT, read_w).size().y);
    let desc_h = if description.is_empty() {
        0.0
    } else {
        4.0 + ui.fonts_mut(|f| f.layout_job(with_wrap(rich(description, DESC_SIZE, TEXT_DIM), read_w)).size().y)
    };
    let row_h = (title_h + desc_h).max(ctrl.y);
    // Centré seulement à côté d'un texte court : en face d'une longue description, le
    // contrôle se place à la hauteur du titre, là où l'œil le cherche.
    let centered = centered && title_h + desc_h <= ctrl.y + 26.0;
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing = vec2(gap, 0.0);
        ui.allocate_ui_with_layout(vec2(text_w, row_h), Layout::top_down(Align::Min), |ui| {
            ui.set_min_size(vec2(text_w, row_h));
            ui.spacing_mut().item_spacing.y = 4.0;
            ui.allocate_ui_with_layout(vec2(read_w, 0.0), Layout::top_down(Align::Min), |ui| {
                ui.spacing_mut().item_spacing.y = 4.0;
                ui.add(Label::new(RichText::new(title).font(strong(14.5)).color(TEXT)).wrap());
                if !description.is_empty() {
                    ui.add(Label::new(rich(description, DESC_SIZE, TEXT_DIM)).wrap());
                }
            });
        });
        let layout = if centered { Layout::right_to_left(Align::Center) } else { Layout::top_down(Align::Max) };
        ui.allocate_ui_with_layout(vec2(ctrl.x, row_h), layout, |ui| {
            ui.set_min_size(vec2(ctrl.x, row_h));
            if !centered {
                ui.add_space(2.0);
            }
            control(ui)
        })
        .inner
    })
    .inner
}

fn with_wrap(mut job: LayoutJob, width: f32) -> LayoutJob {
    job.wrap.max_width = width;
    job
}

/// Ligne « titre + interrupteur » ; renvoie vrai si la valeur a changé.
pub fn switch_row(ui: &mut Ui, value: &mut bool, title: &str, description: &str) -> bool {
    setting_row(ui, title, description, vec2(40.0, 22.0), false, |ui| widgets::toggle(ui, value, title).changed())
}

/// Sous-bloc de réglages (`.setting-sub` : retrait et filet gauche).
pub fn sub_block<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    let top = ui.cursor().top();
    let left = ui.cursor().left() + 16.0;
    let r = ui
        .horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            ui.add_space(30.0);
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing = vec2(8.0, 0.0);
                add(ui)
            })
            .inner
        })
        .inner;
    let bottom = ui.min_rect().bottom();
    ui.painter().vline(left + 1.0, top..=bottom, Stroke::new(2.0, BORDER));
    r
}

/// Champ numérique compact (`.setting-number`), aligné à droite.
pub fn number_field(ui: &mut Ui, value: &mut String, label: &str, width: f32, hint: &str, enabled: bool, invalid: bool) -> Response {
    ui.spacing_mut().interact_size.y = 18.0;
    let edit = TextEdit::singleline(value)
        .font(body(13.0))
        .text_color(*TEXT)
        .hint_text(RichText::new(hint).color(MUTED))
        .align(egui::Align2::RIGHT_CENTER)
        .frame(Frame::NONE)
        .interactive(enabled)
        .desired_width(width - 22.0);
    let border = if invalid { DANGER } else { BORDER };
    let inner = Frame::new()
        .fill(if enabled { *BG_ELEV } else { *BG_ELEV_2 })
        .stroke(Stroke::new(1.0, border))
        .corner_radius(RADIUS_SM)
        .inner_margin(Margin::symmetric(10, 6))
        .show(ui, |ui| ui.add(edit));
    let resp = inner.inner.accessible_name(label);
    if resp.has_focus() && !invalid {
        ui.painter().rect_stroke(inner.response.rect, CornerRadius::same(RADIUS_SM), Stroke::new(1.5, ACCENT_HOVER), StrokeKind::Inside);
    }
    resp
}

/// Zone de texte en chasse fixe (`.cs-textarea`), bordée de rouge si invalide.
pub fn code_area(ui: &mut Ui, value: &mut String, label: &str, rows: usize, hint: &str, invalid: bool, id_salt: &str) -> Response {
    let width = ui.available_width();
    let edit = TextEdit::multiline(value)
        .id(ui.make_persistent_id(id_salt))
        .font(mono(12.5))
        .text_color(*TEXT)
        .hint_text(RichText::new(hint).font(mono(12.5)).color(MUTED))
        .desired_rows(rows)
        .frame(Frame::NONE)
        .desired_width(width - 22.0);
    let border = if invalid { DANGER } else { BORDER };
    let inner = Frame::new()
        .fill(*BG_ELEV_2)
        .stroke(Stroke::new(1.0, border))
        .corner_radius(RADIUS_SM)
        .inner_margin(Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_width(width - 22.0);
            ui.add(edit)
        });
    let resp = inner.inner.accessible_name(label);
    if resp.has_focus() && !invalid {
        ui.painter().rect_stroke(inner.response.rect, CornerRadius::same(RADIUS_SM), Stroke::new(1.5, ACCENT_HOVER), StrokeKind::Inside);
    }
    resp
}

/// Petit texte d'état sous un champ (`.cs-status`).
pub fn field_status(ui: &mut Ui, status: &Result<String, String>) {
    let (text, color) = match status {
        Ok(t) => (t.as_str(), TEXT_DIM),
        Err(e) => (e.as_str(), DANGER),
    };
    ui.add(Label::new(RichText::new(text).size(12.0).color(color)).wrap());
}

/// Pastille bordée (`.pv-badge`).
pub fn pill(ui: &mut Ui, text: &str, fg: impl Into<Color32>, bg: impl Into<Color32>, border: impl Into<Color32>) -> Response {
    let fg: Color32 = fg.into();
    let bg: Color32 = bg.into();
    let border: Color32 = border.into();
    let galley = ui.fonts_mut(|f| f.layout_no_wrap(text.to_owned(), strong(11.0), fg));
    let size = galley.size() + vec2(18.0, 4.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::hover());
    resp.widget_info(|| WidgetInfo::labeled(Role::Label, true, text));
    ui.painter().rect(rect, CornerRadius::same(255), bg, Stroke::new(1.0, border), StrokeKind::Inside);
    ui.painter().galley(rect.center() - galley.size() / 2.0, galley, fg);
    resp
}

/// Pastille d'un modèle trouvé (`.pv-models li`), ou « +N autres » en pointillés.
pub fn model_chip(ui: &mut Ui, text: &str, more: bool, max_w: f32) -> Response {
    let font = body(12.0);
    let galley = ui.fonts_mut(|f| {
        let mut job = LayoutJob::single_section(text.to_owned(), TextFormat::simple(font, if more { *TEXT_DIM } else { *TEXT }));
        job.wrap = egui::text::TextWrapping::truncate_at_width(max_w - 20.0);
        f.layout_job(job)
    });
    let size = galley.size() + vec2(20.0, 6.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::hover());
    resp.widget_info(|| WidgetInfo::labeled(Role::Label, true, text));
    if more {
        dashed_round_rect(ui, rect, BORDER);
    } else {
        ui.painter().rect(rect, CornerRadius::same(255), BG_ELEV_2, Stroke::new(1.0, BORDER), StrokeKind::Inside);
    }
    ui.painter().galley(rect.center() - galley.size() / 2.0, galley, *TEXT);
    resp
}

fn dashed_round_rect(ui: &Ui, rect: Rect, color: impl Into<Color32>) {
    let color: Color32 = color.into();
    let r = rect.height() / 2.0;
    let stroke = Stroke::new(1.0, color);
    let y0 = rect.top() + 0.5;
    let y1 = rect.bottom() - 0.5;
    let x0 = rect.left() + r;
    let x1 = rect.right() - r;
    for y in [y0, y1] {
        ui.painter().add(egui::Shape::dashed_line(&[pos2(x0, y), pos2(x1, y)], stroke, 3.0, 2.0));
    }
    let n = 10;
    for (cx, from, to) in [(x0, std::f32::consts::FRAC_PI_2, 3.0 * std::f32::consts::FRAC_PI_2), (x1, -std::f32::consts::FRAC_PI_2, std::f32::consts::FRAC_PI_2)] {
        for i in (0..n).step_by(2) {
            let a = from + (to - from) * i as f32 / n as f32;
            let b = from + (to - from) * (i + 1) as f32 / n as f32;
            let c = pos2(cx, rect.center().y);
            let rr = r - 0.5;
            ui.painter().line_segment([c + vec2(a.cos(), a.sin()) * rr, c + vec2(b.cos(), b.sin()) * rr], stroke);
        }
    }
}

/// Pictogramme d'un fournisseur (`.pv-glyph`) : nuage (cloud) ou serveur (local).
pub fn glyph(ui: &mut Ui, cloud: bool, size: f32, icon_size: f32) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    let (fill, color) = if cloud { (ACCENT.gamma_multiply(0.24), ON_ACCENT_SOFT) } else { (*BG_ELEV_2, TEXT_DIM) };
    ui.painter().rect_filled(rect, CornerRadius::same(RADIUS_SM), fill);
    icons::paint_centered(ui, rect.center(), icon_size, if cloud { "cloud" } else { "server" }, color);
    resp
}

/// Bouton d'allure « lien » (`.pv-linklike`, `.ob-skip`) : texte souligné.
pub fn link_button(ui: &mut Ui, text: &str, size: f32, color: impl Into<Color32>, hover: impl Into<Color32>, enabled: bool) -> Response {
    let color: Color32 = color.into();
    let hover: Color32 = hover.into();
    let galley = ui.fonts_mut(|f| f.layout_no_wrap(text.to_owned(), body(size), color));
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(galley.size() + vec2(0.0, 2.0), sense);
    resp.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, text));
    let resp = if enabled { resp.on_hover_cursor(CursorIcon::PointingHand) } else { resp };
    let c = if !enabled {
        color.gamma_multiply(0.45)
    } else if resp.hovered() {
        hover
    } else {
        color
    };
    ui.painter().galley(rect.min, galley.clone(), c);
    let y = rect.min.y + galley.size().y - 1.0;
    ui.painter().hline(rect.left()..=rect.left() + galley.size().x, y, Stroke::new(1.0, c));
    focus_ring(ui, &resp, 4);
    resp
}

/// Lien externe (« Créer une clé sur … ») : ouvert dans le navigateur.
pub fn external_link(ui: &mut Ui, text: &str, url: &str) -> Response {
    let galley = ui.fonts_mut(|f| f.layout_no_wrap(text.to_owned(), body(12.5), *TEXT));
    let (rect, resp) = ui.allocate_exact_size(galley.size() + vec2(15.0, 0.0), Sense::click());
    resp.widget_info(|| WidgetInfo::labeled(Role::Link, true, text));
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand).on_hover_text(url);
    ui.painter().galley(rect.min, galley.clone(), *TEXT);
    let y = rect.min.y + galley.size().y - 1.0;
    ui.painter().hline(rect.left()..=rect.left() + galley.size().x, y, Stroke::new(1.0, hector_core::motion::mix(MUTED, TEXT, hector_core::motion::hover(ui.ctx(), resp.id, resp.hovered()))));
    icons::paint_centered(ui, pos2(rect.left() + galley.size().x + 9.0, rect.center().y), 12.0, "external-link", TEXT);
    if resp.clicked() {
        ui.ctx().open_url(egui::OpenUrl::new_tab(url));
    }
    focus_ring(ui, &resp, 4);
    resp
}

/// Puce à bascule (`.pv-chip`).
pub fn chip(ui: &mut Ui, text: &str, pressed: bool) -> Response {
    let galley = ui.fonts_mut(|f| f.layout_no_wrap(text.to_owned(), body(12.5), *TEXT));
    let size = galley.size() + vec2(22.0, 8.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    resp.widget_info(|| WidgetInfo::selected(Role::Button, true, pressed, text));
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    let (fill, border) = if pressed {
        (ACCENT.gamma_multiply(0.24), ACCENT_HOVER)
    } else if resp.hovered() {
        (*BG_ELEV_2, ACCENT_HOVER)
    } else {
        (*BG_ELEV_2, BORDER)
    };
    ui.painter().rect(rect, CornerRadius::same(255), fill, Stroke::new(1.0, border), StrokeKind::Inside);
    ui.painter().galley(rect.center() - galley.size() / 2.0, galley, *TEXT);
    focus_ring(ui, &resp, 255);
    resp
}

/// Titre dépliable (`details > summary`).
pub fn disclosure(ui: &mut Ui, open: &mut bool, text: &str) -> Response {
    let galley = ui.fonts_mut(|f| f.layout_no_wrap(text.to_owned(), body(13.0), *TEXT_DIM));
    let size = vec2(galley.size().x + 18.0, galley.size().y.max(18.0));
    let (rect, mut resp) = ui.allocate_exact_size(size, Sense::click());
    if resp.clicked() {
        *open = !*open;
        resp.mark_changed();
    }
    let is_open = *open;
    resp.widget_info(|| WidgetInfo::selected(Role::Button, true, is_open, text));
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    let color = hector_core::motion::mix(TEXT_DIM, TEXT, hector_core::motion::hover(ui.ctx(), resp.id, resp.hovered()));
    icons::chevron(ui, resp.id, pos2(rect.left() + 6.0, rect.center().y), 13.0, is_open, false, color);
    ui.painter().galley(pos2(rect.left() + 17.0, rect.center().y - galley.size().y / 2.0), galley, color);
    focus_ring(ui, &resp, 4);
    resp
}

/// Liste déroulante groupée (`<select>` avec `<optgroup>`) ; renvoie le choix fait.
pub fn grouped_select(
    ui: &mut Ui,
    id_salt: &str,
    text: &str,
    groups: &[Group],
    current: Option<(&str, &str)>,
    width: f32,
) -> Option<(String, String)> {
    let id = ui.make_persistent_id(id_salt);
    let (rect, _) = ui.allocate_exact_size(vec2(width, 34.0), Sense::click());
    let resp = ui.interact(rect, id, Sense::click());
    resp.widget_info(|| WidgetInfo::labeled(Role::ComboBox, true, text));
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    if ui.is_rect_visible(rect) {
        let fill = if resp.hovered() { BG_HOVER } else { BG_ELEV_2 };
        ui.painter().rect(rect, CornerRadius::same(RADIUS_SM), fill, Stroke::new(1.0, BORDER), StrokeKind::Inside);
        let text_rect = Rect::from_min_max(rect.min + vec2(10.0, 0.0), rect.max - vec2(30.0, 0.0));
        let galley = ui.fonts_mut(|f| {
            let mut job = LayoutJob::single_section(text.to_owned(), TextFormat::simple(body(14.0), *TEXT));
            job.wrap = egui::text::TextWrapping::truncate_at_width(text_rect.width());
            f.layout_job(job)
        });
        ui.painter().galley(pos2(text_rect.left(), rect.center().y - galley.size().y / 2.0), galley, *TEXT);
        icons::paint_centered(ui, pos2(rect.right() - 16.0, rect.center().y), 14.0, "chevron-down", TEXT_DIM);
    }
    focus_ring(ui, &resp, RADIUS_SM);
    let mut picked = None;
    egui::Popup::menu(&resp).width(width).frame(widgets::popup_frame()).show(|ui| {
        ScrollArea::vertical().max_height(340.0).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for (i, g) in groups.iter().enumerate() {
                if i > 0 {
                    ui.add_space(4.0);
                }
                Frame::new().inner_margin(Margin { left: 10, right: 10, top: 6, bottom: 3 }).show(ui, |ui| {
                    ui.label(RichText::new(&g.label).font(strong(12.5)).color(TEXT_DIM));
                });
                for item in &g.items {
                    choice_item(ui, item, current, &mut picked);
                }
            }
        });
    });
    picked
}

fn choice_item(ui: &mut Ui, item: &Choice, current: Option<(&str, &str)>, picked: &mut Option<(String, String)>) {
    match &item.value {
        Some((p, m)) => {
            let checked = current == Some((p.as_str(), m.as_str()));
            let resp = ui.horizontal(|ui| {
                ui.add_space(8.0);
                widgets::menu_item_checked(ui, &item.label, checked)
            });
            if resp.inner.clicked() {
                *picked = Some((p.clone(), m.clone()));
                ui.close();
            }
        }
        None => {
            Frame::new().inner_margin(Margin { left: 18, right: 10, top: 6, bottom: 6 }).show(ui, |ui| {
                ui.label(RichText::new(&item.label).size(13.5).color(MUTED).italics());
            });
        }
    }
}

/// Ligne-lien de réglage (`.setting-link-row`) : texte et chevron, toute la largeur.
pub fn link_row(ui: &mut Ui, text: &str) -> Response {
    let full = ui.available_rect_before_wrap();
    ui.painter().hline(full.x_range(), full.top(), Stroke::new(1.0, BORDER));
    let (rect, resp) = ui.allocate_exact_size(vec2(full.width(), 44.0), Sense::click());
    resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, text));
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    let color = hector_core::motion::mix(TEXT, ACCENT_HOVER, hector_core::motion::hover(ui.ctx(), resp.id, resp.hovered()));
    ui.painter().text(pos2(rect.left(), rect.center().y), egui::Align2::LEFT_CENTER, text, body(14.0), color);
    icons::paint_centered(ui, pos2(rect.right() - 8.0, rect.center().y), 16.0, "chevron-right", color);
    focus_ring(ui, &resp, 4);
    resp
}

/// Étiquette de champ suivie de son contenu (`.field` : colonne, écart 5).
pub fn field<R>(ui: &mut Ui, label: &str, add: impl FnOnce(&mut Ui) -> R) -> R {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 5.0;
        // Plancher de hauteur des champs d'egui (30 px) ramené à la ligne de texte : un
        // champ fait 36 px comme `.pv-input` (7 px de marge, bordure comprise).
        ui.spacing_mut().interact_size.y = 20.0;
        widgets::field_label(ui, label);
        add(ui)
    })
    .inner
}

/// Bouton-icône bordé (`.btn.btn-ghost` carré : afficher la clé, actualiser…).
pub fn ghost_icon_button(ui: &mut Ui, icon: &str, tip: &str, size: Vec2, pressed: bool) -> Response {
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    resp.widget_info(|| WidgetInfo::selected(Role::Button, true, pressed, tip));
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand).on_hover_text(tip);
    let fill = if resp.hovered() { *BG_ELEV_2 } else { Color32::TRANSPARENT };
    ui.painter().rect(rect, CornerRadius::same(RADIUS_SM), fill, Stroke::new(1.0, BORDER), StrokeKind::Inside);
    icons::paint_centered(ui, rect.center(), 16.0, icon, TEXT);
    focus_ring(ui, &resp, RADIUS_SM);
    resp
}

/// Bouton bordé qui déplie un menu (« Ajouter un fournisseur » ▾).
pub fn menu_button(ui: &mut Ui, icon: &str, text: &str, open: bool) -> Response {
    let galley = ui.fonts_mut(|f| f.layout_no_wrap(text.to_owned(), body(14.0), *TEXT));
    let size = vec2(14.0 + 15.0 + 6.0 + galley.size().x + 6.0 + 14.0 + 14.0, 34.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    resp.widget_info(|| WidgetInfo::selected(Role::Button, true, open, text));
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    let fill = if resp.hovered() { *BG_ELEV_2 } else { Color32::TRANSPARENT };
    ui.painter().rect(rect, CornerRadius::same(RADIUS_SM), fill, Stroke::new(1.0, BORDER), StrokeKind::Inside);
    let mut x = rect.left() + 14.0;
    icons::paint_centered(ui, pos2(x + 7.5, rect.center().y), 15.0, icon, TEXT);
    x += 15.0 + 6.0;
    ui.painter().galley(pos2(x, rect.center().y - galley.size().y / 2.0), galley.clone(), *TEXT);
    x += galley.size().x + 6.0;
    icons::chevron(ui, resp.id, pos2(x + 7.0, rect.center().y), 14.0, open, true, TEXT);
    focus_ring(ui, &resp, RADIUS_SM);
    resp
}
