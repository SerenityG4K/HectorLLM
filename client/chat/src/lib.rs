//! Mode Chat (reprise d'`App.jsx` côté chat) : barre latérale (projets,
//! discussions et leur recherche, tâches planifiées), fil de messages, saisie avec le
//! modèle actif et son menu (`hector_core::model_menu`) et le menu rapide des outils,
//! bandeaux d'erreur et de discussion clôturée ; choix automatique du premier modèle,
//! taille de contexte du modèle actif, raisonnement de la discussion (niveau, conservation ;
//! dernier choix repris par les nouvelles discussions), mémoire automatique et notifications
//! des tâches planifiées.

mod action;
mod bar;
mod browser_pane;
mod chips;
mod composer;
mod files;
mod format;
mod header;
mod images;
mod memory;
mod messages;
mod meter;
mod model;
mod paint;
mod project_modal;
mod reasoning;
mod schedules;
mod search;
mod sidebar;
mod store;
mod stream;
mod think;
mod tools;
mod tools_menu;
mod widgets;

use std::collections::VecDeque;
use std::time::Instant;

use egui::{Frame, Margin, RichText, Ui};
use hector_browser::Browser;
use hector_code_model::{ModelCatalog, ModelsStatus};
use hector_core::buddy;
use hector_core::context_watch::ContextWatch;
use hector_core::mentions::{self, Mention, Prepared};
use hector_core::model_menu::{self, MenuOut, MenuView, ModelMenu, ReasoningView};
use hector_core::reasoning::{Cache as ReasoningCache, Pick, Scope, Setting};
use hector_core::theme::*;
use hector_core::widgets::{self as w, Tone};
use hector_core::{JsonExt, Request, SettingsTab, Shared, Task, api::enc, task};
use serde_json::{Value, json};

use action::Action;
use composer::Composer;
use memory::AutoMemory;
use messages::{ListState, ListView};
use project_modal::{Outcome, ProjectModal};
use schedules::{Run, RunWatcher, SchedulesPanel};
use sidebar::{SideAction, SidebarState, SidebarView};
use store::ChatStore;
use tools_menu::ToolsMenu;

/// Texte du bandeau d'une discussion clôturée.
pub const CLOSED_TEXT: &str = "Cette conversation est clôturée. Son historique est conservé ; créez une branche depuis un message pour poursuivre.";

/// Clé (fournisseur, modèle).

/// Encarts d'exécution gardés dans la barre latérale.
const MAX_NOTICES: usize = 3;

/// État et interface du mode Chat.
pub struct ChatMode {
    store: ChatStore,
    sidebar: SidebarState,
    list: ListState,
    composer: Composer,
    host: widgets::Host,
    project_modal: Option<ProjectModal>,
    tools_menu: ToolsMenu,
    /// Fenêtre des tâches planifiées (ouverte depuis la barre latérale).
    schedules: Option<SchedulesPanel>,
    /// Relève des exécutions terminées (notifications).
    runs: RunWatcher,
    /// Exécutions signalées dans la barre latérale, les plus récentes d'abord.
    notices: Vec<Run>,
    auto: AutoMemory,
    /// Fournisseur pour lequel on a déjà cherché un premier modèle.
    model_attempt: Option<String>,
    model_task: Option<Task<Option<String>>>,
    /// Fenêtre de contexte du modèle actif (compteur de jetons).
    context: ContextWatch,
    context_len: Option<i64>,
    /// Menu des modèles, ouvert contre son bouton sous la saisie.
    model_menu: Option<ModelMenu>,
    model_anchor: egui::Rect,
    /// Fournisseurs et modèles qu'il propose, lus à son ouverture.
    catalog: ModelCatalog,
    catalog_rev: u64,
    /// Discussion affichée à l'image précédente (pour repartir en bas du fil).
    last_active: Option<String>,
    view_key: u64,
    fonts_fingerprint: usize,
    /// Envois en attente de la capture des fenêtres mentionnées (partent dans l'ordre).
    captures: VecDeque<PendingSend>,
    /// Niveaux de raisonnement proposés par modèle.
    reasoning: ReasoningCache,
    /// Révision des fournisseurs pour laquelle ces niveaux ont été lus.
    reasoning_rev: Option<u64>,
    /// La dernière réponse a été arrêtée par l'utilisateur.
    stopped: bool,
}

/// Envoi qui attend la capture des fenêtres mentionnées.
struct PendingSend {
    text: String,
    attachments: Vec<model::Attachment>,
    mentions: Vec<Mention>,
    task: Task<files::ChatPrepared>,
}

impl ChatMode {
    pub fn new(shared: &mut Shared) -> Self {
        let mut store = ChatStore::new(shared.api.clone(), &shared.ctx);
        store.start();
        let runs = RunWatcher::start(shared.api.clone(), &shared.ctx);
        ChatMode {
            store,
            sidebar: SidebarState::default(),
            list: ListState::default(),
            composer: Composer::default(),
            host: widgets::Host::default(),
            project_modal: None,
            tools_menu: ToolsMenu::default(),
            schedules: None,
            runs,
            notices: Vec::new(),
            auto: AutoMemory::new(Instant::now()),
            model_attempt: None,
            model_task: None,
            context: ContextWatch::default(),
            context_len: None,
            model_menu: None,
            model_anchor: egui::Rect::NOTHING,
            catalog: ModelCatalog::new(shared.api.clone(), &shared.ctx),
            catalog_rev: shared.providers.revision,
            last_active: None,
            view_key: 0,
            fonts_fingerprint: 0,
            captures: VecDeque::new(),
            reasoning: ReasoningCache::new(Scope::Chat),
            reasoning_rev: None,
            stopped: false,
        }
    }

    /// Une réponse est-elle en cours de génération, dans n'importe quelle discussion ?
    pub fn is_streaming(&self) -> bool {
        self.store.any_streaming()
    }

    /// Dessine le mode Chat dans toute la fenêtre. `browser` : le navigateur intégré de la
    /// coquille (un navigateur par discussion : session « chat-<id> »), absent tant qu'il n'est
    /// pas créé.
    pub fn ui(&mut self, ui: &mut Ui, shared: &mut Shared, mut browser: Option<&mut Browser>) {
        self.store.drain();
        self.schedule_runs(shared);
        self.sync_model(shared);
        self.auto_memory(shared);
        if let Some(p) = self.store.edit_project.take() {
            self.project_modal = Some(ProjectModal::new(&p));
        }
        if self.store.active_id != self.last_active {
            let first = self.last_active.is_none();
            self.last_active = self.store.active_id.clone();
            self.view_key += 1;
            // Ce qu'on dictait à l'autre discussion ne va pas dans celle-ci. Au lancement, il n'y
            // en avait pas : on a pu commencer à dicter avant que la liste arrive.
            if !first {
                self.composer.dictation.leave();
            }
        }
        self.load_fonts(shared);

        let (provider, model) = shared.active_model();
        self.store.active_model = provider.clone().zip(model.clone());
        let user_name = shared.user_name();
        let mut actions: Vec<Action> = Vec::new();
        self.sync_reasoning(shared, provider.as_deref(), model.as_deref());

        // --- Dictée au clavier, avant ce qui lit Échap ou Entrée ---
        let closed = self.store.active().is_some_and(|c| c.is_closed());
        self.composer.dictation.keys(ui.ctx(), &shared.speech, composer::input_id(), provider.is_some() && model.is_some() && !closed, true);

        // --- Barre latérale ---
        shared.update.set_unsent(false, !self.composer.text.trim().is_empty());
        let side = egui::Panel::left("chat-sidebar")
            .exact_size(SIDEBAR_WIDTH)
            .resizable(false)
            .frame(Frame::new().fill(*BG_ELEV))
            .show(ui, |ui| {
                let busy = self.store.streaming_ids();
                let view = SidebarView {
                    projects: &self.store.projects,
                    conversations: &self.store.conversations,
                    active: self.store.active_id.as_deref(),
                    user_name: &user_name,
                    streaming: &busy,
                    runs: &self.notices,
                    covered: self.model_menu.is_some(),
                };
                self.sidebar.show(ui, shared, &view)
            })
            .inner;

        // --- Navigateur de la discussion ouverte (colonne de droite) ---
        if let Some(b) = browser.as_deref_mut() {
            let session = self.store.active_id.as_deref().map(browser_pane::session_of);
            b.set_session(session.as_deref());
            if b.is_open() {
                browser_pane::column(ui, b);
            }
        }
        let (browser_open, browser_busy) = browser.as_deref().map(|b| (b.is_open(), b.busy())).unwrap_or((false, false));
        let mut toggle_browser = false;

        // --- Zone principale ---
        let active = self.store.active().cloned();
        let closed = active.as_ref().is_some_and(|c| c.is_closed());
        // Chaque discussion répond pour son compte : seule celle qui est ouverte décide
        // de l'aspect de la saisie et des actions de ses messages.
        let streaming = self.store.active_streaming();
        let active_conv = self.store.active_id.clone().unwrap_or_default();
        let can_send = provider.is_some() && model.is_some();
        let project_name = active.as_ref().and_then(|c| c.project()).and_then(|p| self.store.project(p)).map(|p| p.name.clone());
        let tokens = active.as_ref().and_then(|c| c.token_count).unwrap_or(0);
        let context_len = self.context_len;
        let mut composer_out = composer::Out::default();
        // Raisonnement : celui de la discussion ouverte, sinon le dernier choix (prochaine discussion).
        let r_current = active.as_ref().map(model::Conversation::reasoning_setting).unwrap_or_else(|| self.store.new_reasoning.clone());
        let r_options = self.reasoning.options(provider.as_deref(), model.as_deref());
        let r_bar = bar::Reasoning {
            options: r_options.as_ref(),
            current: &r_current,
            level_label: self.reasoning.level_label(provider.as_deref(), model.as_deref(), &r_current.level),
            preserve_label: self.reasoning.preserve_label(provider.as_deref(), model.as_deref(), &r_current.preserve),
            has_conversation: active.is_some(),
        };
        let menu_open = self.model_menu.is_some();
        let mut bar_out = bar::Out::default();
        egui::CentralPanel::no_frame().frame(Frame::new().fill(*BG)).show(ui, |ui| {
            buddy::snow::fall(ui);
            // En-tête : seulement pour une discussion rattachée à un projet (badge).
            if let Some(name) = &project_name {
                egui::Panel::top("chat-header").resizable(false).frame(Frame::new().fill(*BG_ELEV).inner_margin(Margin::symmetric(18, 12))).show(ui, |ui| {
                    header::show(ui, name);
                });
            }
            egui::Panel::bottom("chat-composer").resizable(false).show_separator_line(false).frame(Frame::NONE).show(ui, |ui| {
                let tools_menu = &mut self.tools_menu;
                let api = shared.api.clone();
                let voice = shared.speech.clone();
                let info = bar::model_info(shared);
                let has_browser = browser.is_some();
                let toggle = &mut toggle_browser;
                let tools = |ui: &mut Ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        tools_menu.show(ui, shared);
                        if has_browser && browser_pane::button(ui, browser_open, browser_busy).clicked() {
                            *toggle = true;
                        }
                    });
                };
                let footer = |ui: &mut Ui| bar_out = bar::show(ui, &info, menu_open, &r_bar, tokens, context_len);
                let queue = self.store.queued(&active_conv);
                let scene = buddy_scene(&self.store, streaming, !can_send || closed, self.stopped);
                composer_out = self.composer.show(ui, !can_send || closed, streaming, queue, tools, footer, &mut self.host.images, &api, &voice, &scene);
            });
            if self.store.error.is_some() || closed {
                egui::Panel::bottom("chat-banners").resizable(false).show_separator_line(false).frame(Frame::NONE).show(ui, |ui| {
                    self.banners(ui, closed);
                });
            }
            egui::CentralPanel::no_frame().show(ui, |ui| {
                let conv_id = self.store.active_id.clone().unwrap_or_default();
                let shown_model = active.as_ref().and_then(|c| c.model.clone()).or_else(|| model.clone());
                let view = ListView {
                    messages: self.store.active_messages(),
                    has_conversation: active.is_some(),
                    conversation_id: &conv_id,
                    user_name: &user_name,
                    model: shown_model.as_deref(),
                    streaming,
                    can_send,
                    closed,
                    view_key: self.view_key,
                    summary: self.store.summary(&conv_id),
                    reading_summary: self.store.reading_summary(&conv_id),
                    summarizing: self.store.is_summarizing(&conv_id),
                };
                let api = self.store.api().clone();
                self.list.show(ui, &view, &api, &mut self.host, &mut actions);
            });
        });

        // --- Menu des modèles ---
        if bar_out.model_rect.is_positive() {
            self.model_anchor = bar_out.model_rect;
        }
        if bar_out.toggle_menu {
            self.model_menu = if menu_open { None } else { Some(ModelMenu::new("")) };
            if !menu_open {
                self.catalog.load_all(false);
            }
        }
        let reasoning = ReasoningView { options: r_options.as_ref(), current: &r_current };
        let picked = self.model_menu(shared, streaming, model.is_some().then_some(reasoning));

        // --- Fenêtre « Projet » ---
        if let Some(modal) = self.project_modal.as_mut() {
            if let Some(outcome) = modal.show(ui.ctx()) {
                let id = modal.id.clone();
                self.project_modal = None;
                match outcome {
                    Outcome::Save { name, context } => self.store.update_project(&id, &name, &context),
                    Outcome::Delete => self.store.delete_project(&id),
                    Outcome::Close => {}
                }
            }
        }

        // --- Fenêtre « Tâches planifiées » ---
        if let Some(panel) = self.schedules.as_mut() {
            let out = panel.show(ui.ctx(), shared);
            if out.started {
                self.runs.nudge();
            }
            if let Some(conv) = out.open_conversation {
                self.schedules = None;
                self.store.open(&conv);
            } else if out.close {
                self.schedules = None;
            }
        }

        // --- Demandes de l'utilisateur ---
        if toggle_browser && let Some(b) = browser.as_deref_mut() {
            b.toggle();
        }
        if bar_out.reasoning.opened || (bar_out.toggle_menu && !menu_open) {
            // Niveaux relus si la première lecture avait échoué (liste de secours).
            self.reasoning.request(&shared.ctx, &shared.api, provider.as_deref(), model.as_deref(), true);
        }
        if let Some(pick) = bar_out.reasoning.pick.or(picked) {
            self.pick_reasoning(pick, &r_current, active.as_ref().map(|c| c.id.clone()), shared);
        }
        for a in side {
            match a {
                SideAction::Select(id) => self.store.select(&id),
                SideAction::NewDiscussion => self.store.create(None),
                SideAction::NewInProject(p) => self.store.create(Some(p)),
                SideAction::Rename(id, t) => self.store.rename(&id, &t),
                SideAction::Delete(id) => self.store.delete(&id),
                SideAction::TogglePin(id) => self.store.toggle_pin(&id),
                SideAction::NewProject => self.store.create_project(),
                SideAction::EditProject(id) => {
                    if let Some(p) = self.store.project(&id) {
                        self.project_modal = Some(ProjectModal::new(p));
                    }
                }
                SideAction::OpenSettings => shared.request(Request::OpenSettings(SettingsTab::Providers)),
                SideAction::OpenSchedules => {
                    if self.schedules.is_none() {
                        self.schedules = Some(SchedulesPanel::new(shared));
                    }
                }
                SideAction::OpenRun { run, conversation } => {
                    self.notices.retain(|r| r.id != run);
                    self.store.open(&conversation);
                }
                SideAction::DismissRun(run) => self.notices.retain(|r| r.id != run),
                SideAction::OpenFound { conversation, message } => {
                    // Relue si elle a changé ailleurs depuis son dernier affichage.
                    let known = message.as_ref().is_none_or(|m| self.store.has_message(&conversation, m));
                    self.store.select(&conversation);
                    if !known {
                        self.store.refresh(&conversation);
                    }
                    if let Some(m) = message {
                        self.list.go_to(&conversation, &m);
                    }
                }
            }
        }
        if composer_out.voice_settings {
            shared.request(Request::OpenSettings(SettingsTab::Voice));
        }
        if streaming {
            self.stopped = false;
        }
        if composer_out.stop {
            self.stopped = true;
            // « Stop » n'envoie pas la suite : la file revient dans la saisie.
            let dropped = self.store.stop();
            if !dropped.is_empty() {
                self.composer.take_back(store::join(dropped));
            }
        }
        if let Some(id) = composer_out.push_queued {
            self.store.push_queued(&active_conv, &id);
        }
        if let Some(id) = composer_out.remove_queued {
            if let Some(out) = self.store.remove_queued(&active_conv, &id) {
                self.composer.take_back(out);
            }
        }
        if let Some((text, atts)) = composer_out.send {
            self.send_typed(shared, text, atts, composer_out.mentions);
        }
        self.poll_captures(shared);
        for a in actions {
            let (p, m) = shared.active_model();
            match a {
                Action::Send(text) => self.send(shared, &text, Vec::new(), Vec::new()),
                Action::Regenerate(id) => self.store.regenerate(&id, p.as_deref(), m.as_deref()),
                Action::Edit(id, content) => self.store.edit(&id, &content, p.as_deref(), m.as_deref()),
                Action::Fork(id) => self.store.fork(&id),
                Action::DeleteMessage(id) => self.store.delete_message(&id),
                Action::Quote(excerpt) => self.composer.quote(&excerpt),
                Action::Refresh(conv) => self.store.refresh(&conv),
                Action::ReadSummary => self.store.read_summary(&active_conv),
            }
        }
    }

    /// Menu des modèles. Le modèle choisi devient le modèle actif : il répond dès le prochain
    /// message, dans la discussion ouverte comme dans les suivantes. Renvoie le raisonnement
    /// choisi sous la liste.
    fn model_menu(&mut self, shared: &mut Shared, streaming: bool, reasoning: Option<ReasoningView<'_>>) -> Option<Pick> {
        self.catalog.poll();
        self.catalog.take_completed();
        if self.catalog_rev != shared.providers.revision {
            self.catalog_rev = shared.providers.revision;
            // Jamais ouvert : rien à relire.
            if self.catalog.providers_loaded() {
                self.catalog.invalidate();
            }
            if self.model_menu.is_some() {
                self.catalog.load_all(false);
            }
        }
        let menu = self.model_menu.as_mut()?;
        let (provider, model) = shared.active_model();
        let sources = sources(&self.catalog);
        let view = MenuView {
            title: "Choisir le modèle de la discussion",
            sources: &sources,
            loaded: self.catalog.providers_loaded(),
            error: self.catalog.providers_error(),
            current: model_menu::Current { provider_id: provider.as_deref(), model: model.as_deref(), is_default: false },
            filter: true,
            reasoning,
            cloud_tip: "Fournisseur cloud : vos messages quittent la machine.",
            foot: if streaming { "Le nouveau modèle répondra à partir du prochain message." } else { "Vaut pour cette discussion et les suivantes." },
        };
        match menu.show(&shared.ctx.clone(), self.model_anchor, &view)? {
            MenuOut::Close => self.model_menu = None,
            MenuOut::Select { provider_id, model } => {
                self.model_menu = None;
                shared.save_settings(json!({ "activeProviderId": provider_id, "activeModel": model }));
            }
            MenuOut::Refresh => {
                self.catalog.load_all(true);
            }
            MenuOut::Retry(id) => self.catalog.load_models(&id, true),
            MenuOut::OpenSettings => {
                self.model_menu = None;
                shared.request(Request::OpenSettings(SettingsTab::Providers));
            }
            MenuOut::Reasoning(pick) => return Some(pick),
        }
        None
    }

    /// Niveaux du modèle actif, lus à la demande (relus si les fournisseurs changent) ;
    /// dernier choix de l'utilisateur pour les discussions créées.
    fn sync_reasoning(&mut self, shared: &Shared, provider: Option<&str>, model: Option<&str>) {
        if self.reasoning_rev != Some(shared.providers.revision) {
            if self.reasoning_rev.is_some() {
                self.reasoning.invalidate();
            }
            self.reasoning_rev = Some(shared.providers.revision);
        }
        self.reasoning.poll();
        self.reasoning.request(&shared.ctx, &shared.api, provider, model, false);
        self.store.new_reasoning = Setting::load(&shared.prefs, Scope::Chat);
    }

    /// Choix du sélecteur : enregistré pour la discussion ouverte et retenu pour les
    /// prochaines (dernier choix de l'utilisateur).
    fn pick_reasoning(&mut self, pick: Pick, current: &Setting, conversation: Option<String>, shared: &mut Shared) {
        let next = current.with(&pick);
        next.save(&mut shared.prefs, Scope::Chat);
        self.store.new_reasoning = next;
        if let Some(id) = conversation {
            self.store.set_reasoning(&id, &pick);
        }
    }

    /// Saisie envoyée. D'abord, sur un fil de travail, les fenêtres mentionnées sont capturées,
    /// les fichiers mentionnés envoyés au serveur et les dossiers mentionnés listés : le chat
    /// ne laisse jamais le serveur lire un disque.
    fn send_typed(&mut self, shared: &Shared, text: String, attachments: Vec<model::Attachment>, list: Vec<Mention>) {
        if files::needs_work(&list) || !self.captures.is_empty() {
            let (for_task, api) = (list.clone(), shared.api.clone());
            let task = Task::spawn(&shared.ctx, move || files::prepare(&api, &for_task));
            self.captures.push_back(PendingSend { text, attachments, mentions: list, task });
        } else {
            let prepared = files::ChatPrepared { prepared: mentions::prepare(&list), files: Vec::new() };
            self.send_prepared(shared, text, attachments, prepared);
        }
    }

    /// Envois dont la capture des fenêtres est finie, dans l'ordre.
    fn poll_captures(&mut self, shared: &Shared) {
        while let Some(front) = self.captures.front_mut() {
            let prepared = match front.task.take() {
                Some(p) => p,
                None if front.task.is_pending() => break,
                // Fil de préparation interrompu : envoi sans les captures ni les fichiers.
                None => files::ChatPrepared {
                    prepared: Prepared { mentions: front.mentions.iter().map(|m| m.to_json((m.kind == mentions::MentionKind::Window).then_some(false))).collect(), ..Default::default() },
                    files: Vec::new(),
                },
            };
            let Some(p) = self.captures.pop_front() else { break };
            self.send_prepared(shared, p.text, p.attachments, prepared);
        }
    }

    /// Envoie une saisie dont les mentions sont prêtes : captures jointes en images, fichiers
    /// mentionnés joints comme ceux du trombone.
    fn send_prepared(&mut self, shared: &Shared, text: String, mut attachments: Vec<model::Attachment>, ready: files::ChatPrepared) {
        let files::ChatPrepared { prepared, files } = ready;
        for (url, title) in prepared.images.into_iter().zip(prepared.titles) {
            attachments.push(model::Attachment::image(format!("Fenêtre — {title}.jpg"), url));
        }
        attachments.extend(files);
        self.send(shared, &text, attachments, prepared.mentions);
    }

    fn send(&mut self, shared: &Shared, text: &str, attachments: Vec<model::Attachment>, mentions: Vec<Value>) {
        let (p, m) = shared.active_model();
        // Un message mis en file compte aussi : l'utilisateur l'a bien envoyé.
        let sent = self.store.send(text, attachments, mentions, p.as_deref(), m.as_deref());
        if sent {
            let cfg = memory::Config::from_settings(shared.settings.get());
            self.auto.on_send(Instant::now(), &cfg);
        }
    }

    /// Exécutions de tâches planifiées terminées : notification (sauf fenêtre des tâches
    /// ouverte), encart dans la barre latérale, liste des discussions relue (la
    /// nouvelle y apparaît).
    fn schedule_runs(&mut self, shared: &mut Shared) {
        let runs = self.runs.drain();
        if runs.is_empty() {
            return;
        }
        self.store.reload_conversations();
        // Fenêtre des tâches ouverte : elle montre déjà le résultat, et une notification
        // en bas de l'écran couvrirait ses boutons.
        let toast = self.schedules.is_none();
        for r in &runs {
            if toast && r.ok {
                shared.toast(format!("Tâche « {} » terminée", r.title));
            } else if toast {
                let why = r.error.as_deref().unwrap_or("erreur inconnue");
                shared.toast_error(format!("Tâche « {} » en échec : {why}", r.title));
            }
            if let Some(c) = &r.conversation_id {
                self.store.invalidate(c);
            }
            self.notices.retain(|n| n.schedule_id != r.schedule_id);
            self.notices.insert(0, r.clone());
        }
        self.notices.truncate(MAX_NOTICES);
        if let Some(p) = self.schedules.as_mut() {
            p.on_runs(&runs);
        }
    }

    /// Bandeaux sous le fil : erreur (fermable), discussion clôturée.
    fn banners(&mut self, ui: &mut Ui, closed: bool) {
        let avail = ui.available_width();
        let col = (avail - 48.0).clamp(200.0, 820.0);
        ui.horizontal_top(|ui| {
            ui.add_space(((avail - col) / 2.0).max(0.0));
            ui.vertical(|ui| {
                ui.set_width(col);
                if let Some(e) = self.store.error.clone() {
                    if w::banner(ui, Tone::Error, &e, true) {
                        self.store.error = None;
                    }
                    ui.add_space(8.0);
                }
                if closed {
                    Frame::new().inner_margin(Margin::symmetric(14, 10)).show(ui, |ui| {
                        ui.set_width(col - 28.0);
                        ui.add(egui::Label::new(RichText::new(CLOSED_TEXT).size(13.0).color(TEXT_DIM).line_height(Some(19.5))).wrap());
                    });
                    ui.add_space(8.0);
                }
            });
        });
    }

    /// Premier modèle du fournisseur actif si aucun n'est choisi ; taille de
    /// contexte du modèle actif (compteur de jetons).
    fn sync_model(&mut self, shared: &mut Shared) {
        let (provider, model) = shared.active_model();
        if let (Some(p), None) = (&provider, &model) {
            if self.model_attempt.as_deref() != Some(p.as_str()) && self.model_task.is_none() {
                self.model_attempt = Some(p.clone());
                let (api, path) = (shared.api.clone(), format!("/api/providers/{}/models", enc(p)));
                self.model_task = Some(Task::spawn(&shared.ctx, move || api.get(&path).ok().and_then(|v| first_model(&v))));
            }
        }
        if let Some(found) = task::poll(&mut self.model_task) {
            if let Some(id) = found {
                if shared.active_model().1.is_none() {
                    shared.save_settings(json!({ "activeModel": id }));
                }
            }
        }
        let path = provider.zip(model).map(|(p, m)| format!("/api/providers/{}/context?model={}", enc(&p), enc(&m)));
        if path.as_deref() != self.context.key() {
            self.context_len = None;
        }
        if let Some(len) = self.context.poll(&shared.ctx, &shared.api, path.as_deref(), path.as_deref().unwrap_or_default(), self.store.any_streaming()) {
            self.context_len = len;
        }
    }

    /// Mémoire automatique : revue après inactivité ou tous les X messages.
    fn auto_memory(&mut self, shared: &Shared) {
        let cfg = memory::Config::from_settings(shared.settings.get());
        if let Some(reason) = self.auto.tick(Instant::now(), &cfg, self.store.any_streaming()) {
            let api = shared.api.clone();
            // Tâche sans suite : le serveur décide et journalise.
            drop(Task::spawn(&shared.ctx, move || {
                let _ = api.post("/api/memory/review", &json!({ "reason": reason }));
            }));
        }
        if self.auto.wants_timer(&cfg) {
            shared.ctx.request_repaint_after(memory::CHECK_EVERY);
        }
    }

    /// Charge les polices des écritures non latines rencontrées (titres, messages).
    fn load_fonts(&mut self, shared: &mut Shared) {
        let msgs = self.store.active_messages();
        let fp = msgs.iter().map(|m| m.content.len() + 1).sum::<usize>() + self.store.conversations.iter().map(|c| c.title.len() + 1).sum::<usize>();
        if fp == self.fonts_fingerprint {
            return;
        }
        self.fonts_fingerprint = fp;
        let ctx = shared.ctx.clone();
        for m in msgs {
            shared.fonts.ensure(&ctx, &m.content);
        }
        for c in &self.store.conversations {
            shared.fonts.ensure(&ctx, &c.title);
        }
    }
}

/// Fournisseurs activés et leurs modèles, tels que le menu les montre.
fn sources(catalog: &ModelCatalog) -> Vec<model_menu::Source<'_>> {
    catalog
        .providers()
        .iter()
        .filter(|p| p.enabled)
        .map(|p| {
            let entry = catalog.models(&p.id);
            model_menu::Source {
                id: &p.id,
                label: if p.label.is_empty() { &p.id } else { &p.label },
                kind: &p.kind,
                remote: p.is_remote(),
                status: match entry.map(|e| e.status) {
                    Some(ModelsStatus::Ready) => model_menu::Status::Ready,
                    Some(ModelsStatus::Error) => model_menu::Status::Error,
                    Some(ModelsStatus::Loading) | None => model_menu::Status::Loading,
                },
                error: entry.and_then(|e| e.error.as_deref()),
                models: entry.map(|e| e.items.iter().map(|m| model_menu::Model { id: &m.id, label: &m.label, context: m.context_length }).collect()).unwrap_or_default(),
            }
        })
        .collect()
}

/// Ce que montre Hector Buddy dans la discussion ouverte. `off` : rien à qui écrire (aucun
/// modèle, discussion close) ; `stopped` : l'utilisateur a arrêté la dernière réponse.
fn buddy_scene(store: &ChatStore, streaming: bool, off: bool, stopped: bool) -> buddy::Scene<'_> {
    use buddy::{End, Mood};
    let last = store.active_messages().last();
    let mood = if streaming {
        let tool = last.is_some_and(|m| m.tool_events.iter().any(|e| e.str_of("status") == "running"));
        if tool || last.is_some_and(|m| !buddy::thinks(&m.content)) { Mood::Working } else { Mood::Thinking }
    } else if off {
        Mood::Off
    } else {
        Mood::Idle
    };
    let end = if stopped {
        End::Stopped
    } else if last.is_some_and(|m| m.error.is_some()) {
        End::Failed
    } else {
        End::Done
    };
    buddy::Scene { key: store.active_id.as_deref(), mood, end }
}

/// Identifiant du premier modèle d'une liste (`[…]` ou `{ models: […] }`).
fn first_model(v: &Value) -> Option<String> {
    let list = v.as_array().map(Vec::as_slice).unwrap_or_else(|| v.arr_of("models"));
    list.first().and_then(|m| m.opt_str("id").map(str::to_owned).or_else(|| m.as_str().map(str::to_owned)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_model_accepts_both_shapes() {
        assert_eq!(first_model(&json!([{"id": "a"}, {"id": "b"}])), Some("a".into()));
        assert_eq!(first_model(&json!({"models": [{"id": "x"}]})), Some("x".into()));
        assert_eq!(first_model(&json!([])), None);
    }
}
