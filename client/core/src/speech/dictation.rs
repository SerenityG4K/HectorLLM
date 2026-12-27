//! La dictée d'une zone de saisie : bouton micro, barre d'écoute, petit panneau (installation,
//! erreur), et texte écrit dans la saisie au fil de la parole. Chaque saisie (Chat, Hector Code)
//! possède la sienne ; elle ne fait qu'en placer les morceaux :
//!  1. `keys` au début de chaque image du mode, avant que quiconque lise le clavier ;
//!  2. `update`, qui écrit le texte reconnu dans la saisie et dit s'il a changé ;
//!  3. `tentative` et [`layout`] pour pâlir la fin qui peut encore changer ;
//!  4. `bar` à la place des boutons si `active`, sinon `button` parmi eux.

use std::ops::Range;
use std::sync::{Arc, Weak};

use egui::text::{LayoutJob, TextFormat};
use egui::{Align, Color32, Context, CornerRadius, Event, FontId, Galley, Id, Key, Label, Layout, Modifiers, Popup, PopupCloseBehavior, Rect, RectAlign, RichText, Role, Sense, Stroke, StrokeKind, Ui, WidgetInfo, pos2, vec2};

use super::draft::Draft;
use super::live::{self, Live};
use super::{Capture, Download, DownloadState, End, Heard, MicError, Recorder, SAMPLE_RATE, Status, Store, Take, UNSEEN};
use crate::api::{ApiResult, JsonExt};
use crate::http::Cancel;
use crate::task::Task;
use crate::theme::*;
use crate::util::format_bytes;
use crate::widgets::{self, Btn, IconBtn, SEND_SIZE};
use crate::{icons, motion};

/// Côté du bouton micro.
pub const MIC_SIZE: f32 = 30.0;
/// Largeur en dessous de laquelle la barre de dictée ne tient plus.
pub const BAR_MIN: f32 = 200.0;
/// Largeur du petit panneau.
const PANEL_WIDTH: f32 = 348.0;
/// La durée prend une couleur d'alerte dans les dernières secondes.
const LAST_SECS: f32 = 30.0;

/// Suite proposée sous un message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Offer {
    None,
    /// Réglages › Voix.
    Settings,
    /// Page « Microphone » des paramètres de Windows.
    Privacy,
    /// Transcrire à nouveau l'enregistrement gardé, ou le jeter.
    Retry,
}

struct Note {
    text: String,
    offer: Offer,
}

/// Transcription en vol ; l'abandonner arrête le moteur du serveur.
struct Transcription {
    task: Task<ApiResult<Heard>>,
    cancel: Cancel,
    take: Take,
    /// Le micro a été débranché en route.
    lost: bool,
}

impl Drop for Transcription {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

#[derive(Default)]
enum Phase {
    #[default]
    Idle,
    /// On demande au serveur si la reconnaissance vocale est installée. Heure de la dernière
    /// image : une saisie quittée entre-temps ne se met pas à écouter à son retour.
    Checking(f64),
    Listening(Recorder),
    Transcribing(Transcription),
}

/// Ce que [`Dictation::update`] vient d'écrire dans la saisie.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Written {
    /// Pendant l'écoute : le texte changera encore.
    Partial,
    /// La dictée est finie.
    Final,
}

/// La saisie qui écoute, gardée dans le contexte d'egui : quand l'autre mode se dessine, il
/// annule cette écoute.
#[derive(Clone)]
struct Owner {
    input: Id,
    capture: Weak<Capture>,
}

fn owner_id() -> Id {
    Id::unique("voice-owner")
}

#[derive(Default)]
pub struct Dictation {
    phase: Phase,
    /// Ce qui a été compris jusqu'ici.
    live: Live,
    /// Ce que la dictée a écrit dans la saisie.
    draft: Option<Draft>,
    /// La dictée est annulée : la saisie redevient ce qu'elle était à la prochaine image.
    revert: bool,
    /// L'utilisateur a corrigé le texte dicté : la suite vient à cette place (en caractères)…
    resume: Option<usize>,
    /// … et ces premiers mots de la fin de la dictée y sont déjà.
    skip: usize,
    note: Option<Note>,
    /// Enregistrement dont la transcription a échoué : personne ne redit dix minutes de parole.
    kept: Option<Take>,
    /// Modèle choisi dans le panneau d'installation.
    choice: Option<String>,
    /// Panneau à ouvrir à la prochaine image.
    open: bool,
    /// La zone de texte doit prendre le focus.
    focus: bool,
    /// Touche que la dictée a prise et qui est encore enfoncée : ses répétitions sont pour elle.
    held: Option<Key>,
}

impl Dictation {
    /// La barre de dictée remplace les boutons de la saisie, et l'envoi attend.
    pub fn active(&self) -> bool {
        matches!(self.phase, Phase::Listening(_) | Phase::Transcribing(_))
    }

    /// La saisie doit prendre le focus (dite une fois) : l'écoute commence ou s'annule, et le
    /// curseur montre où le texte arrivera.
    pub fn take_focus(&mut self) -> bool {
        std::mem::take(&mut self.focus)
    }

    /// Changement de discussion : ce qu'on dictait à l'autre est oublié. Une transcription
    /// déjà partie se finit : son texte revient à cette saisie, la même pour toutes.
    pub fn leave(&mut self) {
        if matches!(self.phase, Phase::Listening(_) | Phase::Checking(_)) {
            self.forget();
        }
    }

    fn cancel(&mut self) {
        self.forget();
        self.focus = true;
    }

    fn forget(&mut self) {
        self.phase = Phase::Idle;
        self.live = Live::default();
        self.revert = true;
    }

    /// Fin du texte dicté qui peut encore changer (octets de la saisie).
    pub fn tentative(&self) -> Option<Range<usize>> {
        let len = self.live.tail().len();
        self.draft.as_ref().filter(|_| len > 0 && self.active()).map(|d| d.end_range(len))
    }

    /// Raccourci Ctrl+Maj+D (`enabled` : la saisie accepte du texte), Échap et Entrée pendant
    /// une dictée. `free` : le clavier est à la saisie, pas au terminal ni à une fenêtre. Les
    /// touches prises ne sont plus vues. À appeler à chaque image du mode, même sans saisie à
    /// l'écran : c'est aussi ce qui annule l'écoute laissée par l'autre mode.
    pub fn keys(&mut self, ctx: &Context, store: &Store, input: Id, enabled: bool, free: bool) {
        if let Some(o) = ctx.data(|d| d.get_temp::<Owner>(owner_id())).filter(|o| o.input != input) {
            if let Some(c) = o.capture.upgrade() {
                c.stop(true);
            }
            ctx.data_mut(|d| d.remove::<Owner>(owner_id()));
        }
        if !free || !super::available() || ctx.memory(|m| m.top_modal_layer().is_some()) {
            return;
        }
        // Une touche tenue se répète : elle ne compte qu'une fois. Sans cela, le raccourci
        // terminerait la dictée qu'il vient de commencer, et Échap interromprait ensuite le tour.
        self.held = self.held.filter(|k| ctx.input(|i| i.key_down(*k)));
        if let Some(held) = self.held {
            let repeated = ctx.input_mut(|i| {
                let before = i.events.len();
                i.events.retain(|e| !matches!(e, Event::Key { key, pressed: true, repeat: true, .. } if *key == held));
                before != i.events.len()
            });
            // egui retire le focus à chaque Échap, avant tout le monde.
            self.focus |= repeated && held == Key::Escape;
        }
        let mut held = self.held;
        let mut take = |key: Key, pred: fn(Modifiers) -> bool| {
            let taken = ctx.input_mut(|i| {
                let before = i.events.len();
                i.events.retain(|e| !matches!(e, Event::Key { key: k, pressed: true, modifiers, .. } if *k == key && pred(*modifiers)));
                before != i.events.len()
            });
            if taken {
                held = Some(key);
            }
            taken
        };
        if (self.active() || matches!(self.phase, Phase::Checking(_))) && take(Key::Escape, |m| !m.any()) {
            self.cancel();
        }
        if ctx.memory(|m| m.has_focus(input)) {
            // Entrée ne peut pas envoyer un message dont le texte n'est pas encore là.
            if self.active() && take(Key::Enter, |m| !m.shift) {
                self.finish(ctx, store);
            }
            // La frappe reprend : le petit panneau s'efface, il ne retient pas l'envoi.
            if ctx.input(|i| i.events.iter().any(|e| matches!(e, Event::Text(_) | Event::Paste(_) | Event::Key { key: Key::Enter, pressed: true, .. }))) {
                Popup::close_id(ctx, panel_id(input));
            }
        }
        if take(Key::D, |m| m.command && m.shift && !m.alt) {
            match self.phase {
                Phase::Idle if enabled => self.start(ctx, store, input),
                Phase::Listening(_) => self.finish(ctx, store),
                _ => {}
            }
        }
        self.held = held;
    }

    fn start(&mut self, ctx: &Context, store: &Store, input: Id) {
        self.note = None;
        Popup::close_id(ctx, panel_id(input));
        if self.kept.is_some() {
            return self.tell("Votre dernière dictée n’a pas encore été transcrite.", Offer::Retry);
        }
        if store.ready() {
            self.listen(ctx, store, input);
        } else {
            store.refresh(ctx);
            self.phase = Phase::Checking(ctx.input(|i| i.time));
        }
    }

    fn listen(&mut self, ctx: &Context, store: &Store, input: Id) {
        let recorder = Recorder::start(ctx, store.device());
        ctx.data_mut(|d| d.insert_temp(owner_id(), Owner { input, capture: Arc::downgrade(&recorder.capture) }));
        self.phase = Phase::Listening(recorder);
        (self.live, self.draft, self.resume, self.skip) = (Live::default(), None, None, 0);
        self.focus = true;
        super::warm_up(ctx, store);
    }

    fn finish(&mut self, ctx: &Context, store: &Store) {
        self.transcribe(ctx, store, false);
    }

    fn transcribe(&mut self, ctx: &Context, store: &Store, lost: bool) {
        match std::mem::take(&mut self.phase) {
            Phase::Listening(recorder) => {
                self.live.hush();
                self.send(ctx, store, recorder.finish().after(self.live.from()), lost);
            }
            other => self.phase = other,
        }
    }

    fn send(&mut self, ctx: &Context, store: &Store, take: Take, lost: bool) {
        let cancel = Cancel::new();
        let (store, c, t) = (store.clone(), cancel.clone(), take.clone());
        self.phase = Phase::Transcribing(Transcription { task: Task::spawn(ctx, move || super::transcribe(&store, t, &c)), cancel, take, lost });
    }

    fn tell(&mut self, text: impl Into<String>, offer: Offer) {
        self.note = Some(Note { text: text.into(), offer });
        self.open = true;
    }

    fn tell_mic(&mut self, e: &MicError) {
        let offer = match e {
            MicError::Denied => Offer::Privacy,
            MicError::Busy | MicError::Failed(_) => Offer::Settings,
            MicError::Missing | MicError::Lost => Offer::None,
        };
        self.tell(e.message(), offer);
    }

    /// À chaque image où la saisie est à l'écran, avant de la dessiner : écrit dans `text` ce qui
    /// vient d'être compris.
    pub fn update(&mut self, ctx: &Context, store: &Store, input: Id, text: &mut String) -> Option<Written> {
        store.poll(ctx);
        if std::mem::take(&mut self.revert) {
            self.restore(ctx, input, text);
        }
        self.follow(text);
        match &mut self.phase {
            Phase::Idle => None,
            Phase::Checking(seen) => {
                let now = ctx.input(|i| i.time);
                let left = now - *seen > UNSEEN.as_secs_f64();
                *seen = now;
                if left {
                    self.phase = Phase::Idle;
                } else if !store.busy() {
                    self.phase = Phase::Idle;
                    self.checked(ctx, store, input);
                }
                None
            }
            Phase::Listening(r) => {
                r.keep_alive();
                motion::ambient(ctx);
                if r.discarded() {
                    self.forget();
                    self.revert = false;
                    self.restore(ctx, input, text);
                    return None;
                }
                let enough = r.secs() * SAMPLE_RATE as f32 >= super::MIN_SAMPLES as f32;
                match r.end() {
                    None => {
                        if self.live.step(ctx, store, r) {
                            let said = self.live.text();
                            self.draft.get_or_insert_with(|| Draft::new(ctx, input, text, self.resume.take())).write(ctx, input, text, &said);
                            return Some(Written::Partial);
                        }
                    }
                    Some(End::Failed(e)) if !enough => {
                        self.phase = Phase::Idle;
                        self.tell_mic(&e);
                    }
                    Some(end) => self.transcribe(ctx, store, matches!(end, End::Failed(_))),
                }
                None
            }
            Phase::Transcribing(t) => {
                let result = t.task.take()?;
                let (lost, take) = (t.lost, t.take.clone());
                self.phase = Phase::Idle;
                let said = self.heard(ctx, store, result, take, lost);
                self.live = Live::default();
                match said {
                    Some(said) => {
                        self.draft.take().unwrap_or_else(|| Draft::new(ctx, input, text, self.resume.take())).finish(ctx, input, text, &said);
                        Some(Written::Final)
                    }
                    None => {
                        self.restore(ctx, input, text);
                        None
                    }
                }
            }
        }
    }

    fn restore(&mut self, ctx: &Context, input: Id, text: &mut String) {
        if let Some(d) = self.draft.take() {
            d.restore(ctx, input, text);
        }
    }

    /// L'utilisateur a corrigé le texte dicté : il reste tel quel, et la suite vient après.
    fn follow(&mut self, text: &str) {
        if self.draft.as_mut().is_none_or(|d| d.follow(text)) {
            return;
        }
        self.resume = self.draft.take().and_then(|d| d.end_in(text));
        let words = self.live.freeze();
        if matches!(self.phase, Phase::Transcribing(_)) {
            self.skip = words;
        }
    }

    /// Réponse du serveur avant une première écoute.
    fn checked(&mut self, ctx: &Context, store: &Store, input: Id) {
        if let Some(e) = store.error() {
            let text = if e.status == 404 { "Ce serveur ne connaît pas la saisie vocale : mettez HectorLLM à jour.".to_owned() } else { e.message };
            return self.tell(text, Offer::None);
        }
        match store.status() {
            Some(s) if s.ready => self.listen(ctx, store, input),
            Some(s) if !s.supported => self.tell(s.reason.unwrap_or_else(|| "La saisie vocale n’est pas disponible sur cet ordinateur.".into()), Offer::None),
            _ => self.open = true,
        }
    }

    /// Fin de la dictée : tout son texte, ou rien (et pourquoi).
    fn heard(&mut self, ctx: &Context, store: &Store, result: ApiResult<Heard>, take: Take, lost: bool) -> Option<String> {
        let skip = std::mem::take(&mut self.skip);
        let said = match &result {
            Ok(Heard::Text(text)) if skip > 0 => text.split_whitespace().skip(skip).collect::<Vec<_>>().join(" "),
            Ok(Heard::Text(text)) => live::join(self.live.settled(), text),
            // Un silence à la fin : ce qui était à l'écran suffit.
            Ok(_) => self.live.text(),
            // Le reste se transcrira à nouveau : seules les phrases figées sont sûres.
            Err(_) => self.live.settled().to_owned(),
        };
        let understood = !said.is_empty() || skip > 0;
        match result {
            Ok(_) if understood => {
                if lost {
                    self.tell("Le micro a été débranché. Ce qu’il avait entendu a été gardé.", Offer::None);
                }
                Some(said)
            }
            Ok(Heard::Text(_)) => None,
            Ok(Heard::Nothing) => {
                self.tell("Aucune parole reconnue. Parlez plus près du micro, puis réessayez.", Offer::Settings);
                None
            }
            Ok(Heard::Silence) => {
                self.tell("Le micro n’a transmis aucun son. Vérifiez qu’il n’est pas coupé, ou choisissez-en un autre.", Offer::Settings);
                None
            }
            Err(e) => {
                self.kept = Some(take);
                if e.data.as_ref().is_some_and(|d| d.str_of("code") == "not_installed") {
                    // Modèle supprimé entre-temps : le panneau d'installation revient.
                    store.refresh(ctx);
                    self.open = true;
                } else {
                    self.tell(e.message, Offer::Retry);
                }
                Some(said).filter(|s| !s.is_empty())
            }
        }
    }

    /// Bouton micro et son petit panneau. Vrai si l'utilisateur veut les réglages de la voix.
    pub fn button(&mut self, ui: &mut Ui, store: &Store, input: Id, enabled: bool) -> bool {
        let checking = matches!(self.phase, Phase::Checking(_));
        let id = panel_id(input);
        let ctx = ui.ctx().clone();
        let shown = Popup::is_id_open(&ctx, id);
        // Un autre modèle qui s'installe n'empêche pas de dicter avec celui qui est prêt.
        let installing = store.installing() && !store.ready();
        let (tip, dot) = match (installing, self.kept.is_some()) {
            (true, _) => ("Saisie vocale : installation en cours", Some(*ACCENT_HOVER)),
            (_, true) => ("Dictée à transcrire", Some(*WAIT_TEXT)),
            _ => ("Dicter (Ctrl+Maj+D)", None),
        };
        let resp = if checking {
            let (rect, resp) = ui.allocate_exact_size(vec2(MIC_SIZE, MIC_SIZE), Sense::hover());
            resp.widget_info(|| WidgetInfo::labeled(Role::Button, false, "Dicter"));
            motion::paint_spinner(ui.painter(), rect.center(), 7.0, *TEXT_DIM, motion::now(&ctx));
            motion::ambient(&ctx);
            resp
        } else {
            IconBtn::new("mic", tip).label("Dicter").size(MIC_SIZE, 17.0).enabled(enabled).active(shown).dot(dot, INPUT_BG).show(ui)
        };
        if resp.clicked() {
            if shown {
                Popup::close_id(&ctx, id);
            } else if installing {
                self.open = true;
            } else {
                self.start(&ctx, store, input);
            }
        }
        if std::mem::take(&mut self.open) {
            Popup::open_id(&ctx, id);
        }
        let mut settings = false;
        let panel = Popup::from_response(&resp)
            .id(id)
            .open_memory(None)
            .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
            .align(RectAlign::TOP_END)
            .gap(8.0)
            .width(PANEL_WIDTH + 28.0)
            .frame(widgets::popup_frame().inner_margin(14))
            .accessible_name("Saisie vocale")
            .show(|ui| {
                ui.set_width(PANEL_WIDTH);
                ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
                match self.note.as_ref().map(|n| (n.text.clone(), n.offer)) {
                    Some((text, offer)) => settings = self.note_panel(ui, store, &text, offer),
                    None => self.install_panel(ui, store, input),
                }
            });
        if panel.is_none() {
            self.note = None;
        }
        settings
    }

    fn note_panel(&mut self, ui: &mut Ui, store: &Store, text: &str, offer: Offer) -> bool {
        ui.horizontal_top(|ui| {
            icons::show(ui, "alert", 16.0, WAIT_TEXT);
            wrapped(ui, text, 13.5, *TEXT);
        });
        let (label, settings) = match offer {
            Offer::None => return false,
            Offer::Settings => ("Réglages de la voix", true),
            Offer::Privacy => ("Ouvrir les paramètres de Windows", false),
            Offer::Retry => {
                self.retry_buttons(ui, store);
                return false;
            }
        };
        let clicked = Btn::ghost(label).small().show(ui).clicked();
        if clicked {
            if !settings {
                super::open_privacy_settings(ui.ctx());
            }
            ui.close();
        }
        clicked && settings
    }

    fn retry_buttons(&mut self, ui: &mut Ui, store: &Store) {
        ui.horizontal(|ui| {
            if Btn::primary("Transcrire à nouveau").small().show(ui).clicked() {
                if let Some(take) = self.kept.take() {
                    self.send(ui.ctx(), store, take, false);
                }
                ui.close();
            }
            if Btn::ghost("Jeter la dictée").small().show(ui).clicked() {
                self.kept = None;
                ui.close();
            }
        });
    }

    /// Première utilisation : ce que c'est, le choix du modèle, puis l'avancement.
    fn install_panel(&mut self, ui: &mut Ui, store: &Store, input: Id) {
        ui.label(RichText::new("Saisie vocale").font(strong(14.5)).color(TEXT));
        let Some(s) = store.status() else {
            widgets::spinner(ui, 16.0);
            return;
        };
        if s.ready {
            wrapped(ui, "C’est prêt. Le texte dicté arrive dans la saisie, à la place du curseur ; il n’est jamais envoyé tout seul.", 13.0, *TEXT_DIM);
            if Btn::primary("Commencer à dicter").icon("mic").small().show(ui).clicked() {
                let ctx = ui.ctx().clone();
                ui.close();
                self.start(&ctx, store, input);
            }
            return;
        }
        wrapped(ui, "Parlez, HectorLLM écrit. Tout reste sur votre ordinateur : votre voix n’est envoyée à aucun service en ligne.", 13.0, *TEXT_DIM);
        if let Some(d) = s.download.as_ref().filter(|d| d.busy()) {
            progress(ui, &s, d, PANEL_WIDTH);
            if Btn::ghost("Annuler l’installation").small().show(ui).clicked() {
                store.cancel_install(ui.ctx());
            }
            return;
        }
        let choice = self.choice.clone().filter(|c| s.find(c).is_some()).unwrap_or_else(|| s.model.clone());
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.y = 6.0;
            for m in &s.models {
                let title = model_title(m.label.as_str(), m.size, m.lightest);
                if widgets::choice_card(ui, m.id == choice, None, &title, &m.description).clicked() {
                    self.choice = Some(m.id.clone());
                }
            }
        });
        let error = s.download.as_ref().and_then(|d| d.error.clone()).or_else(|| store.error().map(|e| e.message));
        if let Some(e) = &error {
            ui.horizontal_top(|ui| {
                icons::show(ui, "alert", 15.0, DANGER);
                wrapped(ui, e, 12.5, *DANGER);
            });
        }
        ui.horizontal(|ui| {
            let todo = s.to_download(&choice);
            let installed = s.engine_installed && s.find(&choice).is_some_and(|m| m.installed);
            let label = if installed { "Utiliser ce modèle".to_owned() } else { format!("Installer ({})", format_bytes(todo)) };
            if Btn::primary(&label).small().enabled(!store.busy() && !choice.is_empty()).show(ui).clicked() {
                if installed { store.choose_model(ui.ctx(), &choice) } else { store.install_model(ui.ctx(), &choice) }
            }
            if Btn::ghost("Annuler").small().show(ui).clicked() {
                ui.close();
            }
        });
    }

    /// Barre de dictée, à la place des boutons de la saisie : annuler, ce que le micro entend,
    /// durée, terminer. Elle a leur hauteur : la saisie ne bouge pas.
    pub fn bar(&mut self, ui: &mut Ui, store: &Store, input: Id, width: f32) {
        let ctx = ui.ctx().clone();
        let mut finish = false;
        let mut cancel = false;
        ui.allocate_ui_with_layout(vec2(width, SEND_SIZE.y), Layout::left_to_right(Align::Center), |ui| {
            ui.set_opacity(motion::firm(motion::appear(&ctx, input.with("voice-bar"), 0.0, motion::BASE)).clamp(0.0, 1.0));
            ui.spacing_mut().item_spacing.x = 8.0;
            cancel = IconBtn::new("x", "Annuler la dictée (Échap)").label("Annuler la dictée").size(MIC_SIZE, 17.0).show(ui).clicked();
            match &self.phase {
                Phase::Listening(r) => {
                    let secs = r.secs();
                    let time = clock(secs);
                    let color = if secs >= super::MAX_SECS as f32 - LAST_SECS { *DANGER_TEXT } else { *TEXT_DIM };
                    let time_w = ui.fonts_mut(|f| f.layout_no_wrap("00:00".into(), body(13.0), color)).size().x;
                    let room = (ui.available_width() - time_w - SEND_SIZE.x - 16.0).max(24.0);
                    if r.opening() {
                        waiting(ui, "Ouverture du micro…", room);
                    } else {
                        level_bars(ui, r, vec2(room, SEND_SIZE.y - 8.0));
                    }
                    let (rect, resp) = ui.allocate_exact_size(vec2(time_w, SEND_SIZE.y), Sense::hover());
                    let label = format!("Dictée en cours, {time}");
                    resp.widget_info(|| WidgetInfo::labeled(Role::Label, true, &label));
                    resp.on_hover_text("Dix minutes au plus : la dictée s’arrête alors d’elle-même et se transcrit.");
                    ui.painter().text(pos2(rect.right(), rect.center().y), egui::Align2::RIGHT_CENTER, time, body(13.0), color);
                    finish = widgets::send_button(ui, "check", "Terminer la dictée", "Terminer et transcrire (Ctrl+Maj+D)", true).clicked();
                }
                _ => {
                    widgets::spinner(ui, 16.0);
                    waiting(ui, "Transcription…", ui.available_width());
                }
            }
        });
        if cancel {
            self.cancel();
        } else if finish {
            self.focus = true;
            self.finish(&ctx, store);
        }
    }
}

/// Mise en page de la saisie pendant la dictée : la fin qui peut encore changer (`tentative`) est
/// plus pâle. Le reste est identique à celle d'egui, pour que rien ne bouge.
pub fn layout(ui: &Ui, text: &str, tentative: &Range<usize>, font: &FontId, width: f32) -> Arc<Galley> {
    let line_height = Some(ui.fonts_mut(|f| f.row_height(font)));
    let mut job = LayoutJob { keep_trailing_whitespace: true, ..LayoutJob::default() };
    job.wrap.max_width = width;
    let mut add = |part: &str, color: Color32| {
        if !part.is_empty() {
            job.append(part, 0.0, TextFormat { line_height, ..TextFormat::simple(font.clone(), color) });
        }
    };
    // Une frappe de cette image a pu décaler le texte.
    match (text.get(..tentative.start), text.get(tentative.clone()), text.get(tentative.end..)) {
        (Some(before), Some(changing), Some(after)) => {
            add(before, *TEXT);
            add(changing, *TEXT_DIM);
            add(after, *TEXT);
        }
        _ => add(text, *TEXT),
    }
    ui.fonts_mut(|f| f.layout_job(job))
}

fn panel_id(input: Id) -> Id {
    input.with("voice-panel")
}

/// Titre d'un modèle : nom, taille, et « le plus léger » pour celui proposé par défaut.
pub fn model_title(label: &str, size: u64, lightest: bool) -> String {
    format!("{label} · {}{}", format_bytes(size), if lightest { " · le plus léger" } else { "" })
}

fn wrapped(ui: &mut Ui, text: &str, size: f32, color: Color32) {
    let w = ui.available_width();
    ui.allocate_ui_with_layout(vec2(w, 0.0), Layout::top_down(Align::Min), |ui| {
        ui.add(Label::new(RichText::new(text).size(size).color(color).line_height(Some((size * 1.45).round()))).wrap());
    });
}

/// Libellé d'attente, sur une ligne.
fn waiting(ui: &mut Ui, text: &str, width: f32) {
    let (rect, resp) = ui.allocate_exact_size(vec2(width, SEND_SIZE.y), Sense::hover());
    resp.widget_info(|| WidgetInfo::labeled(Role::Label, true, text));
    let g = motion::shimmer(ui, text, body(13.0), TEXT_DIM, TEXT, 1.8);
    ui.painter_at(rect).galley(pos2(rect.left(), rect.center().y - g.size().y / 2.0), g, *TEXT_DIM);
}

/// « 0:07 », « 10:00 ».
fn clock(secs: f32) -> String {
    let s = secs.max(0.0) as u32;
    format!("{}:{:02}", s / 60, s % 60)
}

/// Ce que le micro entend : une barre toutes les 50 ms, la plus récente à droite.
pub fn level_bars(ui: &mut Ui, recorder: &Recorder, size: egui::Vec2) {
    const STEP: f32 = 5.0;
    const WIDTH: f32 = 3.0;
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let n = (rect.width() / STEP).floor() as usize + 1;
    let (levels, partial) = recorder.levels(n);
    let shift = if motion::enabled() { partial * STEP } else { 0.0 };
    let p = ui.painter_at(rect);
    for i in 0..n {
        let x = rect.right() - WIDTH / 2.0 - i as f32 * STEP - shift;
        let level = levels.len().checked_sub(i + 1).map(|k| super::loudness(levels[k]));
        let h = WIDTH + level.unwrap_or(0.0) * (rect.height() - WIDTH);
        // Les plus anciennes s'effacent vers la gauche.
        let fade = ((x - rect.left()) / 40.0).clamp(0.0, 1.0);
        let color = if level.is_some() { motion::mix(MUTED, ACCENT_HOVER, (level.unwrap_or(0.0) * 3.0).min(1.0)) } else { MUTED.gamma_multiply(0.4) };
        p.rect_filled(Rect::from_center_size(pos2(x, rect.center().y), vec2(WIDTH, h)), CornerRadius::same(1), color.gamma_multiply(fade));
    }
}

/// Avancement d'une installation : ce qui se fait, et une barre.
pub fn progress(ui: &mut Ui, status: &Status, d: &Download, width: f32) {
    let name = status.find(&d.model).map_or("la reconnaissance vocale", |m| m.label.as_str());
    let text = match d.state {
        DownloadState::Downloading if d.total > 0 => format!("Téléchargement de {name}… {} sur {}", format_bytes(d.received), format_bytes(d.total)),
        DownloadState::Downloading => format!("Téléchargement de {name}…"),
        DownloadState::Verifying => "Vérification du fichier…".to_owned(),
        DownloadState::Extracting => "Mise en place…".to_owned(),
        DownloadState::Error => return,
    };
    ui.label(RichText::new(&text).size(13.0).color(TEXT));
    let (rect, resp) = ui.allocate_exact_size(vec2(width, 6.0), Sense::hover());
    let value = d.progress();
    resp.widget_info(|| WidgetInfo::labeled(Role::ProgressIndicator, true, &text));
    let p = ui.painter();
    p.rect_filled(rect, 3.0, *BG_ELEV_2);
    let bar = match value {
        Some(v) => Rect::from_min_size(rect.min, vec2((rect.width() * v).max(6.0), rect.height())),
        None => {
            motion::ambient(ui.ctx());
            let x = ((motion::now(ui.ctx()) * 0.8).fract() as f32) * (rect.width() + 90.0) - 90.0;
            Rect::from_min_size(pos2(rect.left() + x, rect.top()), vec2(90.0, rect.height())).intersect(rect)
        }
    };
    p.rect_filled(bar, 3.0, *ACCENT);
    p.rect_stroke(rect, 3.0, Stroke::new(1.0, BORDER), StrokeKind::Inside);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_clock_reads_like_a_clock() {
        assert_eq!((clock(0.0), clock(7.9), clock(65.0), clock(600.0)), ("0:00".into(), "0:07".into(), "1:05".into(), "10:00".into()));
    }

    #[test]
    fn leaving_a_conversation_drops_what_was_being_said() {
        let capture = Arc::new(Capture::default());
        let mut d = Dictation { phase: Phase::Listening(Recorder { capture: capture.clone() }), ..Default::default() };
        assert!(d.active());
        d.leave();
        assert!(!d.active() && !capture.running());
        // Une transcription déjà partie continue.
        let cancel = Cancel::new();
        d.phase = Phase::Transcribing(Transcription { task: Task::ready(Ok(Heard::Text("oui".into()))), cancel: cancel.clone(), take: Take { capture: Arc::default(), from: 0 }, lost: false });
        d.leave();
        assert!(d.active() && !cancel.is_cancelled());
        drop(d);
        assert!(cancel.is_cancelled(), "saisie disparue : le moteur s'arrête");
    }
}
