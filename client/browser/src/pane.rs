//! Panneau du navigateur (contrat §3.2) : onglets (titre tronqué, ×, « + »), barre
//! (←, →, ⟳, adresse éditable, « Ouvrir dans le navigateur », fermer le panneau), bandeau
//! d'activité « Hector Code agit : … », barre de téléchargement, zone de la page (la vue
//! native s'y pose à la fin de l'image ; sinon état vide, indisponible ou masqué).
//!
//! Le panneau montre le navigateur de la session ouverte : ses onglets, son onglet actif,
//! l'activité du modèle et les téléchargements de ses pages (n° 24 des essais Qwen4).
//!
//! L'activité du modèle ne change jamais la taille de la page (une page redimensionnée
//! pendant une action déplacerait ce que le modèle vise) : le bandeau est une pastille à
//! droite des onglets, et un liseré d'accent entoure la page dans la marge qui lui est
//! toujours réservée.

use egui::text::{LayoutJob, TextFormat, TextWrapping};
use egui::text_selection::CCursorRange;
use egui::{Align, Align2, CornerRadius, CursorIcon, Frame, Id, Key, Layout, Margin, Rect, Role, ScrollArea, Sense, Stroke, StrokeKind, TextEdit, Ui, UiBuilder, Vec2, WidgetInfo, pos2, vec2};
use hector_core::{icons, motion};
use hector_core::theme::*;
use hector_core::widgets::{self, Btn, IconBtn, focus_ring, raised_shape};

use crate::address;
use crate::{Browser, PaneOut};

const STRIP_H: f32 = 38.0;
const TOOLBAR_H: f32 = 42.0;
/// Marge autour de la page (liseré d'accent quand le modèle agit).
const PAGE_INSET: f32 = 2.0;
const TAB_MIN: f32 = 96.0;
const TAB_MAX: f32 = 210.0;

/// Identifiant de la barre d'adresse.
pub fn address_id() -> Id {
    Id::unique("browser-address")
}

pub(crate) fn show(b: &mut Browser, ui: &mut Ui) -> PaneOut {
    let mut out = PaneOut::default();
    let full = ui.available_rect_before_wrap();
    ui.painter().rect_filled(full, CornerRadius::ZERO, *BG_ELEV);
    let mut y = full.top();

    let strip = Rect::from_min_size(pos2(full.left(), y), vec2(full.width(), STRIP_H));
    tab_strip(b, ui, strip);
    y += STRIP_H;

    let bar = Rect::from_min_size(pos2(full.left(), y), vec2(full.width(), TOOLBAR_H));
    if toolbar(b, ui, bar) {
        out.close = true;
    }
    y += TOOLBAR_H;
    ui.painter().hline(full.x_range(), y - 0.5, Stroke::new(1.0, BORDER));

    if b.shown_download().is_some() {
        let h = download_bar(b, ui, Rect::from_min_max(pos2(full.left(), y), full.max));
        y += h;
    }

    let page = Rect::from_min_max(pos2(full.left(), y), full.max);
    page_area(b, ui, page);
    // Tout l'espace du panneau est pris (le panneau redimensionnable garde sa largeur).
    ui.allocate_rect(full, Sense::hover());
    out
}

// ---------------------------------------------------------------------------
// Onglets

fn tab_strip(b: &mut Browser, ui: &mut Ui, rect: Rect) {
    // Activité du modèle : pastille à droite, les onglets prennent le reste.
    let mut rect = rect;
    if let Some((tab, label)) = b.shown_activity().map(|(t, l)| (t.map(str::to_owned), l.to_owned())) {
        let w = activity_pill(b, ui, rect, tab.as_deref(), &label);
        rect.max.x -= w + 8.0;
    }
    let mut child = ui.new_child(UiBuilder::new().max_rect(rect.shrink2(vec2(6.0, 5.0))).layout(Layout::left_to_right(Align::Center)));
    let ui = &mut child;
    let n = b.shown_tabs().count().max(1) as f32;
    let tab_w = ((ui.available_width() - 34.0) / n).clamp(TAB_MIN, TAB_MAX);
    let mut select = None;
    let mut close = None;
    let mut plus = false;
    ScrollArea::horizontal().id_salt("browser-tabs").scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden).show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            for t in b.shown_tabs() {
                let active = b.active_id() == Some(t.id.as_str());
                let busy = b.activity.labels.contains_key(&Some(t.id.clone()));
                match tab(ui, t, active, busy, tab_w) {
                    TabAct::Select => select = Some(t.id.clone()),
                    TabAct::Close => close = Some(t.id.clone()),
                    TabAct::None => {}
                }
            }
            if IconBtn::new("plus", "Nouvel onglet").size(26.0, 15.0).enabled(b.unavailable().is_none()).show(ui).clicked() {
                plus = true;
            }
        });
    });
    if let Some(id) = select {
        b.select(&id);
    }
    if let Some(id) = close {
        b.close_tab(&id);
    }
    if plus {
        b.new_blank_tab();
    }
}

enum TabAct {
    None,
    Select,
    Close,
}

fn tab(ui: &mut Ui, t: &crate::Tab, active: bool, busy: bool, width: f32) -> TabAct {
    let title = address::tab_title(&t.title, &t.url);
    let (rect, resp) = ui.allocate_exact_size(vec2(width, 28.0), Sense::click());
    resp.widget_info(|| WidgetInfo::selected(Role::Tab, true, active, &title));
    let resp = resp.on_hover_text(if address::is_blank(&t.url) { title.clone() } else { format!("{title}\n{}", t.url) }).on_hover_cursor(CursorIcon::PointingHand);
    let hovered = resp.hovered();
    let p = ui.painter();
    // L'onglet ouvert est posé sur la bande ; les autres s'éclairent au survol.
    let h = motion::hover(ui.ctx(), resp.id, hovered && !active);
    if h > 0.0 {
        p.rect_filled(rect, CornerRadius::same(RADIUS_SM), BG_ELEV_2.gamma_multiply(h));
    }
    let on = motion::toward(ui.ctx(), resp.id.with("active"), active, motion::BASE);
    if on > 0.0 {
        p.add(raised_shape(rect, RADIUS_SM, *RAISED, Elevation::Resting, on));
    }
    let cy = rect.center().y;
    // Icône : chargement, activité du modèle, ou globe.
    let icon_c = pos2(rect.left() + 10.0 + 6.5, cy);
    if busy {
        let a = pulse(ui);
        p.circle_filled(icon_c, 4.0, ACCENT_HOVER.gamma_multiply(a));
        ui.ctx().request_repaint();
    } else if t.loading {
        let sp = Rect::from_center_size(icon_c, Vec2::splat(13.0));
        ui.put(sp, egui::Spinner::new().size(12.0).color(MUTED));
    } else {
        icons::paint_centered(ui, icon_c, 13.0, "globe", if active { TEXT_DIM } else { MUTED });
    }
    let close_rect = Rect::from_center_size(pos2(rect.right() - 6.0 - 9.0, cy), Vec2::splat(18.0));
    let show_close = active || hovered;
    let text_left = rect.left() + 10.0 + 13.0 + 7.0;
    let text_right = if show_close { close_rect.left() - 4.0 } else { rect.right() - 10.0 };
    let color = if active { TEXT } else { TEXT_DIM };
    let mut job = LayoutJob::single_section(title.clone(), TextFormat::simple(body(13.0), *color));
    job.wrap = TextWrapping::truncate_at_width((text_right - text_left).max(10.0));
    let g = ui.fonts_mut(|f| f.layout_job(job));
    ui.painter().galley(pos2(text_left, cy - g.size().y / 2.0), g, *color);
    focus_ring(ui, &resp, RADIUS_SM);

    // Bouton de fermeture (toujours atteignable au clavier et par les lecteurs d'écran).
    let label = format!("Fermer l’onglet « {title} »");
    let cr = ui.interact(close_rect, resp.id.with("close"), Sense::click());
    cr.widget_info(|| WidgetInfo::labeled(Role::Button, true, &label));
    let cr = cr.on_hover_text("Fermer l’onglet").on_hover_cursor(CursorIcon::PointingHand);
    if show_close || cr.has_focus() {
        let h = motion::hover(ui.ctx(), cr.id, cr.hovered());
        if h > 0.0 {
            ui.painter().rect_filled(close_rect, CornerRadius::same(RADIUS_XS), BG_HOVER.gamma_multiply(h));
        }
        icons::paint_centered(ui, close_rect.center(), 12.0, "x", motion::mix(TEXT_DIM, TEXT, h));
    }
    focus_ring(ui, &cr, RADIUS_XS);
    if cr.clicked() || resp.middle_clicked() {
        return TabAct::Close;
    }
    if resp.clicked() {
        return TabAct::Select;
    }
    TabAct::None
}

// ---------------------------------------------------------------------------
// Barre d'outils et adresse

/// Renvoie vrai si l'utilisateur ferme le panneau.
fn toolbar(b: &mut Browser, ui: &mut Ui, rect: Rect) -> bool {
    let mut close = false;
    let mut child = ui.new_child(UiBuilder::new().max_rect(rect.shrink2(vec2(8.0, 6.0))).layout(Layout::left_to_right(Align::Center)));
    let ui = &mut child;
    ui.spacing_mut().item_spacing.x = 2.0;
    let available = b.unavailable().is_none();
    let (can_back, can_forward, url, loading) = match b.active() {
        Some(t) => (t.can_back, t.can_forward, t.url.clone(), t.loading),
        None => (false, false, String::new(), false),
    };
    let has_tab = b.active_id().is_some();
    if IconBtn::new("arrow-left", "Page précédente").size(28.0, 16.0).enabled(can_back).show(ui).clicked() {
        b.back();
    }
    if IconBtn::new("arrow-right", "Page suivante").size(28.0, 16.0).enabled(can_forward).show(ui).clicked() {
        b.forward();
    }
    if IconBtn::new("refresh", "Actualiser").size(28.0, 15.0).enabled(has_tab).show(ui).clicked() {
        b.reload();
    }
    ui.add_space(4.0);
    // Boutons de droite : place réservée avant la barre d'adresse.
    let right_w = 2.0 * 28.0 + 2.0 + 6.0;
    let field_w = (ui.available_width() - right_w).max(60.0);
    address_field(b, ui, field_w, &url, loading, available);
    ui.add_space(4.0);
    let web = address::is_web(&url);
    if IconBtn::new("external-link", "Ouvrir dans le navigateur").size(28.0, 15.0).enabled(web).show(ui).clicked() {
        ui.ctx().open_url(egui::OpenUrl::new_tab(&url));
    }
    if IconBtn::new("x", "Fermer le panneau").size(28.0, 16.0).show(ui).clicked() {
        close = true;
    }
    close
}

fn address_field(b: &mut Browser, ui: &mut Ui, width: f32, url: &str, loading: bool, enabled: bool) {
    let id = address_id();
    let focused = ui.ctx().memory(|m| m.has_focus(id));
    // Hors saisie, la barre suit l'adresse de l'onglet affiché.
    let key = (b.active_id().map(str::to_owned), url.to_owned());
    if !focused && b.address_of.as_ref() != Some(&key) {
        b.address = address::display_url(url);
        b.address_of = Some(key);
    }
    let frame = Frame::new().fill(*FIELD_BG).stroke(Stroke::new(1.0, if focused { *ACCENT_HOVER } else { *BORDER })).corner_radius(RADIUS_SM).inner_margin(Margin { left: 8, right: 8, top: 5, bottom: 5 });
    let inner = frame.show(ui, |ui| {
        ui.set_width(width - 16.0);
        ui.spacing_mut().interact_size.y = 0.0;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let (slot, _) = ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
            if loading {
                ui.put(slot, egui::Spinner::new().size(12.0).color(MUTED));
            } else {
                let icon = if b.address.trim().is_empty() || focused { "search" } else { "globe" };
                icons::paint_centered(ui, slot.center(), 13.0, icon, MUTED);
            }
            let edit = TextEdit::singleline(&mut b.address)
                .id(id)
                .hint_text(egui::RichText::new("Rechercher ou saisir une adresse").color(MUTED))
                .font(body(13.5))
                .text_color(*TEXT)
                .frame(Frame::NONE)
                .interactive(enabled)
                .desired_width(ui.available_width());
            ui.add(edit)
        })
        .inner
    });
    let resp = inner.inner.accessible_name("Adresse");
    if b.focus_address {
        b.focus_address = false;
        resp.request_focus();
    }
    if resp.gained_focus() {
        // Tout sélectionner, comme un navigateur.
        if let Some(mut state) = TextEdit::load_state(ui.ctx(), id) {
            state.cursor.set_char_range(Some(CCursorRange::select_all_str(&b.address)));
            TextEdit::store_state(ui.ctx(), id, state);
        }
    }
    if resp.lost_focus() {
        let (enter, escape) = ui.input(|i| (i.key_pressed(Key::Enter), i.key_pressed(Key::Escape)));
        if enter {
            let text = b.address.clone();
            if b.submit_address(&text) {
                b.address_of = None;
            }
        } else if escape {
            b.address = address::display_url(url);
        }
    }
}

// ---------------------------------------------------------------------------
// Bandeaux

/// Qui agit dans le navigateur affiché : Hector (navigateur d'une discussion du Chat, session
/// « chat-<id> ») ou Hector Code (session Code).
pub fn actor(session: Option<&str>) -> &'static str {
    if session.is_some_and(|s| s.starts_with("chat-")) { "Hector" } else { "Hector Code" }
}

/// Pastille « Hector Code agit : … » (« Hector agit » dans le Chat) à droite de la rangée des
/// onglets ; renvoie sa largeur.
fn activity_pill(b: &Browser, ui: &mut Ui, strip: Rect, tab: Option<&str>, label: &str) -> f32 {
    let other = tab.filter(|t| b.active_id() != Some(*t)).and_then(|t| b.tab(t)).map(|t| address::tab_title(&t.title, &t.url));
    let who = actor(b.session());
    let text = match other {
        Some(title) => format!("{who} agit : {label} (onglet « {title} »)"),
        None => format!("{who} agit : {label}"),
    };
    let max_w = (strip.width() * 0.62).max(120.0);
    let mut job = LayoutJob::single_section(text.clone(), TextFormat::simple(strong(12.5), *ON_ACCENT_SOFT));
    job.wrap = TextWrapping::truncate_at_width(max_w - 34.0);
    let g = ui.fonts_mut(|f| f.layout_job(job));
    let w = g.size().x + 34.0;
    let rect = Rect::from_min_size(pos2(strip.right() - 6.0 - w, strip.center().y - 13.0), vec2(w, 26.0));
    let p = ui.painter();
    p.rect(rect, CornerRadius::same(RADIUS_SM), ACCENT.gamma_multiply(0.24), Stroke::new(1.0, ACCENT), StrokeKind::Inside);
    let a = pulse(ui);
    p.circle_filled(pos2(rect.left() + 14.0, rect.center().y), 4.0, ACCENT_HOVER.gamma_multiply(a));
    ui.painter().galley(pos2(rect.left() + 24.0, rect.center().y - g.size().y / 2.0), g.clone(), *ON_ACCENT_SOFT);
    let resp = ui.interact(rect, Id::unique("browser-activity"), Sense::hover());
    resp.widget_info(|| WidgetInfo::labeled(Role::Status, true, &text));
    if g.elided {
        resp.on_hover_text(&text);
    }
    ui.ctx().request_repaint();
    w
}

/// Barre « La page veut télécharger … » ; renvoie sa hauteur.
fn download_bar(b: &mut Browser, ui: &mut Ui, area: Rect) -> f32 {
    let Some(d) = b.shown_download().cloned() else { return 0.0 };
    let mut accept = false;
    let mut dismiss = false;
    let mut child = ui.new_child(UiBuilder::new().max_rect(area).layout(Layout::top_down(Align::Min)));
    let resp = Frame::new()
        .fill(*WARN_BG)
        .stroke(Stroke::new(1.0, WARN_BORDER))
        .inner_margin(Margin::symmetric(12, 8))
        .show(&mut child, |ui| {
            ui.set_width(area.width() - 24.0);
            ui.horizontal_wrapped(|ui| {
                icons::show(ui, "download", 15.0, WARN_TEXT);
                let text = format!("La page veut télécharger « {} »", d.file);
                ui.add(egui::Label::new(egui::RichText::new(text).size(13.0).color(WARN_TEXT)).wrap());
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if Btn::subtle("Ignorer").small().show(ui).clicked() {
                        dismiss = true;
                    }
                    if Btn::primary("Télécharger").small().tooltip("Télécharger le fichier dans le dossier Téléchargements").show(ui).clicked() {
                        accept = true;
                    }
                });
            });
        });
    if accept {
        b.accept_download();
    } else if dismiss {
        b.dismiss_download();
    }
    resp.response.rect.height()
}

// ---------------------------------------------------------------------------
// Zone de la page

fn page_area(b: &mut Browser, ui: &mut Ui, rect: Rect) {
    let mut child = ui.new_child(UiBuilder::new().max_rect(rect).layout(Layout::top_down(Align::Center)));
    let ui = &mut child;
    if let Some(why) = b.unavailable().map(str::to_owned) {
        ui.painter().rect_filled(rect, CornerRadius::ZERO, *BG);
        centered(ui, rect, |ui| {
            widgets::empty_state(ui, "globe", "Navigateur indisponible", &format!("{why} Hector Code utilise un navigateur Edge sans fenêtre à la place."));
        });
        return;
    }
    let Some(t) = b.active().cloned() else {
        ui.painter().rect_filled(rect, CornerRadius::ZERO, *BG);
        let mut new_tab = false;
        centered(ui, rect, |ui| {
            let hint = format!("Saisissez une adresse ci-dessus, ou laissez {} ouvrir une page.", actor(b.session()));
            widgets::empty_state(ui, "globe", "Aucune page ouverte", &hint);
            ui.add_space(10.0);
            if Btn::new("Nouvel onglet").icon("plus").small().show(ui).clicked() {
                new_tab = true;
            }
        });
        if new_tab {
            b.new_blank_tab();
        }
        return;
    };
    // Marge fixe autour de la page : liseré d'accent quand le modèle agit.
    let outer = rect;
    let rect = rect.shrink(PAGE_INSET);
    ui.painter().rect_filled(outer, CornerRadius::ZERO, *BG_ELEV);
    if b.shown_activity().is_some() {
        ui.painter().rect_stroke(outer.shrink(PAGE_INSET / 2.0), CornerRadius::ZERO, Stroke::new(PAGE_INSET, ACCENT_HOVER), StrokeKind::Middle);
    }
    b.note_page(rect);
    let title = address::tab_title(&t.title, &t.url);
    let resp = ui.interact(rect, Id::unique("browser-page"), Sense::hover());
    let label = format!("Page : {title}");
    resp.widget_info(|| WidgetInfo::labeled(Role::Document, true, &label));
    // La vue native recouvre cette zone. Sinon (menu ouvert par-dessus, vue simulée, vue pas
    // encore créée) : fond neutre avec le titre et l'adresse.
    if b.visible && !b.occluded && !b.engine_is_simulated() {
        ui.painter().rect_filled(rect, CornerRadius::ZERO, *BG);
        return;
    }
    ui.painter().rect_filled(rect, CornerRadius::ZERO, *CODE_BG);
    let w = (rect.width() - 48.0).max(40.0);
    let g = ui.fonts_mut(|f| {
        let mut job = LayoutJob::single_section(title.clone(), TextFormat::simple(strong(15.0), *TEXT_DIM));
        job.wrap = TextWrapping::truncate_at_width(w);
        f.layout_job(job)
    });
    let shown = address::display_url(&t.url);
    let u = ui.fonts_mut(|f| {
        let mut job = LayoutJob::single_section(shown, TextFormat::simple(mono(12.0), *MUTED));
        job.wrap = TextWrapping::truncate_at_width(w);
        f.layout_job(job)
    });
    let c = rect.center();
    icons::paint_centered(ui, pos2(c.x, c.y - 34.0), 24.0, "globe", MUTED);
    ui.painter().galley(pos2(c.x - g.size().x / 2.0, c.y - 12.0), g, *TEXT_DIM);
    ui.painter().galley(pos2(c.x - u.size().x / 2.0, c.y + 12.0), u, *MUTED);
    if t.loading {
        ui.painter().text(pos2(c.x, c.y + 40.0), Align2::CENTER_CENTER, "Chargement…", body(12.5), *MUTED);
    }
}

/// Contenu centré verticalement dans `rect`.
fn centered(ui: &mut Ui, rect: Rect, add: impl FnOnce(&mut Ui)) {
    let w = (rect.width() - 48.0).clamp(120.0, 420.0);
    let inner = Rect::from_center_size(pos2(rect.center().x, rect.center().y - 20.0), vec2(w, 10.0));
    let mut child = ui.new_child(UiBuilder::new().max_rect(Rect::from_min_max(pos2(inner.left(), inner.top() - 60.0), pos2(inner.right(), rect.bottom()))).layout(Layout::top_down(Align::Center)));
    add(&mut child);
}

/// Opacité d'un point qui pulse (activité).
fn pulse(ui: &Ui) -> f32 {
    let t = ui.input(|i| i.time);
    0.45 + 0.55 * (0.5 + 0.5 * (t * std::f64::consts::TAU / 1.2).sin() as f32)
}
