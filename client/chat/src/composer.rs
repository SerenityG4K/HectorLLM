//! Zone de saisie (`Composer.jsx`) : Entrée envoie, Maj+Entrée va à la ligne ;
//! pendant la réponse, « Stop » apparaît et le bouton principal devient « Mettre en
//! file » — les messages en attente s'alignent au-dessus de la saisie, chacun avec
//! « Envoyer maintenant » (sans attendre la fin du tour) et « Retirer de la file ».
//!
//! Pièces jointes, par le trombone, un glisser-déposer sur la fenêtre ou Ctrl+V (images) :
//!  - images : redimensionnées ici (1280 px, JPEG 0,85), interprétées par un modèle de vision ;
//!  - autres fichiers (code, PDF, Word, Excel, PowerPoint, OpenDocument…) : leurs octets partent
//!    tout de suite au serveur (`files::attach`), qui en extrait le texte ; la puce dit ce qu'il
//!    en a tiré (« PDF · 12 pages ») ou pourquoi il n'a pas pu. L'envoi du message attend que
//!    chaque fichier soit prêt.
//!
//! Le micro dicte un message (`hector_core::speech`) : pendant l'écoute et la transcription,
//! sa barre remplace la rangée de boutons.
//!
//! « @ » ouvre le menu des mentions (`hector_core::mention_picker`) : fichiers et dossiers de
//! cette machine, sessions, conversations, applications et fenêtres ouvertes.

use std::path::PathBuf;

use egui::text::{CCursor, CCursorRange};
use egui::{Align, CornerRadius, CursorIcon, Frame, Id, Key, KeyboardShortcut, Layout, Margin, Modifiers, Rect, Role, ScrollArea, Sense, Stroke, StrokeKind, TextEdit, Ui, Vec2, WidgetInfo, pos2, vec2};
use hector_core::buddy::{self, Buddy};
use hector_core::mention_picker::Picker;
use hector_core::mentions::{self, Mention, SearchOpts};
use hector_core::speech::{self, Dictation};
use hector_core::theme::*;
use hector_core::widgets::{self, IconBtn, focus_ring};
use hector_core::{Api, Task, icons, motion, native, task};

use crate::images::{self, ImageCache};
use crate::model::Attachment;
use crate::store::Queued;
use crate::{chips, files, paint};

/// Pièces jointes au plus par message (comme le serveur).
pub const MAX_ATTACHMENTS: usize = 20;

pub const PLACEHOLDER: &str = "Écrivez votre message… (Entrée pour envoyer, Maj+Entrée pour un retour à la ligne)";
pub const PLACEHOLDER_DISABLED: &str = "Sélectionnez un fournisseur et un modèle…";
pub const PLACEHOLDER_QUEUE: &str = "Le modèle répond… un message envoyé maintenant part à la fin de la réponse";
pub const PLACEHOLDER_DROP: &str = "Déposez les fichiers pour les joindre au message";

/// Ce que l'utilisateur a demandé.
#[derive(Default, Debug, PartialEq)]
pub struct Out {
    pub send: Option<(String, Vec<Attachment>)>,
    /// Mentions « @ » du texte envoyé (fenêtres à capturer avant l'envoi).
    pub mentions: Vec<Mention>,
    pub stop: bool,
    /// Message de la file à retirer (son texte revient dans la saisie).
    pub remove_queued: Option<String>,
    /// Message de la file à envoyer tout de suite, sans attendre la fin du tour.
    pub push_queued: Option<String>,
    /// Ouvrir les réglages de la voix.
    pub voice_settings: bool,
    /// Hector Buddy vient d'être masqué par son menu.
    pub hide_buddy: bool,
}

#[derive(Default)]
pub struct Composer {
    pub text: String,
    /// Images et fichiers prêts à partir.
    pub attachments: Vec<Attachment>,
    picking: Option<Task<Vec<PathBuf>>>,
    /// Pièces jointes en préparation (image redimensionnée, fichier envoyé au serveur).
    pending: Vec<Pending>,
    /// Fichiers refusés (trop gros, serveur injoignable…) : affichés jusqu'à leur retrait,
    /// ils ne partent pas.
    failed: Vec<Failed>,
    next_key: u64,
    picker: Picker,
    /// Extraits de messages joints comme contexte (« Joindre comme contexte ») : cartes
    /// au-dessus de la zone de texte, envoyés en citations en tête du message.
    pub quotes: Vec<String>,
    /// Curseur à replacer à la prochaine image (texte rendu à la saisie).
    caret: Option<usize>,
    /// Focus à redonner à la zone de texte à la prochaine image.
    focus: bool,
    /// Saisie vocale.
    pub dictation: Dictation,
    /// La créature posée sur la carte.
    buddy: Buddy,
}

struct Pending {
    key: u64,
    name: String,
    task: Task<Result<Attachment, String>>,
}

struct Failed {
    key: u64,
    name: String,
    error: String,
}

impl Composer {
    /// Rend à la saisie un message retiré de la file (ou abandonné par « Stop ») : son
    /// texte passe devant la saisie en cours, ses images devant les siennes, et ses
    /// mentions « @ » sont de nouveau reconnues.
    pub fn take_back(&mut self, out: crate::store::Outgoing) {
        self.picker.remember(out.mentions.iter().filter_map(Mention::from_json).collect());
        // Ses extraits redeviennent des cartes, devant celles de la saisie.
        let (quotes, text) = hector_core::quote::split(&out.text);
        let mut q = quotes;
        q.retain(|x| !self.quotes.contains(x));
        q.append(&mut self.quotes);
        self.quotes = q;
        let text = text.to_owned();
        if !text.trim().is_empty() {
            self.text = if self.text.trim().is_empty() { text } else { format!("{}\n\n{}", text, self.text) };
            self.caret = Some(self.text.chars().count());
        }
        if !out.attachments.is_empty() {
            let mut a = out.attachments;
            a.append(&mut self.attachments);
            self.attachments = a;
        }
        self.focus = true;
    }

    /// Joint l'extrait sélectionné dans un message comme contexte (carte au-dessus de la
    /// saisie, une seule fois par extrait) ; le focus revient à la zone de texte.
    pub fn quote(&mut self, excerpt: &str) {
        let q = hector_core::quote::excerpt(excerpt);
        if !q.is_empty() && !self.quotes.contains(&q) {
            self.quotes.push(q);
        }
        self.focus = true;
    }
}

/// Peut-on envoyer (ou mettre en file) ? Une pièce jointe en préparation retient l'envoi.
pub fn can_send(disabled: bool, text: &str, attachments: usize, preparing: usize) -> bool {
    !disabled && preparing == 0 && (!text.trim().is_empty() || attachments > 0)
}

/// Place au plus de la zone de texte avant défilement.
const MAX_HEIGHT: f32 = 200.0;

impl Composer {
    /// La saisie est une carte posée sur le fond, à la largeur des messages : pièces jointes
    /// et extraits, texte, puis ses boutons. Au-dessus, les messages en file ; dessous,
    /// `footer` (modèle, raisonnement et jauge). `tools` dessine le menu rapide des outils,
    /// à côté du trombone ; `api` sert à la recherche des mentions « @ » ; `scene` : ce que
    /// montre Hector Buddy, posé sur la carte.
    #[allow(clippy::too_many_arguments)]
    pub fn show(&mut self, ui: &mut Ui, disabled: bool, streaming: bool, queue: &[Queued], tools: impl FnOnce(&mut Ui), footer: impl FnOnce(&mut Ui), cache: &mut ImageCache, api: &Api, voice: &speech::Store, scene: &buddy::Scene<'_>) -> Out {
        let mut out = Out::default();
        let attach_enabled = !disabled && !streaming;
        self.poll(ui.ctx(), api);
        self.incoming(ui, api, attach_enabled);
        self.dictated(ui.ctx(), voice);
        let avail = ui.available_width();
        let col = (avail - 48.0).clamp(200.0, READING_WIDTH);
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        ui.add_space(4.0);
        ui.horizontal_top(|ui| {
            ui.add_space(((avail - col) / 2.0).max(0.0));
            ui.vertical(|ui| {
                ui.set_width(col);
                // Messages en attente de la fin de la réponse.
                if !queue.is_empty() {
                    queue_row(ui, queue, &mut out);
                    ui.add_space(8.0);
                }
                buddy::reserve(ui);
                let card = self.card(ui, disabled, streaming, attach_enabled, tools, cache, api, voice, &mut out);
                let mood = if self.dictation.active() && scene.mood == buddy::Mood::Idle { buddy::Mood::Listening } else { scene.mood };
                out.hide_buddy = self.buddy.show(ui, card, Id::unique("chat-buddy"), &buddy::Scene { mood, ..*scene });
                ui.add_space(8.0);
                // Modèle, raisonnement et jauge de contexte.
                footer(ui);
            });
        });
        ui.add_space(12.0);
        out
    }

    /// Texte de la dictée, écrit au curseur au fil de la parole.
    fn dictated(&mut self, ctx: &egui::Context, voice: &speech::Store) {
        if self.dictation.update(ctx, voice, input_id(), &mut self.text) == Some(speech::Written::Final) {
            self.focus |= ctx.memory(|m| m.focused().is_none());
        }
        self.focus |= self.dictation.take_focus();
    }

    /// La carte de saisie ; renvoie sa place.
    #[allow(clippy::too_many_arguments)]
    fn card(&mut self, ui: &mut Ui, disabled: bool, streaming: bool, attach_enabled: bool, tools: impl FnOnce(&mut Ui), cache: &mut ImageCache, api: &Api, voice: &speech::Store, out: &mut Out) -> Rect {
        let id = input_id();
        let focused = self.take_focus(ui, disabled);
        let dragging = attach_enabled && ui.input(|i| !i.raw.hovered_files.is_empty());
        // Au focus, ou quand des fichiers survolent la fenêtre, le bord s'allume et la carte
        // se soulève un peu.
        let lit = motion::toward(ui.ctx(), id.with("lit"), (focused && !disabled) || dragging, motion::BASE);
        let width = ui.available_width();
        let frame = Frame::new()
            .fill(*INPUT_BG)
            .stroke(Stroke::new(1.0, BORDER))
            .corner_radius(RADIUS)
            .inner_margin(Margin { left: 8, right: 8, top: 11, bottom: 8 })
            .shadow(Elevation::lifted(lit))
            .multiply_with_opacity(if disabled { 0.6 } else { 1.0 });
        let mut go = false;
        let shown = frame.show(ui, |ui| {
            ui.set_width(width - 18.0);
            let pad = Margin { left: 6, right: 6, top: 0, bottom: 10 };
            if !self.attachments.is_empty() || !self.pending.is_empty() || !self.failed.is_empty() {
                Frame::new().inner_margin(pad).show(ui, |ui| self.attached(ui, cache, api));
            }
            if !self.quotes.is_empty() {
                Frame::new().inner_margin(pad).show(ui, |ui| self.quoted(ui));
            }
            let submit = Frame::new().inner_margin(Margin::symmetric(6, 0)).show(ui, |ui| self.field(ui, disabled, streaming, dragging)).inner;
            ui.add_space(9.0);
            let ok = can_send(disabled, &self.text, self.attachments.len(), self.pending.len()) && !self.dictation.active();
            go = submit && ok;
            if self.dictation.active() {
                let width = ui.available_width();
                self.dictation.bar(ui, voice, id, width);
                return;
            }
            ui.allocate_ui_with_layout(vec2(ui.available_width(), widgets::SEND_SIZE.y), Layout::left_to_right(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                let tip = "Joindre des fichiers : documents, tableurs, présentations, code, images… (ou glissez-les sur la fenêtre)";
                if IconBtn::new("paperclip", tip).label("Joindre des fichiers").size(30.0, 17.0).enabled(attach_enabled && self.picking.is_none()).show(ui).clicked() {
                    self.picking = Some(native::pick_files(ui.ctx(), "Joindre des fichiers", &[]));
                }
                tools(ui);
                // Pendant la réponse : « Stop », et le bouton principal met en file.
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    let (icon, label, tip) = if streaming { ("clock", "Mettre en file", "Mettre en file (envoyé à la fin de la réponse)") } else { ("send", "Envoyer", "Envoyer (Entrée)") };
                    if widgets::send_button(ui, icon, label, tip, ok).clicked() {
                        go = true;
                    }
                    if streaming && widgets::stop_button(ui, "Arrêter la réponse").clicked() {
                        out.stop = true;
                    }
                    if speech::available() {
                        out.voice_settings = self.dictation.button(ui, voice, id, !disabled);
                    }
                });
            });
        });
        let rect = shown.response.rect;
        widgets::focus_glow(ui, rect, RADIUS, id, (focused && !disabled) || dragging);
        if !disabled {
            // Chemins de cette machine : le fichier mentionné part avec le message.
            let opts = SearchOpts { kinds: mentions::SERVER_KINDS_NO_PATH, session_id: None, skip_relative_paths: false, windows: hector_core::desktop::available(), local_paths: true };
            if self.picker.show(ui, rect, &mut self.text, api, &opts) {
                ui.memory_mut(|m| m.request_focus(id));
            }
        }
        if go {
            let text = std::mem::take(&mut self.text);
            out.mentions = self.picker.take(&text);
            // Extraits joints : en citations en tête du message.
            let text = hector_core::quote::compose(&std::mem::take(&mut self.quotes), &text);
            out.send = Some((text, std::mem::take(&mut self.attachments)));
            // Les fichiers refusés ne partent pas : leurs puces s'en vont avec l'envoi.
            self.failed.clear();
        }
        rect
    }

    /// Pièces jointes : miniatures des images, puces des fichiers (prêts, en cours, refusés).
    fn attached(&mut self, ui: &mut Ui, cache: &mut ImageCache, api: &Api) {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
            let mut remove = None;
            for (i, a) in self.attachments.iter().enumerate() {
                let gone = pop_in(ui, Id::unique(("attach-in", &a.name, &a.upload, a.data_url.len())), |ui| {
                    if a.is_file() {
                        chips::show(ui, ("ready", i, &a.upload), chips::icon_for(a), &a.name, &a.summary(), chips::State::Ready, true, false).remove
                    } else {
                        thumb(ui, a, cache, i)
                    }
                });
                if gone {
                    remove = Some(i);
                }
            }
            if let Some(i) = remove {
                let a = self.attachments.remove(i);
                // Fichier déjà reçu par le serveur : il n'attend plus rien.
                if !a.upload.is_empty() {
                    let api = api.clone();
                    drop(Task::spawn(ui.ctx(), move || files::discard(&api, &a)));
                }
            }
            for p in &self.pending {
                pop_in(ui, Id::unique(("pending-in", p.key)), |ui| {
                    chips::show(ui, ("pending", p.key), "file", &p.name, "", chips::State::Sending, false, false);
                });
            }
            let mut dismiss = None;
            for f in &self.failed {
                if chips::show(ui, ("failed", f.key), "file", &f.name, "", chips::State::Failed(&f.error), true, false).remove {
                    dismiss = Some(f.key);
                }
            }
            if let Some(key) = dismiss {
                self.failed.retain(|f| f.key != key);
            }
        });
    }

    /// Extraits joints comme contexte.
    fn quoted(&mut self, ui: &mut Ui) {
        ui.spacing_mut().item_spacing = vec2(0.0, 6.0);
        let width = ui.available_width();
        let mut remove = None;
        for (i, q) in self.quotes.iter().enumerate() {
            if hector_core::quote::card(ui, Id::unique(("chat-quote", q)), q, width, hector_core::quote::CardStyle::composer(), true) {
                remove = Some(i);
            }
        }
        if let Some(i) = remove {
            self.quotes.remove(i);
            self.focus = true;
        }
    }

    /// Relève le sélecteur de fichiers et les pièces jointes en préparation.
    fn poll(&mut self, ctx: &egui::Context, api: &Api) {
        if let Some(paths) = task::poll(&mut self.picking) {
            self.add_paths(ctx, api, paths);
        }
        let mut still = Vec::new();
        for mut p in self.pending.drain(..) {
            match p.task.take() {
                Some(Ok(a)) => self.attachments.push(a),
                Some(Err(error)) => self.failed.push(Failed { key: p.key, name: p.name, error }),
                None if p.task.is_pending() => still.push(p),
                None => self.failed.push(Failed { key: p.key, name: p.name, error: "Préparation interrompue.".into() }),
            }
        }
        self.pending = still;
    }

    /// Pièces jointes au total (prêtes et en préparation).
    fn count(&self) -> usize {
        self.attachments.len() + self.pending.len()
    }

    fn key(&mut self) -> u64 {
        self.next_key += 1;
        self.next_key
    }

    /// Prépare des fichiers de cette machine (sélecteur, glisser-déposer) : les images ici,
    /// les autres envoyés au serveur, chacun sur son fil.
    pub fn add_paths(&mut self, ctx: &egui::Context, api: &Api, paths: Vec<PathBuf>) {
        for path in paths {
            let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.to_string_lossy().into_owned());
            let key = self.key();
            if path.is_dir() {
                self.failed.push(Failed { key, name, error: "Dossier : mentionnez-le avec @ pour joindre sa liste.".into() });
                continue;
            }
            if self.count() >= MAX_ATTACHMENTS {
                self.failed.push(Failed { key, name, error: format!("{MAX_ATTACHMENTS} pièces jointes au plus par message.") });
                continue;
            }
            let api = api.clone();
            self.pending.push(Pending { key, name, task: Task::spawn(ctx, move || files::attach(&api, &path)) });
        }
    }

    /// Fichiers déposés sur la fenêtre et images collées (Ctrl+V dans la saisie).
    fn incoming(&mut self, ui: &mut Ui, api: &Api, enabled: bool) {
        let ctx = ui.ctx().clone();
        let dropped: Vec<PathBuf> = ui.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).collect());
        if enabled && !dropped.is_empty() {
            self.add_paths(&ctx, api, dropped);
            self.focus = true;
        }
        if !enabled || !ui.memory(|m| m.has_focus(input_id())) {
            return;
        }
        let pasted: Vec<std::sync::Arc<egui::ColorImage>> = ui.input_mut(|i| {
            let mut out = Vec::new();
            i.events.retain(|e| match e {
                egui::Event::PasteImage(img) => {
                    out.push(img.clone());
                    false
                }
                _ => true,
            });
            out
        });
        for img in pasted {
            let key = self.key();
            if self.count() >= MAX_ATTACHMENTS {
                self.failed.push(Failed { key, name: "Image collée".into(), error: format!("{MAX_ATTACHMENTS} pièces jointes au plus par message.") });
                continue;
            }
            let task = Task::spawn(&ctx, move || images::encode_attachment(&image::DynamicImage::ImageRgba8(images::from_color_image(&img))).map(|url| Attachment::image("Image collée.jpg", url)));
            self.pending.push(Pending { key, name: "Image collée".into(), task });
        }
    }

    /// Avant de dessiner la zone de texte : touches du menu « @ », focus et curseur demandés.
    /// Vrai si la zone a le focus.
    fn take_focus(&mut self, ui: &mut Ui, disabled: bool) -> bool {
        let id = input_id();
        let focused = ui.memory(|m| m.has_focus(id));
        // Menu « @ » ouvert : il prend ↑ ↓ Entrée Tab Échap avant la zone de texte.
        if focused && !disabled {
            self.picker.keys(ui, &mut self.text);
        }
        if self.focus && !disabled {
            ui.memory_mut(|m| m.request_focus(id));
            self.focus = false;
        }
        // Le curseur se règle sur l'état déjà enregistré : la zone le relira en se dessinant.
        if let Some(pos) = self.caret.take() {
            if let Some(mut st) = TextEdit::load_state(ui.ctx(), id) {
                st.cursor.set_char_range(Some(CCursorRange::one(CCursor::new(pos))));
                st.store(ui.ctx(), id);
            }
        }
        focused || ui.memory(|m| m.has_focus(id))
    }

    /// Zone de texte ; renvoie vrai si Entrée (sans Maj) a été pressée. `dragging` : des
    /// fichiers survolent la fenêtre (invitation à déposer).
    fn field(&mut self, ui: &mut Ui, disabled: bool, streaming: bool, dragging: bool) -> bool {
        let id = input_id();
        let width = ui.available_width();
        let mut enter = false;
        ScrollArea::vertical().id_salt("chat-composer-scroll").max_height(MAX_HEIGHT).stick_to_bottom(true).auto_shrink([false, true]).show(ui, |ui| {
            let hint = match (disabled, streaming) {
                (true, _) => PLACEHOLDER_DISABLED,
                (false, true) => PLACEHOLDER_QUEUE,
                (false, false) if dragging => PLACEHOLDER_DROP,
                (false, false) => PLACEHOLDER,
            };
            let tentative = self.dictation.tentative().unwrap_or_default();
            let mut layouter = |ui: &Ui, text: &dyn egui::TextBuffer, width: f32| speech::layout(ui, text.as_str(), &tentative, &body(BODY_SIZE), width);
            let mut edit = TextEdit::multiline(&mut self.text);
            if !tentative.is_empty() {
                edit = edit.layouter(&mut layouter);
            }
            let resp = ui.add(
                edit.id(id)
                    .frame(Frame::NONE)
                    .font(body(BODY_SIZE))
                    .text_color(*TEXT)
                    .hint_text(egui::RichText::new(hint).color(MUTED))
                    .desired_rows(1)
                    .desired_width(width)
                    .interactive(!disabled)
                    .margin(Margin::ZERO)
                    .return_key(KeyboardShortcut::new(Modifiers::SHIFT, Key::Enter)),
            );
            let resp = resp.accessible_name("Votre message");
            if resp.has_focus() && ui.input(|i| i.key_pressed(Key::Enter) && !i.modifiers.shift) {
                enter = true;
            }
            self.picker.after_edit(ui, id, &self.text, resp.changed() || resp.clicked());
        });
        enter
    }
}

/// Identifiant de la zone de texte (focus, curseur).
pub fn input_id() -> Id {
    Id::unique("chat-composer-input")
}

/// Messages en attente, chacun avec « Envoyer maintenant » et « Retirer de la file ».
fn queue_row(ui: &mut Ui, queue: &[Queued], out: &mut Out) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
        let label = "En file :";
        let g = ui.fonts_mut(|f| f.layout_no_wrap(label.to_owned(), strong(12.0), *TEXT_DIM));
        let (r, resp) = ui.allocate_exact_size(vec2(g.size().x, 22.0), Sense::hover());
        resp.widget_info(|| WidgetInfo::labeled(Role::Label, true, label));
        paint::galley_left_center(ui, r.left(), r.center().y, g, TEXT_DIM);
        for q in queue {
            // Chaque message mis en file se pose à sa place.
            pop_in(ui, Id::unique(("chat-queue-in", &q.id)), |ui| {
                let text = queue_label(&q.out.text, &q.out.attachments);
                let g = paint::one_line(ui, &text, body(12.0), TEXT, 320.0);
                let gw = g.size().x;
                let (rect, resp) = ui.allocate_exact_size(vec2(9.0 + gw + 5.0 + 16.0 + 2.0 + 16.0 + 5.0, 22.0), Sense::hover());
                resp.widget_info(|| WidgetInfo::labeled(Role::ListItem, true, &text));
                resp.on_hover_text(&q.out.text);
                ui.painter().rect_filled(rect, CornerRadius::same(RADIUS_XS), BG_ELEV);
                widgets::dashed_round_rect(ui, rect, RADIUS_XS as f32, Stroke::new(1.0, MUTED));
                paint::galley_left_center(ui, rect.left() + 9.0, rect.center().y, g, TEXT);
                let x = rect.left() + 9.0 + gw + 5.0;
                let send_at = Rect::from_center_size(pos2(x + 8.0, rect.center().y), vec2(16.0, 16.0));
                let tip = "Envoyer maintenant (sans attendre la fin de la réponse)";
                let send = paint::Ghost { icon_size: 12.0, hover_color: *ACCENT, radius: RADIUS_SM, tip: Some(tip), ..paint::Ghost::new("send", "Envoyer maintenant") }
                    .show_at(ui, send_at, Id::unique(("chat-queue-push", &q.id)));
                if send.clicked() {
                    out.push_queued = Some(q.id.clone());
                }
                let rm_at = Rect::from_center_size(pos2(x + 26.0, rect.center().y), vec2(16.0, 16.0));
                let rm_tip = "Retirer de la file (le texte revient dans la saisie)";
                let rm = paint::Ghost { icon_size: 12.0, hover_color: *DANGER, radius: RADIUS_SM, tip: Some(rm_tip), ..paint::Ghost::new("x", "Retirer de la file") }
                    .show_at(ui, rm_at, Id::unique(("chat-queue-remove", &q.id)));
                if rm.clicked() {
                    out.remove_queued = Some(q.id.clone());
                }
            });
        }
    });
}

/// Première ligne du message en file, raccourcie ; sans texte, ce qui est joint (« Image »,
/// nom du fichier, « 3 images », « 2 pièces jointes »).
fn queue_label(text: &str, attachments: &[Attachment]) -> String {
    // La question, pas l'extrait qui l'accompagne.
    let text = hector_core::quote::split(text).1;
    let line = text.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim();
    if line.is_empty() {
        let n = attachments.len();
        let files = attachments.iter().filter(|a| a.is_file()).count();
        return match (n, files) {
            (1, 1) => attachments[0].name.clone(),
            (1, _) | (0, _) => "Image".to_owned(),
            (n, 0) => format!("{n} images"),
            (n, _) => format!("{n} pièces jointes"),
        };
    }
    let cut: String = line.chars().take(60).collect();
    if line.chars().count() > 60 { format!("{cut}…") } else { cut }
}

/// Élément qui se pose à son arrivée (pièce jointe, message en file) : il grandit un peu
/// depuis son centre, en fondu.
fn pop_in<R>(ui: &mut Ui, id: Id, add: impl FnOnce(&mut Ui) -> R) -> R {
    let t = motion::appear(ui.ctx(), id, 0.0, motion::BASE);
    if t >= 1.0 {
        return add(ui);
    }
    let e = motion::firm(t);
    let (r, painted) = motion::record(ui, (t * 2.5).min(1.0), add);
    let center = painted.bounds(ui.ctx()).center();
    painted.transform(ui.ctx(), motion::scale_about(center, motion::lerp(0.88, 1.0, e)));
    r
}

/// Miniature d'une image jointe ; renvoie vrai si l'utilisateur la retire.
fn thumb(ui: &mut Ui, a: &Attachment, cache: &mut ImageCache, i: usize) -> bool {
    let (rect, resp) = ui.allocate_exact_size(vec2(56.0, 56.0), Sense::hover());
    resp.on_hover_text(&a.name);
    ui.painter().rect_filled(rect, CornerRadius::same(RADIUS_SM), BG);
    if let Some(src) = cache.data_url(&a.data_url) {
        egui::Image::from_bytes(src.uri, src.bytes).fit_to_exact_size(rect.size()).maintain_aspect_ratio(false).corner_radius(RADIUS_SM).paint_at(ui, rect);
    }
    ui.painter().rect_stroke(rect, CornerRadius::same(RADIUS_SM), Stroke::new(1.0, BORDER), StrokeKind::Inside);
    let x_rect = Rect::from_center_size(pos2(rect.right() - 11.0, rect.top() + 11.0), vec2(18.0, 18.0));
    let x = ui.interact(x_rect, Id::unique(("attach-remove", i, &a.name)), Sense::click());
    x.widget_info(|| WidgetInfo::labeled(Role::Button, true, "Retirer l'image"));
    let x = x.on_hover_cursor(CursorIcon::PointingHand);
    ui.painter().circle_filled(x_rect.center(), 9.0, SCRIM);
    icons::paint_centered(ui, x_rect.center(), 12.0, "x", ON_COLOR);
    focus_ring(ui, &x, 9);
    x.clicked()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn send_needs_text_or_attachment_a_model_and_no_file_in_preparation() {
        assert!(can_send(false, "Salut", 0, 0));
        assert!(can_send(false, "  ", 1, 0));
        assert!(!can_send(false, " \n ", 0, 0));
        assert!(!can_send(true, "Salut", 0, 0));
        assert!(!can_send(false, "Salut", 1, 1), "un fichier encore en préparation retient l'envoi");
    }

    #[test]
    fn queue_labels_stay_short() {
        let img = Attachment::image("a.jpg", "data:image/jpeg;base64,AA==");
        let file = Attachment { name: "rapport.pdf".into(), kind: "file".into(), upload: "u1".into(), ..Default::default() };
        assert_eq!(queue_label("Première ligne\nseconde", &[]), "Première ligne");
        assert_eq!(queue_label("  \n\n  Après des blancs ", &[]), "Après des blancs");
        assert_eq!(queue_label("", std::slice::from_ref(&img)), "Image");
        assert_eq!(queue_label("   ", &[img.clone(), img.clone(), img.clone()]), "3 images");
        assert_eq!(queue_label("", std::slice::from_ref(&file)), "rapport.pdf");
        assert_eq!(queue_label("", &[img, file]), "2 pièces jointes");
        let long = "é".repeat(80);
        let cut = queue_label(&long, &[]);
        assert_eq!(cut.chars().count(), 61, "60 caractères et les points de suspension");
        assert!(cut.ends_with('…'));
    }

    #[test]
    fn taking_a_message_back_puts_it_before_the_draft() {
        let out = |t: &str| crate::store::Outgoing { text: t.into(), attachments: Vec::new(), mentions: Vec::new(), provider: "p".into(), model: "m".into() };
        let mut c = Composer { text: "ce que je tapais".into(), ..Default::default() };
        c.take_back(out("retiré de la file"));
        assert_eq!(c.text, "retiré de la file\n\nce que je tapais");
        assert_eq!(c.caret, Some(c.text.chars().count()));
        let mut empty = Composer::default();
        empty.take_back(out("seul"));
        assert_eq!(empty.text, "seul");
    }
}
