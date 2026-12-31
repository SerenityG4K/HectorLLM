//! Fil de la discussion (`MessageList.jsx` et `Message.jsx`) :
//!   - utilisateur : bulle à DROITE (texte brut, images jointes, puces des fichiers joints
//!     qui se téléchargent une fois rangés dans la discussion) ; actions
//!     copier · modifier · forker · supprimer ; « Modifier » passe la bulle en
//!     édition (Entrée enregistre et relance, Maj+Entrée retour à la ligne) ;
//!   - assistant : réponse en PLEINE LARGEUR précédée du nom du modèle (outils,
//!     raisonnement, Markdown) ; actions copier · régénérer · forker · supprimer.
//! La barre d'actions apparaît au survol du message (et reste atteignable au clavier).
//! Sélectionner une partie d'un message y ajoute « Joindre comme contexte »
//! (`hector_core::quote`), montré sans survol tant que la sélection tient.
//!
//! Mouvement : à l'ouverture d'une discussion, ses derniers messages montent en cascade ;
//! ensuite, la bulle envoyée éclot depuis la saisie et la réponse monte en fondu. La
//! réponse en cours s'écrit à un rythme lissé (les jetons arrivent par rafales).
//!
//! Longue discussion : le serveur en résume le début pour le modèle ; un séparateur dépliable
//! suit le dernier message résumé. Recherche : [`ListState::go_to`] amène à l'écran le message
//! trouvé et l'éclaire un instant.

use egui::{Align, Color32, CornerRadius, Frame, Id, Key, KeyboardShortcut, Layout, Margin, Modifiers, Rect, RichText, Sense, Stroke, TextEdit, Ui, vec2};
use std::collections::HashMap;

use hector_core::heights::{Heights, Place, guess_text, text_sig};
use hector_core::markdown::{self, MdStyle};
use hector_core::motion::{self, Arrivals};
use hector_core::quote;
use hector_core::theme::*;
use hector_core::widgets::{Btn, focus_ring, hover_wash};
use hector_core::{Api, icons};
use hector_core::api::enc;

use crate::action::Action;
use crate::format;
use crate::model::{Message, Summary};
use crate::paint::{self, Ghost};
use crate::reasoning::{self, Clocks};
use crate::think::split_reasoning;
use crate::tools;
use crate::widgets::{Cx, Host};

/// Ce que le fil a besoin de savoir.
pub struct ListView<'a> {
    pub messages: &'a [Message],
    pub has_conversation: bool,
    pub conversation_id: &'a str,
    pub user_name: &'a str,
    /// Modèle affiché au-dessus des réponses.
    pub model: Option<&'a str>,
    pub streaming: bool,
    pub can_send: bool,
    pub closed: bool,
    /// Change à chaque ouverture de discussion (repart en bas du fil).
    pub view_key: u64,
    /// Résumé du début, que le modèle reçoit à la place des messages qu'il couvre.
    pub summary: Option<&'a Summary>,
    /// Son texte est en cours de lecture.
    pub reading_summary: bool,
    /// Le serveur l'écrit en ce moment, avant de répondre.
    pub summarizing: bool,
}

/// État local du fil : édition en cours, chronomètres des réflexions, arrivées des
/// messages et écriture lissée des réponses en cours.
#[derive(Default)]
pub struct ListState {
    editing: Option<Editing>,
    pub clocks: Clocks,
    arrivals: Arrivals,
    typed: HashMap<String, Typed>,
    /// Hauteur de chaque message : loin de la zone visible, il n'est pas dessiné, sa place est
    /// réservée (une longue discussion coûtait le dessin de tous ses messages à chaque image).
    heights: Heights,
    /// Message à amener à l'écran.
    target: Option<Target>,
    /// Message éclairé un instant, depuis quand.
    flash: Option<(String, f64)>,
    /// Résumé déplié : sa discussion, et le dernier message résumé quand son texte a été demandé.
    unfolded: Option<(String, Option<String>)>,
}

/// Message qu'une recherche a trouvé.
struct Target {
    conversation: String,
    message: String,
    /// Première image où la discussion était ouverte.
    since: Option<f64>,
    /// Images où il a été amené à l'écran.
    placed: u8,
}

/// Attente d'un message absent de la discussion affichée (elle est relue).
const TARGET_WAIT: f64 = 5.0;
/// La place d'un message se précise pendant quelques images (textes et images au-dessus).
const TARGET_FRAMES: u8 = 4;
/// Durée de l'éclairage du message trouvé.
const FLASH: f64 = 1.8;

/// Empreinte de ce qui fixe la hauteur d'un message (contenu, état, largeur, thème).
fn message_sig(m: &Message, width: f32, editing: bool) -> u64 {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut h = DefaultHasher::new();
    (m.content.len(), m.pending, m.error.as_deref(), m.attachments.len(), m.tool_events.len(), editing, width.to_bits(), hector_core::theme::generation()).hash(&mut h);
    text_sig(&m.content).hash(&mut h);
    h.finish()
}

/// Hauteur probable d'un message, en attendant de le mesurer.
fn guess(m: &Message, col: f32) -> f32 {
    if m.is_user() { 48.0 + guess_text(&m.content, col * 0.7, 23.0) } else { 64.0 + guess_text(&m.content, col, 25.0) }
}

/// Écriture lissée d'une réponse : caractères montrés, dernière image.
struct Typed {
    shown: f32,
    last: f64,
}

struct Editing {
    id: String,
    draft: String,
    focus: bool,
}

/// Espace vertical entre deux messages (CSS : margin-bottom 22px).
const GAP: f32 = 22.0;

impl ListState {
    pub fn show(&mut self, ui: &mut Ui, view: &ListView<'_>, api: &Api, host: &mut Host, actions: &mut Vec<Action>) {
        let now = motion::now(ui.ctx());
        if let Some(t) = &mut self.target {
            let since = *t.since.get_or_insert(now);
            if t.conversation != view.conversation_id || now - since > TARGET_WAIT {
                self.target = None;
            }
        }
        if !view.has_conversation || view.messages.is_empty() {
            welcome(ui, view.user_name);
            return;
        }
        let ctx = ui.ctx().clone();
        let wall = hector_core::util::now_ms();
        self.arrivals.begin(view.view_key);
        self.typed.retain(|id, _| view.messages.iter().any(|m| m.pending && &m.id == id));
        // Hors de `self` le temps du dessin, qui a besoin des deux.
        let mut heights = std::mem::take(&mut self.heights);
        let area = egui::ScrollArea::vertical().id_salt(("chat-thread", view.conversation_id, view.view_key)).stick_to_bottom(true).auto_shrink([false, false]);
        let out = heights.area(ui, area).show(ui, |ui| {
            let avail = ui.available_width();
            let col = (avail - 48.0).clamp(200.0, READING_WIDTH);
            ui.add_space(24.0);
            ui.horizontal_top(|ui| {
                ui.add_space(((avail - col) / 2.0).max(0.0));
                ui.vertical(|ui| {
                    ui.set_width(col);
                    ui.spacing_mut().item_spacing.y = 0.0;
                    let n = view.messages.len();
                    // Messages loin de la zone visible : place réservée, rien n'est dessiné (sauf
                    // pour un lecteur d'écran, qui parcourt toute la discussion).
                    let cull = hector_core::widgets::may_cull(ui);
                    heights.begin(ui, cull, self.target.is_none(), view.messages.iter().map(|m| m.id.as_str()));
                    for (i, m) in view.messages.iter().enumerate() {
                        let top = ui.cursor().top();
                        let editing = self.editing.as_ref().is_some_and(|e| e.id == m.id);
                        let sig = message_sig(m, col, editing);
                        // Né sous les yeux de l'utilisateur : envoyé, ou réponse en cours.
                        let live = m.pending || wall - m.created_at < 5_000;
                        let arrival = self.arrivals.get(&m.id, now, live);
                        let summarized = view.summary.filter(|s| s.through == m.id);
                        if let Place::Reserve(h) = heights.place(i, &m.id, sig, top, m.pending || editing, || guess(m, col)) {
                            ui.allocate_space(vec2(col, h));
                            self.bring(ui, m, Rect::from_min_size(egui::pos2(ui.min_rect().left(), top), vec2(col, h)), now);
                            ui.add_space(GAP);
                            if let Some(s) = summarized {
                                self.summary(ui, s, view, actions);
                            }
                            continue;
                        }
                        let rect_id = Id::unique(("msg-rect", &m.id));
                        let prev: Option<Rect> = ui.data(|d| d.get_temp(rect_id));
                        let hovered = prev.is_some_and(|r| ui.rect_contains_pointer(r));
                        // Extrait sélectionné à l'intérieur de ce message (zone de l'image précédente).
                        let quoted = prev.and_then(|r| quote::in_rect(ui.ctx(), r));
                        let entry = Entry::of(&ctx, arrival, m.is_user(), n - 1 - i);
                        let back = ui.painter().add(egui::Shape::Noop);
                        let ((), painted) = motion::record(ui, entry.opacity, |ui| {
                            if m.is_user() {
                                self.user(ui, m, view, hovered, quoted.as_deref(), api, actions, host);
                            } else {
                                self.assistant(ui, m, view, hovered, quoted.as_deref(), api, host, actions);
                            }
                        });
                        let bottom = ui.cursor().top();
                        let rect = Rect::from_min_max(egui::pos2(ui.min_rect().left(), top), egui::pos2(ui.min_rect().left() + col, bottom));
                        painted.transform(&ctx, entry.transform(rect));
                        ui.data_mut(|d| d.insert_temp(rect_id, rect));
                        heights.drawn(&m.id, sig, top, bottom - top, || guess(m, col));
                        self.bring(ui, m, rect, now);
                        if let Some(light) = self.flash_of(&ctx, &m.id, now) {
                            ui.painter().set(back, egui::Shape::rect_filled(rect.expand2(vec2(12.0, 8.0)), CornerRadius::same(RADIUS), ACCENT.gamma_multiply(0.22 * light)));
                        }
                        // Clic droit sur la sélection de ce message : « Joindre comme contexte ».
                        if let Some(excerpt) = quote::menu(ui, rect, !view.closed) {
                            actions.push(Action::Quote(excerpt));
                        }
                        ui.add_space(GAP);
                        if let Some(s) = summarized {
                            self.summary(ui, s, view, actions);
                        }
                    }
                    // Messages dont la place n'est que devinée : quelques-uns à chaque image.
                    heights.measure(ui, col, |ui, i| {
                        let m = &view.messages[i];
                        if m.is_user() {
                            self.user(ui, m, view, false, None, api, actions, host);
                        } else {
                            self.assistant(ui, m, view, false, None, api, host, actions);
                        }
                        (m.id.clone(), message_sig(m, col, false))
                    });
                });
            });
            ui.add_space(2.0);
        });
        heights.end(ui, &out);
        self.heights = heights;
    }

    /// Amène un message d'une discussion à l'écran dès qu'il y est, et l'éclaire un instant.
    pub fn go_to(&mut self, conversation: &str, message: &str) {
        self.flash = None;
        self.target = Some(Target { conversation: conversation.to_owned(), message: message.to_owned(), since: None, placed: 0 });
    }

    /// Fait défiler jusqu'au message visé, dont la place est `rect`.
    fn bring(&mut self, ui: &Ui, m: &Message, rect: Rect, now: f64) {
        let Some(t) = self.target.as_mut().filter(|t| t.message == m.id) else { return };
        // Au milieu de l'écran ; plus haut que lui, à partir de son début.
        let align = if rect.height() < ui.clip_rect().height() * 0.8 { Align::Center } else { Align::Min };
        ui.scroll_to_rect_animation(rect.expand2(vec2(0.0, 12.0)), Some(align), egui::style::ScrollAnimation::none());
        t.placed += 1;
        if t.placed >= TARGET_FRAMES {
            self.target = None;
        }
        self.flash = Some((m.id.clone(), now));
        ui.ctx().request_repaint();
    }

    /// Éclairage d'un message (1 → 0) ; None : aucun.
    fn flash_of(&mut self, ctx: &egui::Context, id: &str, now: f64) -> Option<f32> {
        let since = self.flash.as_ref().filter(|(m, _)| m == id)?.1;
        let left = FLASH - (now - since);
        if left <= 0.0 {
            self.flash = None;
            return None;
        }
        // Plein, puis fondu sur la dernière moitié.
        let light = (left / (FLASH * 0.5)).min(1.0) as f32;
        if light < 1.0 && motion::enabled() {
            ctx.request_repaint();
        } else {
            ctx.request_repaint_after(std::time::Duration::from_secs_f64(if motion::enabled() { left - FLASH * 0.5 } else { left }.max(0.01)));
        }
        Some(if motion::enabled() { light } else { 1.0 })
    }

    /// Séparateur après le dernier message résumé ; il se déplie pour lire le résumé.
    fn summary(&mut self, ui: &mut Ui, s: &Summary, view: &ListView<'_>, actions: &mut Vec<Action>) {
        const CHEVRON: f32 = 12.0;
        let col = ui.available_width();
        let label = match s.messages {
            n if n > 1 => format!("Le modèle reçoit un résumé des {} messages au-dessus", hector_core::util::format_int(n)),
            1 => "Le modèle reçoit un résumé du message au-dessus".to_owned(),
            _ => "Le modèle reçoit un résumé des messages au-dessus".to_owned(),
        };
        let open = self.unfolded.as_ref().is_some_and(|(c, _)| c == view.conversation_id);
        let id = Id::unique(("chat-summary", view.conversation_id));
        let (line, _) = ui.allocate_exact_size(vec2(col, 26.0), Sense::hover());
        let text = paint::one_line(ui, &label, body(12.5), Color32::PLACEHOLDER, col - 2.0 * 24.0 - CHEVRON - 26.0);
        let button = Rect::from_center_size(line.center(), vec2(text.size().x + CHEVRON + 6.0 + 20.0, 26.0));
        let resp = ui.interact(button, id, Sense::click());
        resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, open, &label));
        let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(if open { "Replier le résumé" } else { "Lire le résumé" });
        let color = motion::mix(MUTED, TEXT, hover_wash(ui, &resp, button, RADIUS_SM, resp.hovered()));
        for x in [line.left()..=button.left() - 6.0, button.right() + 6.0..=line.right()] {
            ui.painter().hline(x, line.center().y, Stroke::new(1.0, BORDER));
        }
        paint::galley_left_center(ui, button.left() + 10.0, line.center().y, text, color);
        icons::chevron(ui, id, egui::pos2(button.right() - 10.0 - CHEVRON / 2.0, line.center().y), CHEVRON, open, true, color);
        focus_ring(ui, &resp, RADIUS_SM);
        if resp.clicked() {
            self.unfolded = (!open).then(|| (view.conversation_id.to_owned(), None));
        }
        let mut asked = false;
        if let Some((_, of)) = self.unfolded.as_mut().filter(|_| open) {
            // Le flux annonce un résumé sans son texte : il est lu au dépliage.
            if s.text.is_empty() && !view.reading_summary && of.as_deref() != Some(s.through.as_str()) {
                *of = Some(s.through.clone());
                actions.push(Action::ReadSummary);
                asked = true;
            }
        }
        motion::reveal(ui, id.with("body"), open, |ui| {
            ui.add_space(8.0);
            Frame::new().fill(*BG_ELEV).stroke(Stroke::new(1.0, BORDER)).corner_radius(RADIUS).inner_margin(Margin::symmetric(16, 13)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                if !s.text.is_empty() {
                    markdown::show(ui, &s.text, &MdStyle::default());
                } else {
                    let text = if view.reading_summary || asked { "Lecture du résumé…" } else { "Le résumé n’a pas pu être lu." };
                    ui.label(RichText::new(text).size(13.0).color(MUTED));
                }
            });
        });
        ui.add_space(GAP);
    }

    /// Texte montré d'un message : la réponse en cours se dévoile à un rythme régulier,
    /// qui rattrape vite son retard (jamais plus de ≈ 0,2 s derrière le flux).
    fn displayed<'a>(&mut self, ctx: &egui::Context, m: &'a Message) -> &'a str {
        if !m.pending || !motion::enabled() {
            return &m.content;
        }
        let now = motion::now(ctx);
        let total = m.content.chars().count() as f32;
        let st = self.typed.entry(m.id.clone()).or_insert(Typed { shown: total, last: now });
        let dt = ((now - st.last) as f32).clamp(0.0, 0.1);
        st.last = now;
        st.shown = st.shown.min(total);
        let backlog = total - st.shown;
        if backlog > 0.0 {
            let rate = (backlog / 0.18).max(90.0);
            st.shown = (st.shown + rate * dt).min(total);
            ctx.request_repaint();
        }
        let cut = m.content.char_indices().nth(st.shown.floor() as usize).map_or(m.content.len(), |(i, _)| i);
        safe_cut(&m.content[..cut])
    }

    #[allow(clippy::too_many_arguments)]
    fn user(&mut self, ui: &mut Ui, m: &Message, view: &ListView<'_>, hovered: bool, quoted: Option<&str>, api: &Api, actions: &mut Vec<Action>, host: &mut Host) {
        let avail = ui.available_width();
        let max_w = (avail * 0.78).max(120.0);
        let editing = self.editing.as_ref().is_some_and(|e| e.id == m.id);
        // Extraits joints (« Joindre comme contexte ») : cartes en tête de la bulle,
        // puis la question.
        let (quotes, rest) = quote::split(&m.content);
        // Largeur de la bulle : ajustée au texte (ou 420 px en édition).
        let font = body(BODY_SIZE);
        let line_h = (BODY_SIZE * 1.55).round();
        let job = {
            let mut fmt = egui::TextFormat::simple(font, *ON_USER_BUBBLE);
            fmt.line_height = Some(line_h);
            let mut job = egui::text::LayoutJob::single_section(rest.to_owned(), fmt);
            job.wrap.max_width = max_w - 30.0;
            job
        };
        let galley = ui.fonts_mut(|f| f.layout_job(job));
        let images: Vec<_> = m.attachments.iter().filter_map(|a| host.images.data_url(&a.data_url).map(|s| (s, a.name.clone()))).collect();
        let img_w = if images.is_empty() { 0.0 } else { (images.len() as f32 * 268.0).min(max_w - 30.0) };
        // Fichiers joints : puces (téléchargement une fois rangés dans la discussion).
        let files: Vec<&crate::model::Attachment> = m.attachments.iter().filter(|a| a.is_file()).collect();
        let files_w = if files.is_empty() { 0.0 } else { (files.len() as f32 * 290.0).min(max_w - 30.0) };
        let quote_w = if quotes.is_empty() { 0.0 } else { (max_w - 30.0).min(420.0) };
        let content_w = if editing { (420.0f32).min(max_w) - 30.0 } else { galley.size().x.max(img_w).max(files_w).max(quote_w).max(8.0) };
        ui.allocate_ui_with_layout(vec2(avail, 0.0), Layout::right_to_left(Align::Min), |ui| {
            ui.allocate_ui_with_layout(vec2(content_w + 30.0, 0.0), Layout::top_down(Align::Min), |ui| {
                Frame::new().fill(*USER_BUBBLE).corner_radius(RADIUS).inner_margin(Margin::symmetric(15, 9)).show(ui, |ui| {
                    ui.set_width(content_w);
                    ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
                    if !editing && !quotes.is_empty() {
                        ui.add_space(4.0);
                        for (i, q) in quotes.iter().enumerate() {
                            quote::card(ui, Id::unique(("msg-quote", &m.id, i)), q, content_w, quote::CardStyle::on_bubble(), false);
                        }
                    }
                    if !images.is_empty() {
                        ui.add_space(4.0);
                        let shown: Vec<_> = images.iter().map(|(s, n)| hector_core::media::Item::image_bytes(n.clone(), s.shared_bytes())).collect();
                        ui.horizontal_wrapped(|ui| {
                            for (i, (src, name)) in images.into_iter().enumerate() {
                                // Taille exacte (260 px au plus) : une ligne horizontale bornerait sinon la hauteur.
                                let size = crate::images::display_size(src.size, 260.0);
                                let r = ui.add(egui::Image::from_bytes(src.uri, src.bytes).fit_to_exact_size(size).corner_radius(RADIUS).sense(Sense::click()));
                                let label = format!("Voir l’image {name}");
                                r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &label));
                                ui.painter().rect_stroke(r.rect, CornerRadius::same(RADIUS), Stroke::new(1.0, BORDER), egui::StrokeKind::Inside);
                                hector_core::widgets::focus_ring(ui, &r, RADIUS);
                                if r.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(name).clicked() {
                                    hector_core::viewer::open(ui.ctx(), shown.clone(), i);
                                }
                            }
                        });
                    }
                    if !files.is_empty() {
                        ui.add_space(4.0);
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
                            for (i, a) in files.iter().enumerate() {
                                let open = !a.path.is_empty();
                                let c = crate::chips::show(ui, ("msg-file", &m.id, i), crate::chips::icon_for(a), &a.name, &a.summary(), crate::chips::State::Ready, false, open);
                                if c.open {
                                    let path = format!("/api/artifacts/{}?path={}", enc(view.conversation_id), enc(&a.path));
                                    // Vidéo jointe : lue ici ; tout autre fichier se télécharge.
                                    match hector_core::media::Item::server(api, &path, &a.name, None) {
                                        Some(item) => hector_core::viewer::open(ui.ctx(), vec![item], 0),
                                        None => ui.ctx().open_url(egui::OpenUrl::new_tab(api.url(&path))),
                                    }
                                }
                            }
                        });
                    }
                    if editing {
                        self.edit_box(ui, m, actions);
                    } else if !rest.is_empty() {
                        ui.add(egui::Label::new(galley).selectable(true));
                    }
                });
            });
        });
        if !editing {
            ui.add_space(6.0);
            ui.allocate_ui_with_layout(vec2(avail, 28.0), Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                time_label(ui, m.created_at);
                ui.add_space(4.0);
                if !m.pending {
                    let busy = view.streaming;
                    if ghost(ui, "trash", "Supprimer", hovered, !busy, &m.id).clicked() {
                        actions.push(Action::DeleteMessage(m.id.clone()));
                    }
                    if ghost(ui, "git-branch", "Forker depuis ce message", hovered, !busy, &m.id).clicked() {
                        actions.push(Action::Fork(m.id.clone()));
                    }
                    if ghost(ui, "pencil", "Modifier", hovered, !busy && !view.closed, &m.id).clicked() {
                        self.editing = Some(Editing { id: m.id.clone(), draft: m.content.clone(), focus: true });
                    }
                    copy_action(ui, &m.content, hovered, &m.id);
                    quote_action(ui, quoted, !view.closed, &m.id, actions);
                }
            });
        }
    }

    /// Édition en place d'un message de l'utilisateur.
    fn edit_box(&mut self, ui: &mut Ui, m: &Message, actions: &mut Vec<Action>) {
        let Some(ed) = self.editing.as_mut() else { return };
        let rows = ed.draft.matches('\n').count().saturating_add(1).min(10);
        let width = ui.available_width();
        let id = Id::unique(("msg-edit", &m.id));
        let mut save = false;
        let mut cancel = false;
        let resp = Frame::new().fill(*BG_ELEV).stroke(Stroke::new(1.0, BORDER)).corner_radius(RADIUS_SM).inner_margin(Margin::symmetric(10, 8)).show(ui, |ui| {
            ui.set_width(width - 20.0);
            ui.add(
                TextEdit::multiline(&mut ed.draft)
                    .id(id)
                    .frame(Frame::NONE)
                    .font(body(BODY_SIZE))
                    .text_color(*TEXT)
                    .desired_rows(rows)
                    .desired_width(width - 20.0)
                    .return_key(KeyboardShortcut::new(Modifiers::SHIFT, Key::Enter)),
            )
        });
        let edit = resp.inner;
        if ed.focus {
            edit.request_focus();
            ed.focus = false;
        }
        if edit.has_focus() {
            ui.input(|i| {
                if i.key_pressed(Key::Enter) && !i.modifiers.shift {
                    save = true;
                }
                if i.key_pressed(Key::Escape) {
                    cancel = true;
                }
            });
        }
        ui.add_space(8.0);
        ui.allocate_ui_with_layout(vec2(width, 28.0), Layout::right_to_left(Align::Center), |ui| {
            // Sur la bulle rose, le bouton principal (rose) serait invisible : bouton neutre.
            if Btn::new("Enregistrer").small().show(ui).clicked() {
                save = true;
            }
            if Btn::ghost("Annuler").small().show(ui).clicked() {
                cancel = true;
            }
        });
        if save {
            let t = ed.draft.trim().to_owned();
            if !t.is_empty() && t != m.content {
                actions.push(Action::Edit(m.id.clone(), t));
            }
            self.editing = None;
        } else if cancel {
            self.editing = None;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn assistant(&mut self, ui: &mut Ui, m: &Message, view: &ListView<'_>, hovered: bool, quoted: Option<&str>, api: &Api, host: &mut Host, actions: &mut Vec<Action>) {
        if let Some(model) = view.model {
            ui.label(RichText::new(model).font(mono(12.0)).color(MUTED));
            ui.add_space(6.0);
        }
        let shown = self.displayed(ui.ctx(), m);
        let split = split_reasoning(shown);
        let thinking = split.thinking && m.pending;
        if m.pending && m.content.is_empty() {
            self.clocks.reset(&m.id);
        }
        let now = ui.input(|i| i.time);
        let seconds = self.clocks.track(&m.id, thinking, now);
        if thinking {
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
        }
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            {
                let mut cx = Cx { api, host, actions, conversation_id: view.conversation_id, message_id: &m.id, disabled: view.streaming || view.closed || !view.can_send };
                tools::show(ui, &m.tool_events, m.pending, &mut cx);
            }
            if let Some(e) = &m.error {
                crate::widgets::error_text(ui, e);
                ui.add_space(8.0);
            }
            if !split.reasoning.is_empty() || thinking {
                reasoning::show(ui, &m.id, &split.reasoning, thinking, seconds);
            }
            if !split.answer.is_empty() {
                ui.spacing_mut().item_spacing.y = 0.0;
                markdown::show(ui, &split.answer, &MdStyle::default());
                if m.pending {
                    cursor(ui);
                }
            } else if m.pending && view.summarizing {
                summarizing(ui);
            } else if m.pending && split.reasoning.is_empty() && !thinking {
                paint::typing_dots(ui);
            }
        });
        let has_body = !m.content.is_empty() || m.error.is_some() || !m.tool_events.is_empty();
        if !m.pending && has_body {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                // L'heure reste au bord du texte ; les actions viennent à sa suite au survol.
                time_label(ui, m.created_at);
                ui.add_space(6.0);
                quote_action(ui, quoted, !view.closed, &m.id, actions);
                copy_action(ui, &split.answer, hovered, &m.id);
                let busy = view.streaming;
                if ghost(ui, "refresh", "Régénérer", hovered, !busy && !view.closed, &m.id).clicked() {
                    actions.push(Action::Regenerate(m.id.clone()));
                }
                if ghost(ui, "git-branch", "Forker depuis ce message", hovered, !busy, &m.id).clicked() {
                    actions.push(Action::Fork(m.id.clone()));
                }
                if ghost(ui, "trash", "Supprimer", hovered, !busy, &m.id).clicked() {
                    actions.push(Action::DeleteMessage(m.id.clone()));
                }
            });
        }
    }
}

/// Entrée d'un message à l'écran.
struct Entry {
    opacity: f32,
    /// Avancement adouci (ressort pour la bulle envoyée).
    e: f32,
    kind: EntryKind,
}

enum EntryKind {
    /// Montée en fondu (premier affichage, réponse).
    Rise(f32),
    /// Bulle envoyée : elle éclot depuis la saisie (en bas à droite).
    Pop,
}

impl Entry {
    fn of(ctx: &egui::Context, a: motion::Arrival, user: bool, from_end: usize) -> Entry {
        if a.initial && from_end >= 6 {
            // Plus haut dans le fil (hors de la vue, qui part du bas) : déjà en place.
            Entry { opacity: 1.0, e: 1.0, kind: EntryKind::Rise(0.0) }
        } else if a.initial {
            // Cascade : les derniers messages (les seuls visibles, le fil part du bas)
            // arrivent les uns après les autres, du plus ancien au plus récent.
            let delay = (4 - from_end.min(4)) as f32 * 0.03;
            let t = motion::progress(ctx, a.start, delay, motion::ENTER);
            Entry { opacity: (t * 1.8).min(1.0), e: motion::ease::emphasized(t), kind: EntryKind::Rise(10.0) }
        } else if user {
            let t = motion::progress(ctx, a.start, 0.0, motion::ENTER);
            Entry { opacity: (t * 2.5).min(1.0), e: motion::firm(t), kind: EntryKind::Pop }
        } else {
            let t = motion::progress(ctx, a.start, 0.06, motion::ENTER);
            Entry { opacity: (t * 1.8).min(1.0), e: motion::ease::emphasized(t), kind: EntryKind::Rise(8.0) }
        }
    }

    fn transform(&self, rect: Rect) -> egui::emath::TSTransform {
        match self.kind {
            EntryKind::Rise(dy) => motion::offset(vec2(0.0, dy * (1.0 - self.e))),
            EntryKind::Pop => motion::offset(vec2(0.0, 18.0 * (1.0 - self.e))) * motion::scale_about(rect.right_bottom(), motion::lerp(0.97, 1.0, self.e)),
        }
    }
}

/// Coupe une balise de raisonnement entamée (« <thi », « </th ») au bord du texte
/// dévoilé : elle s'afficherait un instant comme du texte.
fn safe_cut(text: &str) -> &str {
    if let Some(i) = text.rfind('<') {
        let tail = &text[i..];
        if tail.len() < "</think>".len() && ("<think>".starts_with(tail) || "</think>".starts_with(tail)) {
            return &text[..i];
        }
    }
    text
}

/// Bouton de la barre d'actions (28 × 28, révélé au survol du message).
fn ghost(ui: &mut Ui, icon: &str, label: &str, visible: bool, enabled: bool, msg: &str) -> egui::Response {
    let (rect, _) = ui.allocate_exact_size(vec2(28.0, 28.0), Sense::hover());
    Ghost { visible, enabled, ..Ghost::new(icon, label) }.show_at(ui, rect, Id::unique(("msg-action", msg, label)))
}

/// « Joindre comme contexte » : visible sans survol tant qu'un extrait de ce message
/// est sélectionné, absent sinon (c'est la sélection qui l'annonce). Le clic droit sur
/// la sélection ouvre le même choix en menu (`quote::menu`, dans `ListState::show`).
fn quote_action(ui: &mut Ui, quoted: Option<&str>, enabled: bool, msg: &str, actions: &mut Vec<Action>) {
    let Some(excerpt) = quoted else { return };
    if ghost(ui, quote::ICON, quote::ACTION, true, enabled, msg).clicked() {
        actions.push(Action::Quote(excerpt.to_owned()));
        quote::forget(ui.ctx());
    }
}

/// « Copier », qui devient « Copié » pendant 1,2 s.
fn copy_action(ui: &mut Ui, text: &str, visible: bool, msg: &str) {
    let id = Id::unique(("msg-copied", msg));
    let now = ui.input(|i| i.time);
    let at: Option<f64> = ui.data(|d| d.get_temp(id));
    let copied = at.is_some_and(|t| now - t < 1.2);
    let (icon, label) = if copied { ("check", "Copié") } else { ("copy", "Copier") };
    let (rect, _) = ui.allocate_exact_size(vec2(28.0, 28.0), Sense::hover());
    let resp = Ghost { visible: visible || copied, ..Ghost::new(icon, label) }.show_at(ui, rect, Id::unique(("msg-action", msg, "copy")));
    if resp.clicked() {
        ui.ctx().copy_text(text.to_owned());
        ui.data_mut(|d| d.insert_temp(id, now));
    }
    if copied {
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(200));
    }
}

fn time_label(ui: &mut Ui, ms: i64) {
    let t = format::message_time(ms);
    if t.is_empty() {
        return;
    }
    ui.label(RichText::new(t).size(11.0).color(MUTED)).on_hover_text(format::full_date_time(ms));
}

/// Le serveur résume le début de la discussion : la réponse commence juste après.
fn summarizing(ui: &mut Ui) {
    const TEXT_SHOWN: &str = "Résumé du début de la discussion…";
    let galley = motion::shimmer(ui, TEXT_SHOWN, body(13.5), TEXT_DIM, ACCENT_HOVER, 2.2);
    let (rect, resp) = ui.allocate_exact_size(vec2(galley.size().x, 27.0), Sense::hover());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, TEXT_SHOWN));
    paint::galley_left_center(ui, rect.left(), rect.center().y, galley, TEXT_DIM);
    motion::ambient(ui.ctx());
}

/// Curseur pendant l'écriture : une barre d'accent qui respire, entourée d'un halo.
fn cursor(ui: &mut Ui) {
    ui.add_space(4.0);
    let (rect, _) = ui.allocate_exact_size(vec2(9.0, 16.0), Sense::hover());
    let t = ui.input(|i| i.time);
    let k = if motion::enabled() { motion::breathe(t, 1.1, 0.25) } else { 1.0 };
    let bar = Rect::from_min_size(rect.min + vec2(2.0, 0.0), vec2(7.0, 16.0));
    ui.painter().rect_filled(bar.expand(2.5), CornerRadius::same(RADIUS_XS), ACCENT.gamma_multiply(0.18 * k));
    ui.painter().rect_filled(bar, CornerRadius::same(2), ACCENT.gamma_multiply(k));
    motion::ambient(ui.ctx());
}

/// Accueil quand aucune discussion n'est ouverte ou qu'elle est vide.
/// Le titre monte lettre à lettre, puis le texte d'invitation arrive en fondu.
fn welcome(ui: &mut Ui, user_name: &str) {
    let h = ui.available_height();
    ui.vertical_centered(|ui| {
        ui.add_space((h / 2.0 - 70.0).max(24.0));
        let title = if user_name.is_empty() { "HectorLLM".to_owned() } else { format!("Bonjour {user_name}") };
        let r = motion::cascade(ui, Id::unique("chat-welcome-title"), &title, heavy(34.0), |i, n| ACCENT_HOVER.lerp_to_gamma(*TEXT, i as f32 / (n.max(2) - 1) as f32), 0.04);
        r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Heading, true, &title));
        ui.add_space(10.0);
        let t = motion::appear(ui.ctx(), Id::unique("chat-welcome-text"), 0.16, motion::ENTER);
        motion::Entrance::rise(motion::ease::emphasized(t), t, 8.0).show(ui, |ui| {
            ui.allocate_ui_with_layout(vec2(460.0f32.min(ui.available_width()), 0.0), Layout::top_down(Align::Center), |ui| {
                ui.add(
                    egui::Label::new(
                        RichText::new("Écrivez un message pour commencer. Le modèle qui répond s’affiche sous la zone de saisie ; cliquez dessus pour en changer.")
                            .size(BODY_SIZE)
                            .color(TEXT_DIM)
                            .line_height(Some(23.0)),
                    )
                    .wrap()
                    .halign(Align::Center),
                );
            });
        });
    });
}
