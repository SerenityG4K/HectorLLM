//! Mode Code : espace de travail d'Hector Code (portage de `CodeWorkspace.jsx`,
//! `CodeSidebar.jsx`, `CodeHeader.jsx`, `CodeComposer.jsx`, `NewSessionDialog.jsx`).
//!
//! Le magasin [`CodeStore`] (crate `hector-code-model`) porte l'état et parle au
//! serveur ; ce crate dessine la barre latérale, l'accueil, l'en-tête, le dock (demande
//! en attente, tâches, saisie), le panneau des tâches en arrière-plan et les dialogues,
//! relaie les notifications de bureau (PushNotification), exécute les commandes gérées par
//! l'interface (`/new`, `/model`, `/effort`, `/mode`, `/resume`, `/rewind`, `/export`,
//! `/add-dir`, `/config`, `/btw`, `/git`) et les actions remontées par la transcription
//! (crate `hector-code-transcript`). Le panneau du navigateur intégré (crate
//! `hector-browser`, possédé par la coquille) occupe la colonne de droite ; celui du
//! terminal intégré (crate `hector-terminal`, possédé ici) le bas de la zone principale.

mod agents_dialog;
mod bar;
mod complete;
mod composer;
mod context_notice;
mod dialogs;
mod export;
mod git;
mod header;
mod images;
mod meter;
mod mini;
mod model_menu;
mod new_session;
mod paint;
mod side;
mod sidebar;
mod tasks;
mod welcome;

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};

use egui::{Event, FocusDirection, Frame, Key, Margin, Rect, Ui};
use hector_browser::Browser;
use hector_code_model::{
    Attachment, Block, ToolStatus, TurnStatus,
    CODE_MODES, ClaudeModel, CodeStore, Engine, NewSession, NoticeLevel, Outcome, PendingKind, PermissionMode, RequestResponse, SendResult, SessionInfo, SideQuestions, GitStore, Ticket, WaitNote, claude_code_models,
    claude_model_label, parse_client_command,
};
use hector_code_transcript::{PromptView, TranscriptAction, TranscriptCtx, TranscriptView};
use hector_core::api::enc;
use hector_core::buddy;
use hector_core::context_watch::ContextWatch;
use hector_core::mentions::{self, Mention, MentionSearch, Prepared, SearchOpts};
use hector_core::reasoning::{self, Pick, Scope, Setting};
use hector_core::theme::*;
use hector_core::util::now_ms;
use hector_core::widgets::{self as w, Tone};
use hector_core::{Request, SettingsTab, Shared, Task, native};
use hector_terminal::TerminalPanel;

pub use mini::MiniSession;

use agents_dialog::{AgentsDialog, AgentsOut};
use bar::{BarReasoning, BarView};
use composer::{Composer, ComposerOut, ComposerView};
use context_notice::ContextNotice;
use dialogs::{BypassConfirm, ChangesDialog, ChangesOut, MemoryDialog, MemoryOut, RewindDialog, RewindOut};
use git::{GitOut, GitPanel, GitView};
use header::{HeaderAction, HeaderView};
use tasks::{DialogOut as TaskDialogOut, PanelOut, PanelView, TaskDialog, TasksPanel};
use model_menu::{EffectiveModel, MenuOut, MenuView, ModelMenu, ReasoningView};
use new_session::{DialogMode, ENGINE_KEY, NewSessionDialog, NsAction, NsView};
use side::{SideOut, SidePanel, SideView};
use sidebar::{SideAction, SidebarState, SidebarView};
use welcome::WelcomeAction;

/// Dialogue ouvert au-dessus de l'espace de travail.
enum Dlg {
    NewSession(NewSessionDialog),
    AddDir(NewSessionDialog),
    Rewind(RewindDialog),
    Changes(ChangesDialog),
    Memory(MemoryDialog),
    /// Détail d'une tâche en arrière-plan.
    Task(TaskDialog),
    /// Échanges entre agents (fil de chaque sous-agent).
    Agents(AgentsDialog),
}

/// Suite à donner au résultat d'une action du magasin.
enum Follow {
    /// Envoi : la saisie revient si le serveur la refuse (images jointes à la main, sans
    /// les captures de fenêtres, refaites au prochain envoi).
    Send { text: String, images: Vec<Attachment>, mentions: Vec<Mention> },
    Mode { announce: bool },
    /// Changement de modèle : encart (début du texte, fournisseur distant).
    Model { prefix: String, remote: bool },
    /// `/model <texte>` : recherche quand le catalogue est chargé.
    ModelSearch { args: String },
    /// `/effort <niveau>` : encart de confirmation (libellé du niveau).
    Reasoning { label: String },
    Rewind { code: bool, conversation: bool },
    Create { from_dialog: bool },
    AddDir { from_dialog: bool },
    MemorySave,
    KillShell,
    StopTask,
    ClaudeLogin,
}

/// Ce que montre Hector Buddy : une demande passe avant tout, un outil en cours avant la
/// réflexion du modèle.
fn buddy_mood(store: &CodeStore, has_model: bool) -> buddy::Mood {
    use buddy::Mood;
    if store.pending().is_some() {
        return Mood::Waiting;
    }
    if !store.busy() {
        return if has_model { Mood::Idle } else { Mood::Off };
    }
    let blocks = store.messages().last().map(|m| m.blocks.as_slice()).unwrap_or_default();
    let writes = match blocks.last() {
        Some(Block::Text(text)) => !buddy::thinks(text),
        Some(Block::Tool(_)) => blocks.iter().any(|b| b.as_tool().is_some_and(|t| t.status == ToolStatus::Running)),
        _ => false,
    };
    if writes { Mood::Working } else { Mood::Thinking }
}

/// Comment le dernier tour s'est terminé.
fn buddy_end(store: &CodeStore) -> buddy::End {
    match store.state().last_turn.as_ref().map(|t| &t.status) {
        Some(TurnStatus::Completed) => buddy::End::Done,
        Some(TurnStatus::Error) => buddy::End::Failed,
        _ => buddy::End::Stopped,
    }
}

/// Ouverture d'un fichier, ou affichage dans l'explorateur, sur un fil de travail.
struct PathJob {
    path: String,
    reveal: bool,
    task: Task<Result<(), String>>,
}

/// État et interface du mode Code.
pub struct CodeMode {
    store: CodeStore,
    sidebar: SidebarState,
    composer: Composer,
    transcript: TranscriptView,
    prompt: PromptView,
    prompt_for: Option<String>,
    dialog: Option<Dlg>,
    confirm: Option<BypassConfirm>,
    menu: Option<ModelMenu>,
    menu_anchor: Rect,
    /// Panneau des tâches en arrière-plan (ouvert sous son bouton de l'en-tête).
    tasks_panel: Option<TasksPanel>,
    tasks_anchor: Rect,
    /// Tâches dont l'arrêt est demandé, en attente de la liste du serveur.
    stopping: HashSet<String>,
    follow: HashMap<Ticket, Follow>,
    last_active: Option<String>,
    catalog_rev: Option<u64>,
    pending_rect: Option<Rect>,
    jobs: Vec<PathJob>,
    export: Option<(String, Task<Result<Option<PathBuf>, String>>)>,
    fonts_fingerprint: usize,
    /// Candidats « @ » hors fichiers du projet (chemins, sessions, conversations,
    /// applications, fenêtres).
    mention_search: MentionSearch,
    /// Envois en attente de la capture des fenêtres mentionnées (partent dans l'ordre).
    captures: VecDeque<Capture>,
    /// Niveaux de raisonnement proposés par modèle.
    reasoning: reasoning::Cache,
    /// `/effort <niveau>` en attente des niveaux du modèle.
    pending_effort: Option<String>,
    /// Terminal intégré (flux du serveur ouvert dès la création du mode Code).
    terminal: TerminalPanel,
    /// Hauteur prise à l'image précédente par l'en-tête, les bandeaux et le dock (saisie,
    /// demande en attente) : le terminal ne la recouvre jamais.
    dock_reserve: f32,
    /// Bord du panneau du terminal survolé ou tiré à l'image précédente.
    terminal_edge: bool,
    /// Demandes à annoncer dans l'application dès que sa fenêtre a le focus.
    waits: Vec<WaitNote>,
    /// Questions à côté (« /btw ») : panneau et état par session.
    side: SidePanel,
    btw: SideQuestions,
    /// Git : panneau et dépôt de chaque session.
    git_panel: GitPanel,
    git: GitStore,
    /// Ce qui peut avoir changé les fichiers depuis la dernière lecture du dépôt.
    git_seen: GitSeen,
    /// Fenêtre de contexte du modèle de la session, relue quand elle a pu changer.
    context: ContextWatch,
    /// Bandeau d'une fenêtre trop petite.
    context_notice: ContextNotice,
    /// Réglages dont tient compte ce que demande la session (0 : pas encore lus).
    settings_rev: u64,
    ctx: egui::Context,
}

/// Dernier état vu de ce qui fait relire le dépôt : aucune surveillance continue.
#[derive(Default)]
struct GitSeen {
    session: Option<String>,
    open: bool,
    running: bool,
    /// Outils terminés du tour en cours.
    tools: usize,
    focused: bool,
    terminal: bool,
}

/// Envoi qui attend la capture des fenêtres mentionnées.
struct Capture {
    text: String,
    images: Vec<Attachment>,
    mentions: Vec<Mention>,
    task: Task<Prepared>,
}

impl CodeMode {
    pub fn new(shared: &mut Shared) -> Self {
        CodeMode {
            store: CodeStore::new(shared.api.clone(), &shared.ctx, &shared.prefs),
            sidebar: SidebarState::default(),
            composer: Composer::default(),
            transcript: TranscriptView::default(),
            prompt: PromptView::default(),
            prompt_for: None,
            dialog: None,
            confirm: None,
            menu: None,
            menu_anchor: Rect::NOTHING,
            tasks_panel: None,
            tasks_anchor: Rect::NOTHING,
            stopping: HashSet::new(),
            follow: HashMap::new(),
            last_active: None,
            catalog_rev: None,
            pending_rect: None,
            jobs: Vec::new(),
            export: None,
            fonts_fingerprint: 0,
            mention_search: MentionSearch::default(),
            captures: VecDeque::new(),
            reasoning: reasoning::Cache::new(Scope::Code),
            pending_effort: None,
            terminal: TerminalPanel::new(shared.api.clone(), &shared.ctx, &shared.prefs),
            dock_reserve: 0.0,
            terminal_edge: false,
            waits: Vec::new(),
            side: SidePanel::default(),
            btw: SideQuestions::new(shared.api.clone(), &shared.ctx),
            git_panel: GitPanel::default(),
            git: GitStore::new(shared.api.clone(), &shared.ctx),
            git_seen: GitSeen::default(),
            context: ContextWatch::default(),
            context_notice: ContextNotice::default(),
            settings_rev: 0,
            ctx: shared.ctx.clone(),
        }
    }

    /// Terminal intégré (tests, diagnostic).
    pub fn terminal(&self) -> &TerminalPanel {
        &self.terminal
    }

    pub fn terminal_mut(&mut self) -> &mut TerminalPanel {
        &mut self.terminal
    }

    /// Dessine le mode Code dans toute la fenêtre ; `browser` : navigateur intégré (panneau
    /// à droite quand il est ouvert, liens de la transcription).
    pub fn ui(&mut self, ui: &mut Ui, shared: &mut Shared, browser: &mut Browser) {
        self.store.poll(&mut shared.prefs);
        self.btw.poll();
        self.git.poll();
        for text in self.git.take_done() {
            // Un commit créé, un envoi réussi : Hector Buddy s'en réjouit.
            buddy::celebrate(&shared.ctx);
            shared.toast(text);
        }
        for o in self.store.take_outcomes() {
            self.outcome(o, shared);
        }
        self.poll_jobs();
        self.poll_captures();
        self.mention_search.poll();
        self.pushes(ui.ctx(), shared);
        self.announce_waits(ui.ctx(), shared, true);
        self.sync_catalog(shared);
        self.sync_reasoning(shared);
        self.sync_context(shared);
        if let Some(d) = self.store.take_draft() {
            self.composer.inject(d);
        }
        let active = self.store.active_id().map(str::to_owned);
        // Un navigateur par session : le panneau montre celui de la session ouverte.
        browser.set_session(active.as_deref());
        if active != self.last_active {
            self.last_active = active.clone();
            // Ce qu'on dictait à l'autre session ne va pas dans celle-ci.
            self.composer.dictation.leave();
            self.transcript.reset();
            self.menu = None;
            self.tasks_panel = None;
            self.stopping.clear();
            if matches!(self.dialog, Some(Dlg::Rewind(_) | Dlg::Changes(_) | Dlg::Memory(_) | Dlg::AddDir(_) | Dlg::Task(_) | Dlg::Agents(_))) {
                self.dialog = None;
                self.store.clear_task_detail();
                self.store.clear_agents();
            }
        }
        // Arrêt demandé : oublié dès que la tâche ne tourne plus.
        let tasks = self.store.tasks();
        self.stopping.retain(|id| tasks.iter().any(|t| &t.id == id && t.is_running()));
        let pending_id = self.store.pending().map(|p| p.request_id.clone());
        if pending_id != self.prompt_for {
            self.prompt_for = pending_id;
            self.prompt = PromptView::default();
        }
        self.load_fonts(shared);
        let ctx = ui.ctx().clone();
        self.watch_git(&ctx);
        // Terminal : dossier et session d'un onglet ouvert par l'utilisateur ; Ctrl+` et
        // Ctrl+Maj+` partout, avant les raccourcis du mode Code (inactifs quand la vue du
        // terminal a le focus).
        let (term_cwd, term_session) = match self.store.session() {
            Some(s) => (Some(if s.cwd.is_empty() { s.root.clone() } else { s.cwd.clone() }), Some(s.id.clone())),
            None => (None, None),
        };
        self.terminal.shortcuts(&ctx, term_cwd.as_deref(), term_session.as_deref());
        // Dictée au clavier : son Échap l'annule, sans interrompre le tour.
        let free = self.dialog.is_none() && self.confirm.is_none() && self.menu.is_none() && !self.terminal.has_focus(&ctx);
        self.composer.dictation.keys(&ctx, &shared.speech, composer::input_id(), active.is_some(), free);
        self.global_keys(&ctx);

        // --- Barre latérale ---
        shared.update.set_unsent(true, !self.composer.text.trim().is_empty());
        let user_name = shared.user_name();
        let sessions = self.store.sessions();
        let session_count = sessions.len();
        let agent = self.store.agent();
        let side = egui::Panel::left("code-sidebar")
            .exact_size(SIDEBAR_WIDTH)
            .resizable(false)
            .frame(Frame::new().fill(*BG_ELEV))
            .show(ui, |ui| {
                let view = SidebarView { sessions: &sessions, finished: self.store.finished(), active: active.as_deref(), loaded: self.store.sessions_loaded(), user_name: &user_name, agent_name: agent.name };
                self.sidebar.show(ui, shared, &view)
            })
            .inner;

        // --- Navigateur intégré : colonne de droite pleine hauteur ---
        if browser.is_open() {
            browser_column(ui, browser);
        }

        // --- Questions à côté : colonne à droite de la transcription ---
        let mut side_out = SideOut::default();
        if self.side.open {
            if let Some(s) = self.store.session().cloned() {
                self.btw.load(&s.id, false);
                let view = SideView { thread: self.btw.thread(&s.id), claude: s.is_claude_code(), root: &s.root, agent: &agent };
                side_out = side_column(ui, &mut self.side, &view);
            }
        }

        // --- Git : même colonne (l'un ou l'autre) ---
        let mut git_out = Vec::new();
        if self.git_panel.open
            && let Some(s) = self.store.session().cloned()
        {
            let view = GitView { session: &s.id, agent: &agent, claude: s.is_claude_code(), running: self.store.running() };
            git_out = git_column(ui, &mut self.git_panel, &mut self.git, &view);
        }

        // --- Zone principale ---
        let mut welcome_acts = Vec::new();
        let mut header_acts = Vec::new();
        let mut transcript_acts = Vec::new();
        let mut composer_out = ComposerOut::default();
        let mut response: Option<(String, RequestResponse)> = None;
        let effective = self.effective(shared);
        let has_model = effective.as_ref().map_or(shared.active_model().1.is_some(), |e| e.claude || e.model.is_some());
        // Modèle, raisonnement et jauge de contexte : rangée sous la zone de saisie.
        let bar_view = match (self.store.session(), effective.as_ref()) {
            (Some(s), Some(e)) => Some(self.bar_view(s, e)),
            _ => None,
        };
        egui::CentralPanel::no_frame().frame(Frame::new().fill(*BG)).show(ui, |ui| {
            buddy::snow::fall(ui);
            // Terminal intégré : tout en bas de la zone principale, avec ou sans session.
            if self.terminal.is_open() {
                self.terminal_edge = terminal_panel(ui, &mut self.terminal, term_cwd.as_deref(), term_session.as_deref(), self.dock_reserve, self.terminal_edge);
            } else {
                self.terminal_edge = false;
            }
            if active.is_none() {
                self.dock_reserve = 0.0;
                if self.store.error().is_some() {
                    egui::Panel::top("code-welcome-banner").resizable(false).show_separator_line(false).frame(Frame::NONE).show(ui, |ui| self.banners(ui, true));
                }
                egui::CentralPanel::no_frame().show(ui, |ui| {
                    welcome_acts = welcome::show(ui, self.store.recent_dirs(), has_model, session_count);
                });
                return;
            }
            // Place de l'en-tête, des bandeaux et du dock (mesurée pour borner le terminal).
            let mut reserve = 0.0;
            let session = self.store.session().cloned();
            if let Some(s) = &session {
                reserve += egui::Panel::top("code-header").resizable(false).frame(Frame::new().fill(*BG_ELEV).inner_margin(Margin::symmetric(18, 10))).show(ui, |ui| {
                    let mut hv = self.header_view(s);
                    hv.browser_open = browser.is_open();
                    hv.browser_busy = browser.busy();
                    hv.terminal_open = self.terminal.is_open();
                    hv.terminal_busy = self.terminal.busy();
                    hv.side_open = self.side.open;
                    hv.side_busy = self.btw.running(&s.id);
                    hv.git = self.git.repo(&s.id).and_then(|r| r.status.as_ref()).filter(|g| g.is_repo);
                    hv.git_open = self.git_panel.open;
                    let out = header::show(ui, &hv);
                    header_acts = out.actions;
                    self.tasks_anchor = out.tasks_rect;
                })
                .response
                .rect
                .height();
            }
            if self.store.error().is_some() || (session.is_some() && !has_model) {
                reserve += egui::Panel::top("code-banners").resizable(false).show_separator_line(false).frame(Frame::NONE).show(ui, |ui| self.banners(ui, has_model)).response.rect.height();
            }
            let dock = egui::Panel::bottom("code-dock").resizable(false).show_separator_line(false).frame(Frame::NONE).show(ui, |ui| {
                let avail = ui.available_width();
                let col = (avail.min(900.0) - 56.0).max(200.0);
                ui.add_space(4.0);
                ui.horizontal_top(|ui| {
                    ui.add_space(((avail - col) / 2.0).max(0.0));
                    ui.vertical(|ui| {
                        ui.set_width(col);
                        ui.spacing_mut().item_spacing.y = 8.0;
                        response = self.pending_card(ui, &agent);
                        hector_code_transcript::todo_panel_for(ui, &self.store.state().todos, &mut shared.prefs, &agent);
                        // Une demande en attente passe avant : le modèle travaille.
                        if let Some(bar) = bar_view.as_ref().filter(|_| self.store.pending().is_none()) {
                            self.context_notice.show(ui, bar, self.store.context_need());
                        }
                        let history = self.store.history();
                        let view = ComposerView {
                            session_key: active.as_deref(),
                            disabled: session.is_none(),
                            running: self.store.busy(),
                            has_pending: self.store.pending().is_some(),
                            mode: self.store.current_mode(),
                            commands: self.store.commands(),
                            history: &history,
                            queue: self.store.queue(),
                            file_search: &self.store.file_search,
                            mentions: &self.mention_search,
                            agent,
                            blocked: self.dialog.is_some() || self.confirm.is_some() || self.git_panel.open && self.git_panel.modal() || self.menu.is_some() || self.tasks_panel.is_some() || egui::Popup::is_any_open(ui.ctx()),
                            bar: bar_view.as_ref(),
                            voice: Some(&shared.speech),
                            mood: buddy_mood(&self.store, has_model),
                            last_end: buddy_end(&self.store),
                        };
                        composer_out = self.composer.show(ui, &view);
                    });
                });
                ui.add_space(14.0);
                // Hauteur voulue par le contenu (même s'il déborde de la place laissée).
                ui.min_rect().height()
            });
            reserve += dock.inner.max(dock.response.rect.height());
            if (reserve - self.dock_reserve).abs() > 0.5 {
                // La borne du terminal change : nouvelle image pour s'y ajuster tout de suite.
                if self.terminal.is_open() {
                    ui.ctx().request_repaint();
                }
                self.dock_reserve = reserve;
            }
            egui::CentralPanel::no_frame().show(ui, |ui| {
                if self.store.loading() {
                    loading(ui);
                } else {
                    let root = session.as_ref().map(|s| s.root.clone()).unwrap_or_default();
                    let tctx = TranscriptCtx { state: self.store.state(), root: &root, agent: &agent };
                    transcript_acts = hector_code_transcript::transcript(ui, &mut self.transcript, &tctx);
                }
            });
        });

        // --- Rangée sous la saisie : menu des modèles, raisonnement ---
        let bar_out = std::mem::take(&mut composer_out.bar);
        if let Some(r) = bar_out.model_rect {
            self.menu_anchor = r;
        }
        if bar_out.toggle_menu && self.menu.take().is_none() {
            self.tasks_panel = None;
            self.open_menu("", shared);
        }
        if bar_out.reasoning.opened {
            // Niveaux relus si la première lecture avait échoué (liste de secours).
            if let Some((p, m)) = self.reasoning_key(shared) {
                self.reasoning.request(&self.ctx, &shared.api, p.as_deref(), m.as_deref(), true);
            }
        }
        if let Some(pick) = bar_out.reasoning.pick {
            self.pick_reasoning(pick, shared);
        }

        // --- Menu des modèles ---
        if let (Some(menu), Some(eff)) = (self.menu.as_mut(), effective.as_ref()) {
            let claude_models = claude_models_of(&self.store);
            let cat = self.store.catalog();
            // Raisonnement : sessions Hector seulement (Claude Code n'a pas ce réglage).
            let r_options = if eff.claude { None } else { self.reasoning.options(eff.provider_id.as_deref(), eff.model.as_deref()) };
            let r_current = self.store.session().map(SessionInfo::reasoning_setting).unwrap_or_default();
            let view = MenuView {
                providers: cat.providers(),
                providers_loaded: cat.providers_loaded(),
                providers_error: cat.providers_error(),
                models: cat.all_models(),
                current: eff,
                claude_models: &claude_models,
                running: self.store.running(),
                reasoning: (!eff.claude).then(|| ReasoningView { options: r_options.as_ref(), current: &r_current }),
            };
            if let Some(out) = menu.show(&ctx, self.menu_anchor, &view) {
                self.menu_action(out, shared);
            }
        } else if effective.is_none() {
            self.menu = None;
        }

        // --- Panneau des tâches en arrière-plan ---
        if self.store.session().is_none() {
            self.tasks_panel = None;
        }
        if let Some(panel) = self.tasks_panel.as_mut() {
            let view = PanelView {
                tasks: self.store.tasks(),
                crons: self.store.crons(),
                stopping: &self.stopping,
                cron_enabled: shared.settings.at("code.cron").and_then(serde_json::Value::as_bool) != Some(false),
                busy: self.store.busy(),
                now: now_ms(),
            };
            if let Some(out) = panel.show(&ctx, self.tasks_anchor, &view) {
                self.panel_action(out);
            }
            // Durées des tâches en cours et prochaines exécutions : remises à jour.
            ctx.request_repaint_after(std::time::Duration::from_secs(1));
        }

        // --- Dialogues ---
        self.dialogs(&ctx, shared);

        // --- Demandes de l'utilisateur ---
        for a in side {
            match a {
                SideAction::Select(id) => self.store.select_session(&id),
                SideAction::New => self.open_new(shared),
                SideAction::NewInFolder(root) => self.create_in(&root, shared),
                SideAction::NewScratch => self.create_scratch(shared),
                SideAction::Rename(id, t) => self.store.rename_session(&id, &t),
                SideAction::Delete(id) => {
                    self.store.delete_session(&id);
                }
                SideAction::DeleteFolder(ids) => {
                    self.store.delete_sessions(&ids);
                }
                SideAction::TogglePin(id) => self.store.toggle_pin(&id),
                SideAction::OpenSettings => shared.request(Request::OpenSettings(SettingsTab::Providers)),
            }
        }
        for a in welcome_acts {
            match a {
                WelcomeAction::New => self.open_new(shared),
                WelcomeAction::NewScratch => self.create_scratch(shared),
                WelcomeAction::OpenDir(d) => self.create_in(&d, shared),
                WelcomeAction::OpenSettings => shared.request(Request::OpenSettings(SettingsTab::Providers)),
            }
        }
        for a in header_acts {
            match a {
                HeaderAction::ShowChanges => {
                    self.store.load_changes();
                    self.dialog = Some(Dlg::Changes(ChangesDialog::default()));
                }
                HeaderAction::ShowAgents => self.open_agents(None),
                HeaderAction::ShowMemory => {
                    self.store.load_memory();
                    self.dialog = Some(Dlg::Memory(MemoryDialog::default()));
                }
                HeaderAction::ToggleTasks => {
                    if self.tasks_panel.take().is_none() {
                        self.menu = None;
                        self.tasks_panel = Some(TasksPanel);
                    }
                }
                HeaderAction::Reveal(root) => self.path_job(root, true),
                HeaderAction::ToggleBrowser => browser.toggle(),
                HeaderAction::ToggleTerminal => self.terminal.toggle(),
                HeaderAction::ToggleSide => {
                    if self.side.open {
                        self.side.open = false;
                    } else {
                        self.open_side(None);
                    }
                }
                HeaderAction::ToggleGit => self.toggle_git(),
            }
        }
        transcript_acts.extend(std::mem::take(&mut side_out.actions));
        self.side_actions(side_out);
        for a in git_out {
            match a {
                GitOut::Close => self.git_panel.open = false,
                GitOut::Ask(text) => self.composer.inject(hector_code_model::Draft { text, images: Vec::new(), mentions: Vec::new(), nonce: 0 }),
                GitOut::OpenPath(path) => self.path_job(path, false),
            }
        }
        for a in transcript_acts {
            match a {
                TranscriptAction::Rewind { message_id } => self.dialog = Some(Dlg::Rewind(RewindDialog::new(Some(message_id)))),
                TranscriptAction::OpenPath { path, .. } => self.path_job(path, false),
                TranscriptAction::RevealPath { path } => self.path_job(path, true),
                TranscriptAction::KillShell { shell_id } => {
                    let t = self.store.kill_shell(&shell_id);
                    self.follow.insert(t, Follow::KillShell);
                }
                // Adresse d'un bloc d'outil du navigateur : nouvel onglet du panneau (le
                // navigateur de l'utilisateur si le panneau est indisponible).
                TranscriptAction::OpenUrl { url } => browser.open_url(&url),
                // « Voir dans le terminal » : panneau ouvert sur l'onglet du bloc.
                TranscriptAction::OpenTerminal { tab_id } => self.terminal.reveal(&tab_id),
                TranscriptAction::Quote { text } => self.composer.quote(&text),
                // « Voir les échanges » : fenêtre des échanges entre agents, sur cet agent.
                TranscriptAction::OpenAgents { agent_id } => self.open_agents(agent_id),
            }
        }
        if let Some((request_id, r)) = response {
            self.store.respond(&request_id, &r);
        }
        self.composer_actions(composer_out, shared);
        self.terminal.store_prefs(&mut shared.prefs);
    }

    // --- Git ------------------------------------------------------------------------------

    /// Relit le dépôt quand il a pu changer : session ou panneau ouvert, outil terminé, fin
    /// d'un tour, retour à la fenêtre, sortie du terminal. Panneau fermé, la branche et le
    /// nombre de fichiers suffisent.
    fn watch_git(&mut self, ctx: &egui::Context) {
        let Some(id) = self.store.active_id().map(str::to_owned) else {
            self.git_seen = GitSeen::default();
            return;
        };
        let open = self.git_panel.open;
        let running = self.store.running();
        let now = GitSeen {
            open,
            running,
            tools: if open && running { self.store.finished_tools() } else { 0 },
            focused: ctx.input(|i| i.focused),
            terminal: self.terminal.has_focus(ctx),
            session: Some(id.clone()),
        };
        let old = &self.git_seen;
        let same = old.session == now.session;
        let reread = !same || (open && !old.open) || (old.running && !running) || now.tools > old.tools || (now.focused && !old.focused) || (old.terminal && !now.terminal);
        self.git_seen = now;
        if reread {
            self.git.refresh(&id, open);
        }
    }

    fn toggle_git(&mut self) {
        if self.git_panel.open {
            self.git_panel.open = false;
        } else {
            self.open_git();
        }
    }

    /// Ouvre le panneau Git, à la place des questions à côté.
    fn open_git(&mut self) {
        if self.store.session().is_none() {
            self.notify(NoticeLevel::Warn, "Ouvrez une session pour voir son dépôt Git.", false);
            return;
        }
        self.side.open = false;
        self.git_panel.open = true;
        self.ctx.request_repaint();
    }

    // --- Questions à côté ----------------------------------------------------------------

    /// Ouvre le panneau des questions à côté (liste relue) ; avec une question, la pose.
    fn open_side(&mut self, question: Option<&str>) {
        let Some(s) = self.store.session().cloned() else {
            self.notify(NoticeLevel::Warn, "Ouvrez une session pour poser une question à côté.", false);
            return;
        };
        self.git_panel.open = false;
        self.side.open_focused();
        if s.is_claude_code() {
            return;
        }
        if !self.btw.running(&s.id) {
            self.btw.load(&s.id, true);
        }
        if let Some(q) = question
            && let Err(e) = self.btw.ask(&s.id, q)
        {
            self.notify(NoticeLevel::Warn, e, false);
        }
    }

    fn side_actions(&mut self, out: SideOut) {
        if out.close {
            self.side.open = false;
        }
        let Some(id) = self.store.active_id().map(str::to_owned) else { return };
        if let Some(q) = out.ask
            && let Err(e) = self.btw.ask(&id, &q)
        {
            self.notify(NoticeLevel::Warn, e, false);
        }
        if out.stop {
            self.btw.stop(&id);
        }
        if out.clear {
            self.btw.clear(&id);
        }
        if out.retry
            && let Err(e) = self.btw.retry(&id)
        {
            self.notify(NoticeLevel::Warn, e, false);
        }
        if out.dismiss {
            self.btw.dismiss_failed(&id);
        }
    }

    // --- Lecture ----------------------------------------------------------------------

    /// Modèle réellement utilisé par la session active.
    fn effective(&self, shared: &Shared) -> Option<EffectiveModel> {
        let s = self.store.session()?;
        if s.is_claude_code() {
            return Some(EffectiveModel { provider_id: None, model: s.model.clone(), is_default: s.model.is_none(), claude: true });
        }
        let (p, m) = shared.active_model();
        Some(EffectiveModel { provider_id: s.provider_id.clone().or(p), is_default: s.model.is_none() && m.is_some(), model: s.model.clone().or(m), claude: false })
    }

    fn header_view<'a>(&'a self, s: &'a SessionInfo) -> HeaderView<'a> {
        HeaderView {
            session: s,
            connection: self.store.connection(),
            memory_file: self.store.agent().memory,
            tasks_running: self.store.running_tasks(),
            tasks_open: self.tasks_panel.is_some(),
            worktree: self.store.worktree(),
            browser_open: false,
            browser_busy: false,
            terminal_open: false,
            terminal_busy: false,
            side_open: false,
            side_busy: false,
            git: None,
            git_open: false,
        }
    }

    /// Rangée sous la zone de saisie : modèle, raisonnement (sessions Hector), jauge.
    fn bar_view(&self, s: &SessionInfo, eff: &EffectiveModel) -> BarView {
        let provider = eff.provider_id.as_deref().and_then(|id| self.store.catalog().provider(id));
        let provider_label = provider.map(|p| p.label.clone()).filter(|l| !l.is_empty()).or_else(|| eff.provider_id.clone()).unwrap_or_default();
        let (p, m) = (eff.provider_id.as_deref(), eff.model.as_deref());
        let reasoning = (!eff.claude).then(|| {
            let current = s.reasoning_setting();
            BarReasoning {
                options: self.reasoning.options(p, m),
                level_label: self.reasoning.level_label(p, m, &current.level),
                preserve_label: self.reasoning.preserve_label(p, m, &current.preserve),
                current,
            }
        });
        BarView {
            effective: eff.clone(),
            provider_label,
            remote: provider.is_some_and(|p| p.is_remote()),
            claude_label: if eff.claude { claude_model_label(s.model.as_deref(), &claude_models_of(&self.store)) } else { String::new() },
            menu_open: self.menu.is_some(),
            tokens: self.store.token_count(),
            context: self.store.context_length(),
            reasoning,
        }
    }

    // --- Dessin --------------------------------------------------------------------------

    /// Bandeaux sous l'en-tête : erreur (fermable), session sans modèle.
    fn banners(&mut self, ui: &mut Ui, has_model: bool) {
        let avail = ui.available_width();
        let col = (avail - 48.0).clamp(200.0, 844.0);
        ui.add_space(8.0);
        ui.horizontal_top(|ui| {
            ui.add_space(((avail - col) / 2.0).max(0.0));
            ui.vertical(|ui| {
                ui.set_width(col);
                ui.spacing_mut().item_spacing.y = 8.0;
                if let Some(e) = self.store.error().map(str::to_owned) {
                    if w::banner(ui, Tone::Error, &e, true) {
                        self.store.clear_error();
                    }
                }
                if self.store.session().is_some() && !has_model {
                    Frame::new().fill(BG.blend(ACCENT.gamma_multiply(0.16))).stroke(egui::Stroke::new(1.0, ACCENT)).corner_radius(RADIUS_SM).inner_margin(Margin::symmetric(14, 10)).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        paint::rich_line(
                            ui,
                            &[
                                paint::Part::Text("Aucun modèle pour cette session : choisissez-en un avec "),
                                paint::Part::Mono("/model"),
                                paint::Part::Text(", le sélecteur de l’en-tête ou les Réglages."),
                            ],
                            13.5,
                            TEXT,
                        );
                    });
                }
            });
        });
    }

    /// Carte de la demande en attente (une seule zone défilante : la carte).
    fn pending_card(&mut self, ui: &mut Ui, agent: &hector_code_model::Agent) -> Option<(String, RequestResponse)> {
        let Some(p) = self.store.pending().cloned() else {
            self.pending_rect = None;
            return None;
        };
        let max = ui.ctx().content_rect().height() * 0.58;
        let out = egui::ScrollArea::vertical().id_salt(("code-pending", &p.request_id)).max_height(max).auto_shrink([false, true]).show(ui, |ui| {
            hector_code_transcript::pending_prompt(ui, &mut self.prompt, &p, agent)
        });
        self.pending_rect = Some(out.inner_rect);
        out.inner.map(|r| (p.request_id.clone(), r))
    }

    // --- Clavier global ---------------------------------------------------------------------

    fn global_keys(&mut self, ctx: &egui::Context) {
        let modal = self.dialog.is_some() || self.confirm.is_some() || self.git_panel.open && self.git_panel.modal();
        // La vue du terminal reçoit toutes les touches (Maj+Tab, Échap compris).
        if self.store.active_id().is_none() || modal || self.menu.is_some() || self.tasks_panel.is_some() || self.terminal.has_focus(ctx) {
            return;
        }
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT, Key::G)) {
            self.toggle_git();
        }
        // Maj+Tab quand le focus est sur une demande ou nulle part (la saisie gère
        // elle-même la touche) : mode de permission suivant.
        let focused = ctx.memory(|m| m.focused());
        let on_prompt = focused.and_then(|id| ctx.read_response(id)).is_some_and(|r| self.pending_rect.is_some_and(|pr| pr.contains_rect(r.rect)));
        if focused != Some(composer::input_id()) && (focused.is_none() || on_prompt) {
            let shift_tab = ctx.input_mut(|i| {
                let before = i.events.len();
                i.events.retain(|e| !matches!(e, Event::Key { key: Key::Tab, pressed: true, modifiers, .. } if modifiers.shift_only()));
                before != i.events.len()
            });
            if shift_tab {
                ctx.memory_mut(|m| m.move_focus(FocusDirection::None));
                self.store.cycle_mode();
            }
        }
        // Échap hors de la saisie pendant un tour : interrompt (sauf demande, dialogue ou menu ouverts).
        if self.store.running() && self.store.pending().is_none() && !ctx.text_edit_focused() && !ctx.any_popup_open() && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape)) {
            self.store.interrupt();
        }
    }

    // --- Actions -----------------------------------------------------------------------------

    fn notify(&mut self, level: NoticeLevel, text: impl Into<String>, markdown: bool) {
        self.store.notify(level, text, markdown);
    }

    /// Mode Code pas à l'écran (mode Chat, fenêtre réduite) : ses sessions continuent, une
    /// demande ou une notification doit quand même parvenir à l'utilisateur. Ne dessine rien.
    pub fn background(&mut self, ctx: &egui::Context, shared: &mut Shared) {
        self.store.poll(&mut shared.prefs);
        self.pushes(ctx, shared);
        self.announce_waits(ctx, shared, false);
    }

    /// Une demande bloque le travail jusqu'à la réponse. Fenêtre sans focus : la barre des tâches
    /// clignote tout de suite ; message dans l'application dès qu'on y revient, sauf si la carte
    /// de la demande est à l'écran (`shown` : mode Code affiché) ou si elle a reçu sa réponse.
    fn announce_waits(&mut self, ctx: &egui::Context, shared: &mut Shared, shown: bool) {
        let focused = ctx.input(|i| i.focused);
        let fresh = self.store.take_waits();
        if !fresh.is_empty() && !focused {
            ctx.send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(egui::UserAttentionType::Informational));
        }
        self.waits.extend(fresh);
        if !focused {
            return;
        }
        for n in std::mem::take(&mut self.waits) {
            let on_screen = shown && self.store.active_id() == Some(n.session_id.as_str());
            if !on_screen && self.store.is_waiting(&n.session_id) {
                shared.toast_request(sidebar::wait_text(&n.title, n.kind, self.store.agent().name));
            }
        }
    }

    /// Notifications de bureau (outil PushNotification) : message dans l'application et,
    /// si la fenêtre n'a pas le focus, demande d'attention (barre des tâches).
    fn pushes(&mut self, ctx: &egui::Context, shared: &mut Shared) {
        let pushes = self.store.take_pushes();
        if pushes.is_empty() {
            return;
        }
        for p in &pushes {
            shared.toast(p.text());
        }
        if !ctx.input(|i| i.focused) {
            ctx.send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(egui::UserAttentionType::Informational));
        }
    }

    /// Arrêt d'une tâche en arrière-plan (panneau, dialogue de détail).
    /// Ouvre la fenêtre des échanges entre agents (sur `agent_id`, sinon le plus récent).
    fn open_agents(&mut self, agent_id: Option<String>) {
        self.menu = None;
        self.store.clear_agents();
        self.dialog = Some(Dlg::Agents(AgentsDialog::new(agent_id)));
    }

    fn stop_task(&mut self, task_id: String) {
        if self.stopping.insert(task_id.clone()) {
            let t = self.store.stop_task(&task_id);
            self.follow.insert(t, Follow::StopTask);
        }
    }

    fn panel_action(&mut self, out: PanelOut) {
        match out {
            PanelOut::Close => self.tasks_panel = None,
            PanelOut::Stop(id) => self.stop_task(id),
            PanelOut::Details(id) => {
                self.tasks_panel = None;
                self.dialog = Some(Dlg::Task(TaskDialog::new(id)));
            }
            PanelOut::DeleteCron(id) => {
                // Réponse en encart ; la liste suit par l'événement `crons`.
                self.store.delete_cron(&id);
            }
        }
    }

    fn open_new(&mut self, shared: &Shared) {
        self.store.refresh_recent_dirs();
        self.dialog = Some(Dlg::NewSession(NewSessionDialog::new(DialogMode::Create, new_session::stored_engine(shared.prefs.str(ENGINE_KEY)))));
    }

    /// Nouvelle session dans un dossier (dossier récent, « + » d'un groupe).
    fn create_in(&mut self, root: &str, shared: &Shared) {
        let t = self.store.create_session(&NewSession { root: root.to_owned(), reasoning: Some(last_reasoning(shared)), ..Default::default() });
        self.follow.insert(t, Follow::Create { from_dialog: false });
    }

    /// Nouvelle session sans dossier (accueil, « + » du groupe « Sans dossier ») : moteur
    /// choisi la dernière fois.
    fn create_scratch(&mut self, shared: &Shared) {
        let engine = new_session::stored_engine(shared.prefs.str(ENGINE_KEY));
        let t = self.store.create_session(&NewSession { scratch: true, engine, reasoning: Some(last_reasoning(shared)), ..Default::default() });
        self.follow.insert(t, Follow::Create { from_dialog: false });
    }

    fn open_menu(&mut self, query: &str, shared: &Shared) {
        let claude = self.store.session().is_some_and(SessionInfo::is_claude_code);
        if !claude {
            self.store.load_catalog(false);
            // Niveaux relus si la première lecture avait échoué (liste de secours).
            if let Some((p, m)) = self.reasoning_key(shared) {
                self.reasoning.request(&self.ctx, &shared.api, p.as_deref(), m.as_deref(), true);
            }
        }
        self.menu = Some(ModelMenu::new(query));
    }

    // --- Raisonnement --------------------------------------------------------------------

    /// Fournisseur et modèle dont on lit les niveaux de raisonnement (session Hector).
    fn reasoning_key(&self, shared: &Shared) -> Option<(Option<String>, Option<String>)> {
        self.effective(shared).filter(|e| !e.claude).map(|e| (e.provider_id, e.model))
    }

    /// Niveaux du modèle de la session, lus à la demande ; `/effort <niveau>` en attente.
    fn sync_reasoning(&mut self, shared: &mut Shared) {
        self.reasoning.poll();
        let Some((p, m)) = self.reasoning_key(shared) else {
            self.pending_effort = None;
            return;
        };
        self.reasoning.request(&self.ctx, &shared.api, p.as_deref(), m.as_deref(), false);
        if self.pending_effort.is_some() {
            if let Some(options) = self.reasoning.options(p.as_deref(), m.as_deref()) {
                if let Some(arg) = self.pending_effort.take() {
                    self.apply_effort(&arg, &options, shared);
                }
            }
        }
    }

    /// Fenêtre de contexte du modèle de la session (compteur de jetons, bandeau).
    fn sync_context(&mut self, shared: &Shared) {
        let rev = shared.settings.revision;
        if rev != self.settings_rev && !shared.settings.is_saving() {
            // Version des prompts, outils, instructions… : la session ne demande plus la même chose.
            if self.settings_rev != 0 && self.store.session().is_some() {
                self.store.reload();
            }
            self.settings_rev = rev;
        }
        let source = self.store.active_id().map(str::to_owned).zip(self.effective(shared)).map(|(id, eff)| {
            let key = format!("{id}|{}|{}", eff.provider_id.unwrap_or_default(), eff.model.unwrap_or_default());
            (id, key)
        });
        let path = source.as_ref().map(|(id, _)| format!("/api/code/sessions/{}/context", enc(id))).unwrap_or_default();
        let key = source.as_ref().map(|(_, key)| key.as_str());
        if let Some(len) = self.context.poll(&self.ctx, &shared.api, key, &path, self.store.running()) {
            self.store.set_context_length(len);
        }
    }

    /// Choix du sélecteur ou de `/effort` : enregistré pour la session et retenu pour les
    /// prochaines (dernier choix de l'utilisateur). None : rien ne change.
    fn pick_reasoning(&mut self, pick: Pick, shared: &mut Shared) -> Option<Ticket> {
        let current = self.store.session()?.reasoning_setting();
        let next = current.with(&pick);
        next.save(&mut shared.prefs, Scope::Code);
        (next != current).then(|| self.store.set_reasoning(&pick))
    }

    /// `/effort <niveau>` une fois les niveaux du modèle connus.
    fn apply_effort(&mut self, arg: &str, options: &reasoning::Options, shared: &mut Shared) {
        match reasoning::parse_level(arg, options) {
            Ok(id) => {
                let label = options.level_label(&id);
                match self.pick_reasoning(Pick::Level(id), shared) {
                    Some(t) => {
                        self.follow.insert(t, Follow::Reasoning { label });
                    }
                    None => self.notify(NoticeLevel::Info, format!("Niveau de raisonnement de la session : {label} (inchangé)."), false),
                }
            }
            Err(message) => self.notify(NoticeLevel::Warn, message, true),
        }
    }

    fn path_job(&mut self, path: String, reveal: bool) {
        // Une image ou une vidéo s'ouvre dans la visionneuse (de là, dans une autre application).
        if path.is_empty() || !reveal && hector_core::viewer::open_file(&self.ctx, &path) {
            return;
        }
        let p = path.clone();
        let task = Task::spawn(&self.ctx, move || if reveal { native::reveal(Path::new(&p)) } else { native::open_path(Path::new(&p)) });
        self.jobs.push(PathJob { path, reveal, task });
    }


    fn poll_jobs(&mut self) {
        let mut still = Vec::new();
        for mut j in std::mem::take(&mut self.jobs) {
            match j.task.take() {
                Some(Err(e)) => {
                    let verb = if j.reveal { "afficher" } else { "ouvrir" };
                    self.notify(NoticeLevel::Warn, format!("Impossible d’{verb} {} : {e}", j.path), false);
                }
                Some(Ok(())) => {}
                None if j.task.is_pending() => still.push(j),
                None => {}
            }
        }
        self.jobs = still;
        if let Some((name, mut t)) = self.export.take() {
            match t.take() {
                Some(Ok(Some(_))) => self.notify(NoticeLevel::Info, format!("Transcription exportée : {name}"), false),
                Some(Ok(None)) => {}
                Some(Err(e)) => self.notify(NoticeLevel::Warn, format!("Export impossible : {e}"), false),
                None if t.is_pending() => self.export = Some((name, t)),
                None => {}
            }
        }
    }

    /// Fournisseurs : au démarrage, puis à chaque enregistrement des réglages (clé, ajout…).
    fn sync_catalog(&mut self, shared: &Shared) {
        let rev = shared.settings.revision.wrapping_mul(1_000_003).wrapping_add(shared.providers.revision);
        match self.catalog_rev {
            None => self.store.catalog_mut().load_providers(),
            Some(r) if r != rev => {
                self.store.catalog_mut().invalidate();
                self.reasoning.invalidate();
            }
            _ => {}
        }
        self.catalog_rev = Some(rev);
    }

    /// Polices des écritures non latines rencontrées (titres des sessions).
    fn load_fonts(&mut self, shared: &mut Shared) {
        let sessions = self.store.sessions();
        let fp = sessions.iter().map(|s| s.title.len() + 1).sum::<usize>();
        if fp == self.fonts_fingerprint {
            return;
        }
        self.fonts_fingerprint = fp;
        let ctx = shared.ctx.clone();
        for s in &sessions {
            shared.fonts.ensure(&ctx, &s.title);
        }
    }

    /// Toute demande de changement de mode passe ici (sélecteur, `/mode`) : « Sans
    /// permissions » exige une confirmation. Vaut aussi pendant une demande affichée
    /// (le serveur la réévalue avec le nouveau mode).
    fn request_mode(&mut self, mode: PermissionMode, announce: bool) {
        if self.store.session().is_none() {
            return;
        }
        if mode == self.store.current_mode() {
            if announce {
                self.notify(NoticeLevel::Info, format!("Mode de permission : {} (inchangé).", mode.label()), false);
            }
            return;
        }
        if mode == PermissionMode::BypassPermissions {
            self.confirm = Some(BypassConfirm { announce, busy: false });
            return;
        }
        let t = self.store.set_mode(mode);
        self.follow.insert(t, Follow::Mode { announce });
    }

    fn select_model(&mut self, provider_id: &str, model: &str) {
        let Some(s) = self.store.session().cloned() else { return };
        if s.provider_id.as_deref() == Some(provider_id) && s.model.as_deref() == Some(model) {
            self.menu = None;
            return;
        }
        let provider = self.store.catalog().provider(provider_id).cloned();
        let label = provider.as_ref().map(|p| p.label.clone()).filter(|l| !l.is_empty()).unwrap_or_else(|| provider_id.to_owned());
        let remote = provider.as_ref().is_some_and(|p| p.is_remote());
        let t = self.store.set_model(provider_id, model);
        self.follow.insert(t, Follow::Model { prefix: format!("Modèle de la session : {label} · {model}"), remote });
    }

    fn select_claude(&mut self, model: Option<String>) {
        let Some(s) = self.store.session().cloned() else { return };
        if s.model == model {
            self.menu = None;
            return;
        }
        let label = claude_model_label(model.as_deref(), &claude_models_of(&self.store));
        let t = self.store.set_claude_model(model.as_deref());
        self.follow.insert(t, Follow::Model { prefix: format!("Modèle de Claude Code : {label}"), remote: false });
    }

    fn menu_action(&mut self, out: MenuOut, shared: &mut Shared) {
        match out {
            MenuOut::Close => self.menu = None,
            MenuOut::Select { provider_id, model } => self.select_model(&provider_id, &model),
            MenuOut::SelectClaude(m) => self.select_claude(m),
            MenuOut::Refresh => {
                self.store.load_catalog(true);
                if let Some((p, m)) = self.reasoning_key(shared) {
                    self.reasoning.refresh(&self.ctx, &shared.api, p.as_deref(), m.as_deref());
                }
            }
            MenuOut::Reasoning(pick) => {
                self.pick_reasoning(pick, shared);
            }
            MenuOut::Retry(id) => self.store.catalog_mut().load_models(&id, true),
            MenuOut::OpenSettings => {
                self.menu = None;
                shared.request(Request::OpenSettings(SettingsTab::Providers));
            }
        }
    }

    /// Saisie envoyée : commande gérée par l'interface, sinon le serveur décide.
    fn composer_actions(&mut self, out: ComposerOut, shared: &mut Shared) {
        if let Some(q) = out.search {
            self.store.search_files(&q);
            let opts = SearchOpts {
                kinds: mentions::SERVER_KINDS,
                session_id: self.store.active_id().map(str::to_owned),
                // Les chemins relatifs sont ceux du projet : la recherche des fichiers les couvre.
                skip_relative_paths: true,
                windows: hector_core::desktop::available(),
                // Hector Code travaille sur la machine du serveur : ses chemins y sont cherchés.
                local_paths: false,
            };
            self.mention_search.start(&self.ctx, &shared.api, &q, opts);
        }
        if let Some(id) = out.push_queued {
            self.store.push_queued(&id);
        }
        if let Some(id) = out.remove_queued {
            self.store.remove_queued(&id);
        }
        if out.voice_settings {
            shared.request(Request::OpenSettings(SettingsTab::Voice));
        }
        if out.interrupt {
            self.store.interrupt();
        }
        if out.cycle_mode {
            self.store.cycle_mode();
        }
        if let Some(m) = out.mode {
            self.request_mode(m, false);
        }
        if out.rewind_menu {
            self.dialog = Some(Dlg::Rewind(RewindDialog::new(None)));
        }
        if let Some((text, images)) = out.submit {
            self.store.push_history(&text);
            if images.is_empty() && out.mentions.is_empty() {
                if let Some((action, args)) = parse_client_command(&text) {
                    self.client_command(&action, &args, shared);
                    return;
                }
            }
            let list = out.mentions;
            if mentions::needs_capture(&list) || !self.captures.is_empty() {
                // Capture des fenêtres sur un fil de travail ; l'ordre des envois est gardé.
                let for_task = list.clone();
                let task = Task::spawn(&self.ctx, move || mentions::prepare(&for_task));
                self.captures.push_back(Capture { text, images, mentions: list, task });
            } else {
                let prepared = mentions::prepare(&list);
                self.send_prepared(text, images, list, prepared);
            }
        }
    }

    /// Envoie une saisie dont les mentions sont prêtes (captures jointes aux images).
    fn send_prepared(&mut self, text: String, images: Vec<Attachment>, list: Vec<Mention>, prepared: Prepared) {
        let mut all = images.clone();
        // Captures des fenêtres : sans fichier, le serveur les enregistre (nommées d'après
        // la fenêtre) et en donne le chemin au modèle.
        all.extend(prepared.images.into_iter().zip(prepared.titles.into_iter().map(Some).chain(std::iter::repeat(None))).map(|(url, title)| Attachment { name: title, ..Attachment::image(url) }));
        let t = self.store.send_with(&text, all, prepared.mentions);
        self.follow.insert(t, Follow::Send { text, images, mentions: list });
    }

    /// Envois dont la capture des fenêtres est finie, dans l'ordre.
    fn poll_captures(&mut self) {
        while let Some(front) = self.captures.front_mut() {
            let prepared = match front.task.take() {
                Some(p) => p,
                None if front.task.is_pending() => break,
                // Fil de capture interrompu : envoi sans les captures.
                None => Prepared { mentions: front.mentions.iter().map(|m| m.to_json((m.kind == mentions::MentionKind::Window).then_some(false))).collect(), ..Default::default() },
            };
            let Some(c) = self.captures.pop_front() else { break };
            self.send_prepared(c.text, c.images, c.mentions, prepared);
        }
    }

    /// Commandes traitées par l'interface (`/new`, `/model`, `/mode`…).
    fn client_command(&mut self, action: &str, args: &str, shared: &mut Shared) {
        let session = self.store.session().cloned();
        match action {
            // /btw <question> : question à côté (panneau ouvert) ; /btw seul : panneau ouvert.
            "btw" => self.open_side((!args.trim().is_empty()).then_some(args.trim())),
            // /git : panneau Git.
            "git" => self.open_git(),
            // /new : nouvelle session dans le même dossier (/clear, lui, vide la session côté serveur).
            "new" => match session {
                None => self.open_new(shared),
                Some(s) => {
                    // Session sans dossier : la nouvelle aura son propre espace (jamais celui de l'autre).
                    let new = NewSession { root: s.root, scratch: s.scratch, title: None, provider_id: s.provider_id, model: s.model, mode: Some(s.mode), engine: s.engine, reasoning: Some(last_reasoning(shared)) };
                    let t = self.store.create_session(&new);
                    self.follow.insert(t, Follow::Create { from_dialog: false });
                }
            },
            "model" => {
                if args.is_empty() {
                    self.open_menu("", shared);
                    return;
                }
                if session.as_ref().is_some_and(SessionInfo::is_claude_code) {
                    let q = args.trim().to_lowercase();
                    let list = claude_models_of(&self.store);
                    let found = list.iter().find(|m| m.id.as_deref().unwrap_or("default") == q || m.label.to_lowercase() == q || (m.id.is_none() && ["compte", "defaut", "défaut"].contains(&q.as_str())));
                    match found {
                        Some(m) => self.select_claude(m.id.clone()),
                        None => {
                            let choices = list.iter().map(|m| format!("`{}`", m.id.as_deref().unwrap_or("default"))).collect::<Vec<_>>().join(", ");
                            self.notify(NoticeLevel::Warn, format!("Modèle inconnu pour Claude Code : « {args} ». Choix possibles : {choices}."), true);
                        }
                    }
                    return;
                }
                let t = self.store.load_catalog(false);
                self.follow.insert(t, Follow::ModelSearch { args: args.to_owned() });
            }
            // /effort : menu du modèle sur la section du raisonnement ; /effort <niveau> :
            // niveau de la session, une fois connus les niveaux du modèle.
            "effort" => {
                let Some(s) = session else { return };
                if s.is_claude_code() {
                    self.notify(NoticeLevel::Warn, "Le niveau de raisonnement ne se règle pas pour une session Claude Code (abonnement).", false);
                    return;
                }
                if args.is_empty() {
                    self.open_menu("", shared);
                    self.menu = Some(ModelMenu::reasoning());
                    return;
                }
                self.pending_effort = Some(args.to_owned());
                self.sync_reasoning(shared);
            }
            "mode" => {
                if args.is_empty() {
                    let current = self.store.current_mode();
                    let modes = CODE_MODES.iter().map(|m| format!("`{}` ({})", m.mode.id(), m.label)).collect::<Vec<_>>().join(", ");
                    self.notify(NoticeLevel::Info, format!("Mode actuel : **{}**. Modes : {modes}. Changez-le avec `/mode plan`, le sélecteur de l’en-tête ou Maj+Tab.", current.label()), true);
                    return;
                }
                match PermissionMode::from_alias(args) {
                    Some(m) => self.request_mode(m, true),
                    None => self.notify(NoticeLevel::Warn, format!("Mode inconnu : « {args} ». Modes : normal, accept, plan, bypass."), false),
                }
            }
            "resume" => self.sidebar.focus_search = true,
            "rewind" => self.dialog = Some(Dlg::Rewind(RewindDialog::new(None))),
            "export" => self.export(shared),
            "add-dir" => {
                if args.is_empty() {
                    self.dialog = Some(Dlg::AddDir(NewSessionDialog::new(DialogMode::Pick, Engine::Hector)));
                } else {
                    let t = self.store.add_dir(args, false);
                    self.follow.insert(t, Follow::AddDir { from_dialog: false });
                }
            }
            "config" => shared.request(Request::OpenSettings(SettingsTab::Code)),
            other => self.notify(NoticeLevel::Warn, format!("Commande non prise en charge par l’interface : /{other}"), false),
        }
    }

    /// `/export` : transcription en Markdown, enregistrée où l'utilisateur le choisit.
    fn export(&mut self, shared: &Shared) {
        let Some(s) = self.store.session().cloned() else { return };
        let now = now_ms();
        let name = export::export_file_name(&s.title, now);
        let provider_label = if s.is_claude_code() {
            "Claude Code (abonnement)".to_owned()
        } else {
            let id = s.provider_id.clone().or_else(|| shared.active_model().0).unwrap_or_default();
            self.store.catalog().provider(&id).map(|p| p.label.clone()).filter(|l| !l.is_empty()).unwrap_or(id)
        };
        let md = export::transcript_markdown(Some(&s), self.store.messages(), &provider_label, self.store.agent().name, &export::fr_datetime(now, true));
        let task = native::save_file(&self.ctx, "Exporter la transcription", &name, ("Markdown", &["md"]), md.into_bytes());
        self.export = Some((name, task));
    }

    /// `/model <texte>` une fois le catalogue chargé.
    fn model_search(&mut self, args: &str, shared: &Shared) {
        let cat = self.store.catalog();
        if let Some(e) = cat.providers_error() {
            let msg = format!("Liste des modèles indisponible : {e}");
            self.notify(NoticeLevel::Warn, msg, false);
            self.open_menu(args, shared);
            return;
        }
        let preferred = self.effective(shared).and_then(|e| e.provider_id);
        let found = model_menu::find_models(args, cat.providers(), cat.all_models(), preferred.as_deref());
        if found.len() == 1 {
            let (p, m) = (found[0].provider_id.clone(), found[0].id.clone());
            self.select_model(&p, &m);
            return;
        }
        let failures = model_menu::failed_providers(cat.providers(), cat.all_models());
        let text = if found.is_empty() {
            let f = if failures > 0 { format!(" ({})", export::plural(failures, "fournisseur injoignable", "fournisseurs injoignables")) } else { String::new() };
            format!("Aucun modèle ne correspond à « {args} »{f}.")
        } else {
            format!("Plusieurs modèles correspondent à « {args} » : choisissez dans la liste.")
        };
        self.notify(NoticeLevel::Warn, text, false);
        self.open_menu(args, shared);
    }

    // --- Résultats des actions ---------------------------------------------------------------

    fn outcome(&mut self, o: Outcome, shared: &mut Shared) {
        let follow = self.follow.remove(&o.ticket());
        match o {
            Outcome::Sent { result, .. } => match (result, follow) {
                (SendResult::Client { action, args }, _) => self.client_command(&action, &args, shared),
                (SendResult::Failed(_), Some(Follow::Send { text, images, mentions })) => {
                    self.composer.restore(text, images);
                    self.composer.remember(mentions);
                }
                _ => {}
            },
            Outcome::Responded { .. } | Outcome::SessionDeleted { .. } | Outcome::SessionsDeleted { .. } => {}
            Outcome::SessionCreated { result, .. } => match (follow, result) {
                (Some(Follow::Create { from_dialog: true }), Ok(_)) => {
                    if matches!(self.dialog, Some(Dlg::NewSession(_))) {
                        self.dialog = None;
                    }
                    self.composer.request_focus();
                }
                (Some(Follow::Create { from_dialog: true }), Err(e)) => {
                    if let Some(Dlg::NewSession(d)) = self.dialog.as_mut() {
                        d.busy = false;
                        d.error = Some(e);
                    }
                }
                (_, Err(e)) => self.store.set_error(e),
                (_, Ok(_)) => self.composer.request_focus(),
            },
            Outcome::ModeChanged { mode, ok, .. } => {
                if let (Some(Follow::Mode { announce: true }), true) = (follow, ok) {
                    self.notify(NoticeLevel::Info, format!("Mode de permission : {}", mode.label()), false);
                }
            }
            Outcome::ModelChanged { ok, .. } => {
                if let Some(Follow::Model { prefix, remote }) = follow {
                    if ok {
                        let later = if self.store.running() { " (utilisé à partir du prochain message)" } else { "" };
                        let cloud = if remote { " Fournisseur cloud : le contenu de la session (fichiers lus, sorties de commandes) quitte la machine." } else { "" };
                        self.notify(NoticeLevel::Info, format!("{prefix}{later}.{cloud}"), false);
                        self.menu = None;
                    } else if let Some(m) = self.menu.as_mut() {
                        m.busy = false;
                    }
                }
            }
            Outcome::ReasoningChanged { ok, .. } => {
                if let (Some(Follow::Reasoning { label }), true) = (follow, ok) {
                    let later = if self.store.running() { " (dès le prochain appel du modèle)" } else { "" };
                    self.notify(NoticeLevel::Info, format!("Niveau de raisonnement de la session : {label}{later}."), false);
                }
            }
            Outcome::DirAdded { result, .. } => {
                if let Some(Follow::AddDir { from_dialog: true }) = follow {
                    match result {
                        Ok(()) => {
                            if matches!(self.dialog, Some(Dlg::AddDir(_))) {
                                self.dialog = None;
                            }
                        }
                        Err(e) => {
                            if let Some(Dlg::AddDir(d)) = self.dialog.as_mut() {
                                d.busy = false;
                                d.error = Some(if e.is_empty() { "Ajout impossible.".into() } else { e });
                            }
                        }
                    }
                }
            }
            Outcome::Rewound { result, .. } => {
                let Some(Follow::Rewind { code, conversation }) = follow else { return };
                match result {
                    Ok(report) => {
                        let root = self.store.session().map(|s| s.root.clone()).unwrap_or_default();
                        let agent = self.store.agent();
                        if conversation && !report.text.is_empty() {
                            self.store.set_draft(report.text.clone(), Vec::new());
                        }
                        self.notify(NoticeLevel::Info, export::rewind_summary(&report, code, conversation, &root, agent.name), true);
                        if let Some(w) = export::rewind_failures(&report, &root) {
                            self.notify(NoticeLevel::Warn, w, true);
                        }
                        if matches!(self.dialog, Some(Dlg::Rewind(_))) {
                            self.dialog = None;
                        }
                    }
                    Err(e) => {
                        if let Some(Dlg::Rewind(d)) = self.dialog.as_mut() {
                            d.busy = false;
                            d.error = Some(e);
                        } else {
                            self.store.set_error(e);
                        }
                    }
                }
            }
            Outcome::MemorySaved { result, .. } => {
                if let Some(Dlg::Memory(d)) = self.dialog.as_mut() {
                    match &result {
                        Ok(f) => d.saved(f),
                        Err(e) => {
                            d.busy = false;
                            d.error = Some(e.clone());
                        }
                    }
                }
            }
            Outcome::ShellKilled { result, .. } => {
                if let (Some(Follow::KillShell), Err(e)) = (follow, result) {
                    self.notify(NoticeLevel::Warn, format!("Arrêt de la commande impossible : {e}"), false);
                }
            }
            Outcome::TaskStopped { task_id, result, .. } => {
                if let Err(e) = result {
                    self.stopping.remove(&task_id);
                    if let Some(Follow::StopTask) = follow {
                        self.notify(NoticeLevel::Warn, format!("Arrêt de la tâche {task_id} impossible : {e}"), false);
                    }
                }
            }
            Outcome::ClaudeLogin { result, .. } => {
                if let Some(Dlg::NewSession(d)) = self.dialog.as_mut() {
                    match result {
                        Ok(_) => d.waiting_login = Some(std::time::Instant::now()),
                        Err(e) => d.error = Some(e),
                    }
                }
            }
            Outcome::CatalogReady { .. } => {
                if let Some(Follow::ModelSearch { args }) = follow {
                    self.model_search(&args, shared);
                }
            }
        }
    }

    // --- Dialogues ---------------------------------------------------------------------------

    fn dialogs(&mut self, ctx: &egui::Context, shared: &mut Shared) {
        let agent = self.store.agent();
        let claude_models = claude_models_of(&self.store);
        let mut ns_actions: Vec<NsAction> = Vec::new();
        let mut pick = false;
        let mut rewind: Option<RewindOut> = None;
        let mut changes: Option<ChangesOut> = None;
        let mut memory: Option<MemoryOut> = None;
        let mut task: Option<TaskDialogOut> = None;
        let mut agents_out: Option<AgentsOut> = None;
        // Échanges entre agents : liste et fil relus à l'ouverture, puis toutes les 1,5 s
        // tant qu'un agent travaille ; le fil de l'agent affiché est chargé dès qu'il change.
        if let Some(Dlg::Agents(d)) = self.dialog.as_mut() {
            let list = self.store.agents.value.as_deref().unwrap_or(&[]);
            let running = list.iter().any(|a| a.is_running());
            let current = d.current(list).map(str::to_owned);
            let refresh = d.wants_refresh(running);
            if refresh {
                self.store.load_agents();
            }
            if let Some(c) = current {
                if refresh || self.store.agent_thread_id() != Some(c.as_str()) {
                    self.store.load_agent_thread(&c);
                }
            }
            if running {
                ctx.request_repaint_after(agents_dialog::REFRESH);
            }
        }
        // Détail d'une tâche : relu à l'ouverture, puis toutes les 2 s tant qu'elle tourne.
        if let Some(Dlg::Task(d)) = self.dialog.as_mut() {
            let running = self.store.tasks().iter().any(|t| t.id == d.task_id && t.is_running());
            if d.wants_refresh(running) {
                self.store.load_task_detail(&d.task_id);
            }
            if running {
                ctx.request_repaint_after(tasks::DETAIL_REFRESH);
            }
        }
        match self.dialog.as_mut() {
            Some(Dlg::NewSession(d)) => {
                let view = NsView { info: self.store.info(), recent: self.store.recent_dirs(), fs: &self.store.fs, claude: &self.store.claude_status, claude_models: &claude_models };
                ns_actions = d.show(ctx, &view);
            }
            Some(Dlg::AddDir(d)) => {
                let session = self.store.session();
                let recent: Vec<String> = self
                    .store
                    .recent_dirs()
                    .iter()
                    .filter(|r| session.is_some_and(|s| hector_code_model::path_key(r) != hector_code_model::path_key(&s.root) && !s.dirs.iter().any(|x| hector_code_model::path_key(x) == hector_code_model::path_key(r))))
                    .cloned()
                    .collect();
                let view = NsView { info: self.store.info(), recent: &recent, fs: &self.store.fs, claude: &self.store.claude_status, claude_models: &claude_models };
                ns_actions = d.show(ctx, &view);
                pick = true;
            }
            Some(Dlg::Rewind(d)) => rewind = d.show(ctx, self.store.messages(), self.store.running(), &agent),
            Some(Dlg::Changes(d)) => changes = d.show(ctx, &self.store.changes, &agent),
            Some(Dlg::Memory(d)) => memory = d.show(ctx, &self.store.memory, &agent),
            Some(Dlg::Agents(d)) => agents_out = d.show(ctx, &self.store.agents, &self.store.agent_thread, now_ms()),
            Some(Dlg::Task(d)) => {
                let live = self.store.tasks().iter().find(|t| t.id == d.task_id);
                let stopping = self.stopping.contains(&d.task_id);
                task = d.show(ctx, live, &self.store.task_detail, now_ms(), stopping);
            }
            None => {}
        }
        for a in ns_actions {
            match a {
                NsAction::Close => self.dialog = None,
                NsAction::Submit { root, title, engine, model, scratch } => {
                    if pick {
                        let t = self.store.add_dir(&root, true);
                        self.follow.insert(t, Follow::AddDir { from_dialog: true });
                    } else {
                        shared.prefs.set(ENGINE_KEY, engine.id());
                        let t = self.store.create_session(&NewSession { root, scratch, title, provider_id: None, model, mode: None, engine, reasoning: Some(last_reasoning(shared)) });
                        self.follow.insert(t, Follow::Create { from_dialog: true });
                    }
                }
                NsAction::Browse(p) => self.store.browse(p.as_deref()),
                NsAction::CheckClaude(refresh) => self.store.load_claude_status(refresh),
                NsAction::Login => {
                    let t = self.store.claude_login();
                    self.follow.insert(t, Follow::ClaudeLogin);
                }
            }
        }
        match rewind {
            Some(RewindOut::Close) => self.dialog = None,
            Some(RewindOut::Run { message_id, code, conversation }) => {
                let t = self.store.rewind(&message_id, code, conversation);
                self.follow.insert(t, Follow::Rewind { code, conversation });
            }
            None => {}
        }
        match changes {
            Some(ChangesOut::Close) => self.dialog = None,
            Some(ChangesOut::OpenPath(p)) => self.path_job(p, false),
            None => {}
        }
        match task {
            Some(TaskDialogOut::Close) => {
                self.dialog = None;
                self.store.clear_task_detail();
            }
            Some(TaskDialogOut::Stop(id)) => self.stop_task(id),
            Some(TaskDialogOut::OpenAgents(id)) => {
                self.store.clear_task_detail();
                self.open_agents(Some(id));
            }
            Some(TaskDialogOut::OpenFile(path)) => self.path_job(path, false),
            None => {}
        }
        match agents_out {
            Some(AgentsOut::Close) => {
                self.dialog = None;
                self.store.clear_agents();
            }
            Some(AgentsOut::Select(id)) => {
                if let Some(Dlg::Agents(d)) = self.dialog.as_mut() {
                    d.selected = Some(id.clone());
                }
                self.store.load_agent_thread(&id);
            }
            None => {}
        }
        match memory {
            Some(MemoryOut::Close) => self.dialog = None,
            Some(MemoryOut::Save { path, content }) => {
                let t = self.store.save_memory(&path, &content);
                self.follow.insert(t, Follow::MemorySave);
            }
            None => {}
        }
        // Confirmation du mode « Sans permissions ».
        if let Some(c) = self.confirm.as_mut() {
            let pending_permission = self.store.pending().is_some_and(|p| p.kind == PendingKind::Permission);
            match c.show(ctx, &agent, pending_permission) {
                Some(true) => {
                    let announce = c.announce;
                    self.confirm = None;
                    let t = self.store.set_mode(PermissionMode::BypassPermissions);
                    self.follow.insert(t, Follow::Mode { announce });
                }
                Some(false) => self.confirm = None,
                None => {}
            }
        }
    }
}

/// Raisonnement d'une nouvelle session : dernier choix de l'utilisateur dans Hector Code.
fn last_reasoning(shared: &Shared) -> Setting {
    Setting::load(&shared.prefs, Scope::Code)
}

/// Modèles proposés pour une session Claude Code (`/info`, sinon la liste de secours).
fn claude_models_of(store: &CodeStore) -> Vec<ClaudeModel> {
    store.info().map(|i| i.claude_code_models.clone()).filter(|l| !l.is_empty()).unwrap_or_else(claude_code_models)
}

/// Largeur laissée au moins à la transcription à côté du navigateur.
const TRANSCRIPT_MIN: f32 = 320.0;

/// Colonne du navigateur (à droite, pleine hauteur, redimensionnable ; largeur mémorisée).
/// Fenêtre étroite : la place est partagée à parts égales avec la transcription.
/// Colonne des questions à côté (« /btw »), à gauche du navigateur s'il est ouvert.
fn side_column(ui: &mut Ui, side: &mut SidePanel, view: &SideView<'_>) -> SideOut {
    let avail = ui.available_width();
    let max = (avail - TRANSCRIPT_MIN).max(side::MIN_WIDTH);
    egui::Panel::right("code-side")
        .resizable(true)
        .default_size(side::DEFAULT_WIDTH.min(max))
        .size_range(side::MIN_WIDTH.min(max)..=max)
        .frame(Frame::new().fill(*BG_ELEV))
        .show(ui, |ui| side.show(ui, view))
        .inner
}

/// Colonne du panneau Git (« /git »), à la même place.
fn git_column(ui: &mut Ui, panel: &mut GitPanel, git: &mut GitStore, view: &GitView<'_>) -> Vec<GitOut> {
    let avail = ui.available_width();
    let max = (avail - TRANSCRIPT_MIN).max(git::MIN_WIDTH);
    egui::Panel::right("code-git")
        .resizable(true)
        // Fenêtre étroite : la conversation garde la plus grande part.
        .default_size(git::DEFAULT_WIDTH.min(avail * 0.45).clamp(git::MIN_WIDTH, max))
        .size_range(git::MIN_WIDTH..=max)
        .frame(Frame::new().fill(*BG_ELEV))
        .show(ui, |ui| panel.show(ui, git, view))
        .inner
}

fn browser_column(ui: &mut Ui, browser: &mut Browser) {
    let avail = ui.available_width();
    let roomy = avail >= TRANSCRIPT_MIN + hector_browser::MIN_WIDTH;
    let (min, max) = if roomy { (hector_browser::MIN_WIDTH, avail - TRANSCRIPT_MIN) } else { ((avail / 2.0).floor(), (avail / 2.0).floor()) };
    let wanted = browser.width().clamp(min, max);
    let resp = egui::Panel::right("code-browser")
        .resizable(roomy)
        .default_size(wanted)
        .size_range(min..=max)
        .frame(Frame::new().fill(*BG_ELEV))
        .show(ui, |ui| browser.pane(ui));
    if resp.inner.close {
        browser.set_open(false);
    }
    // Bord tiré par l'utilisateur : nouvelle largeur mémorisée (pas celle d'une fenêtre étroite).
    let width = resp.response.rect.width();
    if roomy && (width - wanted).abs() > 0.5 && ui.input(|i| i.pointer.primary_down()) {
        browser.set_width(width);
    }
}

/// Hauteur laissée au moins à la transcription au-dessus du terminal.
const TRANSCRIPT_MIN_HEIGHT: f32 = 96.0;

/// Panneau du terminal (bas de la zone principale, pleine largeur, redimensionnable ;
/// hauteur mémorisée). `reserve` : place de l'en-tête et du dock à l'image précédente ;
/// `edge` : bord survolé ou tiré à l'image précédente. Renvoie l'état du bord à cette image.
fn terminal_panel(ui: &mut Ui, terminal: &mut TerminalPanel, cwd: Option<&str>, session: Option<&str>, reserve: f32, edge: bool) -> bool {
    let avail = ui.available_height();
    // Au plus 70 % de la zone, et jamais par-dessus l'en-tête, la saisie ou une demande en
    // attente (une carte d'autorisation haute rétrécit le terminal le temps de la réponse).
    let room = avail - reserve - TRANSCRIPT_MIN_HEIGHT;
    let max = (avail * hector_terminal::MAX_SHARE).min(room).floor().max(hector_terminal::MIN_HEIGHT);
    let wanted = terminal.height().clamp(hector_terminal::MIN_HEIGHT, max);
    // La hauteur mémorisée fait foi : taille exacte, libre seulement quand le bord est survolé
    // ou tiré (egui garderait sinon la taille réduite faute de place, sans revenir ensuite à
    // la préférence).
    let panel = egui::Panel::bottom("code-terminal").resizable(true).frame(Frame::new().fill(*BG_ELEV));
    let panel = if edge { panel.default_size(wanted).size_range(hector_terminal::MIN_HEIGHT..=max) } else { panel.exact_size(wanted) };
    let resp = panel.show(ui, |ui| terminal.pane(ui, cwd, session));
    if resp.inner.close {
        terminal.set_open(false);
    }
    // Curseur de redimensionnement posé par le panneau : son bord est survolé ou tiré.
    let on_edge = ui.ctx().output(|o| matches!(o.cursor_icon, egui::CursorIcon::ResizeVertical | egui::CursorIcon::ResizeNorth | egui::CursorIcon::ResizeSouth | egui::CursorIcon::ResizeRow));
    // Bord tiré par l'utilisateur : nouvelle hauteur mémorisée.
    let h = resp.response.rect.height();
    if edge && on_edge && ui.input(|i| i.pointer.primary_down()) && (h - wanted).abs() > 0.5 {
        terminal.set_height(h);
    }
    on_edge
}

/// « Chargement de la session… » centré.
fn loading(ui: &mut Ui) {
    let rect = ui.available_rect_before_wrap();
    let label = "Chargement de la session…";
    let g = paint::one_line(ui, label, body(14.0), TEXT_DIM, rect.width());
    let total = 8.0 + 10.0 + g.size().x;
    let x = rect.center().x - total / 2.0;
    paint::busy_dot(ui, egui::pos2(x + 4.0, rect.center().y));
    paint::galley_left_center(ui, x + 18.0, rect.center().y, g, TEXT_DIM);
    let resp = ui.allocate_rect(rect, egui::Sense::hover());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Status, true, label));
}
