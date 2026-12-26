//! Panneau du terminal (contrat §3.2) : rangée d'onglets (point d'état, titre tronqué, ×,
//! double-clic pour renommer), « + » (nouvel onglet, shell par défaut) et menu ▾ des
//! shells, pastille d'activité « Hector Code exécute : … », « Effacer », fermeture du
//! panneau ; puis la vue de l'onglet affiché, la ligne « Le shell s’est arrêté… » d'un
//! shell arrêté, ou l'état vide, de connexion ou indisponible.
//!
//! L'activité du modèle ne change jamais la taille de la vue (une grille redimensionnée
//! pendant une commande la ferait se réécrire) : la pastille vit dans la rangée des
//! onglets, à côté des boutons.

use egui::text::{LayoutJob, TextFormat, TextWrapping};
use egui::{Align, CornerRadius, CursorIcon, Frame, Id, Key, Layout, Margin, Rect, Role, ScrollArea, Sense, Stroke, StrokeKind, TextEdit, Ui, UiBuilder, Vec2, WidgetInfo, pos2, vec2};
use hector_core::{icons, motion};
use hector_core::theme::*;
use hector_core::widgets::{self, Btn, IconBtn, focus_ring, popup_frame, raised_shape};

use crate::proto::TermInfo;
use crate::{PaneOut, PaneState, TerminalPanel, view};

const STRIP_H: f32 = 36.0;
const TAB_MIN: f32 = 110.0;
const TAB_MAX: f32 = 210.0;
const EXITED_H: f32 = 36.0;

/// Identifiant du champ de renommage d'un onglet.
pub fn rename_id() -> Id {
    Id::unique("hector-terminal-rename")
}

/// Texte de la pastille d'activité : « Exécute « npm run dev » » devient « Hector Code
/// exécute : « npm run dev » » ; un autre libellé est repris tel quel.
pub fn activity_text(label: &str) -> String {
    let l = label.trim();
    match l.strip_prefix("Exécute").or_else(|| l.strip_prefix("exécute")) {
        Some(rest) if rest.starts_with(' ') || rest.is_empty() => format!("Hector Code exécute : {}", rest.trim_start()),
        _ => format!("Hector Code : {l}"),
    }
}

/// Ligne d'un shell arrêté.
pub fn exited_text(code: Option<i64>) -> String {
    match code {
        Some(c) => format!("Le shell s’est arrêté (code {c})"),
        None => "Le shell s’est arrêté".to_owned(),
    }
}

pub(crate) fn show(p: &mut TerminalPanel, ui: &mut Ui) -> PaneOut {
    let mut out = PaneOut::default();
    let full = ui.available_rect_before_wrap();
    ui.painter().rect_filled(full, CornerRadius::ZERO, *BG_ELEV);
    let strip = Rect::from_min_size(full.min, vec2(full.width(), STRIP_H));
    if tab_strip(p, ui, strip) {
        out.close = true;
    }
    ui.painter().hline(full.x_range(), strip.bottom() - 0.5, Stroke::new(1.0, BORDER));
    let mut body = Rect::from_min_max(pos2(full.left(), strip.bottom()), full.max);
    if p.notice.is_some() {
        let h = notice_bar(p, ui, body);
        body.min.y += h;
    }
    match p.conn_state() {
        PaneState::Connecting => {
            ui.painter().rect_filled(body, CornerRadius::ZERO, *TERM_BG);
            centered(ui, body, |ui| {
                ui.horizontal(|ui| {
                    widgets::spinner(ui, 16.0);
                    ui.label(egui::RichText::new("Connexion au terminal…").size(13.5).color(TEXT_DIM));
                });
            });
        }
        PaneState::Unavailable(why) => {
            ui.painter().rect_filled(body, CornerRadius::ZERO, *BG);
            centered(ui, body, |ui| widgets::empty_state(ui, "square-terminal", "Terminal indisponible", &why));
        }
        PaneState::Ready => match p.active_info().cloned() {
            Some(t) => {
                let mut area = body;
                if t.exited {
                    area.max.y -= EXITED_H;
                }
                view::show(p, ui, area, &t.id, &t.title, t.exited);
                if t.exited {
                    exited_bar(p, ui, Rect::from_min_max(pos2(body.left(), area.bottom()), body.max), &t);
                }
            }
            None => {
                ui.painter().rect_filled(body, CornerRadius::ZERO, *BG);
                let mut new_tab = false;
                centered(ui, body, |ui| {
                    widgets::empty_state(ui, "square-terminal", "Aucun terminal ouvert", "Ouvrez un terminal dans le dossier de la session ; Hector Code peut aussi en lancer un.");
                    ui.add_space(10.0);
                    if Btn::new("Nouveau terminal").icon("plus").small().show(ui).clicked() {
                        new_tab = true;
                    }
                });
                if new_tab {
                    p.create_tab(None);
                }
            }
        },
    }
    // Tout l'espace du panneau est pris (le panneau redimensionnable garde sa hauteur).
    ui.allocate_rect(full, Sense::hover());
    out
}

// ---------------------------------------------------------------------------
// Rangée des onglets

/// Renvoie vrai si l'utilisateur ferme le panneau.
fn tab_strip(p: &mut TerminalPanel, ui: &mut Ui, rect: Rect) -> bool {
    let ready = p.conn_state() == PaneState::Ready;
    let has_tab = p.active_info().is_some();
    // Boutons de droite : effacer, fermer le panneau.
    let right_w = 2.0 * 28.0 + 2.0 + 10.0;
    let right = Rect::from_min_max(pos2(rect.right() - right_w, rect.top()), rect.max);
    let mut close = false;
    let mut clear = false;
    let mut child = ui.new_child(UiBuilder::new().max_rect(right.shrink2(vec2(4.0, 4.0))).layout(Layout::right_to_left(Align::Center)));
    child.spacing_mut().item_spacing.x = 2.0;
    if IconBtn::new("x", "Fermer le panneau du terminal").size(28.0, 16.0).show(&mut child).clicked() {
        close = true;
    }
    if IconBtn::new("eraser", "Effacer").size(28.0, 15.0).enabled(ready && has_tab).show(&mut child).clicked() {
        clear = true;
    }
    if clear {
        if let Some(id) = p.active_tab().map(str::to_owned) {
            p.clear_tab(&id);
            // Le clic a pris le focus : il revient à la vue.
            p.focus_view_next();
        }
    }

    // Pastille d'activité du modèle, à gauche des boutons.
    let mut left = Rect::from_min_max(rect.min, pos2(right.left() - 4.0, rect.bottom()));
    if let Some((tab, label)) = p.activity_now() {
        let w = activity_pill(p, ui, left, &tab, &label);
        left.max.x -= w + 8.0;
    }

    // Onglets, « + » et menu des shells.
    let mut child = ui.new_child(UiBuilder::new().max_rect(left.shrink2(vec2(6.0, 4.0))).layout(Layout::left_to_right(Align::Center)));
    let ui = &mut child;
    let n = p.tabs_ref().len().max(1) as f32;
    let tab_w = ((ui.available_width() - 64.0) / n).clamp(TAB_MIN, TAB_MAX);
    let mut select = None;
    let mut close_tab = None;
    let mut rename: Option<(String, String)> = None;
    let mut start_rename = None;
    let mut new_tab: Option<Option<String>> = None;
    let tabs: Vec<TermInfo> = p.tabs_ref().to_vec();
    let active = p.active_tab().map(str::to_owned);
    ScrollArea::horizontal().id_salt("terminal-tabs").scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden).show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            for t in &tabs {
                let is_active = active.as_deref() == Some(t.id.as_str());
                let model = p.tab_busy_by_model(&t.id);
                match tab(ui, p, t, is_active, model, tab_w) {
                    TabAct::Select => select = Some(t.id.clone()),
                    TabAct::Close => close_tab = Some(t.id.clone()),
                    TabAct::StartRename => start_rename = Some(t.id.clone()),
                    TabAct::Rename(text) => rename = Some((t.id.clone(), text)),
                    TabAct::None => {}
                }
            }
            if IconBtn::new("plus", "Nouveau terminal").size(26.0, 15.0).enabled(ready).show(ui).clicked() {
                new_tab = Some(None);
            }
            let menu = IconBtn::new("chevron-down", "Choisir le shell du nouveau terminal").size(22.0, 13.0).enabled(ready && !p.shells().is_empty()).show(ui);
            let shells = p.shells().to_vec();
            let default = p.default_shell().map(str::to_owned);
            egui::Popup::menu(&menu).width(256.0).frame(popup_frame()).show(|ui| {
                for s in &shells {
                    let label = if default.as_deref() == Some(s.id.as_str()) { format!("{} (par défaut)", s.label) } else { s.label.clone() };
                    if widgets::menu_item(ui, Some("terminal"), &label, false).on_hover_text(&s.path).clicked() {
                        new_tab = Some(Some(s.id.clone()));
                        ui.close();
                    }
                }
            });
        });
    });
    if let Some(id) = select {
        p.select(&id);
        p.focus_view_next();
    }
    if let Some(id) = close_tab {
        p.close_tab(&id);
    }
    if let Some(id) = start_rename {
        let text = p.tab(&id).map(|t| t.title.clone()).unwrap_or_default();
        p.renaming = Some(crate::Rename { id, text, focus: true });
    }
    if let Some((id, text)) = rename {
        p.renaming = None;
        let unchanged = p.tab(&id).is_some_and(|t| t.title == text.trim());
        if !unchanged {
            p.rename_tab(&id, &text);
        }
    }
    if let Some(shell) = new_tab {
        p.create_tab(shell.as_deref());
    }
    close
}

enum TabAct {
    None,
    Select,
    Close,
    StartRename,
    Rename(String),
}

fn tab(ui: &mut Ui, p: &mut TerminalPanel, t: &TermInfo, active: bool, model: bool, width: f32) -> TabAct {
    let (rect, resp) = ui.allocate_exact_size(vec2(width, 28.0), Sense::click());
    let title = t.title.clone();
    resp.widget_info(|| WidgetInfo::selected(Role::Tab, true, active, &title));
    let mut tip = title.clone();
    if !t.cwd.is_empty() {
        tip.push_str(&format!("\n{}", t.cwd));
    }
    if let Some(c) = t.command.as_deref().filter(|_| t.busy) {
        tip.push_str(&format!("\nCommande en cours : {c}"));
    }
    if t.by_model {
        tip.push_str("\nOuvert par Hector Code");
    }
    let resp = resp.on_hover_text(tip).on_hover_cursor(CursorIcon::PointingHand);
    let hovered = resp.hovered();
    let painter = ui.painter().clone();
    // L'onglet ouvert est posé sur la bande ; les autres s'éclairent au survol.
    let h = motion::hover(ui.ctx(), resp.id, hovered && !active);
    if h > 0.0 {
        painter.rect_filled(rect, CornerRadius::same(RADIUS_SM), BG_ELEV_2.gamma_multiply(h));
    }
    let on = motion::toward(ui.ctx(), resp.id.with("active"), active, motion::BASE);
    if on > 0.0 {
        painter.add(raised_shape(rect, RADIUS_SM, *RAISED, Elevation::Resting, on));
    }
    let cy = rect.center().y;
    // Point d'état : commande en cours (accent ; pulse quand le modèle agit), shell
    // arrêté (anneau), sinon l'icône du terminal.
    let icon_c = pos2(rect.left() + 10.0 + 6.5, cy);
    if t.exited {
        painter.circle_stroke(icon_c, 4.0, Stroke::new(1.5, MUTED));
    } else if t.busy || model {
        let a = if model { pulse(ui) } else { 1.0 };
        painter.circle_filled(icon_c, 4.0, ACCENT_HOVER.gamma_multiply(a));
    } else {
        icons::paint_centered(ui, icon_c, 13.0, "square-terminal", if active { TEXT_DIM } else { MUTED });
    }
    let close_rect = Rect::from_center_size(pos2(rect.right() - 6.0 - 9.0, cy), Vec2::splat(18.0));
    let show_close = active || hovered;
    let text_left = rect.left() + 10.0 + 13.0 + 7.0;
    let text_right = if show_close { close_rect.left() - 4.0 } else { rect.right() - 10.0 };

    // Renommage en place (double-clic).
    let renaming = p.renaming.as_ref().is_some_and(|r| r.id == t.id);
    if renaming {
        let r = p.renaming.as_mut().expect("renommage");
        let field = Rect::from_min_max(pos2(text_left - 2.0, cy - 11.0), pos2(text_right, cy + 11.0));
        let mut child = ui.new_child(UiBuilder::new().max_rect(field).layout(Layout::left_to_right(Align::Center)));
        child.spacing_mut().interact_size.y = 0.0;
        let edit = TextEdit::singleline(&mut r.text)
            .id(rename_id())
            .font(body(13.0))
            .text_color(*TEXT)
            .frame(Frame::new().fill(*FIELD_BG).corner_radius(RADIUS_XS).inner_margin(Margin::symmetric(4, 2)))
            .desired_width(field.width() - 8.0);
        let er = child.add(edit).accessible_name("Nom du terminal");
        if r.focus {
            // Tout le titre sélectionné : la saisie le remplace.
            r.focus = false;
            er.request_focus();
            if let Some(mut state) = TextEdit::load_state(ui.ctx(), rename_id()) {
                state.cursor.set_char_range(Some(egui::text_selection::CCursorRange::select_all_str(&r.text)));
                TextEdit::store_state(ui.ctx(), rename_id(), state);
            }
        }
        if er.lost_focus() {
            let escape = ui.input(|i| i.key_pressed(Key::Escape));
            let text = r.text.clone();
            if escape {
                p.renaming = None;
                return TabAct::None;
            }
            return TabAct::Rename(text);
        }
    } else {
        let color = if active { TEXT } else { TEXT_DIM };
        let mut job = LayoutJob::single_section(title.clone(), TextFormat::simple(body(13.0), *color));
        job.wrap = TextWrapping::truncate_at_width((text_right - text_left).max(10.0));
        let g = ui.fonts_mut(|f| f.layout_job(job));
        painter.galley(pos2(text_left, cy - g.size().y / 2.0), g, *color);
    }
    focus_ring(ui, &resp, RADIUS_SM);

    // Bouton de fermeture (toujours atteignable au clavier et par les lecteurs d'écran).
    let label = format!("Fermer le terminal « {title} »");
    let cr = ui.interact(close_rect, resp.id.with("close"), Sense::click());
    cr.widget_info(|| WidgetInfo::labeled(Role::Button, true, &label));
    let cr = cr.on_hover_text("Fermer le terminal").on_hover_cursor(CursorIcon::PointingHand);
    if show_close || cr.has_focus() {
        let h = motion::hover(ui.ctx(), cr.id, cr.hovered());
        if h > 0.0 {
            painter.rect_filled(close_rect, CornerRadius::same(RADIUS_XS), BG_HOVER.gamma_multiply(h));
        }
        icons::paint_centered(ui, close_rect.center(), 12.0, "x", motion::mix(TEXT_DIM, TEXT, h));
    }
    focus_ring(ui, &cr, RADIUS_XS);
    if cr.clicked() || resp.middle_clicked() {
        return TabAct::Close;
    }
    if (resp.double_clicked() || resp.triple_clicked()) && !renaming {
        return TabAct::StartRename;
    }
    if resp.clicked() {
        return TabAct::Select;
    }
    TabAct::None
}

/// Pastille « Hector Code exécute : … » à droite des onglets ; renvoie sa largeur.
fn activity_pill(p: &TerminalPanel, ui: &mut Ui, strip: Rect, tab: &str, label: &str) -> f32 {
    let mut text = activity_text(label);
    if p.active_tab() != Some(tab) {
        if let Some(t) = p.tab(tab) {
            text.push_str(&format!(" (onglet « {} »)", t.title));
        }
    }
    let max_w = (strip.width() * 0.5).max(120.0);
    let mut job = LayoutJob::single_section(text.clone(), TextFormat::simple(strong(12.5), *ON_ACCENT_SOFT));
    job.wrap = TextWrapping::truncate_at_width(max_w - 34.0);
    let g = ui.fonts_mut(|f| f.layout_job(job));
    let w = g.size().x + 34.0;
    let rect = Rect::from_min_size(pos2(strip.right() - 4.0 - w, strip.center().y - 13.0), vec2(w, 26.0));
    let painter = ui.painter();
    painter.rect(rect, CornerRadius::same(RADIUS_SM), ACCENT.gamma_multiply(0.24), Stroke::new(1.0, ACCENT), StrokeKind::Inside);
    painter.circle_filled(pos2(rect.left() + 14.0, rect.center().y), 4.0, ACCENT_HOVER.gamma_multiply(pulse(ui)));
    ui.painter().galley(pos2(rect.left() + 24.0, rect.center().y - g.size().y / 2.0), g.clone(), *ON_ACCENT_SOFT);
    let resp = ui.interact(rect, Id::unique("terminal-activity"), Sense::hover());
    resp.widget_info(|| WidgetInfo::labeled(Role::Status, true, &text));
    if g.elided {
        resp.on_hover_text(&text);
    }
    w
}

// ---------------------------------------------------------------------------
// Bandeaux

/// Erreur d'une commande (fermable) ; renvoie sa hauteur.
fn notice_bar(p: &mut TerminalPanel, ui: &mut Ui, area: Rect) -> f32 {
    let Some(text) = p.notice.clone() else { return 0.0 };
    let mut dismiss = false;
    let mut child = ui.new_child(UiBuilder::new().max_rect(area).layout(Layout::top_down(Align::Min)));
    let resp = Frame::new().fill(*ERROR_BG).stroke(Stroke::new(1.0, ERROR_BORDER)).inner_margin(Margin::symmetric(12, 6)).show(&mut child, |ui| {
        ui.set_width(area.width() - 24.0);
        ui.horizontal(|ui| {
            icons::show(ui, "alert", 14.0, DANGER_TEXT);
            let w = ui.available_width() - 34.0;
            ui.allocate_ui_with_layout(vec2(w, 20.0), Layout::left_to_right(Align::Center), |ui| {
                ui.add(egui::Label::new(egui::RichText::new(&text).size(13.0).color(DANGER_TEXT)).truncate());
            });
            if IconBtn::new("x", "Fermer le message").size(24.0, 13.0).show(ui).clicked() {
                dismiss = true;
            }
        });
    });
    if dismiss {
        p.notice = None;
    }
    resp.response.rect.height()
}

/// « Le shell s’est arrêté (code N) · Relancer · Fermer », sous la vue.
fn exited_bar(p: &mut TerminalPanel, ui: &mut Ui, area: Rect, t: &TermInfo) {
    ui.painter().rect_filled(area, CornerRadius::ZERO, *WARN_BG);
    ui.painter().hline(area.x_range(), area.top() + 0.5, Stroke::new(1.0, WARN_BORDER));
    let mut child = ui.new_child(UiBuilder::new().max_rect(area.shrink2(vec2(12.0, 4.0))).layout(Layout::left_to_right(Align::Center)));
    child.spacing_mut().item_spacing.x = 8.0;
    let text = exited_text(t.exit_code);
    icons::show(&mut child, "alert", 14.0, WARN_TEXT);
    let l = child.label(egui::RichText::new(&text).size(13.0).color(WARN_TEXT));
    l.widget_info(|| WidgetInfo::labeled(Role::Status, true, &text));
    let mut restart = false;
    let mut close = false;
    if Btn::primary("Relancer").small().tooltip("Relancer le shell dans le même dossier").show(&mut child).clicked() {
        restart = true;
    }
    if Btn::subtle("Fermer").small().tooltip("Fermer cet onglet").show(&mut child).clicked() {
        close = true;
    }
    if restart {
        p.restart_tab(&t.id);
        p.focus_view_next();
    }
    if close {
        p.close_tab(&t.id);
    }
}

/// Contenu centré dans `rect`.
fn centered(ui: &mut Ui, rect: Rect, add: impl FnOnce(&mut Ui)) {
    let w = (rect.width() - 48.0).clamp(120.0, 460.0);
    let top = (rect.center().y - 60.0).max(rect.top() + 8.0);
    let mut child = ui.new_child(UiBuilder::new().max_rect(Rect::from_min_max(pos2(rect.center().x - w / 2.0, top), pos2(rect.center().x + w / 2.0, rect.bottom()))).layout(Layout::top_down(Align::Center)));
    child.set_clip_rect(rect.intersect(ui.clip_rect()));
    add(&mut child);
}

/// Opacité d'un point qui pulse (activité du modèle) : animation douce, ≈ 30 images/s.
fn pulse(ui: &Ui) -> f32 {
    let t = ui.input(|i| i.time);
    hector_core::motion::ambient(ui.ctx());
    0.45 + 0.55 * (0.5 + 0.5 * (t * std::f64::consts::TAU / 1.2).sin() as f32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn activity_and_exit_texts() {
        assert_eq!(activity_text("Exécute « npm run dev »"), "Hector Code exécute : « npm run dev »");
        assert_eq!(activity_text("Lit le terminal"), "Hector Code : Lit le terminal");
        assert_eq!(activity_text("Exécuter"), "Hector Code : Exécuter");
        assert_eq!(exited_text(Some(3)), "Le shell s’est arrêté (code 3)");
        assert_eq!(exited_text(None), "Le shell s’est arrêté");
    }
}
