//! Terminal intégré d'Hector Code (contrat `docs/contrat-terminal.md`, §3).
//!
//! Le **serveur fait foi** : les shells vivent dans le processus du serveur (node-pty),
//! qui tient aussi un émulateur sans fenêtre par onglet (lu par le modèle, instantané
//! des reconnexions, réponses aux requêtes du terminal). Le client **dessine** : un
//! émulateur `alacritty_terminal` par onglet, nourri par le flux SSE (instantané puis
//! sorties, analysés sur un fil de travail : `link.rs`), et envoie la saisie (clavier,
//! collage, souris) et la taille.
//!
//! Un seul ensemble d'onglets pour toute l'application. Le [`TerminalPanel`] est possédé
//! par le mode Code (qui vit tout le temps de l'application) : il ouvre le flux dès sa
//! création (le modèle peut ouvrir un onglet avant que l'utilisateur n'ouvre le
//! panneau), se reconnecte seul et reconstruit ses émulateurs à chaque `hello`.
//! [`TerminalPanel::simulated`] remplace le flux par des événements injectés (tests de
//! l'interface sans serveur : la saisie est relevée au lieu d'être envoyée).

mod boxdraw;
mod emu;
pub mod keys;
mod link;
mod pane;
pub mod proto;
mod view;

use std::collections::HashMap;
use std::time::{Duration, Instant};

use egui::Context;
use hector_core::api::{Api, ApiError};
use hector_core::prefs::Prefs;
use hector_core::Task;
use serde_json::{Value, json};

use link::{Emus, Link, Msg};
use proto::{Event, ShellInfo, State, TermInfo, tab_path};

/// Préférence : panneau ouvert.
pub const OPEN_PREF: &str = "terminal.open";
/// Préférence : hauteur du panneau (points).
pub const HEIGHT_PREF: &str = "terminal.height";
/// Hauteur par défaut et minimale du panneau.
pub const DEFAULT_HEIGHT: f32 = 260.0;
pub const MIN_HEIGHT: f32 = 120.0;
/// Hauteur maximale : part de la zone principale du mode Code.
pub const MAX_SHARE: f32 = 0.7;
/// Regroupement des redimensionnements envoyés au serveur.
const RESIZE_DELAY: Duration = Duration::from_millis(100);
/// Le bandeau d'activité reste un instant après la fin d'une action (pas de
/// clignotement entre deux outils).
const ACTIVITY_LINGER: Duration = Duration::from_millis(700);

/// Résultat du dessin du panneau.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PaneOut {
    /// L'utilisateur a fermé le panneau.
    pub close: bool,
}

/// Connexion au flux du serveur.
#[derive(Clone, Debug, PartialEq)]
enum Conn {
    /// Flux pas encore ouvert (ou en reconnexion).
    Connecting,
    /// Flux ouvert ; `hello` reçu ou non.
    Open { hello: bool },
    /// Le serveur refuse le flux : explication.
    Refused(String),
}

/// Saisie en attente d'un onglet : une requête à la fois, dans l'ordre.
#[derive(Default)]
struct Outgoing {
    queue: String,
    inflight: Option<Task<Result<Value, ApiError>>>,
}

/// Taille demandée au serveur pour un onglet (regroupée ~100 ms).
#[derive(Default)]
struct Resize {
    want: Option<(u16, u16)>,
    since: Option<Instant>,
    sent: Option<(u16, u16)>,
    inflight: Option<Task<Result<Value, ApiError>>>,
}

/// Commande envoyée au serveur, en cours.
enum JobKind {
    Create,
    Close(String),
    Rename,
    Clear,
    Restart,
}

struct Job {
    kind: JobKind,
    task: Task<Result<Value, ApiError>>,
}

/// Activité du modèle par onglet (bandeau « Hector Code exécute : … »).
#[derive(Default)]
struct Activity {
    labels: HashMap<String, (String, Instant)>,
    last: Option<(String, String, Instant)>,
}

impl Activity {
    fn set(&mut self, tab: String, label: Option<String>) {
        match label {
            Some(l) => {
                self.labels.insert(tab, (l, Instant::now()));
            }
            None => {
                if let Some((l, _)) = self.labels.remove(&tab) {
                    self.last = Some((tab, l, Instant::now()));
                }
            }
        }
    }

    /// Activité affichée (onglet, libellé), la plus récente d'abord.
    fn current(&self) -> Option<(&str, &str)> {
        if let Some((tab, (l, _))) = self.labels.iter().max_by_key(|(_, (_, at))| *at) {
            return Some((tab.as_str(), l.as_str()));
        }
        match &self.last {
            Some((tab, l, at)) if at.elapsed() < ACTIVITY_LINGER => Some((tab.as_str(), l.as_str())),
            _ => None,
        }
    }

    fn linger_left(&self) -> Option<Duration> {
        if !self.labels.is_empty() {
            return None;
        }
        self.last.as_ref().and_then(|(_, _, at)| ACTIVITY_LINGER.checked_sub(at.elapsed()))
    }

    fn forget(&mut self, tab: &str) {
        self.labels.remove(tab);
        if self.last.as_ref().is_some_and(|(t, _, _)| t == tab) {
            self.last = None;
        }
    }

    fn clear(&mut self) {
        self.labels.clear();
        self.last = None;
    }
}

/// Renommage d'un onglet en cours (double-clic sur l'onglet).
pub(crate) struct Rename {
    pub id: String,
    pub text: String,
    pub focus: bool,
}

/// Ce qu'un panneau simulé a « envoyé » (tests).
#[derive(Default)]
struct Sim {
    inputs: Vec<(String, String)>,
    commands: Vec<String>,
    views: Vec<(bool, Option<String>)>,
}

/// Terminal intégré : onglets, émulateurs, panneau, flux du serveur et saisie.
pub struct TerminalPanel {
    api: Api,
    ctx: Context,
    emus: Emus,
    link: Option<Link>,
    sim: Option<Sim>,
    conn: Conn,
    available: bool,
    error: Option<String>,
    tabs: Vec<TermInfo>,
    active: Option<String>,
    open: bool,
    height: f32,
    shells: Vec<ShellInfo>,
    default_shell: Option<String>,
    state_task: Option<Task<Result<Value, ApiError>>>,
    activity: Activity,
    inputs: HashMap<String, Outgoing>,
    resizes: HashMap<String, Resize>,
    /// Vue publiée (`POST /view`) : dernière valeur envoyée, requête en cours, échec.
    view_sent: Option<(bool, Option<String>)>,
    view_task: Option<Task<Result<Value, ApiError>>>,
    view_retry: Option<Instant>,
    jobs: Vec<Job>,
    /// Ouverture par l'utilisateur : créer un onglet s'il n'y en a aucun.
    want_first_tab: bool,
    /// Donner le focus clavier à la vue dès qu'elle est dessinée.
    focus_view: bool,
    pub(crate) renaming: Option<Rename>,
    /// Message d'erreur affiché dans le panneau (fermable).
    pub(crate) notice: Option<String>,
    pub(crate) view: view::ViewState,
    /// Contexte du dernier dessin : dossier et session pour un nouvel onglet.
    cwd: Option<String>,
    session: Option<String>,
}

impl TerminalPanel {
    /// Terminal réel : flux du serveur ouvert tout de suite. `prefs` : ouverture et hauteur
    /// mémorisées.
    pub fn new(api: Api, ctx: &Context, prefs: &Prefs) -> Self {
        let mut t = Self::base(api, ctx, prefs);
        t.link = Some(Link::start(t.api.clone(), ctx, t.emus.clone()));
        t.state_task = Some(t.fetch_state());
        t
    }

    /// Terminal sans serveur : les événements arrivent par [`TerminalPanel::inject`], la
    /// saisie et les commandes sont relevées ([`TerminalPanel::sent`]) au lieu d'être
    /// envoyées (tests de l'interface).
    pub fn simulated(api: Api, ctx: &Context, prefs: &Prefs) -> Self {
        let mut t = Self::base(api, ctx, prefs);
        t.sim = Some(Sim::default());
        t.conn = Conn::Open { hello: false };
        t
    }

    fn base(api: Api, ctx: &Context, prefs: &Prefs) -> Self {
        let height = prefs.get(HEIGHT_PREF).and_then(Value::as_f64).map(|h| h as f32).filter(|h| h.is_finite() && *h >= MIN_HEIGHT).unwrap_or(DEFAULT_HEIGHT);
        TerminalPanel {
            api,
            ctx: ctx.clone(),
            emus: Emus::default(),
            link: None,
            sim: None,
            conn: Conn::Connecting,
            available: false,
            error: None,
            tabs: Vec::new(),
            active: None,
            open: prefs.bool(OPEN_PREF) == Some(true),
            height,
            shells: Vec::new(),
            default_shell: None,
            state_task: None,
            activity: Activity::default(),
            inputs: HashMap::new(),
            resizes: HashMap::new(),
            view_sent: None,
            view_task: None,
            view_retry: None,
            jobs: Vec::new(),
            want_first_tab: false,
            focus_view: false,
            renaming: None,
            notice: None,
            view: view::ViewState::default(),
            cwd: None,
            session: None,
        }
    }

    // --- API du mode Code -----------------------------------------------------------------

    /// Panneau (onglets, vue) dessiné dans `ui`. `cwd` et `session_id` : dossier et session
    /// d'un onglet ouvert par l'utilisateur (session active).
    pub fn pane(&mut self, ui: &mut egui::Ui, cwd: Option<&str>, session_id: Option<&str>) -> PaneOut {
        self.set_context(cwd, session_id);
        self.poll();
        if self.want_first_tab && matches!(self.conn_state(), PaneState::Unavailable(_)) {
            self.want_first_tab = false;
        }
        if self.want_first_tab && self.ready() {
            self.want_first_tab = false;
            if self.tabs.is_empty() {
                self.create_tab(None);
            } else {
                self.focus_view = true;
            }
        }
        let out = pane::show(self, ui);
        self.tick();
        out
    }

    /// Une fois par image, panneau dessiné ou non : événements du flux, requêtes, vue
    /// publiée. Raccourcis globaux Ctrl+` (bascule) et Ctrl+Maj+` (nouvel onglet), touche
    /// physique sous Échap (« ² » en AZERTY), qu'ils soient pressés dans la vue ou ailleurs.
    pub fn shortcuts(&mut self, ctx: &Context, cwd: Option<&str>, session_id: Option<&str>) {
        self.set_context(cwd, session_id);
        let mut toggle = false;
        let mut new_tab = false;
        ctx.input_mut(|i| {
            i.events.retain(|e| match e {
                egui::Event::Key { key, physical_key, pressed, modifiers, .. } if (*physical_key == Some(egui::Key::Backtick) || *key == egui::Key::Backtick) && modifiers.ctrl && !modifiers.alt => {
                    if *pressed {
                        if modifiers.shift {
                            new_tab = true;
                        } else {
                            toggle = true;
                        }
                    }
                    false
                }
                _ => true,
            })
        });
        if toggle {
            self.toggle();
        }
        if new_tab {
            self.set_open(true);
            if self.ready() {
                self.create_tab(None);
            } else {
                self.want_first_tab = true;
            }
        }
        self.poll();
        self.tick();
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    /// Ouvre ou ferme le panneau ; ouvert par l'utilisateur sans onglet, il en crée un et
    /// donne le focus à la vue.
    pub fn set_open(&mut self, open: bool) {
        if self.open != open {
            self.open = open;
            if open {
                self.want_first_tab = true;
                self.focus_view = true;
            } else {
                self.want_first_tab = false;
                // Le focus quitte la vue qui disparaît.
                let id = view::view_id();
                self.ctx.memory_mut(|m| m.surrender_focus(id));
            }
            self.ctx.request_repaint();
        }
    }

    pub fn toggle(&mut self) {
        self.set_open(!self.open);
    }

    /// Le modèle agit dans le terminal (badge de l'en-tête).
    pub fn busy(&self) -> bool {
        self.activity.current().is_some()
    }

    /// Le terminal est-il disponible (flux ouvert, `hello` favorable) ?
    pub fn available(&self) -> bool {
        self.available && matches!(self.conn, Conn::Open { hello: true })
    }

    /// La vue a-t-elle le focus clavier (les raccourcis du mode Code ne s'appliquent pas) ?
    pub fn has_focus(&self, ctx: &Context) -> bool {
        self.open && ctx.memory(|m| m.has_focus(view::view_id()))
    }

    /// Ouvre le panneau sur cet onglet (bouton « Voir dans le terminal »), sans prendre
    /// le focus.
    pub fn reveal(&mut self, tab_id: &str) {
        if !self.open {
            self.open = true;
        }
        if self.tabs.iter().any(|t| t.id == tab_id) {
            self.select(tab_id);
        } else if proto::valid_id(tab_id) {
            // Onglet pas encore connu (flux en retard) : choisi à son arrivée.
            self.active = Some(tab_id.to_owned());
        }
        self.ctx.request_repaint();
    }

    pub fn height(&self) -> f32 {
        self.height
    }

    /// Hauteur choisie par l'utilisateur (bord du panneau tiré).
    pub fn set_height(&mut self, h: f32) {
        if h.is_finite() && h >= MIN_HEIGHT {
            self.height = h.round();
        }
    }

    /// Enregistre l'ouverture et la hauteur (s'ils ont changé).
    pub fn store_prefs(&self, prefs: &mut Prefs) {
        prefs.set(OPEN_PREF, self.open);
        prefs.set(HEIGHT_PREF, f64::from(self.height));
    }

    /// Fin de l'application : ferme le flux.
    pub fn shutdown(&mut self) {
        if let Some(l) = self.link.take() {
            l.stop();
        }
    }

    // --- Lecture (tests, diagnostic) --------------------------------------------------------

    /// Onglets connus (identifiant, titre).
    pub fn tabs(&self) -> Vec<(String, String)> {
        self.tabs.iter().map(|t| (t.id.clone(), t.title.clone())).collect()
    }

    pub fn active_tab(&self) -> Option<&str> {
        self.active.as_deref()
    }

    /// Texte de l'écran affiché d'un onglet (lignes de fin vides retirées).
    pub fn screen_text(&self, tab_id: &str) -> Option<String> {
        self.emus.get(tab_id).map(|e| e.lock().screen_text())
    }

    /// Texte de l'historique et de l'écran d'un onglet.
    pub fn all_text(&self, tab_id: &str) -> Option<String> {
        self.emus.get(tab_id).map(|e| e.lock().all_text())
    }

    /// Taille de l'émulateur local d'un onglet (colonnes, lignes).
    pub fn grid_size(&self, tab_id: &str) -> Option<(u16, u16)> {
        self.emus.get(tab_id).map(|e| {
            let s = e.lock().size();
            (s.cols, s.rows)
        })
    }

    /// Le flux du serveur est-il ouvert ?
    pub fn connected(&self) -> bool {
        matches!(self.conn, Conn::Open { .. })
    }

    /// Libellé de l'activité affichée.
    pub fn activity_label(&self) -> Option<String> {
        self.activity.current().map(|(_, l)| l.to_owned())
    }

    /// Événement injecté (panneau simulé, tests) : même traitement que le flux.
    pub fn inject(&mut self, event: &Value) {
        if let Some(e) = proto::parse_event(event) {
            if let Some(e) = self.emus.apply(e) {
                self.apply(e);
            }
            self.ctx.request_repaint();
        }
    }

    /// Saisie relevée par un panneau simulé, onglet par onglet (dans l'ordre).
    pub fn sent(&self) -> Vec<(String, String)> {
        self.sim.as_ref().map(|s| s.inputs.clone()).unwrap_or_default()
    }

    /// Saisie relevée pour un onglet, concaténée.
    pub fn sent_to(&self, tab_id: &str) -> String {
        self.sim.as_ref().map(|s| s.inputs.iter().filter(|(t, _)| t == tab_id).map(|(_, d)| d.as_str()).collect()).unwrap_or_default()
    }

    /// Commandes relevées par un panneau simulé (`create`, `close term-1`, `clear term-1`…).
    pub fn commands(&self) -> Vec<String> {
        self.sim.as_ref().map(|s| s.commands.clone()).unwrap_or_default()
    }

    /// Vues publiées par un panneau simulé (ouvert, onglet).
    pub fn published_views(&self) -> Vec<(bool, Option<String>)> {
        self.sim.as_ref().map(|s| s.views.clone()).unwrap_or_default()
    }

    // --- Interne : état ----------------------------------------------------------------------

    fn set_context(&mut self, cwd: Option<&str>, session_id: Option<&str>) {
        self.cwd = cwd.map(str::to_owned).filter(|c| !c.is_empty());
        self.session = session_id.map(str::to_owned).filter(|s| !s.is_empty());
    }

    /// Le serveur a dit bonjour et le terminal est disponible.
    fn ready(&self) -> bool {
        self.available()
    }

    pub(crate) fn tab(&self, id: &str) -> Option<&TermInfo> {
        self.tabs.iter().find(|t| t.id == id)
    }

    pub(crate) fn active_info(&self) -> Option<&TermInfo> {
        self.active.as_deref().and_then(|id| self.tab(id))
    }

    pub(crate) fn select(&mut self, id: &str) {
        if self.active.as_deref() != Some(id) {
            self.active = Some(id.to_owned());
            self.view.reset_pointer();
            self.ctx.request_repaint();
        }
    }

    /// Onglet voisin (Ctrl+PageHaut/PageBas).
    pub(crate) fn select_offset(&mut self, delta: i32) {
        let n = self.tabs.len() as i32;
        if n == 0 {
            return;
        }
        let i = self.active.as_deref().and_then(|a| self.tabs.iter().position(|t| t.id == a)).map_or(0, |i| i as i32);
        let j = (i + delta).rem_euclid(n) as usize;
        let id = self.tabs[j].id.clone();
        self.select(&id);
    }

    fn fetch_state(&self) -> Task<Result<Value, ApiError>> {
        let api = self.api.clone();
        Task::spawn(&self.ctx, move || api.get(proto::STATE_PATH))
    }

    fn upsert(&mut self, t: TermInfo) {
        match self.tabs.iter_mut().find(|x| x.id == t.id) {
            Some(x) => *x = t,
            None => self.tabs.push(t),
        }
    }

    /// Messages du flux, résultats des requêtes.
    fn poll(&mut self) {
        let msgs = self.link.as_ref().map(|l| l.inbox.drain()).unwrap_or_default();
        for m in msgs {
            match m {
                Msg::Connected => self.conn = Conn::Open { hello: false },
                Msg::Event(e) => self.apply(e),
                Msg::Disconnected => {
                    self.conn = Conn::Connecting;
                    self.activity.clear();
                    self.view_sent = None;
                }
                Msg::Refused(status, message) => {
                    self.available = false;
                    self.conn = Conn::Refused(if status == 404 { "Ce serveur ne propose pas le terminal intégré (route absente) : mettez HectorLLM à jour.".to_owned() } else { message });
                }
            }
        }
        if let Some(res) = hector_core::task::poll(&mut self.state_task) {
            if let Ok(v) = res {
                let st = State::from_json(&v);
                self.shells = st.shells;
                self.default_shell = st.default_shell;
                if !matches!(self.conn, Conn::Open { hello: true }) && !st.available {
                    self.error = st.error;
                }
            }
        }
        let jobs = std::mem::take(&mut self.jobs);
        for mut job in jobs {
            match job.task.take() {
                Some(res) => self.job_done(job.kind, res),
                None if job.task.is_pending() => self.jobs.push(job),
                None => {}
            }
        }
        // Mises à jour synchronisées restées ouvertes.
        if let Some(e) = self.active.as_deref().and_then(|id| self.emus.get(id)) {
            if let Some(due) = e.lock().flush_sync() {
                self.ctx.request_repaint_after(due.saturating_duration_since(Instant::now()));
            }
        }
    }

    /// Événement d'état du flux (les octets sont déjà dans les émulateurs).
    fn apply(&mut self, e: Event) {
        match e {
            Event::Hello { available, error, terminals } => {
                self.conn = Conn::Open { hello: true };
                self.available = available;
                self.error = if available { None } else { error.or_else(|| Some("Le terminal intégré est indisponible sur ce serveur.".to_owned())) };
                self.tabs = terminals;
                let keep = self.active.as_deref().is_some_and(|a| self.tabs.iter().any(|t| t.id == a));
                if !keep {
                    self.active = self.tabs.last().map(|t| t.id.clone());
                }
                self.inputs.retain(|id, _| self.tabs.iter().any(|t| &t.id == id));
                self.resizes.clear();
                self.activity.clear();
                self.view_sent = None;
                if self.sim.is_none() {
                    self.state_task = Some(self.fetch_state());
                }
            }
            Event::Snapshot { .. } => {}
            Event::Output { .. } => {}
            Event::Created(t) => {
                let id = t.id.clone();
                self.upsert(t);
                if self.active.is_none() {
                    self.active = Some(id);
                }
            }
            Event::Updated(t) => self.upsert(t),
            Event::Exited { id, exit_code } => {
                if let Some(t) = self.tabs.iter_mut().find(|t| t.id == id) {
                    t.exited = true;
                    t.busy = false;
                    t.exit_code = exit_code;
                }
            }
            Event::Closed { id } => self.forget_tab(&id),
            Event::Clear { .. } => {}
            Event::Show { id } => {
                // Le modèle commence à utiliser cet onglet : panneau ouvert, onglet au
                // premier plan, sans prendre le focus clavier.
                self.open = true;
                self.active = Some(id);
            }
            Event::Activity { id, label } => self.activity.set(id, label),
        }
    }

    fn forget_tab(&mut self, id: &str) {
        let pos = self.tabs.iter().position(|t| t.id == id);
        self.tabs.retain(|t| t.id != id);
        self.inputs.remove(id);
        self.resizes.remove(id);
        self.activity.forget(id);
        if self.renaming.as_ref().is_some_and(|r| r.id == id) {
            self.renaming = None;
        }
        if self.active.as_deref() == Some(id) {
            let next = pos.and_then(|p| self.tabs.get(p.min(self.tabs.len().saturating_sub(1)))).map(|t| t.id.clone());
            self.active = next;
        }
    }

    fn job_done(&mut self, kind: JobKind, res: Result<Value, ApiError>) {
        match (kind, res) {
            (JobKind::Create, Ok(v)) => {
                if let Some(t) = TermInfo::from_json(&v) {
                    let id = t.id.clone();
                    self.upsert(t);
                    self.select(&id);
                    self.focus_view = true;
                }
            }
            (JobKind::Create, Err(e)) => self.notice = Some(format!("Impossible d’ouvrir un terminal : {}", e.message)),
            (JobKind::Close(id), Ok(_)) => self.forget_tab(&id),
            (JobKind::Close(id), Err(e)) if e.status == 404 => self.forget_tab(&id),
            (JobKind::Close(_), Err(e)) => self.notice = Some(format!("Impossible de fermer le terminal : {}", e.message)),
            (JobKind::Rename | JobKind::Restart, Ok(v)) => {
                if let Some(t) = TermInfo::from_json(&v) {
                    self.upsert(t);
                }
            }
            (JobKind::Rename, Err(e)) => self.notice = Some(format!("Impossible de renommer le terminal : {}", e.message)),
            (JobKind::Restart, Err(e)) => self.notice = Some(format!("Impossible de relancer le shell : {}", e.message)),
            (JobKind::Clear, Ok(_)) => {}
            (JobKind::Clear, Err(e)) => self.notice = Some(format!("Impossible d’effacer le terminal : {}", e.message)),
        }
    }

    // --- Interne : commandes -----------------------------------------------------------------

    fn job(&mut self, kind: JobKind, label: String, f: impl FnOnce(&Api) -> Result<Value, ApiError> + Send + 'static) {
        if let Some(sim) = self.sim.as_mut() {
            sim.commands.push(label);
            return;
        }
        let api = self.api.clone();
        let task = Task::spawn(&self.ctx, move || f(&api));
        self.jobs.push(Job { kind, task });
    }

    /// Nouvel onglet (shell par défaut si `shell` est absent), dans le dossier de la session.
    pub(crate) fn create_tab(&mut self, shell: Option<&str>) {
        if self.jobs.iter().any(|j| matches!(j.kind, JobKind::Create)) {
            return;
        }
        let size = self.view.last_grid;
        let mut body = json!({});
        if let Some(c) = &self.cwd {
            body["cwd"] = json!(c);
        }
        if let Some(s) = &self.session {
            body["sessionId"] = json!(s);
        }
        if let Some(sh) = shell {
            body["shell"] = json!(sh);
        }
        if let Some((c, r)) = size {
            body["cols"] = json!(c);
            body["rows"] = json!(r);
        }
        let label = match shell {
            Some(sh) => format!("create {sh}"),
            None => "create".to_owned(),
        };
        self.job(JobKind::Create, label, move |api| api.post(proto::TABS_PATH, &body));
    }

    pub(crate) fn close_tab(&mut self, id: &str) {
        let id = id.to_owned();
        let path = tab_path(&id, "");
        self.job(JobKind::Close(id.clone()), format!("close {id}"), move |api| api.delete(&path));
    }

    pub(crate) fn rename_tab(&mut self, id: &str, title: &str) {
        let path = tab_path(id, "");
        let body = json!({ "title": title.trim() });
        self.job(JobKind::Rename, format!("rename {id} {}", title.trim()), move |api| api.patch(&path, &body));
    }

    pub(crate) fn clear_tab(&mut self, id: &str) {
        let path = tab_path(id, "clear");
        self.job(JobKind::Clear, format!("clear {id}"), move |api| api.post(&path, &json!({})));
    }

    pub(crate) fn restart_tab(&mut self, id: &str) {
        let path = tab_path(id, "restart");
        self.job(JobKind::Restart, format!("restart {id}"), move |api| api.post(&path, &json!({})));
    }

    /// Texte à envoyer au shell de l'onglet (file : une requête à la fois).
    pub(crate) fn send(&mut self, id: &str, data: &str) {
        if data.is_empty() || self.tab(id).is_some_and(|t| t.exited) {
            return;
        }
        self.inputs.entry(id.to_owned()).or_default().queue.push_str(data);
        self.ctx.request_repaint();
    }

    /// Taille de la vue d'un onglet : émulateur local tout de suite, serveur regroupé.
    pub(crate) fn note_grid(&mut self, id: &str, cols: u16, rows: u16) {
        let size = emu::Size::clamped(cols, rows);
        if let Some(e) = self.emus.get(id) {
            e.lock().resize(size.cols, size.rows);
        }
        // Shell arrêté : seul l'affichage suit (le serveur n'a plus de pty à redimensionner).
        if self.tab(id).is_none_or(|t| t.exited) {
            return;
        }
        let server = self.tab(id).map(|t| (t.cols, t.rows));
        let r = self.resizes.entry(id.to_owned()).or_default();
        let target = (size.cols, size.rows);
        let known = r.want.or(r.sent).or(server);
        if known != Some(target) {
            r.want = Some(target);
            r.since = Some(Instant::now());
        }
    }

    /// Requêtes dues : saisie, redimensionnements, vue publiée.
    fn tick(&mut self) {
        let mut wake: Option<Duration> = None;
        let mut soon = |d: Duration| wake = Some(wake.map_or(d, |w| w.min(d)));

        // Saisie : une requête à la fois par onglet.
        let ids: Vec<String> = self.inputs.keys().cloned().collect();
        for id in ids {
            let out = self.inputs.get_mut(&id).expect("onglet de la file");
            if let Some(t) = out.inflight.as_mut() {
                match t.take() {
                    Some(Err(e)) if e.status != 409 && e.status != 404 => eprintln!("[terminal] saisie refusée ({id}) : {}", e.message),
                    None if t.is_pending() => {
                        soon(Duration::from_millis(30));
                        continue;
                    }
                    _ => {}
                }
                out.inflight = None;
            }
            if out.queue.is_empty() {
                continue;
            }
            let data = std::mem::take(&mut out.queue);
            if let Some(sim) = self.sim.as_mut() {
                sim.inputs.push((id.clone(), data));
                continue;
            }
            let api = self.api.clone();
            let path = tab_path(&id, "input");
            out.inflight = Some(Task::spawn(&self.ctx, move || api.post(&path, &json!({ "data": data }))));
            soon(Duration::from_millis(30));
        }

        // Redimensionnements regroupés.
        let now = Instant::now();
        let ids: Vec<String> = self.resizes.keys().cloned().collect();
        for id in ids {
            let r = self.resizes.get_mut(&id).expect("onglet redimensionné");
            if let Some(t) = r.inflight.as_mut() {
                if t.take().is_none() && t.is_pending() {
                    soon(Duration::from_millis(30));
                    continue;
                }
                r.inflight = None;
            }
            let Some(want) = r.want else { continue };
            let since = r.since.unwrap_or(now);
            if now < since + RESIZE_DELAY {
                soon(since + RESIZE_DELAY - now);
                continue;
            }
            r.want = None;
            r.sent = Some(want);
            if let Some(sim) = self.sim.as_mut() {
                sim.commands.push(format!("resize {id} {}x{}", want.0, want.1));
                continue;
            }
            let api = self.api.clone();
            let path = tab_path(&id, "resize");
            r.inflight = Some(Task::spawn(&self.ctx, move || api.post(&path, &json!({ "cols": want.0, "rows": want.1 }))));
            soon(Duration::from_millis(30));
        }

        // Vue publiée : à chaque changement d'ouverture ou d'onglet affiché.
        if matches!(self.conn, Conn::Open { hello: true }) && self.available {
            if let Some(t) = self.view_task.as_mut() {
                match t.take() {
                    Some(Err(_)) => {
                        self.view_sent = None;
                        self.view_retry = Some(now + Duration::from_secs(2));
                        self.view_task = None;
                    }
                    Some(Ok(_)) => self.view_task = None,
                    None if t.is_pending() => soon(Duration::from_millis(30)),
                    None => self.view_task = None,
                }
            }
            let current = (self.open, self.active.clone());
            let retry_ok = self.view_retry.is_none_or(|r| now >= r);
            if self.view_task.is_none() && self.view_sent.as_ref() != Some(&current) && retry_ok {
                self.view_retry = None;
                self.view_sent = Some(current.clone());
                if let Some(sim) = self.sim.as_mut() {
                    sim.views.push(current);
                } else {
                    let api = self.api.clone();
                    let body = json!({ "open": current.0, "activeId": current.1 });
                    self.view_task = Some(Task::spawn(&self.ctx, move || api.post(proto::VIEW_PATH, &body)));
                }
            } else if !retry_ok {
                soon(self.view_retry.map_or(Duration::ZERO, |r| r.saturating_duration_since(now)));
            }
        }
        if let Some(left) = self.activity.linger_left() {
            soon(left);
        }
        if let Some(w) = wake {
            self.ctx.request_repaint_after(w);
        }
    }

    // --- Accès internes pour le panneau ----------------------------------------------------------

    pub(crate) fn emu(&self, id: &str) -> Option<emu::SharedEmu> {
        self.emus.get(id)
    }

    pub(crate) fn conn_state(&self) -> PaneState {
        match &self.conn {
            Conn::Refused(why) => PaneState::Unavailable(why.clone()),
            Conn::Open { hello: true } if !self.available => PaneState::Unavailable(self.error.clone().unwrap_or_else(|| "Le terminal intégré est indisponible sur ce serveur.".to_owned())),
            Conn::Open { hello: true } => PaneState::Ready,
            _ => PaneState::Connecting,
        }
    }

    pub(crate) fn take_focus_request(&mut self) -> bool {
        std::mem::take(&mut self.focus_view)
    }

    pub(crate) fn shells(&self) -> &[ShellInfo] {
        &self.shells
    }

    pub(crate) fn default_shell(&self) -> Option<&str> {
        self.default_shell.as_deref()
    }

    pub(crate) fn activity_now(&self) -> Option<(String, String)> {
        self.activity.current().map(|(t, l)| (t.to_owned(), l.to_owned()))
    }

    pub(crate) fn tab_busy_by_model(&self, id: &str) -> bool {
        self.activity.labels.contains_key(id)
    }

    pub(crate) fn tabs_ref(&self) -> &[TermInfo] {
        &self.tabs
    }
}

impl Drop for TerminalPanel {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// État de la zone de la vue.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum PaneState {
    Connecting,
    Ready,
    Unavailable(String),
}
