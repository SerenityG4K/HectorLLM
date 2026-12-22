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
use hector_code::CodeMode;
use hector_computer::{ComputerHost, Corner, PillAction};
use hector_core::motion::{self, MotionPref};
use hector_core::prefs::Prefs;
use hector_core::theme::{self, Appearance, *};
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
    pill_corner: Option<Corner>,
    started: Instant,
    last_flush: Instant,
    panics: u32,
    /// Recherche des mises à jour à faire au démarrage (application qui lance son serveur :
    /// jamais dans les tests, qui se branchent sur un serveur de test).
    update_check_due: bool,
}

impl HectorApp {
    pub fn new(cc: &eframe::CreationContext<'_>, source: ServerSource, prefs: Prefs) -> Self {
        hector_core::install(&cc.egui_ctx);
        // Apparence choisie (« system » par défaut : suit Windows), dès la première image.
        theme::set_appearance(&cc.egui_ctx, Appearance::from_pref(prefs.str(Appearance::PREF_KEY)));
        // Animations : préférence locale (« Système » par défaut : suit Windows).
        motion::set_system_reduced(crate::platform::reduced_motion());
        motion::set_pref(&cc.egui_ctx, MotionPref::from_pref(prefs.str(MotionPref::PREF_KEY)));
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
            pill_corner: None,
            started: Instant::now(),
            last_flush: Instant::now(),
            panics: 0,
            update_check_due: false,
        };
        match source {
            ServerSource::Launch => {
                app.update_check_due = true;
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
        let (api, c) = (shared.api.clone(), shared.ctx.clone());
        shared.settings.load(&api, &c);
        shared.providers.reload(&api, &c);
        self.shared = Some(shared);
        self.phase = Phase::Running;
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
        let (screen, painted) = motion::record(ui, 1.0, |ui| self.draw(ui));
        let now = motion::now(&ctx);
        let since = match self.screen {
            Some((s, t)) if s == screen => t,
            _ => {
                self.screen = Some((screen, now));
                now
            }
        };
        let t = motion::progress(&ctx, since, 0.0, 0.5);
        if t < 1.0 {
            let e = motion::ease::emphasized(t);
            let area = ctx.content_rect();
            painted.transform(&ctx, motion::scale_about(area.center(), motion::lerp(0.985, 1.0, e)));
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

        // Mises à jour : recherche au démarrage (au plus une fois toutes les 12 heures, si la
        // préférence le permet), état suivi, nouvelle version annoncée une fois.
        if std::mem::take(&mut self.update_check_due) && hector_core::update::auto_check_due(&shared.prefs, hector_core::util::now_ms()) {
            shared.prefs.set(hector_core::update::LAST_CHECK_PREF, hector_core::util::now_ms());
            let (api, c) = (shared.api.clone(), shared.ctx.clone());
            shared.update.check(&c, &api, true);
        }
        {
            let (api, c) = (shared.api.clone(), shared.ctx.clone());
            shared.update.poll(&c, &api);
        }
        if let Some(v) = shared.update.announce.take() {
            shared.toast(format!("HectorLLM {v} est disponible : Réglages › Mises à jour."));
        }

        // Visionneuse : elle prend le clavier avant l'écran en dessous.
        self.viewer.begin(&ctx);

        let screen = if shared.mode == Mode::Code { Screen::Code } else { Screen::Chat };
        match shared.mode {
            Mode::Chat => {
                let chat = self.chat.get_or_insert_with(|| ChatMode::new(shared));
                chat.ui(ui, shared, self.browser.as_mut());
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
                Request::ApplyUpdate(staged) => match hector_core::update::install() {
                    hector_core::update::Install::Packaged(dir) => match crate::update::launch(&staged, &dir) {
                        // Le remplacement attend la fin de l'application, puis la relance.
                        Ok(()) => {
                            shared.prefs.flush();
                            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        }
                        Err(e) => shared.toast_error(e),
                    },
                    hector_core::update::Install::Development => shared.toast_error("Cette copie est compilée depuis les sources : mettez-la à jour depuis le dépôt."),
                },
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

impl eframe::App for HectorApp {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        BG.to_normalized_gamma_f32()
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
                self.pill_corner = None;
            }
            return false;
        };
        let ppp = ctx.input(|i| i.viewport().native_pixels_per_point).unwrap_or(1.0).max(0.5);
        if self.pill_saved.is_none() {
            let (pos, size, maximized) = ctx.input(|i| {
                let v = i.viewport();
                (v.outer_rect.map(|r| r.min), v.inner_rect.map(|r| r.size()), v.maximized.unwrap_or(false))
            });
            self.pill_saved = Some(PillSaved { pos, size, maximized });
            if maximized {
                ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(false));
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::Decorations(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(egui::WindowLevel::AlwaysOnTop));
            // La taille minimale de la fenêtre empêcherait la réduction.
            ctx.send_viewport_cmd(egui::ViewportCommand::MinInnerSize(hector_computer::PILL_SIZE));
            ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(hector_computer::PILL_SIZE));
        }
        if self.pill_corner != Some(pill.corner) {
            // Écran principal (pixels physiques) → points ; marge de 16 points, barre des tâches en bas.
            let screen = hector_core::computer::get().and_then(|c| c.displays().into_iter().next()).map(|d| d.rect);
            let (w, h) = screen.map(|r| (r.width as f32 / ppp, r.height as f32 / ppp)).unwrap_or((1280.0, 800.0));
            let (sx, sy) = screen.map(|r| (r.x as f32 / ppp, r.y as f32 / ppp)).unwrap_or((0.0, 0.0));
            let size = hector_computer::PILL_SIZE;
            let (x, y) = match pill.corner {
                Corner::TopRight => (w - size.x - 16.0, 16.0),
                Corner::TopLeft => (16.0, 16.0),
                Corner::BottomRight => (w - size.x - 16.0, h - size.y - 64.0),
                Corner::BottomLeft => (16.0, h - size.y - 64.0),
            };
            ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(egui::pos2(sx + x, sy + y)));
            self.pill_corner = Some(pill.corner);
        }
        // Place de la pastille pour le serveur (évitement des clics), en pixels physiques.
        let rect = ctx.input(|i| i.viewport().outer_rect).map(|r| hector_core::computer::Rect {
            x: (r.min.x * ppp).round() as i32,
            y: (r.min.y * ppp).round() as i32,
            width: (r.width() * ppp).round() as i32,
            height: (r.height() * ppp).round() as i32,
        });
        let mut action = None;
        egui::CentralPanel::no_frame().frame(Frame::new().fill(*BG)).show(ui, |ui| {
            action = hector_computer::pill_ui(ui, &pill);
        });
        if let Some(computer) = self.computer.as_mut() {
            computer.set_pill_rect(rect);
            match action {
                Some(PillAction::Stop) => computer.stop(),
                Some(PillAction::Expand) => computer.expand(),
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
            ui.add_space((ui.available_height() / 2.0 - 70.0).max(20.0));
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
            ui.add_space((ui.available_height() / 2.0 - 160.0).max(20.0));
            ui.set_max_width(620.0);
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
            let enter = if motion::enabled() { (age / 0.5).clamp(0.0, 1.0) } else { 1.0 };
            let leave = if motion::enabled() { (1.0 - left / 0.32).clamp(0.0, 1.0) } else { 0.0 };
            if enter < 1.0 || left < 0.4 {
                ctx.request_repaint();
            }
            let e = motion::ease::spring(enter, 0.7);
            let gone = motion::ease::in_cubic(leave);
            let entrance = motion::Entrance {
                opacity: (enter * 2.5).min(1.0) * (1.0 - gone),
                transform: motion::offset(vec2(0.0, 26.0 * (1.0 - e) + 12.0 * gone)) * motion::scale_about(ui.max_rect().center_bottom(), motion::lerp(0.9, 1.0, e) - 0.04 * gone),
            };
            entrance.show(ui, |ui| {
                Frame::new()
                    .fill(*bg)
                    .corner_radius(CornerRadius::same(RADIUS_SM + 2))
                    .inner_margin(Margin::symmetric(16, 10))
                    .shadow(egui::epaint::Shadow { offset: [0, 6], blur: 18, spread: 0, color: shadow(50) })
                    .show(ui, |ui| {
                        ui.set_max_width(520.0);
                        ui.add(egui::Label::new(RichText::new(&t.text).size(14.0).color(fg)).wrap());
                    });
            });
            ui.add_space(6.0);
        }
    });
}
