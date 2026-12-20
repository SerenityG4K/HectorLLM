//! Zone de saisie d'Hector Code, façon Claude Code (`CodeComposer.jsx`) :
//!  - Entrée envoie, Maj+Entrée va à la ligne ; pendant un tour, l'envoi est mis en
//!    file (parti à la fin du tour), file affichée au-dessus avec retrait ;
//!  - « / » en début de saisie : menu des commandes ; « @ » : mention d'un fichier du
//!    projet, d'un chemin, d'une session, d'une conversation, d'une application ou d'une
//!    fenêtre ouverte (`hector_core::mentions`) ;
//!  - préfixes « ! » (commande shell directe) et « # » (note mémoire) ;
//!  - Maj+Tab : mode de permission suivant ; Échap : interrompre ; Échap Échap
//!    (saisie vide) : revenir à un message précédent ; ↑/↓ : historique ;
//!  - fichiers joints (trombone, glisser-déposer) : Hector Code est un agent, un fichier
//!    joint pointe sur son emplacement. Une image s'affiche en miniature et part en data URL
//!    avec son chemin (le serveur le donne au modèle) ; un autre fichier devient une mention
//!    « @chemin » marquée `attached` (seul son chemin est donné). Une image collée (Ctrl+V)
//!    n'a pas de fichier : le serveur l'enregistre et en donne le chemin ;
//!  - sous la saisie : ligne d'aide (mode de permission, raccourcis) et rangée du
//!    modèle, du raisonnement et de la jauge de contexte (`bar.rs`), sur une ligne si
//!    elles tiennent, sinon sur deux.

use std::path::PathBuf;

use egui::text::{CCursor, CCursorRange};
use egui::text_edit::TextEditState;
use egui::{
    Align, Align2, Color32, CornerRadius, CursorIcon, Event, EventFilter, FocusDirection, Frame, Id, Key, KeyboardShortcut, Layout, Margin, Modifiers, Order, Rect, Response, RichText, Role,
    ScrollArea, Sense, Stroke, StrokeKind, TextEdit, Ui, WidgetInfo, pos2, vec2,
};
use hector_code_model::{Agent, Attachment, Draft, FileSearch, PermissionMode, QueuedPrompt, SlashCommand};
use hector_core::mentions::{self, Mention, MentionKind, MentionSearch};
use hector_core::theme::*;
use hector_core::widgets::focus_ring;
use hector_core::{Task, icons, native, task};

use crate::bar::{self, BarOut, BarView};
use crate::complete::{self, Accepted, Prefix, Trigger};
use crate::images::{self, MAX_IMAGES, Thumbs};
use crate::paint;

/// Identifiant de la zone de texte (focus, curseur).
pub fn input_id() -> Id {
    Id::unique("code-composer-input")
}

/// Hauteur maximale de la zone de texte avant défilement.
const MAX_HEIGHT: f32 = 280.0;
/// Délai avant la recherche « @ » (frappe continue).
const MENTION_DELAY: f64 = 0.12;
/// Deux Échap à moins de 0,6 s : « Échap Échap ».
const DOUBLE_ESC: f64 = 0.6;
/// Bouton d'envoi (CSS `.code-send`).
const SEND_SIZE: egui::Vec2 = egui::vec2(34.0, 32.0);
/// Bouton « joindre » (icône 17 + 6 de marge).
const ATTACH_SIZE: f32 = 29.0;
/// Hauteur d'une ligne de la saisie (alignée sur les boutons).
const ROW_H: f32 = 34.0;

/// Ce que la zone de saisie doit savoir.
pub struct ComposerView<'a> {
    pub session_key: Option<&'a str>,
    pub disabled: bool,
    /// Tour en cours ou envoi en vol.
    pub running: bool,
    pub has_pending: bool,
    pub mode: PermissionMode,
    pub commands: &'a [SlashCommand],
    pub history: &'a [String],
    pub queue: &'a [QueuedPrompt],
    pub file_search: &'a FileSearch,
    /// Autres candidats « @ » : chemins hors du projet, sessions, conversations,
    /// applications, fenêtres.
    pub mentions: &'a MentionSearch,
    pub agent: Agent,
    /// Un dialogue ou un menu a la main : la saisie ne capte pas le clavier.
    pub blocked: bool,
    /// Modèle, raisonnement et jauge de contexte, sous la saisie.
    pub bar: Option<&'a BarView>,
}

/// Ce que l'utilisateur a demandé.
#[derive(Default, Debug, PartialEq)]
pub struct ComposerOut {
    /// Texte et images (data URL, fichier d'origine) à envoyer.
    pub submit: Option<(String, Vec<Attachment>)>,
    /// Mentions « @ » du texte envoyé (fenêtres à capturer avant l'envoi).
    pub mentions: Vec<Mention>,
    pub interrupt: bool,
    pub cycle_mode: bool,
    /// Échap Échap sur une saisie vide : dialogue de retour en arrière.
    pub rewind_menu: bool,
    pub remove_queued: Option<String>,
    /// Saisie en file à envoyer sans attendre la fin du tour.
    pub push_queued: Option<String>,
    /// Recherche « @ » à lancer.
    pub search: Option<String>,
    /// Rangée du modèle et du raisonnement.
    pub bar: BarOut,
}

/// Fichiers du projet montrés au plus quand d'autres candidats suivent.
const MIXED_FILES: usize = 20;

enum Items {
    Commands(Vec<SlashCommand>),
    Mentions(Vec<Entry>),
}

/// Candidat du menu « @ ».
#[derive(Clone, Debug, PartialEq)]
enum Entry {
    /// Fichier ou dossier du projet (chemin relatif, lu par le modèle).
    File(String),
    /// Chemin hors du projet, session, conversation, application, fenêtre.
    Other(Mention),
}

impl Entry {
    fn group(&self) -> &'static str {
        match self {
            Entry::File(_) => "Fichiers du projet",
            Entry::Other(m) => m.kind.group(),
        }
    }
}

/// Liste du menu : fichiers du projet d'abord, puis les autres candidats.
fn merge_entries(files: Option<&[String]>, others: Option<&[Mention]>) -> Vec<Entry> {
    let others = others.unwrap_or_default();
    let max_files = if others.is_empty() { complete::MAX_FILES } else { MIXED_FILES };
    let files = files.unwrap_or_default().iter().take(max_files).cloned().map(Entry::File);
    files.chain(others.iter().cloned().map(Entry::Other)).collect()
}

struct Popup {
    items: Items,
    index: usize,
    start: usize,
    end: usize,
    query: String,
    loading: bool,
    /// Résultats reçus pour `query` : fichiers du projet, autres candidats.
    got_files: bool,
    got_others: bool,
    /// L'option active doit être amenée à l'écran.
    reveal: bool,
}

impl Popup {
    fn len(&self) -> usize {
        match &self.items {
            Items::Commands(c) => c.len(),
            Items::Mentions(f) => f.len(),
        }
    }
}

/// État de la zone de saisie.
#[derive(Default)]
pub struct Composer {
    pub text: String,
    /// Images jointes (data URLs JPEG, et le fichier d'où chacune vient).
    pub images: Vec<Attachment>,
    popup: Option<Popup>,
    hist: Option<usize>,
    saved: String,
    last_esc: f64,
    caret: Option<usize>,
    focus: bool,
    mention_due: Option<(f64, String)>,
    picking: Option<Task<Vec<PathBuf>>>,
    /// Images en préparation ; les fichiers d'image illisibles reviennent à part (joints
    /// comme les autres fichiers).
    loading: Vec<Task<(Vec<Attachment>, Vec<PathBuf>)>>,
    thumbs: Thumbs,
    session_key: Option<String>,
    had_pending: bool,
    /// Mentions choisies dans le menu (retenues à l'envoi si leur jeton est encore là).
    known: Vec<Mention>,
    /// Extraits de messages joints comme contexte (« Joindre comme contexte ») : cartes
    /// au-dessus de la zone de texte, envoyés en citations en tête de la demande.
    pub quotes: Vec<String>,
}

/// Retire de l'entrée les appuis sur `key` dont les modificateurs vérifient `pred`.
fn take_key(ui: &Ui, key: Key, pred: impl Fn(Modifiers) -> bool) -> bool {
    ui.input_mut(|i| {
        let before = i.events.len();
        i.events.retain(|e| !matches!(e, Event::Key { key: k, pressed: true, modifiers, .. } if *k == key && pred(*modifiers)));
        before != i.events.len()
    })
}

fn pressed(ui: &Ui, key: Key, pred: impl Fn(Modifiers) -> bool) -> bool {
    ui.input(|i| i.events.iter().any(|e| matches!(e, Event::Key { key: k, pressed: true, modifiers, .. } if *k == key && pred(*modifiers))))
}

fn none(m: Modifiers) -> bool {
    !m.any()
}

impl Composer {
    /// Texte remis dans la zone (retour en arrière, file interrompue, échec d'envoi) :
    /// il passe devant la saisie en cours.
    pub fn inject(&mut self, d: Draft) {
        // Ses extraits redeviennent des cartes, devant celles de la saisie.
        let (quotes, text) = hector_core::quote::split(&d.text);
        self.take_quotes(quotes);
        self.text = complete::merge_draft(&self.text, text);
        self.caret = Some(complete::char_len(&self.text));
        if !d.images.is_empty() {
            let mut imgs = d.images;
            imgs.append(&mut self.images);
            imgs.truncate(MAX_IMAGES);
            self.images = imgs;
        }
        self.known.extend(d.mentions.iter().filter_map(Mention::from_json));
        self.hist = None;
        self.popup = None;
        self.focus = true;
    }

    /// Joint l'extrait sélectionné dans un message comme contexte (carte au-dessus de la
    /// saisie, une seule fois par extrait) ; le focus revient à la zone de texte.
    pub fn quote(&mut self, excerpt: &str) {
        let q = hector_core::quote::excerpt(excerpt);
        if !q.is_empty() && !self.quotes.contains(&q) {
            self.quotes.push(q);
        }
        self.popup = None;
        self.focus = true;
    }

    /// Extraits d'une saisie rendue : devant ceux déjà joints, sans doublon.
    fn take_quotes(&mut self, quotes: Vec<String>) {
        let mut q = quotes;
        q.retain(|x| !self.quotes.contains(x));
        q.append(&mut self.quotes);
        self.quotes = q;
    }

    /// Mentions d'une saisie rendue (envoi refusé) : de nouveau reconnues dans le texte.
    pub fn remember(&mut self, mentions: Vec<Mention>) {
        self.known.extend(mentions);
    }

    /// Envoi refusé : la saisie revient, sauf si l'utilisateur a déjà retapé autre chose.
    pub fn restore(&mut self, text: String, images: Vec<Attachment>) {
        let (quotes, text) = hector_core::quote::split(&text);
        let text = text.to_owned();
        if self.text.is_empty() && self.quotes.is_empty() {
            self.take_quotes(quotes);
        }
        if self.text.is_empty() {
            self.caret = Some(complete::char_len(&text));
            self.text = text;
        }
        if self.images.is_empty() {
            self.images = images;
        }
    }

    /// Donne le focus à la zone de texte à la prochaine image.
    pub fn request_focus(&mut self) {
        self.focus = true;
    }

    fn poll_images(&mut self, ctx: &egui::Context) {
        if let Some(paths) = task::poll(&mut self.picking) {
            self.attach_files(ctx, paths);
        }
        let mut still = Vec::new();
        let mut unreadable = Vec::new();
        for mut t in self.loading.drain(..) {
            match t.take() {
                Some((list, failed)) => {
                    for img in list {
                        if self.images.len() < MAX_IMAGES {
                            self.images.push(img);
                        }
                    }
                    unreadable.extend(failed);
                }
                None if t.is_pending() => still.push(t),
                None => {}
            }
        }
        self.loading = still;
        self.mention_files(unreadable);
    }

    /// Fichiers choisis ou déposés : les images en miniatures (lues sur un fil de travail,
    /// leur chemin les suit), les autres fichiers et les dossiers en mentions.
    fn attach_files(&mut self, ctx: &egui::Context, paths: Vec<PathBuf>) {
        let (pictures, others): (Vec<PathBuf>, Vec<PathBuf>) = paths.into_iter().partition(|p| images::is_image_path(p) && p.is_file());
        if !pictures.is_empty() {
            self.loading.push(Task::spawn(ctx, move || {
                let mut ok = Vec::new();
                let mut failed = Vec::new();
                for p in pictures {
                    match images::load_file(&p) {
                        Ok(url) => ok.push(Attachment::image_file(url, &p)),
                        Err(_) => failed.push(p),
                    }
                }
                (ok, failed)
            }));
        }
        self.mention_files(others);
    }

    /// Fichiers joints autres qu'une image (ou image illisible) et dossiers : mentionnés
    /// au bout de la saisie, comme un chemin choisi dans le menu « @ ». Un fichier est marqué
    /// `attached` : le serveur ne donne que son chemin, sans le lire ; un dossier garde sa
    /// liste. Un jeton déjà présent n'est pas répété.
    fn mention_files(&mut self, paths: Vec<PathBuf>) {
        if paths.is_empty() {
            return;
        }
        for p in paths {
            let is_dir = p.is_dir();
            let label = p.file_name().map_or_else(|| p.to_string_lossy().into_owned(), |n| n.to_string_lossy().into_owned());
            let mut m = Mention::new(if is_dir { MentionKind::Folder } else { MentionKind::File }, p.to_string_lossy().into_owned(), label);
            m.attached = !is_dir;
            let token = m.token();
            // Jeton déjà là (suivi d'un blanc ou en fin de texte ; il peut contenir des blancs).
            let present = self.text.match_indices(&token).any(|(i, _)| self.text[i + token.len()..].chars().next().is_none_or(char::is_whitespace));
            if !present {
                if !self.text.is_empty() && !self.text.ends_with(char::is_whitespace) {
                    self.text.push(' ');
                }
                self.text.push_str(&token);
                self.text.push(' ');
            }
            self.known.retain(|k| k.token() != token);
            self.known.push(m);
        }
        self.caret = Some(complete::char_len(&self.text));
        self.popup = None;
        self.focus = true;
    }

    /// Images collées (Ctrl+V), fichiers déposés sur la fenêtre.
    fn incoming_images(&mut self, ui: &Ui, focused: bool) {
        let ctx = ui.ctx().clone();
        if focused {
            let pasted: Vec<std::sync::Arc<egui::ColorImage>> = ui.input_mut(|i| {
                let mut out = Vec::new();
                i.events.retain(|e| match e {
                    Event::PasteImage(img) => {
                        out.push(img.clone());
                        false
                    }
                    _ => true,
                });
                out
            });
            if !pasted.is_empty() {
                self.loading.push(Task::spawn(&ctx, move || (pasted.iter().filter_map(|c| images::encode_rgba(&images::from_color_image(c)).ok()).map(Attachment::image).collect(), Vec::new())));
            }
        }
        let dropped: Vec<PathBuf> = ui.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).filter(|p| p.is_absolute()).collect());
        if !dropped.is_empty() {
            self.attach_files(&ctx, dropped);
        }
    }

    pub fn show(&mut self, ui: &mut Ui, view: &ComposerView<'_>) -> ComposerOut {
        let mut out = ComposerOut::default();
        let ctx = ui.ctx().clone();
        let id = input_id();
        self.poll_images(&ctx);

        // Nouvelle session : historique et menus repartent de zéro.
        let key = view.session_key.map(str::to_owned);
        if key != self.session_key {
            self.session_key = key;
            self.hist = None;
            self.popup = None;
            self.mention_due = None;
            self.saved.clear();
            self.focus = !view.disabled;
        }
        // Demande en attente : le focus quitte la saisie (ses raccourcis ne tapent pas
        // dans la zone) puis revient, sauf si l'utilisateur est passé ailleurs.
        if view.has_pending && !self.had_pending {
            ctx.memory_mut(|m| m.surrender_focus(id));
            self.popup = None;
        } else if !view.has_pending && self.had_pending && !view.disabled && ctx.memory(|m| m.focused().is_none()) {
            self.focus = true;
        }
        self.had_pending = view.has_pending;

        self.apply_results(view.file_search, view.mentions);
        let now = ui.input(|i| i.time);
        if let Some((due, q)) = self.mention_due.clone() {
            if now >= due {
                out.search = Some(q);
                self.mention_due = None;
            } else {
                ctx.request_repaint_after(std::time::Duration::from_secs_f64(due - now));
            }
        }

        let focused = ctx.memory(|m| m.has_focus(id));
        if focused && !view.blocked && !view.disabled {
            self.keys(ui, view, now, &mut out);
        }
        if !view.disabled {
            self.incoming_images(ui, focused && !view.blocked);
        }

        ui.spacing_mut().item_spacing = vec2(0.0, 6.0);
        if !view.queue.is_empty() {
            queue_row(ui, view.queue, view.agent, &mut out);
        }
        if !self.images.is_empty() || !self.loading.is_empty() {
            self.thumbnails(ui);
        }
        if !self.quotes.is_empty() {
            self.quote_cards(ui);
        }
        let prefix = complete::prefix(&self.text);
        let box_rect = self.input_box(ui, view, prefix, now, &mut out);
        if self.popup.as_ref().is_some_and(|p| p.len() > 0 || p.loading) && !view.blocked {
            if self.draw_popup(ui, box_rect, view, &mut out) {
                ctx.memory_mut(|m| m.request_focus(id));
            }
        }
        self.foot(ui, view, prefix, &mut out);
        out
    }

    /// Résultats de la recherche « @ » : fichiers du projet et autres candidats, chacun
    /// pris dès qu'il arrive pour la requête affichée.
    fn apply_results(&mut self, files: &FileSearch, others: &MentionSearch) {
        let Some(p) = self.popup.as_mut() else { return };
        let Items::Mentions(list) = &mut p.items else { return };
        let files_ready = !files.loading && files.query == p.query;
        let others_ready = !others.loading && others.query == p.query;
        if !(files_ready && !p.got_files) && !(others_ready && !p.got_others) {
            return;
        }
        if !p.got_files && !p.got_others {
            p.index = 0;
        }
        p.got_files |= files_ready;
        p.got_others |= others_ready;
        *list = merge_entries(p.got_files.then_some(&files.files[..]), p.got_others.then_some(&others.items[..]));
        if p.index >= list.len() {
            p.index = 0;
        }
        p.loading = !(p.got_files && p.got_others);
    }

    /// Raccourcis clavier, traités avant la zone de texte (qui ne les voit donc pas).
    fn keys(&mut self, ui: &Ui, view: &ComposerView<'_>, now: f64, out: &mut ComposerOut) {
        if take_key(ui, Key::Tab, |m| m.shift_only()) {
            out.cycle_mode = true;
            return;
        }
        let items = self.popup.as_ref().map_or(0, Popup::len);
        if items > 0 {
            let p = self.popup.as_mut().expect("menu ouvert");
            if take_key(ui, Key::ArrowDown, none) {
                p.index = (p.index + 1) % items;
                p.reveal = true;
                return;
            }
            if take_key(ui, Key::ArrowUp, none) {
                p.index = (p.index + items - 1) % items;
                p.reveal = true;
                return;
            }
            if take_key(ui, Key::Tab, none) {
                let i = p.index;
                self.accept(i, false, true, view, out);
                return;
            }
            if take_key(ui, Key::Enter, |m| !m.shift) {
                let i = p.index;
                self.accept(i, true, false, view, out);
                return;
            }
        }
        // Échap : ferme le menu, sinon revient à la demande affichée (« Non »), sinon
        // interrompt le tour ; deux fois de suite : efface la saisie ou ouvre le retour en arrière.
        if pressed(ui, Key::Escape, none) && (self.popup.is_some() || !view.has_pending) {
            take_key(ui, Key::Escape, none);
            if self.popup.take().is_some() {
                self.mention_due = None;
                return;
            }
            if view.running {
                out.interrupt = true;
                return;
            }
            let double = now - self.last_esc < DOUBLE_ESC;
            self.last_esc = if double { 0.0 } else { now };
            if double {
                if !self.text.is_empty() {
                    self.text.clear();
                    self.hist = None;
                } else {
                    out.rewind_menu = true;
                }
            }
            return;
        }
        if take_key(ui, Key::Tab, none) {
            ui.ctx().memory_mut(|m| m.move_focus(FocusDirection::Next));
            return;
        }
        if take_key(ui, Key::Enter, |m| !m.shift && !m.alt) {
            self.submit(None, view, out);
            return;
        }
        // Historique : ↑ sur la première ligne, ↓ sur la dernière (sans sélection).
        let range = TextEditState::load(ui.ctx(), input_id()).and_then(|s| s.cursor.char_range());
        let len = complete::char_len(&self.text);
        let (a, b) = range.map_or((len, len), |r| (r.primary.index.0.min(len), r.secondary.index.0.min(len)));
        if a != b {
            return;
        }
        let before = &self.text[..complete::byte_at(&self.text, a)];
        let after = &self.text[complete::byte_at(&self.text, a)..];
        if pressed(ui, Key::ArrowUp, none) && !before.contains('\n') {
            if let Some((idx, t)) = complete::history_up(view.history, self.hist) {
                take_key(ui, Key::ArrowUp, none);
                if self.hist.is_none() {
                    self.saved = self.text.clone();
                }
                self.hist = Some(idx);
                self.text = t;
                self.caret = Some(0);
                self.popup = None;
            }
            return;
        }
        if pressed(ui, Key::ArrowDown, none) && !after.contains('\n') {
            if let Some(i) = self.hist {
                take_key(ui, Key::ArrowDown, none);
                match complete::history_down(view.history, i) {
                    Some((idx, t)) => {
                        self.hist = Some(idx);
                        self.caret = Some(complete::char_len(&t));
                        self.text = t;
                    }
                    None => {
                        self.hist = None;
                        self.text = std::mem::take(&mut self.saved);
                        self.caret = Some(complete::char_len(&self.text));
                    }
                }
                self.popup = None;
            }
        }
    }

    fn submit(&mut self, value: Option<String>, view: &ComposerView<'_>, out: &mut ComposerOut) {
        if view.disabled {
            return;
        }
        let typed = value.is_none();
        let value = value.unwrap_or_else(|| self.text.clone());
        if value.trim().is_empty() && self.images.is_empty() {
            return;
        }
        out.mentions = if typed { mentions::collect(&value, &self.known) } else { Vec::new() };
        // Extraits joints : en citations en tête d'une demande ordinaire. Une commande
        // (« / », « ! », « # ») part seule et les laisse en place pour la demande suivante.
        let value = if hector_code_model::is_plain_prompt(&value) { hector_core::quote::compose(&std::mem::take(&mut self.quotes), &value) } else { value };
        self.known.clear();
        self.text.clear();
        self.popup = None;
        self.mention_due = None;
        self.hist = None;
        self.saved.clear();
        out.submit = Some((value, std::mem::take(&mut self.images)));
    }

    /// Choix d'une option du menu (`submit_if_complete` : Entrée sur une commande ;
    /// `descend` : Tab sur un dossier hors du projet, dont on complète alors le contenu).
    fn accept(&mut self, index: usize, submit_if_complete: bool, descend: bool, view: &ComposerView<'_>, out: &mut ComposerOut) {
        let Some(p) = self.popup.take() else { return };
        self.mention_due = None;
        match p.items {
            Items::Commands(list) => {
                let Some(c) = list.get(index).or_else(|| list.first()) else { return };
                match complete::accept_command(&self.text, p.end, c, !self.images.is_empty(), submit_if_complete) {
                    Accepted::Submit(cmd) => self.submit(Some(cmd), view, out),
                    Accepted::Text(t, caret) => {
                        self.text = t;
                        self.caret = Some(caret);
                    }
                }
            }
            Items::Mentions(list) => {
                let Some(e) = list.get(index).or_else(|| list.first()).cloned() else { return };
                match e {
                    Entry::File(f) => {
                        let (t, caret) = complete::accept_file(&self.text, p.start, p.end, &f);
                        self.text = t;
                        self.caret = Some(caret);
                    }
                    Entry::Other(m) if descend && m.kind == MentionKind::Folder => {
                        let (t, caret) = complete::descend(&self.text, p.start, p.end, &m.value);
                        self.text = t;
                        self.caret = Some(caret);
                        // Le menu suit : contenu du dossier à la prochaine image.
                        self.update_popup(caret, view.commands, 0.0);
                    }
                    Entry::Other(m) => {
                        let (t, caret) = complete::accept_token(&self.text, p.start, p.end, &m.token());
                        self.text = t;
                        self.caret = Some(caret);
                        self.known.push(m);
                    }
                }
            }
        }
    }

    /// Ouvre, met à jour ou ferme le menu d'après le texte avant le curseur.
    fn update_popup(&mut self, caret: usize, commands: &[SlashCommand], now: f64) {
        match complete::trigger(&self.text, caret) {
            Trigger::Slash { query, end } => {
                self.mention_due = None;
                let items = complete::rank_commands(commands, &query);
                self.popup = (!items.is_empty()).then(|| Popup { items: Items::Commands(items), index: 0, start: 0, end, query, loading: false, got_files: false, got_others: false, reveal: true });
            }
            Trigger::Mention { query, start, end } => {
                match self.popup.as_mut() {
                    // Même menu : les anciens résultats restent affichés jusqu'aux nouveaux.
                    Some(p) if matches!(p.items, Items::Mentions(_)) => {
                        p.start = start;
                        p.end = end;
                        if p.query != query {
                            p.query = query.clone();
                            p.loading = true;
                            p.got_files = false;
                            p.got_others = false;
                        }
                    }
                    _ => {
                        self.popup = Some(Popup {
                            items: Items::Mentions(Vec::new()),
                            index: 0,
                            start,
                            end,
                            query: query.clone(),
                            loading: true,
                            got_files: false,
                            got_others: false,
                            reveal: true,
                        })
                    }
                }
                self.mention_due = Some((now + MENTION_DELAY, query));
            }
            Trigger::None => {
                self.popup = None;
                self.mention_due = None;
            }
        }
    }

    /// Cartes des extraits joints (croix : retirer l'extrait).
    fn quote_cards(&mut self, ui: &mut Ui) {
        let width = ui.available_width();
        let mut remove = None;
        for (i, q) in self.quotes.iter().enumerate() {
            if hector_core::quote::card(ui, egui::Id::unique(("code-quote", q)), q, width, hector_core::quote::CardStyle::composer(), true) {
                remove = Some(i);
            }
        }
        if let Some(i) = remove {
            self.quotes.remove(i);
            self.focus = true;
        }
    }

    /// Miniatures des images jointes (56 px, bouton de retrait ; au survol, le fichier
    /// d'où vient l'image).
    fn thumbnails(&mut self, ui: &mut Ui) {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
            let mut remove = None;
            for (i, img) in self.images.iter().enumerate() {
                let (rect, thumb) = ui.allocate_exact_size(vec2(56.0, 56.0), Sense::hover());
                if let Some(path) = &img.path {
                    thumb.on_hover_text(path);
                }
                ui.painter().rect_filled(rect, CornerRadius::same(8), BG);
                if let Some((uri, bytes)) = self.thumbs.source(&img.data_url) {
                    egui::Image::from_bytes(uri, bytes).fit_to_exact_size(rect.size()).maintain_aspect_ratio(false).corner_radius(8).paint_at(ui, rect);
                }
                ui.painter().rect_stroke(rect, CornerRadius::same(8), Stroke::new(1.0, BORDER), StrokeKind::Inside);
                let x_rect = Rect::from_center_size(pos2(rect.right() - 11.0, rect.top() + 11.0), vec2(18.0, 18.0));
                let x = ui.interact(x_rect, Id::unique(("code-attach-remove", i)), Sense::click());
                let label = format!("Retirer l’image {}", i + 1);
                x.widget_info(|| WidgetInfo::labeled(Role::Button, true, &label));
                let x = x.on_hover_cursor(CursorIcon::PointingHand);
                ui.painter().circle_filled(x_rect.center(), 9.0, SCRIM);
                icons::paint_centered(ui, x_rect.center(), 12.0, "x", ON_COLOR);
                focus_ring(ui, &x, 9);
                if x.clicked() {
                    remove = Some(i);
                }
            }
            if !self.loading.is_empty() {
                hector_core::widgets::spinner(ui, 18.0);
            }
            if let Some(i) = remove {
                self.images.remove(i);
            }
        });
    }

    /// Cadre de saisie : glyphe, zone de texte, boutons. Renvoie son rectangle.
    fn input_box(&mut self, ui: &mut Ui, view: &ComposerView<'_>, prefix: Prefix, now: f64, out: &mut ComposerOut) -> Rect {
        let id = input_id();
        let focused = ui.memory(|m| m.has_focus(id));
        let drag = !view.disabled && ui.input(|i| !i.raw.hovered_files.is_empty());
        // Le bord s'allume en douceur au focus ; le halo s'étend autour.
        let f = hector_core::motion::toward(ui.ctx(), id.with("focus"), focused, 0.24);
        let (fill, border) = match prefix {
            Prefix::Bash => (*BG_ELEV_2, hector_core::motion::mix(TEXT_DIM, TEXT, f)),
            Prefix::Memory => (INPUT_BG.blend(ACCENT.gamma_multiply(0.1)), *ACCENT_HOVER),
            Prefix::None => (*INPUT_BG, if drag { *ACCENT_HOVER } else { hector_core::motion::mix(BORDER, ACCENT, f) }),
        };
        let dashed = prefix == Prefix::Bash || drag;
        let width = ui.available_width();
        let stop_w = if view.running { stop_width(ui) + 6.0 } else { 0.0 };
        let actions_w = ATTACH_SIZE + 6.0 + stop_w + SEND_SIZE.x;
        let inner_w = width - 12.0 - 8.0 - 2.0;
        let text_w = (inner_w - 16.0 - 8.0 - 8.0 - actions_w).max(60.0);
        let alpha = if view.disabled { 0.6 } else { 1.0 };
        let frame = Frame::new()
            .fill(fill)
            .stroke(if dashed { Stroke::NONE } else { Stroke::new(1.0, border) })
            .corner_radius(RADIUS)
            .inner_margin(Margin { left: 12, right: 8, top: 8, bottom: 8 })
            .shadow(egui::epaint::Shadow { offset: [0, 1], blur: 3, spread: 0, color: warm_shadow(15) });
        let mut text_changed = false;
        let mut clicked = false;
        let mut caret_now = None;
        let resp = frame.multiply_with_opacity(alpha).show(ui, |ui| {
            ui.set_width(inner_w);
            let row = ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                let font = if prefix == Prefix::Bash { mono(13.5) } else { body(14.5) };
                // Une ligne de texte centrée sur la hauteur des boutons (CSS : 1,5 × 14,5 px + 2 × 6 px).
                let line_h = ui.fonts_mut(|f| f.row_height(&font));
                let pad = ((ROW_H - line_h) / 2.0).round().max(4.0) as i8;
                glyph(ui, prefix);
                ui.add_space(8.0);
                let placeholder = complete::placeholder(view.disabled, view.running, prefix, &view.agent);
                let output = ScrollArea::vertical()
                    .id_salt("code-composer-scroll")
                    .max_width(text_w)
                    .max_height(MAX_HEIGHT)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        ui.set_width(text_w);
                        TextEdit::multiline(&mut self.text)
                            .id(id)
                            // (avec un cadre explicite, egui ignore `margin` : la marge va dans le cadre)
                            .frame(Frame::NONE.inner_margin(Margin::symmetric(0, pad)))
                            .font(font)
                            .text_color(*TEXT)
                            .hint_text(RichText::new(placeholder).color(MUTED))
                            .desired_rows(1)
                            .desired_width(text_w)
                            .interactive(!view.disabled)
                            .return_key(KeyboardShortcut::new(Modifiers::SHIFT, Key::Enter))
                            .event_filter(EventFilter { tab: true, horizontal_arrows: true, vertical_arrows: true, escape: true })
                            .show(ui)
                    })
                    .inner;
                let resp = output.response.response.clone().accessible_name(format!("Message pour {}", view.agent.name));
                text_changed = resp.changed();
                clicked = resp.clicked();
                caret_now = output.cursor_range.map(|r| r.primary.index.0);
                if let Some(pos) = self.caret.take() {
                    let mut state = output.state.clone();
                    state.cursor.set_char_range(Some(CCursorRange::one(CCursor::new(pos))));
                    state.store(ui.ctx(), id);
                    caret_now = Some(pos);
                }
                if self.focus && !view.disabled {
                    resp.request_focus();
                    self.focus = false;
                }
                if resp.lost_focus() && !ui.ctx().memory(|m| m.has_focus(id)) {
                    // Le menu reste ouvert si le clic vise une de ses options (traité ensuite).
                    let over_popup = ui.ctx().layer_id_at(ui.input(|i| i.pointer.interact_pos().unwrap_or_default())).is_some_and(|l| l.order == Order::Foreground);
                    if !over_popup {
                        self.popup = None;
                        self.mention_due = None;
                    }
                }
                ui.add_space(8.0 + actions_w);
            });
            // Boutons en bas à droite (CSS align-items: flex-end).
            let r = row.response.rect;
            let actions = Rect::from_min_max(pos2(r.right() - actions_w, r.bottom() - SEND_SIZE.y), r.right_bottom());
            let mut child = paint::child(ui, actions, Layout::left_to_right(Align::Center));
            child.spacing_mut().item_spacing.x = 6.0;
            self.actions(&mut child, view, out);
        });
        let rect = resp.response.rect;
        if dashed {
            paint::dashed_round_rect(ui, rect, RADIUS as f32, Stroke::new(1.0, border.gamma_multiply(alpha)));
        }
        if f > 0.0 && prefix != Prefix::Memory {
            let glow = if prefix == Prefix::Bash { TEXT.gamma_multiply(0.1 * f) } else { ACCENT.gamma_multiply(0.22 * f) };
            let spread = 1.0 + 2.0 * hector_core::motion::ease::out_back(f, 1.4);
            ui.painter().rect_stroke(rect.expand(spread / 3.0), CornerRadius::same(RADIUS + 1), Stroke::new(spread, glow), StrokeKind::Outside);
        }
        if text_changed || clicked {
            let caret = caret_now.unwrap_or_else(|| complete::char_len(&self.text));
            self.update_popup(caret, view.commands, now);
        }
        rect
    }

    /// Joindre, Stop, Envoyer.
    fn actions(&mut self, ui: &mut Ui, view: &ComposerView<'_>, out: &mut ComposerOut) {
        let can_attach = !view.disabled && self.picking.is_none();
        let attach = attach_button(ui, can_attach);
        if attach.clicked() {
            self.picking = Some(native::pick_files(ui.ctx(), "Joindre des fichiers", &[]));
        }
        if view.running && stop_button(ui).clicked() {
            out.interrupt = true;
        }
        let can_send = !view.disabled && (!self.text.trim().is_empty() || !self.images.is_empty());
        let (label, tip) = if view.running { ("Mettre en file", "Mettre en file (envoyé à la fin du tour)") } else { ("Envoyer", "Envoyer (Entrée)") };
        if send_button(ui, label, tip, can_send).clicked() {
            self.submit(None, view, out);
        }
    }

    /// Menu « / » ou « @ » au-dessus du cadre ; vrai si une option a été choisie.
    fn draw_popup(&mut self, ui: &mut Ui, anchor: Rect, view: &ComposerView<'_>, out: &mut ComposerOut) -> bool {
        let Some(p) = self.popup.as_mut() else { return false };
        let reveal = std::mem::take(&mut p.reveal);
        let mut choose: Option<usize> = None;
        let mut hover: Option<usize> = None;
        let label = if matches!(p.items, Items::Commands(_)) { "Commandes" } else { "Mentions" };
        egui::Area::new(Id::unique("code-composer-popup"))
            .order(Order::Foreground)
            .fixed_pos(pos2(anchor.left(), anchor.top() - 6.0))
            .pivot(Align2::LEFT_BOTTOM)
            .show(ui.ctx(), |ui| {
                let frame = Frame::new()
                    .fill(*BG_ELEV)
                    .stroke(Stroke::new(1.0, BORDER))
                    .corner_radius(RADIUS_SM)
                    .inner_margin(Margin::same(4))
                    .shadow(egui::epaint::Shadow { offset: [0, 8], blur: 24, spread: 0, color: warm_shadow(41) });
                let r = frame.show(ui, |ui| {
                    ui.set_width(anchor.width() - 10.0);
                    ScrollArea::vertical().id_salt("code-composer-popup-scroll").max_height(300.0).auto_shrink([false, true]).show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 0.0;
                        match &p.items {
                            Items::Commands(list) => {
                                for (i, c) in list.iter().enumerate() {
                                    let r = command_item(ui, c, i == p.index);
                                    track(ui, &r, i, reveal && i == p.index, &mut choose, &mut hover);
                                }
                            }
                            Items::Mentions(list) => {
                                // Titres de groupe dès que plusieurs genres se côtoient.
                                let grouped = list.iter().any(|e| e.group() != list[0].group());
                                let mut last = "";
                                for (i, e) in list.iter().enumerate() {
                                    if grouped && e.group() != last {
                                        last = e.group();
                                        group_header(ui, last, i > 0);
                                    }
                                    let r = match e {
                                        Entry::File(f) => file_item(ui, f, i == p.index),
                                        Entry::Other(m) => mention_item(ui, m, i == p.index),
                                    };
                                    track(ui, &r, i, reveal && i == p.index, &mut choose, &mut hover);
                                }
                            }
                        }
                        if p.loading && p.len() == 0 {
                            ui.add_space(6.0);
                            ui.horizontal(|ui| {
                                ui.add_space(9.0);
                                ui.label(RichText::new("Recherche…").size(12.5).color(MUTED));
                            });
                            ui.add_space(6.0);
                        }
                    });
                });
                r.response.widget_info(|| WidgetInfo::labeled(Role::ListBox, true, label));
            });
        if let Some(i) = hover {
            p.index = i;
        }
        if let Some(i) = choose {
            self.accept(i, false, false, view, out);
            return true;
        }
        false
    }

    /// Pied : ligne d'aide (mode de permission, raccourcis) et rangée du modèle. Une ligne
    /// si l'aide la plus longue (au repos) et la rangée tiennent côte à côte, sinon la
    /// rangée au-dessus de l'aide : la hauteur ne change pas quand un tour commence.
    fn foot(&mut self, ui: &mut Ui, view: &ComposerView<'_>, prefix: Prefix, out: &mut ComposerOut) {
        let hint = complete::foot_hint(view.running, view.has_pending, prefix, &view.agent);
        let Some(bar) = view.bar else {
            ui.horizontal(|ui| self.help(ui, view, &hint, out));
            return;
        };
        let avail = ui.available_width();
        let idle = complete::foot_hint(false, false, Prefix::None, &view.agent);
        let help_w = 4.0 + mode_pill_width(ui, view.mode) + 10.0 + paint::text_width(ui, &idle, body(12.0));
        let bar_w = bar::natural_width(ui, bar);
        if help_w + 24.0 + bar_w + 4.0 <= avail {
            ui.horizontal(|ui| {
                self.help(ui, view, &hint, out);
                ui.add_space((ui.available_width() - bar_w - 4.0).max(0.0));
                out.bar = bar::show(ui, bar, bar_w, false);
            });
        } else {
            ui.horizontal(|ui| {
                ui.add_space(4.0);
                out.bar = bar::show(ui, bar, avail - 8.0, true);
            });
            ui.horizontal(|ui| self.help(ui, view, &hint, out));
        }
    }

    /// Ligne d'aide : mode de permission (clic = mode suivant) et raccourcis.
    fn help(&mut self, ui: &mut Ui, view: &ComposerView<'_>, hint: &str, out: &mut ComposerOut) {
        ui.add_space(4.0);
        ui.spacing_mut().item_spacing.x = 10.0;
        if mode_pill(ui, view.mode, !view.disabled).clicked() {
            out.cycle_mode = true;
        }
        let w = ui.available_width() - 4.0;
        let g = paint::one_line(ui, hint, body(12.0), MUTED, w);
        let (rect, resp) = ui.allocate_exact_size(vec2(g.size().x, 20.0), Sense::hover());
        resp.widget_info(|| WidgetInfo::labeled(Role::Label, true, hint));
        paint::galley_left_center(ui, rect.left(), rect.center().y, g, MUTED);
    }
}

/// Retient survol et choix (au clic, ou dès l'appui comme `onMouseDown`).
fn track(ui: &Ui, r: &Response, i: usize, reveal: bool, choose: &mut Option<usize>, hover: &mut Option<usize>) {
    if reveal {
        r.scroll_to_me(None);
    }
    if r.hovered() && ui.input(|inp| inp.pointer.delta() != egui::Vec2::ZERO) {
        *hover = Some(i);
    }
    if r.clicked() || (r.hovered() && ui.input(|inp| inp.pointer.primary_pressed())) {
        *choose = Some(i);
    }
}

fn option_rect(ui: &mut Ui, h: f32, active: bool, label: &str) -> (Rect, Response) {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::click());
    resp.widget_info(|| WidgetInfo::selected(Role::ListBoxOption, true, active, label));
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    if active {
        ui.painter().rect_filled(rect, CornerRadius::same(6), BG_ELEV_2);
        ui.painter().rect_filled(Rect::from_min_size(rect.min, vec2(2.0, rect.height())), CornerRadius { nw: 6, sw: 6, ne: 0, se: 0 }, ACCENT);
    }
    (rect, resp)
}

fn command_item(ui: &mut Ui, c: &SlashCommand, active: bool) -> Response {
    let name = format!("/{}", c.name);
    let (rect, resp) = option_rect(ui, 30.0, active, &name);
    let cy = rect.center().y;
    let mut x = rect.left() + 9.0;
    let g = paint::one_line(ui, &name, mono(13.0), TEXT, 220.0);
    let w = g.size().x;
    paint::galley_left_center(ui, x, cy, g, TEXT);
    x += w + 8.0;
    if !c.argument_hint.is_empty() {
        let g = paint::one_line(ui, &c.argument_hint, mono(12.0), MUTED, 220.0);
        let w = g.size().x;
        paint::galley_left_center(ui, x, cy, g, MUTED);
        x += w + 8.0;
    }
    let badge = match c.source.as_str() {
        "builtin" | "" => None,
        "project" => Some("PROJET"),
        _ => Some("PERSO"),
    };
    let badge_w = badge.map_or(0.0, |b| paint::text_width(ui, b, body(10.5)) + 12.0 + 8.0);
    let room = rect.right() - 9.0 - badge_w - x;
    if room > 20.0 && !c.description.is_empty() {
        let g = paint::one_line(ui, &c.description, body(13.0), TEXT_DIM, room);
        paint::galley_left_center(ui, x, cy, g, TEXT_DIM);
    }
    if let Some(b) = badge {
        let g = paint::one_line(ui, b, body(10.5), TEXT_DIM, 80.0);
        let r = Rect::from_center_size(pos2(rect.right() - 9.0 - (g.size().x + 12.0) / 2.0, cy), vec2(g.size().x + 12.0, 16.0));
        ui.painter().rect_filled(r, CornerRadius::same(255), BG_ELEV_2);
        ui.painter().galley(r.center() - g.size() / 2.0, g, *TEXT_DIM);
    }
    resp
}

fn file_item(ui: &mut Ui, f: &str, active: bool) -> Response {
    let (rect, resp) = option_rect(ui, 30.0, active, f);
    let cy = rect.center().y;
    let x = rect.left() + 9.0;
    icons::paint_centered(ui, pos2(x + 7.0, cy), 14.0, if complete::is_dir_entry(f) { "folder" } else { "file-code" }, MUTED);
    let (name, dir) = complete::split_file(f);
    let g = paint::one_line(ui, &name, mono(12.5), TEXT, rect.width() * 0.5);
    let w = g.size().x;
    paint::galley_left_center(ui, x + 14.0 + 8.0, cy, g, TEXT);
    let px = x + 14.0 + 8.0 + w + 8.0;
    let room = rect.right() - 9.0 - px;
    if room > 20.0 && !dir.is_empty() {
        let g = paint::one_line(ui, &dir, mono(12.5), MUTED, room);
        paint::galley_left_center(ui, px, cy, g, MUTED);
    }
    resp
}

/// Titre d'un groupe du menu « @ » (non sélectionnable).
fn group_header(ui: &mut Ui, title: &str, gap: bool) {
    if gap {
        ui.add_space(4.0);
    }
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 22.0), Sense::hover());
    resp.widget_info(|| WidgetInfo::labeled(Role::Label, true, title));
    let g = paint::one_line(ui, title, strong(11.5), MUTED, rect.width() - 18.0);
    paint::galley_left_center(ui, rect.left() + 9.0, rect.center().y, g, MUTED);
}

/// Candidat « @ » hors fichiers du projet : icône du genre, libellé, précision.
fn mention_item(ui: &mut Ui, m: &Mention, active: bool) -> Response {
    let label = format!("{} : {}", m.kind.label(), m.label);
    let (rect, resp) = option_rect(ui, 30.0, active, &label);
    let resp = if m.detail.is_empty() { resp } else { resp.on_hover_text(&m.detail) };
    let cy = rect.center().y;
    let x = rect.left() + 9.0;
    let color = if m.minimized { *MUTED } else { *TEXT };
    icons::paint_centered(ui, pos2(x + 7.0, cy), 14.0, m.kind.icon(), MUTED);
    let path = matches!(m.kind, MentionKind::File | MentionKind::Folder);
    let font = if path { mono(12.5) } else { body(13.0) };
    let g = paint::one_line(ui, &m.label, font, color, rect.width() * 0.55);
    let w = g.size().x;
    paint::galley_left_center(ui, x + 14.0 + 8.0, cy, g, color);
    let px = x + 14.0 + 8.0 + w + 8.0;
    let room = rect.right() - 9.0 - px;
    if room > 20.0 && !m.detail.is_empty() {
        let font = if path { mono(12.0) } else { body(12.0) };
        let g = paint::one_line(ui, &m.detail, font, MUTED, room);
        paint::galley_left_center(ui, px, cy, g, MUTED);
    }
    resp
}

/// Glyphe à gauche de la saisie (centré sur la première ligne) : « › », terminal
/// (« ! ») ou note (« # »).
fn glyph(ui: &mut Ui, prefix: Prefix) {
    let (rect, resp) = ui.allocate_exact_size(vec2(16.0, ROW_H), Sense::hover());
    let c = pos2(rect.center().x, rect.top() + ROW_H / 2.0);
    match prefix {
        Prefix::Bash => {
            icons::paint_centered(ui, c, 15.0, "terminal", TEXT);
            resp.on_hover_text("Commande shell");
        }
        Prefix::Memory => {
            icons::paint_centered(ui, c, 15.0, "file-plus", ACCENT_HOVER);
            resp.on_hover_text("Note mémoire");
        }
        Prefix::None => {
            // « › » en gras : le chevron de Lucide, au trait épais, rend mieux que le glyphe.
            icons::paint_centered(ui, c, 17.0, "chevron-right", ACCENT_HOVER);
            icons::paint_centered(ui, c + vec2(0.6, 0.0), 17.0, "chevron-right", ACCENT_HOVER);
        }
    }
}

fn stop_width(ui: &Ui) -> f32 {
    paint::text_width(ui, "Stop", strong(13.0)) + 14.0 + 6.0 + 20.0
}

fn attach_button(ui: &mut Ui, enabled: bool) -> Response {
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(vec2(ATTACH_SIZE, ATTACH_SIZE), sense);
    resp.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, "Joindre un fichier"));
    let resp = resp.on_hover_text("Joindre un fichier (ou collez une image)");
    let resp = if enabled { resp.on_hover_cursor(CursorIcon::PointingHand) } else { resp };
    let hovered = enabled && resp.hovered();
    if hovered {
        ui.painter().rect_filled(rect, CornerRadius::same(6), BG_ELEV_2);
    }
    let color = if hovered { ACCENT } else { MUTED };
    icons::paint_centered(ui, rect.center(), 17.0, "paperclip", if enabled { *color } else { color.gamma_multiply(0.45) });
    focus_ring(ui, &resp, 6);
    resp
}

fn stop_button(ui: &mut Ui) -> Response {
    let w = stop_width(ui);
    let (rect, resp) = ui.allocate_exact_size(vec2(w, 32.0), Sense::click());
    resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, "Stop"));
    let resp = resp.on_hover_text("Interrompre (Échap)").on_hover_cursor(CursorIcon::PointingHand);
    let fill = if resp.hovered() { DANGER.gamma_multiply(0.1) } else { Color32::TRANSPARENT };
    ui.painter().rect(rect, CornerRadius::same(RADIUS_SM), fill, Stroke::new(1.0, DANGER), StrokeKind::Inside);
    let g = ui.fonts_mut(|f| f.layout_no_wrap("Stop".into(), strong(13.0), *DANGER));
    let content = 14.0 + 6.0 + g.size().x;
    let x = rect.center().x - content / 2.0;
    icons::paint_centered(ui, pos2(x + 7.0, rect.center().y), 14.0, "stop", DANGER);
    ui.painter().galley(pos2(x + 20.0, rect.center().y - g.size().y / 2.0), g, *DANGER);
    focus_ring(ui, &resp, RADIUS_SM);
    resp
}

fn send_button(ui: &mut Ui, label: &str, tip: &str, enabled: bool) -> Response {
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(SEND_SIZE, sense);
    resp.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, label));
    let resp = resp.on_hover_text(tip);
    let resp = if enabled { resp.on_hover_cursor(CursorIcon::PointingHand) } else { resp };
    let fill = if enabled && resp.hovered() { ACCENT_HOVER } else { ACCENT };
    let alpha = if enabled { 1.0 } else { 0.45 };
    ui.painter().rect_filled(rect, CornerRadius::same(RADIUS_SM), fill.gamma_multiply(alpha));
    icons::paint_centered(ui, rect.center(), 14.0, "send", ON_ACCENT.gamma_multiply(alpha));
    focus_ring(ui, &resp, RADIUS_SM);
    resp
}

/// Couleurs d'un mode (CSS `.mode-*`) : (fond, bordure, texte).
pub fn mode_colors(mode: PermissionMode) -> (Color32, Color32, Color32) {
    match mode {
        PermissionMode::Default => (*BG_ELEV, *BORDER, *TEXT_DIM),
        PermissionMode::AcceptEdits => (BG_ELEV.blend(ACCENT.gamma_multiply(0.16)), *ACCENT, *TEXT),
        PermissionMode::Plan => (*BG_ELEV_2, *TEXT_DIM, *TEXT),
        PermissionMode::BypassPermissions => (BG_ELEV.blend(DANGER.gamma_multiply(0.1)), *DANGER, *DANGER),
    }
}

/// Largeur de la pastille du mode de permission.
fn mode_pill_width(ui: &Ui, mode: PermissionMode) -> f32 {
    9.0 + 12.0 + 5.0 + paint::text_width(ui, mode.info().label, strong(12.0)) + 9.0
}

/// Pastille du mode de permission (clic = mode suivant, comme Maj+Tab).
fn mode_pill(ui: &mut Ui, mode: PermissionMode, enabled: bool) -> Response {
    let info = mode.info();
    let font = strong(12.0);
    let g = ui.fonts_mut(|f| f.layout_no_wrap(info.label.to_owned(), font, *TEXT));
    let size = vec2(9.0 + 12.0 + 5.0 + g.size().x + 9.0, 22.0);
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(size, sense);
    let label = format!("Mode de permission : {}", info.label);
    resp.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, &label));
    let resp = resp.on_hover_text(format!("{}\nMaj+Tab : mode suivant", info.hint));
    let resp = if enabled { resp.on_hover_cursor(CursorIcon::PointingHand) } else { resp };
    let (fill, mut border, mut fg) = mode_colors(mode);
    if mode == PermissionMode::Default && enabled && resp.hovered() {
        border = *MUTED;
        fg = *TEXT;
    }
    let alpha = if enabled { 1.0 } else { 0.5 };
    ui.painter().rect(rect, CornerRadius::same(255), fill, Stroke::new(1.0, border.gamma_multiply(alpha)), StrokeKind::Inside);
    icons::paint_centered(ui, pos2(rect.left() + 9.0 + 6.0, rect.center().y), 12.0, info.icon, fg.gamma_multiply(alpha));
    let galley = ui.fonts_mut(|f| f.layout_no_wrap(info.label.to_owned(), strong(12.0), fg));
    ui.painter().galley(pos2(rect.left() + 9.0 + 12.0 + 5.0, rect.center().y - galley.size().y / 2.0), galley, fg.gamma_multiply(alpha));
    focus_ring(ui, &resp, 255);
    resp
}

/// Saisies en file pendant un tour, chacune avec un bouton d'envoi immédiat (demandes
/// ordinaires d'une session Hector : une commande, un « ! » ou un « # » ouvre son propre
/// tour, et le binaire de Claude Code ne reçoit rien en cours de tour) et un bouton de
/// retrait.
fn queue_row(ui: &mut Ui, queue: &[QueuedPrompt], agent: Agent, out: &mut ComposerOut) {
    let engine_takes_messages = agent != hector_code_model::CLAUDE_AGENT;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
        let (r, label) = ui.allocate_exact_size(vec2(paint::text_width(ui, "En file :", strong(12.0)), 22.0), Sense::hover());
        label.widget_info(|| WidgetInfo::labeled(Role::Label, true, "En file :"));
        ui.painter().text(pos2(r.left(), r.center().y), Align2::LEFT_CENTER, "En file :", strong(12.0), *TEXT_DIM);
        for q in queue {
            let text = complete::queue_label(&q.text);
            let g = paint::one_line(ui, &text, body(12.0), TEXT, 360.0);
            let img_w = if q.images.is_empty() { 0.0 } else { 12.0 + 5.0 };
            // Une commande part à la fin du tour : pas de bouton d'envoi immédiat.
            let pushable = engine_takes_messages && hector_code_model::is_plain_prompt(&q.text);
            let push_w = if pushable { 16.0 + 2.0 } else { 0.0 };
            let w = 9.0 + g.size().x + 5.0 + img_w + push_w + 16.0 + 4.0;
            let (rect, resp) = ui.allocate_exact_size(vec2(w, 22.0), Sense::hover());
            resp.widget_info(|| WidgetInfo::labeled(Role::ListItem, true, &text));
            resp.on_hover_text(&q.text);
            ui.painter().rect_filled(rect, CornerRadius::same(255), BG_ELEV);
            paint::dashed_round_rect(ui, rect, 11.0, Stroke::new(1.0, MUTED));
            let gw = g.size().x;
            paint::galley_left_center(ui, rect.left() + 9.0, rect.center().y, g, TEXT);
            let mut x = rect.left() + 9.0 + gw + 5.0;
            if !q.images.is_empty() {
                icons::paint_centered(ui, pos2(x + 6.0, rect.center().y), 12.0, "image", TEXT_DIM);
                x += 17.0;
            }
            if pushable {
                let at = Rect::from_center_size(pos2(x + 8.0, rect.center().y), vec2(16.0, 16.0));
                let tip = "Envoyer maintenant : Hector le reçoit sans attendre la fin de sa réponse";
                let send = paint::Ghost { icon_size: 12.0, hover_color: *ACCENT, radius: 8, tip: Some(tip), ..paint::Ghost::new("send", "Envoyer maintenant") }
                    .show_at(ui, at, Id::unique(("code-queue-push", &q.id)));
                if send.clicked() {
                    out.push_queued = Some(q.id.clone());
                }
                x += 18.0;
            }
            let b = Rect::from_center_size(pos2(x + 8.0, rect.center().y), vec2(16.0, 16.0));
            let rm = paint::Ghost { icon_size: 12.0, hover_color: *DANGER, radius: 8, tip: Some("Retirer de la file"), ..paint::Ghost::new("x", "Retirer de la file") }
                .show_at(ui, b, Id::unique(("code-queue-remove", &q.id)));
            if rm.clicked() {
                out.remove_queued = Some(q.id.clone());
            }
        }
    });
}

#[cfg(test)]
mod tests {
    //! Les comportements clavier sont couverts par les tests d'interface
    //! (app/tests/ui_code.rs) ; ici, la logique d'état sans dessin.
    use super::*;

    #[test]
    fn inject_and_restore() {
        let mut c = Composer { text: "en cours".into(), images: vec![Attachment::image("b")], ..Default::default() };
        let photo = Attachment::image_file("a", std::path::Path::new("C:\\Images\\photo.png"));
        c.inject(Draft { text: "repris".into(), images: vec![photo.clone()], mentions: vec![], nonce: 1 });
        assert_eq!(c.text, "repris\n\nen cours");
        assert_eq!(c.images, [photo, Attachment::image("b")], "l'image reprise garde son fichier");
        assert_eq!((c.images[0].name.as_deref(), c.images[0].path.as_deref()), (Some("photo.png"), Some("C:\\Images\\photo.png")));
        assert_eq!(c.caret, Some(c.text.chars().count()));
        c.restore("échoué".into(), vec![]);
        assert_eq!(c.text, "repris\n\nen cours", "texte retapé entre-temps : gardé");
        let mut empty = Composer::default();
        empty.restore("échoué".into(), vec![Attachment::image("x")]);
        assert_eq!((empty.text.as_str(), empty.images.len()), ("échoué", 1));
    }

    #[test]
    fn joined_files_point_to_where_they_are() {
        let dir = std::env::temp_dir().join(format!("hector-code-joindre-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("Mes notes")).unwrap();
        let pdf = dir.join("rapport annuel.pdf");
        std::fs::write(&pdf, b"%PDF").unwrap();
        let mut c = Composer { text: "lis".into(), ..Default::default() };
        c.mention_files(vec![pdf.clone(), dir.join("Mes notes")]);
        let pdf_token = format!("@\"{}\"", pdf.display());
        let dir_token = format!("@\"{}\"", dir.join("Mes notes").display());
        assert_eq!(c.text, format!("lis {pdf_token} {dir_token} "));
        assert_eq!(c.caret, Some(c.text.chars().count()));
        // Le même fichier joint deux fois : un seul jeton.
        c.mention_files(vec![pdf.clone()]);
        assert_eq!(c.text.matches(&pdf_token).count(), 1);
        // À l'envoi : le fichier part marqué « joint » (son chemin seulement), le dossier non.
        let sent = mentions::collect(&c.text, &c.known);
        let bodies: Vec<_> = sent.iter().map(|m| m.to_json(None)).collect();
        assert_eq!(bodies.len(), 2, "{bodies:?}");
        assert_eq!((bodies[0]["kind"].as_str(), bodies[0]["value"].as_str(), bodies[0]["attached"].as_bool()), (Some("file"), pdf.to_str(), Some(true)));
        assert_eq!((bodies[1]["kind"].as_str(), bodies[1].get("attached")), (Some("folder"), None));
        assert_eq!(Mention::from_json(&bodies[0]).map(|m| m.attached), Some(true), "relue d'un brouillon : toujours jointe");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn popup_follows_the_text() {
        let cmds = vec![
            SlashCommand { name: "model".into(), ..Default::default() },
            SlashCommand { name: "mode".into(), ..Default::default() },
            SlashCommand { name: "add-dir".into(), argument_hint: "<chemin>".into(), ..Default::default() },
        ];
        let mut c = Composer { text: "/mo".into(), ..Default::default() };
        c.update_popup(3, &cmds, 0.0);
        assert_eq!(c.popup.as_ref().map(Popup::len), Some(2));
        let view = ComposerView {
            session_key: Some("s"),
            disabled: false,
            running: false,
            has_pending: false,
            mode: PermissionMode::Default,
            commands: &cmds,
            history: &[],
            queue: &[],
            file_search: &FileSearch::default(),
            mentions: &MentionSearch::default(),
            agent: hector_code_model::HECTOR_AGENT,
            blocked: false,
            bar: None,
        };
        let mut out = ComposerOut::default();
        c.accept(0, true, false, &view, &mut out);
        assert_eq!(out.submit, Some(("/mode".into(), vec![])), "Entrée exécute « /mode » (classé avant « /model »)");
        assert!(c.text.is_empty() && c.popup.is_none());
        // « @ » : recherche différée, résultats appliqués quand la requête correspond.
        c.text = "lis @li".into();
        c.update_popup(7, &cmds, 1.0);
        assert_eq!(c.mention_due, Some((1.0 + MENTION_DELAY, "li".into())));
        c.text = "lis".into();
        c.update_popup(3, &cmds, 1.1);
        assert!(c.popup.is_none() && c.mention_due.is_none());
    }

    fn view<'a>(files: &'a FileSearch, mentions: &'a MentionSearch) -> ComposerView<'a> {
        ComposerView {
            session_key: Some("s"),
            disabled: false,
            running: false,
            has_pending: false,
            mode: PermissionMode::Default,
            commands: &[],
            history: &[],
            queue: &[],
            file_search: files,
            mentions,
            agent: hector_code_model::HECTOR_AGENT,
            blocked: false,
            bar: None,
        }
    }

    fn entries(c: &Composer) -> Vec<Entry> {
        match c.popup.as_ref().map(|p| &p.items) {
            Some(Items::Mentions(list)) => list.clone(),
            _ => Vec::new(),
        }
    }

    #[test]
    fn mention_menu_merges_project_files_and_other_candidates() {
        let session = Mention::new(MentionKind::Session, "s1", "Refonte du formulaire");
        let mut c = Composer { text: "reprends @ref".into(), ..Default::default() };
        c.update_popup(13, &[], 0.0);
        assert!(c.popup.as_ref().is_some_and(|p| p.loading));
        // Les autres candidats arrivent d'abord, puis les fichiers du projet (placés devant).
        let pending_files = FileSearch { query: "ref".into(), files: vec![], loading: true };
        let others = MentionSearch::with_results("ref", vec![session.clone()]);
        c.apply_results(&pending_files, &others);
        assert_eq!(entries(&c), vec![Entry::Other(session.clone())]);
        assert!(c.popup.as_ref().is_some_and(|p| p.loading), "fichiers encore attendus");
        let files = FileSearch { query: "ref".into(), files: vec!["src/refonte.rs".into()], loading: false };
        c.apply_results(&files, &others);
        assert_eq!(entries(&c), vec![Entry::File("src/refonte.rs".into()), Entry::Other(session.clone())]);
        assert!(c.popup.as_ref().is_some_and(|p| !p.loading));
        // Résultats d'une autre requête : ignorés.
        let stale = MentionSearch::with_results("autre", vec![]);
        c.apply_results(&files, &stale);
        assert_eq!(entries(&c).len(), 2);

        // Choix de la session : jeton inséré, mention retenue à l'envoi.
        let mut out = ComposerOut::default();
        c.accept(1, true, false, &view(&files, &others), &mut out);
        assert_eq!(c.text, "reprends @session:\"Refonte du formulaire\" ");
        c.text.push_str("et @src/refonte.rs");
        c.submit(None, &view(&files, &others), &mut out);
        assert_eq!(out.mentions, vec![session.clone()]);
        assert_eq!(out.submit.as_ref().map(|s| s.0.as_str()), Some("reprends @session:\"Refonte du formulaire\" et @src/refonte.rs"));
        assert!(c.known.is_empty());

        // Jeton effacé avant l'envoi : plus de mention.
        let mut c = Composer { text: "@ref".into(), ..Default::default() };
        c.update_popup(4, &[], 0.0);
        c.apply_results(&files, &others);
        let mut out = ComposerOut::default();
        c.accept(1, true, false, &view(&files, &others), &mut out);
        c.text = "finalement rien".into();
        c.submit(None, &view(&files, &others), &mut out);
        assert!(out.mentions.is_empty());
    }

    #[test]
    fn tab_on_a_folder_completes_inside_it() {
        let mut docs = Mention::new(MentionKind::Folder, "C:\\Users\\Moi\\Mes documents", "Mes documents");
        docs.detail = "C:\\Users\\Moi".into();
        let mut c = Composer { text: "@C:\\Users\\Moi\\Mes".into(), ..Default::default() };
        c.update_popup(17, &[], 0.0);
        let files = FileSearch { query: "C:\\Users\\Moi\\Mes".into(), files: vec![], loading: false };
        let others = MentionSearch::with_results("C:\\Users\\Moi\\Mes", vec![docs.clone()]);
        c.apply_results(&files, &others);
        let mut out = ComposerOut::default();
        c.accept(0, false, true, &view(&files, &others), &mut out);
        assert_eq!(c.text, "@\"C:\\Users\\Moi\\Mes documents\\");
        assert!(c.known.is_empty(), "Tab : pas encore choisi");
        assert_eq!(c.popup.as_ref().map(|p| p.query.as_str()), Some("C:\\Users\\Moi\\Mes documents\\"), "le menu suit dans le dossier");
        assert!(c.mention_due.is_some());
        // Entrée sur le dossier : il est mentionné.
        let inside = MentionSearch::with_results("C:\\Users\\Moi\\Mes documents\\", vec![]);
        let files = FileSearch { query: "C:\\Users\\Moi\\Mes documents\\".into(), files: vec![], loading: false };
        c.apply_results(&files, &inside);
        assert!(entries(&c).is_empty());
        c.text = "@C:\\Users\\Moi\\Mes".into();
        c.update_popup(17, &[], 0.0);
        let files = FileSearch { query: "C:\\Users\\Moi\\Mes".into(), files: vec![], loading: false };
        c.apply_results(&files, &others);
        c.accept(0, true, false, &view(&files, &others), &mut out);
        assert_eq!(c.text, "@\"C:\\Users\\Moi\\Mes documents\" ");
        assert_eq!(c.known, vec![docs]);
    }

    #[test]
    fn drafts_bring_their_mentions_back() {
        let s = Mention::new(MentionKind::Session, "s1", "Refonte");
        let mut c = Composer::default();
        c.inject(Draft { text: "voir @session:Refonte".into(), images: vec![], mentions: vec![s.to_json(None)], nonce: 1 });
        assert_eq!(c.known, vec![s.clone()]);
        let mut out = ComposerOut::default();
        let (files, others) = (FileSearch::default(), MentionSearch::default());
        c.submit(None, &view(&files, &others), &mut out);
        assert_eq!(out.mentions, vec![s]);
    }
}
