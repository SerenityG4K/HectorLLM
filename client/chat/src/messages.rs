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

use egui::{Align, CornerRadius, Frame, Id, Key, KeyboardShortcut, Layout, Margin, Modifiers, Rect, RichText, Sense, Stroke, TextEdit, Ui, vec2};
use std::collections::HashMap;

use hector_core::markdown::{self, MdStyle};
use hector_core::motion::{self, Arrivals};
use hector_core::quote;
use hector_core::theme::*;
use hector_core::widgets::Btn;
use hector_core::Api;
use hector_core::api::enc;

use crate::action::Action;
use crate::format;
use crate::model::Message;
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
}

/// État local du fil : édition en cours, chronomètres des réflexions, arrivées des
/// messages et écriture lissée des réponses en cours.
#[derive(Default)]
pub struct ListState {
    editing: Option<Editing>,
    pub clocks: Clocks,
    arrivals: Arrivals,
    typed: HashMap<String, Typed>,
    /// Hauteur de chaque message à son dernier dessin, avec l'empreinte de ce qui la
    /// fixe : un message loin de la zone visible n'est pas redessiné, sa place est
    /// réservée (une longue discussion coûtait le dessin de tous ses messages à chaque
    /// image).
    heights: HashMap<String, (u64, f32)>,
}

/// Empreinte de ce qui fixe la hauteur d'un message (contenu, état, largeur, thème).
fn message_sig(m: &Message, width: f32, editing: bool) -> u64 {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut h = DefaultHasher::new();
    (m.content.len(), m.pending, m.error.as_deref(), m.attachments.len(), m.tool_events.len(), editing, width.to_bits(), hector_core::theme::generation()).hash(&mut h);
    m.content.hash(&mut h);
    h.finish()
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
        if !view.has_conversation || view.messages.is_empty() {
            welcome(ui, view.user_name);
            return;
        }
        let ctx = ui.ctx().clone();
        let now = motion::now(&ctx);
        let wall = hector_core::util::now_ms();
        self.arrivals.begin(view.view_key);
        self.typed.retain(|id, _| view.messages.iter().any(|m| m.pending && &m.id == id));
        egui::ScrollArea::vertical().id_salt(("chat-thread", view.conversation_id, view.view_key)).stick_to_bottom(true).auto_shrink([false, false]).show(ui, |ui| {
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
                    let clip = ui.clip_rect();
                    let cull = hector_core::widgets::may_cull(ui);
                    let margin = clip.height().max(200.0);
                    self.heights.retain(|id, _| view.messages.iter().any(|m| &m.id == id));
                    for (i, m) in view.messages.iter().enumerate() {
                        let top = ui.cursor().top();
                        let editing = self.editing.as_ref().is_some_and(|e| e.id == m.id);
                        let sig = message_sig(m, col, editing);
                        // Né sous les yeux de l'utilisateur : envoyé, ou réponse en cours.
                        let live = m.pending || wall - m.created_at < 5_000;
                        let arrival = self.arrivals.get(&m.id, now, live);
                        if cull && !m.pending && !editing {
                            if let Some(&(s, h)) = self.heights.get(&m.id) {
                                if s == sig && (top + h < clip.top() - margin || top > clip.bottom() + margin) {
                                    ui.allocate_space(vec2(col, h));
                                    ui.add_space(GAP);
                                    continue;
                                }
                            }
                        }
                        let rect_id = Id::unique(("msg-rect", &m.id));
                        let prev: Option<Rect> = ui.data(|d| d.get_temp(rect_id));
                        let hovered = prev.is_some_and(|r| ui.rect_contains_pointer(r));
                        // Extrait sélectionné à l'intérieur de ce message (zone de l'image précédente).
                        let quoted = prev.and_then(|r| quote::in_rect(ui.ctx(), r));
                        let entry = Entry::of(&ctx, arrival, m.is_user(), n - 1 - i);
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
                        self.heights.insert(m.id.clone(), (sig, bottom - top));
                        // Clic droit sur la sélection de ce message : « Joindre comme contexte ».
                        if let Some(excerpt) = quote::menu(ui, rect, !view.closed) {
                            actions.push(Action::Quote(excerpt));
                        }
                        ui.add_space(GAP);
                    }
                });
            });
            ui.add_space(2.0);
        });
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
                        RichText::new("Écrivez un message pour commencer. Le modèle qui répond s’affiche sous la zone de saisie ; il se change dans les Réglages.")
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
