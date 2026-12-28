//! Coquille de l'application : démarrage du serveur, chargement des réglages,
//! assistant de premier démarrage, puis mode Chat ou Code, fenêtre des réglages
//! et notifications. La coquille possède le navigateur intégré (un seul pour toute
//! l'application, il persiste entre les modes) : le mode Code dessine son panneau, la
//! coquille place ses vues à la fin de chaque image. Elle possède aussi le contrôle de
//! l'ordinateur (`hector-computer`) : pendant que le modèle pilote, la fenêtre se réduit en
//! pastille (`pill_frame`).

use std::sync::Arc;
use std::time::{Duration, Instant};

use egui::{Align2, CornerRadius, Frame, Margin, RichText, Stroke, Ui, vec2};
use hector_browser::Browser;
use hector_chat::ChatMode;
use hector_code::{CodeMode, MiniSession};
use hector_computer::{ComputerHost, Corner, PillAction};
use hector_core::buddy;
use hector_core::computer::Rect;
use hector_core::motion::{self, MotionPref};
use hector_core::prefs::Prefs;
use hector_core::theme::{self, Appearance, *};
use hector_core::update;
use hector_core::viewer::Viewer;
use hector_core::widgets::{self, Btn};
use hector_core::{Mode, Request, Shared, Task};
use hector_settings::{Onboarding, SettingsWindow};

use crate::backend::{self, Backend, StartError};

/// Comment obtenir le serveur.
pub enum ServerSource {
    /// Démarrer (ou rejoindre) le serveur local.
    Launch,
    /// Serveur déjà lancé à cette adresse (tests).
    Attach(hector_core::Api),
}

enum Phase {
    Starting(Task<Result<Backend, StartError>>),
    Failed(StartError),
    Running,
}

/// Passerelle MCP de l'orchestrateur : les agents extérieurs se branchent au client, qui
/// relaie au serveur (crate `hector-gateway`).
struct Orchestration {
    gateway: Option<hector_gateway::Gateway>,
    status: hector_core::gateway::SharedGateway,
    /// Adresse du serveur, connue une fois qu'il a démarré.
    upstream: Arc<parking_lot::Mutex<Option<std::net::SocketAddr>>>,
    /// Dernière configuration appliquée (activée, port) : pas de nouvel essai à chaque image.
    applied: Option<(bool, u16)>,
    ctx: egui::Context,
}

impl Orchestration {
    fn new(ctx: &egui::Context, prefs: &Prefs) -> Self {
        let mut o = Orchestration { gateway: None, status: Default::default(), upstream: Default::default(), applied: None, ctx: ctx.clone() };
        // Actif la dernière fois : la passerelle s'ouvre tout de suite et attend le serveur.
        if prefs.bool(hector_core::gateway::ENABLED_PREF) == Some(true) {
            o.apply(true, hector_core::gateway::configured_port(prefs));
        }
        o
    }

    /// Ouvre, ferme ou déplace la passerelle si la configuration a changé.
    fn apply(&mut self, enabled: bool, port: u16) {
        if self.applied == Some((enabled, port)) {
            return;
        }
        self.applied = Some((enabled, port));
        if let Some(g) = self.gateway.take() {
            g.stop();
        }
        if !enabled {
            self.status.lock().state = hector_core::gateway::GatewayState::Off;
            return;
        }
        let upstream = self.upstream.clone();
        let ctx = self.ctx.clone();
        let cfg = hector_gateway::Config {
            port,
            upstream: Arc::new(move || *upstream.lock()),
            status: self.status.clone(),
            notify: Arc::new(move || ctx.request_repaint()),
            upstream_wait: Duration::from_secs(90),
        };
        // En cas d'échec (port occupé), l'erreur est dans l'état partagé (affichée par les réglages).
        self.gateway = hector_gateway::Gateway::start(cfg).ok();
    }
}

/// Écran dessiné (la coquille fond l'arrivée d'un nouvel écran).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Screen {
    Starting,
    Failed,
    Loading,
    Onboarding,
    Chat,
    Code,
    /// Fenêtre réduite en pastille (contrôle de l'ordinateur).
    Pill,
}

/// Place et taille de la fenêtre avant le mode pastille, rétablies à la sortie.
struct PillSaved {
    pos: Option<egui::Pos2>,
    size: Option<egui::Vec2>,
    maximized: bool,
}

/// Petite vue pendant le pilotage : `panel` (la discussion, par défaut) ou `bar` (une ligne).
const PILL_VIEW_PREF: &str = "computer.view";
/// Coin haut droit de la vue déplacée par l'utilisateur, en pixels physiques `[x, y]`.
const PILL_ANCHOR_PREF: &str = "computer.anchor";
/// Marge de la vue au bord de l'écran, et en bas (barre des tâches), en points.
const PILL_MARGIN: f32 = 16.0;
const PILL_BOTTOM: f32 = 64.0;

/// Place demandée pour la fenêtre en mode pastille : changée, la fenêtre bouge.
#[derive(Clone, Copy, Debug, PartialEq)]
struct PillPlace {
    /// Coin haut gauche, en pixels physiques.
    pos: (i32, i32),
    size: egui::Vec2,
    ppp: f32,
}

/// Coin haut gauche (pixels physiques) d'une vue de `size` pixels : à la place choisie par
/// l'utilisateur (`anchor`, coin haut droit : l'en-tête ne bouge pas quand la vue se replie),
/// ramenée dans l'écran où elle se trouve ; sinon dans `corner` de l'écran principal.
fn pill_origin(displays: &[Rect], anchor: Option<(i32, i32)>, corner: Corner, size: (i32, i32), margin: i32, bottom: i32) -> (i32, i32) {
    let primary = displays.first().copied().unwrap_or(Rect { x: 0, y: 0, width: 1280, height: 800 });
    let (w, h) = size;
    let within = |x: i32, y: i32, s: Rect| {
        let (max_x, max_y) = (s.x + s.width - w, s.y + s.height - h);
        (x.min(max_x).max(s.x), y.min(max_y).max(s.y))
    };
    if let Some((right, top)) = anchor {
        // Écran sous le milieu de l'en-tête ; débranché depuis : retour au coin.
        if let Some(s) = displays.iter().find(|s| s.contains(right - w / 2, top + 8)) {
            return within(right - w, top, *s);
        }
    }
    let (left, right) = (primary.x + margin, primary.x + primary.width - w - margin);
    let (up, down) = (primary.y + margin, primary.y + primary.height - h - bottom);
    match corner {
        Corner::TopRight => (right, up),
        Corner::TopLeft => (left, up),
        Corner::BottomRight => (right, down),
        Corner::BottomLeft => (left, down),
    }
}

pub struct HectorApp {
    orch: Orchestration,
    /// Écran affiché et instant de son arrivée (temps d'egui).
    screen: Option<(Screen, f64)>,
    /// Dernière lecture du réglage d'animations de Windows.
    motion_checked: Instant,
    phase: Phase,
    backend: Option<Backend>,
    shared: Option<Shared>,
    prefs: Option<Prefs>,
    chat: Option<ChatMode>,
    code: Option<CodeMode>,
    settings: Option<SettingsWindow>,
    onboarding: Option<Onboarding>,
    /// Navigateur intégré (créé quand l'adresse du serveur est connue).
    browser: Option<Browser>,
    /// Contrôle de l'ordinateur (créé quand l'adresse du serveur est connue).
    computer: Option<ComputerHost>,
    /// Visionneuse d'images et de vidéos, par-dessus l'écran courant.
    viewer: Viewer,
    pill_saved: Option<PillSaved>,
    pill_place: Option<PillPlace>,
    /// Glissement de la vue : écart entre le pointeur et son coin haut gauche (pixels physiques).
    pill_grab: Option<(i32, i32)>,
    /// Discussion de la session qui pilote, suivie pendant le mode pastille.
    mini: Option<MiniSession>,
    started: Instant,
    last_flush: Instant,
    panics: u32,
    updates: Updates,
}

/// Mises à jour côté coquille : recherche automatique et remplacement des fichiers. Tout est
/// coupé pour une application branchée sur un serveur de test.
struct Updates {
    /// Recherche automatique permise (application qui lance son serveur).
    auto: bool,
    /// Dernière vérification de l'échéance ; `None` : l'application vient de s'ouvrir.
    checked: Option<Instant>,
    /// Lance le remplacement des fichiers ; l'application se ferme ensuite.
    installer: Installer,
    /// Résultat d'une mise à jour qui vient de rouvrir l'application.
    result: Option<String>,
}

/// Lance le remplacement des fichiers décrit par un plan.
pub type Installer = Box<dyn Fn(&update::Plan) -> Result<(), String>>;

impl HectorApp {
    pub fn new(cc: &eframe::CreationContext<'_>, source: ServerSource, prefs: Prefs) -> Self {
        hector_core::install(&cc.egui_ctx);
        // Apparence choisie (« system » par défaut : suit Windows), dès la première image.
        theme::set_appearance(&cc.egui_ctx, Appearance::from_pref(prefs.str(Appearance::PREF_KEY)));
        // Animations : préférence locale (« Système » par défaut : suit Windows).
        motion::set_system_reduced(crate::platform::reduced_motion());
        motion::set_pref(&cc.egui_ctx, MotionPref::from_pref(prefs.str(MotionPref::PREF_KEY)));
        // Hector Buddy : montré par défaut, habillé selon la saison.
        buddy::set_shown(&cc.egui_ctx, prefs.bool(buddy::PREF_KEY).unwrap_or(true));
        buddy::set_wardrobe(&cc.egui_ctx, buddy::Wardrobe::from_pref(prefs.str(buddy::Wardrobe::PREF_KEY)));
        buddy::snow::set_on(&cc.egui_ctx, prefs.bool(buddy::snow::PREF_KEY).unwrap_or(true));
        let ctx = cc.egui_ctx.clone();
        let mut app = HectorApp {
            orch: Orchestration::new(&ctx, &prefs),
            screen: None,
            motion_checked: Instant::now(),
            phase: Phase::Running,
            backend: None,
            shared: None,
            prefs: Some(prefs),
            chat: None,
            code: None,
            settings: None,
            onboarding: None,
            browser: None,
            computer: None,
            viewer: Viewer::default(),
            pill_saved: None,
            pill_place: None,
            pill_grab: None,
            mini: None,
            started: Instant::now(),
            last_flush: Instant::now(),
            panics: 0,
            updates: Updates { auto: false, checked: None, installer: Box::new(|_| Err("Installation coupée : application branchée sur un serveur de test.".into())), result: None },
        };
        match source {
            ServerSource::Launch => {
                app.updates.auto = true;
                app.updates.installer = Box::new(crate::update::launch);
                app.phase = Phase::Starting(Task::spawn(&ctx, backend::start));
            }
            ServerSource::Attach(api) => app.attach(&ctx, api),
        }
        app
    }

    fn attach(&mut self, ctx: &egui::Context, api: hector_core::Api) {
        let prefs = self.prefs.take().unwrap_or_else(Prefs::in_memory);
        *self.orch.upstream.lock() = Some(api.addr());
        if self.browser.is_none() {
            self.browser = Some(Browser::new(api.clone(), ctx, &prefs));
        }
        if self.computer.is_none() {
            self.computer = Some(ComputerHost::start(api.clone(), ctx));
        }
        let mut shared = Shared::new(api, ctx, prefs);
        shared.gateway = self.orch.status.clone();
        if self.updates.auto {
            shared.update.set_place(update::install());
        }
        let (api, c) = (shared.api.clone(), shared.ctx.clone());
        shared.settings.load(&api, &c);
        shared.providers.reload(&api, &c);
        self.shared = Some(shared);
        self.phase = Phase::Running;
    }

    /// Résultat d'une mise à jour qui vient de rouvrir l'application (`ok` ou la raison de
    /// l'échec), dit une fois l'interface prête.
    pub fn set_update_result(&mut self, result: Option<String>) {
        self.updates.result = result;
    }

    /// Remplace l'installation des mises à jour (tests : aucun fichier remplacé).
    pub fn set_installer(&mut self, installer: Installer) {
        self.updates.installer = installer;
    }

    /// État partagé (tests).
    pub fn shared(&self) -> Option<&Shared> {
        self.shared.as_ref()
    }

    pub fn shared_mut(&mut self) -> Option<&mut Shared> {
        self.shared.as_mut()
    }

    /// Mode Code (tests) : créé à son premier affichage.
    pub fn code(&self) -> Option<&CodeMode> {
        self.code.as_ref()
    }

    pub fn code_mut(&mut self) -> Option<&mut CodeMode> {
        self.code.as_mut()
    }

    /// Visionneuse d'images et de vidéos (tests).
    pub fn viewer(&self) -> &Viewer {
        &self.viewer
    }

    /// Navigateur intégré (tests).
    pub fn browser(&self) -> Option<&Browser> {
        self.browser.as_ref()
    }

    pub fn browser_mut(&mut self) -> Option<&mut Browser> {
        self.browser.as_mut()
    }

    /// Remplace le navigateur par un navigateur aux vues simulées (tests hors écran : pas de
    /// WebView2, protocole hôte réel).
    pub fn simulate_browser(&mut self) {
        if let Some(s) = self.shared.as_ref() {
            if let Some(mut old) = self.browser.take() {
                old.shutdown();
            }
            self.browser = Some(Browser::simulated(s.api.clone(), &s.ctx, &s.prefs));
        }
    }

    /// Dessine l'écran courant ; un écran qui arrive (démarrage terminé, bascule Chat |
    /// Code) se lève d'un voile du fond et se pose d'un léger zoom.
    fn render(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let (screen, painted) = motion::record(ui, 1.0, |ui| {
            let screen = self.draw(ui);
            buddy::front(ui);
            screen
        });
        let now = motion::now(&ctx);
        let since = match self.screen {
            Some((s, t)) if s == screen => t,
            _ => {
                self.screen = Some((screen, now));
                now
            }
        };
        let t = motion::progress(&ctx, since, 0.0, motion::ENTER);
        if t < 1.0 {
            let e = motion::ease::emphasized(t);
            let area = ctx.content_rect();
            painted.transform(&ctx, motion::scale_about(area.center(), motion::lerp(0.99, 1.0, e)));
            ui.painter().rect_filled(area, CornerRadius::ZERO, BG.gamma_multiply(1.0 - motion::ease::out_cubic(t)));
        }
        if self.motion_checked.elapsed() > Duration::from_secs(2) {
            self.motion_checked = Instant::now();
            motion::set_system_reduced(crate::platform::reduced_motion());
        }
    }

    fn draw(&mut self, ui: &mut Ui) -> Screen {
        let ctx = ui.ctx().clone();
        match &mut self.phase {
            Phase::Starting(task) => {
                if let Some(result) = task.take() {
                    match result {
                        Ok(b) => {
                            let api = b.api.clone();
                            self.backend = Some(b);
                            self.attach(&ctx, api);
                        }
                        Err(e) => self.phase = Phase::Failed(e),
                    }
                }
                if matches!(self.phase, Phase::Starting(_)) {
                    splash(ui, "Démarrage du serveur local…", None);
                    return Screen::Starting;
                }
            }
            Phase::Failed(err) => {
                let err = err.clone();
                if failure(ui, &err) {
                    self.phase = Phase::Starting(Task::spawn(&ctx, backend::start));
                }
                return Screen::Failed;
            }
            Phase::Running => {}
        }

        // Contrôle de l'ordinateur : requêtes du serveur ; pastille pendant que le modèle pilote.
        if let Some(computer) = self.computer.as_mut() {
            computer.poll();
        }
        if self.pill_frame(ui) {
            if let Some(shared) = self.shared.as_mut() {
                shared.poll();
            }
            return Screen::Pill;
        }

        let Some(shared) = self.shared.as_mut() else { return Screen::Loading };
        shared.poll();
        if let Some(b) = self.backend.as_mut() {
            if let Some(msg) = b.exited() {
                let log = b.log_tail(30);
                self.backend = None;
                *self.orch.upstream.lock() = None;
                self.phase = Phase::Failed(StartError { message: msg, log });
                return Screen::Failed;
            }
        }

        if !shared.settings.is_loaded() {
            if let Some(err) = shared.settings.error.clone() {
                let retry = failure(ui, &StartError { message: format!("Réglages illisibles : {err}"), log: Vec::new() });
                if retry {
                    shared.settings.error = None;
                    let (api, c) = (shared.api.clone(), shared.ctx.clone());
                    shared.settings.load(&api, &c);
                }
                return Screen::Failed;
            }
            // Même écran que le démarrage du serveur : le chargement le prolonge sans fondu.
            splash(ui, "Chargement…", None);
            return Screen::Starting;
        }

        // Mode orchestrateur : passerelle MCP ouverte selon le réglage du serveur et le port
        // local ; l'état est gardé localement pour rouvrir la passerelle dès le prochain lancement.
        let orchestrator = shared.settings.at("code.orchestrator").and_then(serde_json::Value::as_bool) == Some(true);
        if shared.prefs.bool(hector_core::gateway::ENABLED_PREF) != Some(orchestrator) {
            shared.prefs.set(hector_core::gateway::ENABLED_PREF, orchestrator);
        }
        self.orch.apply(orchestrator, hector_core::gateway::configured_port(&shared.prefs));

        // Premier démarrage : assistant de bienvenue.
        if !shared.settings.bool_at("onboarded") {
            let onboarding = self.onboarding.get_or_insert_with(|| Onboarding::new(shared));
            onboarding.ui(ui, shared);
            paint_toasts(&ctx, shared);
            return Screen::Onboarding;
        }
        self.onboarding = None;

        self.updates.run(&ctx, shared);

        // Visionneuse : elle prend le clavier avant l'écran en dessous.
        self.viewer.begin(&ctx);

        let screen = if shared.mode == Mode::Code { Screen::Code } else { Screen::Chat };
        match shared.mode {
            Mode::Chat => {
                let chat = self.chat.get_or_insert_with(|| ChatMode::new(shared));
                chat.ui(ui, shared, self.browser.as_mut());
                // Les sessions Code continuent pendant qu'on est dans le Chat.
                if let Some(code) = self.code.as_mut() {
                    code.background(&ctx, shared);
                }
            }
            Mode::Code => {
                let code = self.code.get_or_insert_with(|| CodeMode::new(shared));
                if let Some(browser) = self.browser.as_mut() {
                    code.ui(ui, shared, browser);
                }
            }
        }
        if let Some(browser) = self.browser.as_ref() {
            browser.store_prefs(&mut shared.prefs);
        }

        if let Some(win) = self.settings.as_mut() {
            if !win.show(&ctx, shared) {
                self.settings = None;
            }
        }
        self.viewer.show(&ctx, shared);
        if buddy::take_hidden(&ctx) {
            shared.prefs.set(buddy::PREF_KEY, false);
            shared.toast(buddy::HIDDEN_NOTE);
        }

        for r in std::mem::take(&mut shared.requests) {
            match r {
                Request::OpenSettings(tab) => match self.settings.as_mut() {
                    Some(w) => w.open_tab(tab),
                    None => self.settings = Some(SettingsWindow::new(tab, shared)),
                },
                Request::CloseSettings => self.settings = None,
                Request::SwitchMode(mode) => {
                    shared.mode = mode;
                    shared.prefs.set("hector.mode", if mode == Mode::Code { "code" } else { "chat" });
                }
                Request::ProvidersChanged => {
                    let (api, c) = (shared.api.clone(), shared.ctx.clone());
                    shared.providers.reload(&api, &c);
                }
            }
        }
        paint_toasts(&ctx, shared);

        if self.last_flush.elapsed() > Duration::from_secs(1) {
            shared.prefs.flush();
            self.last_flush = Instant::now();
        }
        screen
    }
}

impl Updates {
    /// À chaque image : recherche automatique (à l'ouverture puis au plus toutes les 12 heures,
    /// si la préférence le permet), état suivi, plan exécuté quand le parcours y arrive.
    fn run(&mut self, ctx: &egui::Context, shared: &mut Shared) {
        match self.result.take().as_deref() {
            Some("ok") => shared.toast(format!("HectorLLM est à jour : version {}.", update::VERSION)),
            Some(e) => shared.toast_error(format!("La mise à jour n’a pas pu s’installer, rien n’a changé. {e}")),
            None => {}
        }
        let api = shared.api.clone();
        if self.auto && self.checked.is_none_or(|t| t.elapsed() > Duration::from_secs(60)) {
            let now = hector_core::util::now_ms();
            if update::auto_check_due(&shared.prefs, now, self.checked.is_none()) {
                shared.prefs.set(update::LAST_CHECK_PREF, now);
                shared.update.check(ctx, &api);
            }
            self.checked = Some(Instant::now());
        }
        shared.update.poll(ctx, &api);
        if let Some(v) = shared.update.latest().map(|l| l.version.clone()) {
            if shared.prefs.str(update::PENDING_PREF) != Some(v.as_str()) {
                shared.prefs.set(update::PENDING_PREF, v);
            }
        }
        if let Some(plan) = shared.update.take_plan() {
            match (self.installer)(&plan) {
                // Le remplacement attend la fin de l'application, puis la rouvre.
                Ok(()) => {
                    shared.prefs.flush();
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                Err(e) => shared.update.fail(e),
            }
        }
    }
}

impl eframe::App for HectorApp {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        BG.to_normalized_gamma_f32()
    }

    /// Fenêtre réduite dans la barre des tâches : egui ne dessine plus rien, mais les requêtes du
    /// serveur continuent d'arriver. Dès que le modèle pilote, la petite vue réapparaît.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if ctx.input(|i| i.viewport().minimized) != Some(true) {
            return;
        }
        if let Some(computer) = self.computer.as_mut() {
            computer.poll();
            if computer.pill().is_some() {
                ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            }
        }
        // Une demande d'Hector Code fait clignoter la barre des tâches.
        if let (Some(code), Some(shared)) = (self.code.as_mut(), self.shared.as_mut()) {
            code.background(ctx, shared);
        }
    }

    fn ui(&mut self, ui: &mut Ui, frame: &mut eframe::Frame) {
        // Jetons de couleur alignés sur le thème d'egui (Windows a pu basculer en mode
        // « Système ») : toute l'image est dessinée dans un seul thème.
        theme::sync(ui.ctx());
        // Une erreur de dessin ne doit jamais emporter l'application.
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.render(ui)));
        if outcome.is_err() {
            self.panics += 1;
            if let Some(s) = self.shared.as_mut() {
                s.toast_error("Un incident d'affichage a été évité. Le détail se trouve dans le journal.");
            }
            if self.panics > 8 {
                std::process::exit(3);
            }
        }
        // Vues du navigateur : créées, placées, montrées ou cachées d'après l'interface de
        // cette image (panneau dessiné ou non, menus ouverts) ; état publié au serveur.
        if let Some(browser) = self.browser.as_mut() {
            let ctx = ui.ctx().clone();
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| browser.end_frame(&*frame, &ctx)));
            if outcome.is_err() {
                self.panics += 1;
            }
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        if let Some(c) = self.computer.as_mut() {
            c.shutdown();
        }
        // En mode pastille, la taille à retenir est celle d'avant la pastille.
        let saved = self.pill_saved.as_ref().and_then(|p| p.size);
        if let Some(s) = self.shared.as_mut() {
            if let Some(size) = saved.or_else(|| s.ctx.input(|i| i.viewport().inner_rect).map(|r| r.size())) {
                s.prefs.set("window", serde_json::json!([size.x, size.y]));
            }
            s.prefs.flush();
        }
        if let Some(g) = self.orch.gateway.take() {
            g.stop();
        }
        if let Some(b) = self.browser.as_mut() {
            b.shutdown();
        }
        if let Some(c) = self.code.as_mut() {
            c.terminal_mut().shutdown();
        }
        if let Some(b) = self.backend.as_mut() {
            b.shutdown();
        }
        self.viewer = Viewer::default();
        hector_core::media::clean_up();
    }
}

impl HectorApp {
    /// Mode pastille (docs/contrat-ordinateur.md §4) : la fenêtre se réduit, sans décorations et
    /// toujours au premier plan, dans un coin de l'écran principal, et ne montre que la pastille ;
    /// elle reprend sa place et sa taille à la sortie. Vrai si la pastille a été dessinée.
    fn pill_frame(&mut self, ui: &mut Ui) -> bool {
        let ctx = ui.ctx().clone();
        let pill = self.computer.as_ref().and_then(|c| c.pill()).cloned();
        let Some(pill) = pill else {
            if let Some(saved) = self.pill_saved.take() {
                ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(egui::WindowLevel::Normal));
                ctx.send_viewport_cmd(egui::ViewportCommand::Decorations(true));
                ctx.send_viewport_cmd(egui::ViewportCommand::MinInnerSize(crate::MIN_WINDOW_SIZE.into()));
                if let Some(size) = saved.size {
                    ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(size));
                }
                if let Some(pos) = saved.pos {
                    ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(pos));
                }
                if saved.maximized {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(true));
                }
                self.pill_place = None;
                self.pill_grab = None;
                self.mini = None;
            }
            return false;
        };
        let ppp = ctx.pixels_per_point().max(0.5);
        let native = hector_core::computer::get();
        if self.pill_saved.is_none() {
            let (pos, size, maximized) = ctx.input(|i| {
                let v = i.viewport();
                (v.outer_rect.map(|r| r.min), v.inner_rect.map(|r| r.size()), v.maximized.unwrap_or(false))
            });
            // Fenêtre tout juste sortie de la barre des tâches : taille inconnue, reprise des
            // préférences (sans elle, la fenêtre resterait petite à la fin du pilotage).
            let size = size.or_else(|| {
                let kept = self.shared.as_ref()?.prefs.get("window")?.clone();
                Some(vec2(kept.get(0)?.as_f64()? as f32, kept.get(1)?.as_f64()? as f32))
            });
            self.pill_saved = Some(PillSaved { pos, size: size.or(Some(vec2(1200.0, 800.0))), maximized });
            if maximized {
                ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(false));
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::Decorations(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(egui::WindowLevel::AlwaysOnTop));
        }

        // Taille et place : la discussion, sauf si l'utilisateur l'a repliée (ou si Windows ne
        // sait pas la cacher aux captures).
        let prefs = self.shared.as_ref().map(|s| &s.prefs);
        let panel = pill.private && prefs.and_then(|p| p.str(PILL_VIEW_PREF)) != Some("bar");
        let size = if panel { hector_computer::PANEL_SIZE } else { hector_computer::PILL_SIZE };
        let px = |v: f32| (v * ppp).round() as i32;
        let held = ctx.input(|i| i.pointer.any_down());
        let pointer = native.and_then(|c| c.pointer());
        let pos = match (self.pill_grab, pointer) {
            // Tirée par l'en-tête : elle suit le pointeur, sans la boucle de déplacement de
            // Windows (qui lui donnerait le premier plan).
            (Some((dx, dy)), Some((x, y))) if held => (x - dx, y - dy),
            _ => {
                let displays: Vec<Rect> = native.map(|c| c.displays().iter().map(|d| d.rect).collect()).unwrap_or_default();
                // Sans la souris traversante, un clic du modèle la fait changer de coin : la place
                // choisie ne tient pas.
                let anchor = prefs.filter(|_| native.is_some_and(|c| c.click_through())).and_then(|p| p.get(PILL_ANCHOR_PREF)).and_then(|v| {
                    let n = |i: usize| v.get(i).and_then(serde_json::Value::as_i64).map(|n| n as i32);
                    Some((n(0)?, n(1)?))
                });
                pill_origin(&displays, anchor, pill.corner, (px(size.x), px(size.y)), px(PILL_MARGIN), px(PILL_BOTTOM))
            }
        };
        let place = PillPlace { pos, size, ppp };
        if self.pill_place != Some(place) {
            if self.pill_place.map(|p| (p.size, p.ppp)) != Some((size, ppp)) {
                // La taille minimale de la fenêtre empêcherait la réduction.
                ctx.send_viewport_cmd(egui::ViewportCommand::MinInnerSize(hector_computer::PILL_SIZE));
                ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(size));
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(egui::pos2(pos.0 as f32 / ppp, pos.1 as f32 / ppp)));
            self.pill_place = Some(place);
        }

        // Discussion de la session qui pilote (suivie aussi repliée : dépliée, elle est à jour).
        if self.mini.as_ref().is_none_or(|m| m.session() != pill.session) {
            self.mini = self.shared.as_ref().map(|s| MiniSession::open(s.api.clone(), &ctx, &pill.session));
        }
        if let Some(m) = self.mini.as_mut() {
            m.poll();
        }

        let mini = &mut self.mini;
        let out = egui::CentralPanel::no_frame()
            .show(ui, |ui| {
                hector_computer::pill_ui(ui, &pill, panel, |ui| {
                    if let Some(m) = mini.as_mut() {
                        m.ui(ui);
                    }
                })
            })
            .inner;

        // Place de la pastille pour le serveur et pour la souris, en pixels physiques ; pas avant
        // que la fenêtre soit réduite (le serveur attend cette place pour agir).
        let outer = ctx.input(|i| i.viewport().outer_rect);
        let reduced = outer.is_some_and(|r| r.width() <= size.x + 24.0 && r.height() <= size.y + 24.0);
        let rect = outer.filter(|_| reduced).map(|r| Rect { x: px(r.min.x), y: px(r.min.y), width: px(r.width()), height: px(r.height()) });

        if out.grip.drag_started() {
            self.pill_grab = pointer.zip(rect).map(|((x, y), r)| (x - r.x, y - r.y));
        } else if !held {
            if let (Some(_), Some(r), Some(s)) = (self.pill_grab.take(), rect, self.shared.as_mut()) {
                s.prefs.set(PILL_ANCHOR_PREF, serde_json::json!([r.x + r.width, r.y]));
            }
        }
        if let Some(computer) = self.computer.as_mut() {
            computer.set_pill_rect(rect, held);
            match out.action {
                Some(PillAction::Stop) => computer.stop(),
                Some(PillAction::Expand) => {
                    computer.expand();
                    // La vue n'a jamais le premier plan : la fenêtre le prend quand on y revient.
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                }
                Some(PillAction::Panel(open)) => {
                    if let Some(s) = self.shared.as_mut() {
                        s.prefs.set(PILL_VIEW_PREF, if open { "panel" } else { "bar" });
                    }
                    ctx.request_repaint();
                }
                None => {}
            }
        }
        true
    }

    /// Nombre d'incidents d'affichage rattrapés (tests).
    pub fn panic_count(&self) -> u32 {
        self.panics
    }

    /// Temps écoulé depuis le lancement.
    pub fn uptime(&self) -> Duration {
        self.started.elapsed()
    }
}

/// Écran d'attente centré : la marque monte lettre à lettre, un halo respire derrière
/// l'indicateur, le message arrive en fondu.
fn splash(ui: &mut Ui, text: &str, detail: Option<&str>) {
    egui::CentralPanel::no_frame().frame(Frame::new().fill(*BG)).show(ui, |ui| {
        ui.vertical_centered(|ui| {
            let tall = if buddy::shown() { 140.0 } else { 70.0 };
            ui.add_space((ui.available_height() / 2.0 - tall).max(20.0));
            // Hector Buddy se met au travail pendant que le serveur démarre.
            if buddy::hero(ui, egui::Id::unique("splash-buddy"), buddy::HERO, &buddy::Scene::of(buddy::Mood::Working)) {
                ui.add_space(12.0);
            }
            let brand = motion::cascade(ui, egui::Id::unique("splash-brand"), "HectorLLM", heavy(30.0), |i, n| ACCENT_HOVER.lerp_to_gamma(*TEXT, i as f32 / (n.max(2) - 1) as f32), 0.05);
            brand.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Heading, true, "HectorLLM"));
            ui.add_space(18.0);
            let (rect, _) = ui.allocate_exact_size(vec2(44.0, 44.0), egui::Sense::hover());
            let time = motion::now(ui.ctx());
            let glow = motion::breathe(time, 2.4, 0.35);
            ui.painter().circle_filled(rect.center(), 20.0 + 2.0 * glow, ACCENT.gamma_multiply(0.12 * glow));
            motion::paint_spinner(ui.painter(), rect.center(), 11.0, *ACCENT_HOVER, time);
            ui.ctx().request_repaint_after(Duration::from_millis(16));
            ui.add_space(14.0);
            let t = motion::appear(ui.ctx(), egui::Id::unique(("splash-text", text)), 0.25, 0.5);
            motion::Entrance::rise(motion::ease::emphasized(t), t, 6.0).show(ui, |ui| {
                ui.label(RichText::new(text).size(14.0).color(TEXT_DIM));
                if let Some(d) = detail {
                    ui.label(RichText::new(d).size(13.0).color(MUTED));
                }
            });
        });
    });
}

/// Écran d'échec ; renvoie vrai si l'utilisateur demande un nouvel essai.
fn failure(ui: &mut Ui, err: &StartError) -> bool {
    let mut retry = false;
    egui::CentralPanel::no_frame().frame(Frame::new().fill(*BG)).show(ui, |ui| {
        ui.vertical_centered(|ui| {
            let tall = if buddy::shown() { 230.0 } else { 160.0 };
            ui.add_space((ui.available_height() / 2.0 - tall).max(20.0));
            ui.set_max_width(620.0);
            if buddy::hero(ui, egui::Id::unique("failure-buddy"), buddy::HERO, &buddy::Scene::of(buddy::Mood::Sorry)) {
                ui.add_space(10.0);
            }
            ui.label(RichText::new("HectorLLM ne peut pas démarrer").font(strong(22.0)));
            ui.add_space(10.0);
            widgets::banner(ui, widgets::Tone::Error, &err.message, false);
            if !err.log.is_empty() {
                ui.add_space(8.0);
                Frame::new().fill(*CODE_BG).stroke(Stroke::new(1.0, BORDER)).corner_radius(RADIUS_SM).inner_margin(Margin::same(10)).show(ui, |ui| {
                    egui::ScrollArea::vertical().max_height(220.0).show(ui, |ui| {
                        ui.add(egui::Label::new(RichText::new(err.log.join("\n")).font(mono(12.0)).color(TEXT_DIM)).selectable(true));
                    });
                });
            }
            ui.add_space(12.0);
            if Btn::primary("Réessayer").icon("refresh").show(ui).clicked() {
                retry = true;
            }
        });
    });
    retry
}

/// Notifications en bas de la fenêtre.
/// Notifications en bas de la fenêtre : chacune monte sur un ressort à son arrivée et
/// s'efface en glissant juste avant de partir.
fn paint_toasts(ctx: &egui::Context, shared: &Shared) {
    if shared.toasts.is_empty() {
        return;
    }
    let id = egui::Id::unique("toasts");
    motion::no_pop(ctx, egui::LayerId::new(egui::Order::Tooltip, id));
    let now = Instant::now();
    egui::Area::new(id).anchor(Align2::CENTER_BOTTOM, vec2(0.0, -24.0)).order(egui::Order::Tooltip).show(ctx, |ui| {
        for t in &shared.toasts {
            let (bg, fg) = if t.error { (DANGER_FILL, ON_COLOR) } else { (TEXT, BG_ELEV) };
            let age = now.saturating_duration_since(t.born).as_secs_f32();
            let left = t.until.saturating_duration_since(now).as_secs_f32();
            let enter = if motion::enabled() { (age / motion::ENTER).clamp(0.0, 1.0) } else { 1.0 };
            let leave = if motion::enabled() { (1.0 - left / motion::BASE).clamp(0.0, 1.0) } else { 0.0 };
            if enter < 1.0 || left < 0.4 {
                ctx.request_repaint();
            }
            let e = motion::firm(enter);
            let gone = motion::ease::in_cubic(leave);
            let entrance = motion::Entrance {
                opacity: (enter * 2.5).min(1.0) * (1.0 - gone),
                transform: motion::offset(vec2(0.0, 16.0 * (1.0 - e) + 8.0 * gone)) * motion::scale_about(ui.max_rect().center_bottom(), motion::lerp(0.96, 1.0, e) - 0.02 * gone),
            };
            entrance.show(ui, |ui| {
                Frame::new()
                    .fill(*bg)
                    .corner_radius(CornerRadius::same(RADIUS))
                    .inner_margin(Margin::symmetric(16, 10))
                    .shadow(Elevation::Raised.shadow())
                    .show(ui, |ui| {
                        ui.set_max_width(520.0);
                        ui.add(egui::Label::new(RichText::new(&t.text).size(14.0).color(fg)).wrap());
                    });
            });
            ui.add_space(6.0);
        }
    });
}
