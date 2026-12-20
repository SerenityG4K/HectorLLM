//! Menu « @ » autonome pour une zone de saisie (celle du chat) : il suit le texte et le
//! curseur, interroge le serveur et les fenêtres ouvertes ([`crate::mentions`]), se dessine
//! au-dessus de la zone et répond à ↑ ↓ Entrée Tab Échap. La zone d'Hector Code a son propre
//! menu, partagé avec les commandes « / » ; les deux suivent les mêmes règles.
//!
//! Utilisation, à chaque image :
//! ```ignore
//! if focused { picker.keys(ui, &mut text); }        // avant la zone de texte
//! let resp = TextEdit::multiline(&mut text).id(id)…; // la zone
//! picker.after_edit(ui, id, &text, resp.changed() || resp.clicked());
//! picker.show(ui, zone_rect, &mut text, &api, opts); // menu, recherche, clic
//! let list = picker.take(&text);                     // à l'envoi
//! ```

use egui::text::{CCursor, CCursorRange};
use egui::text_edit::TextEditState;
use egui::text::{LayoutJob, TextFormat, TextWrapping};
use egui::{Align2, CornerRadius, CursorIcon, Event, Frame, Id, Key, Margin, Order, Rect, Response, Role, ScrollArea, Sense, Stroke, Ui, WidgetInfo, pos2, vec2};

use crate::api::Api;
use crate::icons;
use crate::mentions::{self, Mention, MentionKind, MentionSearch, SearchOpts};
use crate::theme::*;

/// Délai avant la recherche (frappe continue).
const DELAY: f64 = 0.12;
/// Hauteur maximale du menu.
const MAX_HEIGHT: f32 = 300.0;

struct Open {
    query: String,
    start: usize,
    end: usize,
    index: usize,
    /// L'option active doit être amenée à l'écran.
    reveal: bool,
}

/// État du menu « @ » d'une zone de saisie.
#[derive(Default)]
pub struct Picker {
    open: Option<Open>,
    search: MentionSearch,
    due: Option<(f64, String)>,
    /// Mentions choisies (retenues à l'envoi si leur jeton est encore dans le texte).
    known: Vec<Mention>,
    /// Position du curseur à imposer à la zone de texte (après un choix).
    caret: Option<usize>,
}

/// Retire de l'entrée un appui sur `key` sans modificateur.
fn take_key(ui: &Ui, key: Key) -> bool {
    ui.input_mut(|i| {
        let before = i.events.len();
        i.events.retain(|e| !matches!(e, Event::Key { key: k, pressed: true, modifiers, .. } if *k == key && !modifiers.any()));
        before != i.events.len()
    })
}

impl Picker {
    /// Le menu est-il ouvert ?
    pub fn is_open(&self) -> bool {
        self.open.is_some()
    }

    /// Options affichées (celles de la dernière recherche, gardées pendant la suivante).
    fn items(&self) -> &[Mention] {
        &self.search.items
    }

    /// Ferme le menu.
    pub fn close(&mut self) {
        self.open = None;
        self.due = None;
    }

    /// Touches du menu ouvert, à traiter avant la zone de texte (qui ne les voit donc pas) :
    /// ↑ ↓ changent d'option, Entrée choisit, Tab entre dans un dossier (ou choisit), Échap ferme.
    pub fn keys(&mut self, ui: &Ui, text: &mut String) {
        if self.open.is_none() {
            return;
        }
        if take_key(ui, Key::Escape) {
            self.close();
            return;
        }
        let n = self.items().len();
        if n == 0 {
            return;
        }
        let Some(o) = self.open.as_mut() else { return };
        if take_key(ui, Key::ArrowDown) {
            o.index = (o.index + 1) % n;
            o.reveal = true;
        } else if take_key(ui, Key::ArrowUp) {
            o.index = (o.index + n - 1) % n;
            o.reveal = true;
        } else if take_key(ui, Key::Enter) {
            let i = o.index;
            self.accept(i, false, text, ui.input(|i| i.time));
        } else if take_key(ui, Key::Tab) {
            let i = o.index;
            self.accept(i, true, text, ui.input(|i| i.time));
        }
    }

    /// Choix d'une option (`descend` : Tab sur un dossier, dont on complète le contenu).
    fn accept(&mut self, index: usize, descend: bool, text: &mut String, now: f64) {
        let Some(o) = self.open.take() else { return };
        self.due = None;
        let Some(m) = self.items().get(index).or_else(|| self.items().first()).cloned() else { return };
        if descend && m.kind == MentionKind::Folder {
            let (t, caret) = mentions::descend(text, o.start, o.end, &m.value);
            *text = t;
            self.caret = Some(caret);
            self.update(text, caret, now);
        } else {
            let (t, caret) = mentions::accept_token(text, o.start, o.end, &m.token());
            *text = t;
            self.caret = Some(caret);
            self.known.push(m);
        }
    }

    /// Ouvre, met à jour ou ferme le menu d'après le texte avant le curseur.
    fn update(&mut self, text: &str, caret: usize, now: f64) {
        match mentions::trigger(text, caret) {
            Some((query, start, end)) => {
                let changed = self.open.as_ref().is_none_or(|o| o.query != query);
                match self.open.as_mut() {
                    Some(o) => {
                        o.start = start;
                        o.end = end;
                        if changed {
                            o.query = query.clone();
                            o.index = 0;
                        }
                    }
                    None => self.open = Some(Open { query: query.clone(), start, end, index: 0, reveal: true }),
                }
                if changed || self.search.query != query {
                    self.due = Some((now + DELAY, query));
                }
            }
            None => self.close(),
        }
    }

    /// Après la zone de texte d'identifiant `id` : impose le curseur après un choix, et suit
    /// le texte (`edited` : texte modifié ou clic dans la zone).
    pub fn after_edit(&mut self, ui: &Ui, id: Id, text: &str, edited: bool) {
        let ctx = ui.ctx();
        let now = ui.input(|i| i.time);
        let mut state = TextEditState::load(ctx, id);
        let caret = match self.caret.take() {
            Some(pos) => {
                let mut s = state.take().unwrap_or_default();
                s.cursor.set_char_range(Some(CCursorRange::one(CCursor::new(pos))));
                s.store(ctx, id);
                Some(pos)
            }
            None if edited => state.as_ref().and_then(|s| s.cursor.char_range()).map(|r| r.primary.index.0),
            None => None,
        };
        if let Some(caret) = caret {
            self.update(text, caret, now);
        }
        // Focus perdu ailleurs que sur le menu : il se ferme.
        if self.open.is_some() && !ctx.memory(|m| m.has_focus(id)) {
            let over_menu = ctx.layer_id_at(ui.input(|i| i.pointer.interact_pos().unwrap_or_default())).is_some_and(|l| l.order == Order::Foreground);
            if !over_menu {
                self.close();
            }
        }
    }

    /// Lance les recherches dues, relève leurs résultats et dessine le menu au-dessus de
    /// `anchor` (un clic choisit l'option). Vrai si une option a été choisie au clic.
    pub fn show(&mut self, ui: &mut Ui, anchor: Rect, text: &mut String, api: &Api, opts: &SearchOpts) -> bool {
        let ctx = ui.ctx().clone();
        let now = ui.input(|i| i.time);
        if self.search.poll() {
            if let Some(o) = self.open.as_mut() {
                if o.index >= self.search.items.len() {
                    o.index = 0;
                }
            }
        }
        if let Some((due, q)) = self.due.clone() {
            if now >= due {
                self.search.start(&ctx, api, &q, opts.clone());
                self.due = None;
            } else {
                ctx.request_repaint_after(std::time::Duration::from_secs_f64(due - now));
            }
        }
        let Some(o) = self.open.as_mut() else { return false };
        let loading = self.search.loading || self.due.is_some();
        let items = &self.search.items;
        if items.is_empty() && !loading {
            return false;
        }
        let reveal = std::mem::take(&mut o.reveal);
        let (mut choose, mut hover) = (None, None);
        let grouped = items.iter().any(|m| m.kind.group() != items[0].kind.group());
        egui::Area::new(Id::unique("mention-picker"))
            .order(Order::Foreground)
            .fixed_pos(pos2(anchor.left(), anchor.top() - 6.0))
            .pivot(Align2::LEFT_BOTTOM)
            .show(&ctx, |ui| {
                let frame = Frame::new()
                    .fill(*BG_ELEV)
                    .stroke(Stroke::new(1.0, BORDER))
                    .corner_radius(RADIUS_SM)
                    .inner_margin(Margin::same(4))
                    .shadow(egui::epaint::Shadow { offset: [0, 8], blur: 24, spread: 0, color: warm_shadow(41) });
                let r = frame.show(ui, |ui| {
                    ui.set_width(anchor.width() - 10.0);
                    ScrollArea::vertical().id_salt("mention-picker-scroll").max_height(MAX_HEIGHT).auto_shrink([false, true]).show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 0.0;
                        let mut last = "";
                        for (i, m) in items.iter().enumerate() {
                            if grouped && m.kind.group() != last {
                                last = m.kind.group();
                                header(ui, last, i > 0);
                            }
                            let r = row(ui, m, i == o.index);
                            if reveal && i == o.index {
                                r.scroll_to_me(None);
                            }
                            if r.hovered() && ui.input(|inp| inp.pointer.delta() != egui::Vec2::ZERO) {
                                hover = Some(i);
                            }
                            if r.clicked() || (r.hovered() && ui.input(|inp| inp.pointer.primary_pressed())) {
                                choose = Some(i);
                            }
                        }
                        if loading && items.is_empty() {
                            ui.add_space(6.0);
                            ui.horizontal(|ui| {
                                ui.add_space(9.0);
                                ui.label(egui::RichText::new("Recherche…").size(12.5).color(MUTED));
                            });
                            ui.add_space(6.0);
                        }
                    });
                });
                r.response.widget_info(|| WidgetInfo::labeled(Role::ListBox, true, "Mentions"));
            });
        if let Some(i) = hover {
            o.index = i;
        }
        if let Some(i) = choose {
            self.accept(i, false, text, now);
            return true;
        }
        false
    }

    /// Mentions dont le jeton est encore dans le texte envoyé ; le menu repart de zéro.
    pub fn take(&mut self, text: &str) -> Vec<Mention> {
        let list = mentions::collect(text, &self.known);
        self.known.clear();
        self.close();
        list
    }

    /// Mentions d'une saisie rendue (envoi refusé) : de nouveau reconnues dans le texte.
    pub fn remember(&mut self, list: Vec<Mention>) {
        self.known.extend(list);
    }
}

/// Texte sur une ligne, coupé à `max_width`.
fn one_line(ui: &Ui, text: &str, font: egui::FontId, color: egui::Color32, max_width: f32) -> std::sync::Arc<egui::Galley> {
    let mut job = LayoutJob::single_section(text.to_owned(), TextFormat::simple(font, color));
    job.wrap = TextWrapping::truncate_at_width(max_width.max(1.0));
    ui.fonts_mut(|f| f.layout_job(job))
}

/// Titre d'un groupe (non sélectionnable).
fn header(ui: &mut Ui, title: &str, gap: bool) {
    if gap {
        ui.add_space(4.0);
    }
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 22.0), Sense::hover());
    resp.widget_info(|| WidgetInfo::labeled(Role::Label, true, title));
    let g = one_line(ui, title, strong(11.5), *MUTED, rect.width() - 18.0);
    ui.painter().galley(pos2(rect.left() + 9.0, rect.center().y - g.size().y / 2.0), g, *MUTED);
}

/// Option du menu : icône du genre, libellé, précision.
fn row(ui: &mut Ui, m: &Mention, active: bool) -> Response {
    let label = format!("{} : {}", m.kind.label(), m.label);
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 30.0), Sense::click());
    resp.widget_info(|| WidgetInfo::selected(Role::ListBoxOption, true, active, &label));
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    let resp = if m.detail.is_empty() { resp } else { resp.on_hover_text(&m.detail) };
    if active {
        ui.painter().rect_filled(rect, CornerRadius::same(6), BG_ELEV_2);
        ui.painter().rect_filled(Rect::from_min_size(rect.min, vec2(2.0, rect.height())), CornerRadius { nw: 6, sw: 6, ne: 0, se: 0 }, ACCENT);
    }
    let cy = rect.center().y;
    let x = rect.left() + 9.0;
    let color = if m.minimized { *MUTED } else { *TEXT };
    icons::paint_centered(ui, pos2(x + 7.0, cy), 14.0, m.kind.icon(), MUTED);
    let path = matches!(m.kind, MentionKind::File | MentionKind::Folder);
    let font = if path { mono(12.5) } else { body(13.0) };
    let g = one_line(ui, &m.label, font, color, rect.width() * 0.55);
    let w = g.size().x;
    ui.painter().galley(pos2(x + 22.0, cy - g.size().y / 2.0), g, color);
    let px = x + 22.0 + w + 8.0;
    let room = rect.right() - 9.0 - px;
    if room > 20.0 && !m.detail.is_empty() {
        let g = one_line(ui, &m.detail, if path { mono(12.0) } else { body(12.0) }, *MUTED, room);
        ui.painter().galley(pos2(px, cy - g.size().y / 2.0), g, *MUTED);
    }
    resp
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn choosing_and_descending() {
        let docs = Mention::new(MentionKind::Folder, "C:\\Mes documents", "Mes documents");
        let session = Mention::new(MentionKind::Session, "s1", "Refonte");
        let mut p = Picker::default();
        let mut text = "voir @me".to_owned();
        p.update(&text, 8, 0.0);
        assert!(p.is_open());
        assert_eq!(p.due.as_ref().map(|d| d.1.as_str()), Some("me"));
        p.search = MentionSearch::with_results("me", vec![docs.clone(), session.clone()]);
        // Tab sur le dossier : on y entre, le menu suit.
        p.accept(0, true, &mut text, 1.0);
        assert_eq!(text, "voir @\"C:\\Mes documents\\");
        assert!(p.is_open() && p.known.is_empty());
        assert_eq!(p.caret, Some(text.chars().count()));
        // Entrée sur la session : jeton inséré, mention retenue.
        let mut text = "voir @me".to_owned();
        p.update(&text, 8, 2.0);
        p.accept(1, false, &mut text, 2.0);
        assert_eq!(text, "voir @session:Refonte ");
        assert!(!p.is_open());
        assert_eq!(p.take("voir @session:Refonte et c'est tout"), vec![session]);
        assert!(p.known.is_empty());
        // Le texte ne déclenche plus rien : menu fermé.
        p.update("voir @session:Refonte ", 22, 3.0);
        assert!(!p.is_open());
    }
}
