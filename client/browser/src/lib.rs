//! Navigateur intégré d'Hector Code (contrat `docs/contrat-navigateur.md`, §1 et §3).
//!
//! Le **serveur fait foi** : il pilote les pages par CDP. Le client **héberge** les vues :
//! une vue WebView2 par onglet (`wry`, fenêtres enfants de la fenêtre d'egui), le panneau
//! (onglets, barre d'adresse, bandeau d'activité) et le protocole hôte (`host.rs`) qui dit
//! au serveur où se connecter (port CDP) et ce qui est affiché.
//!
//! La coquille possède le [`Browser`], le mode Code dessine son panneau ([`Browser::pane`])
//! et la coquille appelle [`Browser::end_frame`] une fois par image, après toute l'interface
//! (création, place, visibilité des vues ; état publié au serveur).
//!
//! Un navigateur par session Code (essais Qwen4, n° 24) : chaque onglet appartient à une
//! session (ou à aucune), chaque session a son onglet actif et son profil WebView2
//! (`profiles.rs`) ; le panneau montre le navigateur de la session ouverte
//! ([`Browser::set_session`]). Pendant que le modèle agit sur un onglet qui n'est pas à
//! l'écran, sa vue est rendue hors de la zone visible de la fenêtre (une page cachée ne se
//! capture pas) : une session travaille sans déranger celle que l'utilisateur regarde. Face
//! à un serveur plus ancien (bonjour sans `perSession`), les onglets restent partagés.
//!
//! Sans WebView2 (autre système, runtime absent, pas de fenêtre native : tests hors écran),
//! le navigateur est indisponible : le panneau l'explique et le flux hôte n'est pas ouvert
//! (le serveur utilise alors Edge sans fenêtre). [`Browser::simulated`] remplace les vues
//! par des vues simulées (tests de l'interface et du protocole, sans WebView2).

pub mod address;
pub mod host;
#[cfg(windows)]
mod native;
mod pane;
pub mod profiles;

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use egui::{Context, Rect};
use hector_core::Api;
use hector_core::prefs::Prefs;
use raw_window_handle::{HandleError, HasWindowHandle, WindowHandle};
use serde_json::{Value, json};

use host::{HostEvent, HostLink, HostMsg};

/// Préférence : panneau ouvert.
pub const OPEN_PREF: &str = "browser.open";
/// Préférence : largeur du panneau (points).
pub const WIDTH_PREF: &str = "browser.width";
/// Largeur par défaut et minimale du panneau.
pub const DEFAULT_WIDTH: f32 = 560.0;
pub const MIN_WIDTH: f32 = 320.0;
/// Le bandeau d'activité reste affiché un instant après la fin d'une action : les outils
/// enchaînés (BrowserBatch) ne le font pas clignoter.
const ACTIVITY_LINGER: Duration = Duration::from_millis(700);
/// Délai avant la création de la vue d'un lien ouvert dans un nouvel onglet.
#[cfg(windows)]
const NEW_TAB_DELAY: Duration = Duration::from_millis(500);
/// Relecture de l'adresse de l'onglet affiché (pages qui changent d'adresse sans chargement).
#[cfg(windows)]
const URL_POLL: Duration = Duration::from_millis(500);
/// Attente avant de créer une vue quand une vue hors écran vient d'être montrée ou cachée.
#[cfg(windows)]
const CREATE_SETTLE: Duration = Duration::from_millis(600);
/// Taille des vues qui ne sont pas à l'écran, cachées ou rendues hors de la zone visible
/// pendant que le modèle y agit (points, soit des pixels CSS à l'échelle de la fenêtre) :
/// un écran d'ordinateur en paysage, et non la colonne du panneau, haute et étroite.
pub const OFFSCREEN_PAGE: (f32, f32) = (1280.0, 800.0);

/// Résultat du dessin du panneau.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PaneOut {
    /// L'utilisateur a fermé le panneau.
    pub close: bool,
}

/// Fenêtre sans poignée native (tests hors écran) : les vues ne peuvent pas être créées.
pub struct NoWindow;

impl HasWindowHandle for NoWindow {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        Err(HandleError::NotSupported)
    }
}

/// Disponibilité de WebView2.
#[derive(Clone, Debug, PartialEq)]
enum Avail {
    /// Pas encore vérifiée (première image).
    Unknown,
    Ready,
    /// Raison, affichée par le panneau.
    Unavailable(String),
}

/// Moteur des vues.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Engine {
    Native,
    /// Vues simulées : l'adresse change aussitôt, historique tenu ici (tests).
    Simulated,
}

/// Un onglet du panneau.
#[derive(Clone, Debug, Default)]
pub(crate) struct Tab {
    pub id: String,
    /// Session Code de l'onglet (None : aucune session, ou serveur à onglets partagés).
    pub session: Option<String>,
    pub url: String,
    pub title: String,
    pub loading: bool,
    pub can_back: bool,
    pub can_forward: bool,
    /// Historique d'une vue simulée (adresses, position).
    sim_history: Vec<String>,
    sim_pos: usize,
}

/// Commande pour les vues, exécutée à la fin de l'image (création : fenêtre requise).
#[derive(Clone, Debug, PartialEq)]
enum Cmd {
    /// `profile` : profil WebView2 de la session de l'onglet.
    Create { tab: String, url: String, profile: Option<String> },
    /// Effacer les données de navigation du profil de cette vue (session supprimée).
    ClearData(String),
    Load { tab: String, url: String },
    Back(String),
    Forward(String),
    Reload(String),
    Close(String),
    AllowDownload { tab: String, url: String },
    Focus(String),
}

/// Téléchargement refusé, en attente du choix de l'utilisateur.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct DownloadAsk {
    pub tab: String,
    pub url: String,
    pub file: String,
}

/// Activité du modèle (bandeau « Hector Code agit : … »).
#[derive(Default)]
struct Activity {
    /// Libellé en cours par onglet (None : onglet inconnu), avec son heure.
    labels: HashMap<Option<String>, (String, Instant)>,
    /// Dernier libellé terminé, gardé un instant (pas de clignotement entre deux outils).
    last: Option<(Option<String>, String, Instant)>,
}

impl Activity {
    fn set(&mut self, tab: Option<String>, label: Option<String>) {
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

    /// Libellé affiché (onglet, texte), le plus récent d'abord, parmi les onglets que `keep`
    /// retient (ceux de la session affichée).
    fn current_where(&self, keep: impl Fn(Option<&str>) -> bool) -> Option<(Option<&str>, &str)> {
        if let Some((tab, (l, _))) = self.labels.iter().filter(|(t, _)| keep(t.as_deref())).max_by_key(|(_, (_, at))| *at) {
            return Some((tab.as_deref(), l.as_str()));
        }
        match &self.last {
            Some((tab, l, at)) if at.elapsed() < ACTIVITY_LINGER && keep(tab.as_deref()) => Some((tab.as_deref(), l.as_str())),
            _ => None,
        }
    }

    /// Le modèle agit-il en ce moment sur cet onglet ?
    fn acting_on(&self, tab: &str) -> bool {
        self.labels.keys().any(|t| t.as_deref() == Some(tab))
    }

    /// Délai avant la disparition du bandeau (pour redessiner à temps).
    fn linger_left(&self) -> Option<Duration> {
        if !self.labels.is_empty() {
            return None;
        }
        self.last.as_ref().and_then(|(_, _, at)| ACTIVITY_LINGER.checked_sub(at.elapsed()))
    }

    fn forget_tab(&mut self, tab: &str) {
        self.labels.remove(&Some(tab.to_owned()));
        if self.last.as_ref().is_some_and(|(t, _, _)| t.as_deref() == Some(tab)) {
            self.last = None;
        }
    }

    fn clear(&mut self) {
        self.labels.clear();
        self.last = None;
    }
}

/// Ce que le panneau a dessiné pendant l'image.
#[derive(Clone, Copy, Debug, Default)]
struct Drawn {
    /// Zone de la page (points), si le panneau a été dessiné.
    page: Option<Rect>,
}

/// Navigateur intégré : onglets, vues, panneau et protocole hôte.
pub struct Browser {
    api: Api,
    ctx: Context,
    engine: Engine,
    avail: Avail,
    open: bool,
    width: f32,
    tabs: Vec<Tab>,
    /// Onglet actif de chaque session (clé None : sans session).
    actives: HashMap<Option<String>, String>,
    /// Session ouverte dans le mode Code (None : aucune).
    session: Option<String>,
    /// Le serveur sépare les navigateurs par session (son bonjour le dit) ; sinon, onglets partagés.
    per_session: bool,
    activity: Activity,
    download: Option<DownloadAsk>,
    /// Barre d'adresse : texte saisi, et (onglet, adresse) qu'il reflète.
    address: String,
    address_of: Option<(Option<String>, String)>,
    /// Donner le focus à la barre d'adresse à la prochaine image.
    focus_address: bool,
    host: Option<HostLink>,
    /// Port CDP choisi au démarrage ; publié une fois la première vue créée.
    cdp_port: Option<u16>,
    started: bool,
    /// WebView2 a échoué (publié au serveur, qui passe en Edge sans fenêtre).
    error: Option<String>,
    cmds: Vec<Cmd>,
    /// Créations différées (vue d'un lien ouvert dans un nouvel onglet), avec leur échéance.
    later: Vec<(Instant, Cmd)>,
    drawn: Drawn,
    /// Une vue est réellement affichée (dernière image).
    visible: bool,
    /// La zone de la page est masquée par un menu ou une fenêtre (dernière image).
    occluded: bool,
    /// Session et onglet affichés, visibilité, ouverture, nombre d'onglets et onglets rendus
    /// publiés à l'image précédente (un changement est publié tout de suite).
    last_key: Option<(Option<String>, Option<String>, bool, bool, usize, Vec<String>)>,
    data_dir: Option<PathBuf>,
    #[cfg(windows)]
    views: Option<native::Views>,
}

impl Browser {
    /// Navigateur réel (vues WebView2). `prefs` : ouverture et largeur mémorisées, dossier
    /// des données WebView2 (`<dossier du fichier de préférences>/browser`).
    pub fn new(api: Api, ctx: &Context, prefs: &Prefs) -> Self {
        Self::with_engine(api, ctx, prefs, Engine::Native)
    }

    /// Navigateur aux vues simulées (tests : panneau et protocole hôte sans WebView2).
    pub fn simulated(api: Api, ctx: &Context, prefs: &Prefs) -> Self {
        let mut b = Self::with_engine(api, ctx, prefs, Engine::Simulated);
        b.avail = Avail::Ready;
        b.host = Some(HostLink::start(b.api.clone(), ctx));
        b
    }

    fn with_engine(api: Api, ctx: &Context, prefs: &Prefs, engine: Engine) -> Self {
        let width = prefs.get(WIDTH_PREF).and_then(Value::as_f64).map(|w| w as f32).filter(|w| w.is_finite() && *w >= MIN_WIDTH).unwrap_or(DEFAULT_WIDTH);
        let data_dir = prefs.path().and_then(|p| p.parent()).map(|d| d.join("browser"));
        Browser {
            api,
            ctx: ctx.clone(),
            engine,
            avail: Avail::Unknown,
            open: prefs.bool(OPEN_PREF) == Some(true),
            width,
            tabs: Vec::new(),
            actives: HashMap::new(),
            session: None,
            per_session: false,
            activity: Activity::default(),
            download: None,
            address: String::new(),
            address_of: None,
            focus_address: false,
            host: None,
            cdp_port: None,
            started: false,
            error: None,
            cmds: Vec::new(),
            later: Vec::new(),
            drawn: Drawn::default(),
            visible: false,
            occluded: false,
            last_key: None,
            data_dir,
            #[cfg(windows)]
            views: None,
        }
    }

    // --- Panneau ---------------------------------------------------------------------

    /// Panneau (onglets, barre d'adresse, zone de page) dessiné dans `ui`.
    pub fn pane(&mut self, ui: &mut egui::Ui) -> PaneOut {
        pane::show(self, ui)
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn set_open(&mut self, open: bool) {
        if self.open != open {
            self.open = open;
            self.ctx.request_repaint();
        }
    }

    pub fn toggle(&mut self) {
        self.set_open(!self.open);
    }

    /// Largeur mémorisée du panneau (points).
    pub fn width(&self) -> f32 {
        self.width
    }

    /// Largeur choisie par l'utilisateur (bord du panneau tiré).
    pub fn set_width(&mut self, width: f32) {
        if width.is_finite() && width >= MIN_WIDTH {
            self.width = width.round();
        }
    }

    /// Enregistre l'ouverture et la largeur dans les préférences (s'ils ont changé).
    pub fn store_prefs(&self, prefs: &mut Prefs) {
        prefs.set(OPEN_PREF, self.open);
        prefs.set(WIDTH_PREF, f64::from(self.width));
    }

    /// Le modèle agit dans le navigateur de la session affichée (indicateur de l'en-tête).
    pub fn busy(&self) -> bool {
        self.shown_activity().is_some()
    }

    /// Libellé de l'activité affichée (« Clic sur « Envoyer » »).
    pub fn activity_label(&self) -> Option<String> {
        self.shown_activity().map(|(_, l)| l.to_owned())
    }

    /// Activité du modèle sur les onglets de la session affichée (onglet, libellé).
    pub(crate) fn shown_activity(&self) -> Option<(Option<&str>, &str)> {
        self.activity.current_where(|tab| match tab {
            Some(t) => self.tab(t).is_none_or(|x| x.session == self.view_key()),
            None => true,
        })
    }

    /// Session ouverte dans le mode Code (None : aucune) : le panneau montre son navigateur.
    /// Appelée à chaque image par le mode Code.
    pub fn set_session(&mut self, session: Option<&str>) {
        if self.session.as_deref() != session {
            self.session = session.map(str::to_owned);
            self.address_of = None;
            self.ctx.request_repaint();
        }
    }

    /// Session dont le navigateur est affiché (tests, diagnostic).
    pub fn session(&self) -> Option<&str> {
        self.session.as_deref()
    }

    /// Clé des onglets affichés : la session ouverte, ou None face à un serveur à onglets partagés.
    pub(crate) fn view_key(&self) -> Option<String> {
        if self.per_session { self.session.clone() } else { None }
    }

    /// Onglets de la session affichée, dans l'ordre.
    pub(crate) fn shown_tabs(&self) -> impl Iterator<Item = &Tab> {
        let key = self.view_key();
        self.tabs.iter().filter(move |t| t.session == key)
    }

    /// Onglet actif de la session affichée.
    pub(crate) fn active_id(&self) -> Option<&str> {
        self.actives.get(&self.view_key()).map(String::as_str)
    }

    /// Téléchargement en attente, s'il vient d'un onglet de la session affichée.
    pub(crate) fn shown_download(&self) -> Option<&DownloadAsk> {
        self.download.as_ref().filter(|d| self.tab(&d.tab).is_some_and(|t| t.session == self.view_key()))
    }

    /// Le navigateur est-il indisponible (et pourquoi) ?
    pub fn unavailable(&self) -> Option<&str> {
        match &self.avail {
            Avail::Unavailable(why) => Some(why),
            _ => None,
        }
    }

    /// Le flux hôte est-il ouvert (le serveur pilote les pages du panneau) ?
    pub fn host_connected(&self) -> bool {
        self.host.as_ref().is_some_and(HostLink::connected)
    }

    /// Onglets de la session affichée (identifiant, adresse, titre) et son onglet actif (tests,
    /// diagnostic).
    pub fn tabs(&self) -> Vec<(String, String, String)> {
        self.shown_tabs().map(|t| (t.id.clone(), t.url.clone(), t.title.clone())).collect()
    }

    /// Tous les onglets, toutes sessions confondues (identifiant, session) (tests, diagnostic).
    pub fn all_tabs(&self) -> Vec<(String, Option<String>)> {
        self.tabs.iter().map(|t| (t.id.clone(), t.session.clone())).collect()
    }

    pub fn active_tab(&self) -> Option<&str> {
        self.active_id()
    }

    /// Ouvre une adresse dans un nouvel onglet au premier plan (TranscriptAction::OpenUrl).
    /// Navigateur indisponible : l'adresse s'ouvre dans le navigateur de l'utilisateur.
    pub fn open_url(&mut self, url: &str) {
        let url = url.trim();
        if url.is_empty() {
            return;
        }
        if let Avail::Unavailable(_) = self.avail {
            if address::is_web(url) {
                self.ctx.open_url(egui::OpenUrl::new_tab(url));
            }
            return;
        }
        self.set_open(true);
        let key = self.view_key();
        self.new_tab(address::new_tab_id(), url.to_owned(), true, key);
    }

    /// Une fois par image, après toute l'interface : crée, place, montre ou cache les vues ;
    /// publie l'état au serveur.
    pub fn end_frame(&mut self, window: &impl HasWindowHandle, ctx: &Context) {
        let drawn = std::mem::take(&mut self.drawn);
        if self.avail == Avail::Unknown {
            self.check_availability(window);
        }
        // Événements du serveur.
        let msgs = self.host.as_mut().map(HostLink::drain).unwrap_or_default();
        for m in msgs {
            match m {
                HostMsg::Event(e) => self.apply(e),
                HostMsg::Disconnected => self.activity.clear(),
                HostMsg::Connected => {}
            }
        }
        self.run_commands(window);
        self.poll_views();

        // Zone de la page : masquée par un menu, une fenêtre ou une fenêtre modale ?
        let page = drawn.page.filter(|r| r.width() >= 8.0 && r.height() >= 8.0);
        self.occluded = page.is_some_and(|r| occluded(ctx, r));
        let show = self.open && page.is_some() && !self.occluded && self.active_id().is_some() && self.avail == Avail::Ready;
        self.visible = show && self.active_view_ready();
        self.place_views(ctx, page, show);
        self.focus_on_click(ctx, page, show);

        // État publié au serveur : tout de suite quand la session ou l'onglet affichés, la
        // visibilité, l'ouverture, la liste des onglets ou les onglets rendus changent (une
        // capture attend `rendered`) ; regroupé sinon (titres, adresses, chargements).
        let rendered: Vec<String> = self.tabs.iter().filter(|t| self.tab_rendered(&t.id)).map(|t| t.id.clone()).collect();
        let key = (self.view_key(), self.active_id().map(str::to_owned), self.visible, self.open, self.tabs.len(), rendered);
        let urgent = self.last_key.as_ref() != Some(&key);
        self.last_key = Some(key);
        let state = self.host_state();
        if let Some(h) = self.host.as_mut() {
            h.set_state(state, urgent);
            if let Some(wait) = h.tick() {
                ctx.request_repaint_after(wait);
            }
        }
        if let Some(left) = self.activity.linger_left() {
            ctx.request_repaint_after(left);
        }
        #[cfg(windows)]
        if self.open && self.visible {
            ctx.request_repaint_after(URL_POLL);
        }
    }

    /// Fin de l'application : ferme le flux hôte et détruit les vues.
    pub fn shutdown(&mut self) {
        if let Some(mut h) = self.host.take() {
            h.stop();
        }
        #[cfg(windows)]
        if let Some(v) = self.views.as_mut() {
            v.clear();
        }
    }

    // --- Disponibilité ---------------------------------------------------------------

    fn check_availability(&mut self, window: &impl HasWindowHandle) {
        if self.engine == Engine::Simulated {
            self.avail = Avail::Ready;
            return;
        }
        self.avail = match self.native_unavailable(window) {
            Some(why) => Avail::Unavailable(why),
            None => Avail::Ready,
        };
        if self.avail == Avail::Ready {
            self.cdp_port = free_port();
            self.host = Some(HostLink::start(self.api.clone(), &self.ctx));
        } else {
            // Onglets demandés avant la vérification (liens de la transcription) : dans le
            // navigateur de l'utilisateur.
            for t in std::mem::take(&mut self.tabs) {
                if address::is_web(&t.url) {
                    self.ctx.open_url(egui::OpenUrl::new_tab(&t.url));
                }
            }
            self.actives.clear();
            self.cmds.clear();
        }
    }

    #[cfg(windows)]
    fn native_unavailable(&self, window: &impl HasWindowHandle) -> Option<String> {
        if window.window_handle().is_err() {
            return Some("La fenêtre n’a pas de poignée native pour accueillir les pages.".into());
        }
        if native::runtime_version().is_none() {
            return Some("Microsoft Edge WebView2 Runtime est introuvable : installez-le pour afficher les pages ici.".into());
        }
        if self.data_dir.is_none() {
            return Some("Dossier des préférences inconnu : le profil du navigateur ne peut pas être créé.".into());
        }
        None
    }

    #[cfg(not(windows))]
    fn native_unavailable(&self, _window: &impl HasWindowHandle) -> Option<String> {
        Some("Le navigateur intégré n’est disponible que sous Windows (WebView2).".into())
    }

    // --- Onglets ---------------------------------------------------------------------

    pub(crate) fn tab(&self, id: &str) -> Option<&Tab> {
        self.tabs.iter().find(|t| t.id == id)
    }

    fn tab_mut(&mut self, id: &str) -> Option<&mut Tab> {
        self.tabs.iter_mut().find(|t| t.id == id)
    }

    /// Onglet actif de la session affichée.
    pub(crate) fn active(&self) -> Option<&Tab> {
        self.active_id().and_then(|id| self.tab(id))
    }

    /// Nouvel onglet de la session `session` (`url` vide : onglet vierge) ; `foreground` : il
    /// devient l'onglet actif de sa session (la session affichée ne change pas).
    fn new_tab(&mut self, id: String, url: String, foreground: bool, session: Option<String>) {
        if self.tab(&id).is_some() {
            if foreground {
                self.select(&id);
            }
            return;
        }
        let shown = if url.is_empty() { address::BLANK.to_owned() } else { url.clone() };
        let profile = session.as_deref().map(profiles::profile_name);
        self.tabs.push(Tab { id: id.clone(), session: session.clone(), url: shown.clone(), loading: !url.is_empty(), sim_history: vec![shown], ..Default::default() });
        self.cmds.push(Cmd::Create { tab: id.clone(), url, profile });
        if foreground || !self.actives.contains_key(&session) {
            self.actives.insert(session, id);
        }
        self.ctx.request_repaint();
    }

    /// L'onglet devient l'actif de sa session.
    pub(crate) fn select(&mut self, id: &str) {
        let Some(session) = self.tab(id).map(|t| t.session.clone()) else { return };
        if self.actives.get(&session).map(String::as_str) != Some(id) {
            self.actives.insert(session, id.to_owned());
            self.ctx.request_repaint();
        }
    }

    pub(crate) fn close_tab(&mut self, id: &str) {
        let Some(i) = self.tabs.iter().position(|t| t.id == id) else { return };
        let closed = self.tabs.remove(i);
        self.cmds.push(Cmd::Close(id.to_owned()));
        self.activity.forget_tab(id);
        if self.download.as_ref().is_some_and(|d| d.tab == id) {
            self.download = None;
        }
        if self.actives.get(&closed.session).map(String::as_str) == Some(id) {
            // Onglet voisin de la même session, comme un navigateur : celui de droite, sinon
            // celui de gauche.
            let same: Vec<(usize, &Tab)> = self.tabs.iter().enumerate().filter(|(_, t)| t.session == closed.session).collect();
            let next = same.iter().find(|(j, _)| *j >= i).or_else(|| same.last()).map(|(_, t)| t.id.clone());
            match next {
                Some(n) => self.actives.insert(closed.session, n),
                None => self.actives.remove(&closed.session),
            };
        }
        self.ctx.request_repaint();
    }

    /// Ouvre un onglet vierge (session affichée) et met le focus dans la barre d'adresse.
    pub(crate) fn new_blank_tab(&mut self) {
        let key = self.view_key();
        self.new_tab(address::new_tab_id(), String::new(), true, key);
        self.focus_address = true;
    }

    /// Charge une saisie de la barre d'adresse dans l'onglet actif (ou un nouvel onglet).
    pub(crate) fn submit_address(&mut self, text: &str) -> bool {
        let Some(url) = address::normalize_input(text) else { return false };
        match self.active_id().map(str::to_owned) {
            Some(id) => {
                self.navigate(&id, &url);
                self.cmds.push(Cmd::Focus(id));
            }
            None => {
                let key = self.view_key();
                self.new_tab(address::new_tab_id(), url, true, key);
            }
        }
        true
    }

    /// Session supprimée : ses onglets ferment, les données de son profil sont effacées (par
    /// une de ses vues, s'il en reste une) et son dossier est noté pour effacement au
    /// prochain démarrage du navigateur.
    fn forget_session(&mut self, session: &str) {
        let key = Some(session.to_owned());
        let ids: Vec<String> = self.tabs.iter().filter(|t| t.session == key).map(|t| t.id.clone()).collect();
        if let Some(first) = ids.first() {
            self.cmds.push(Cmd::ClearData(first.clone()));
        }
        for id in &ids {
            self.close_tab(id);
        }
        self.actives.remove(&key);
        if let Some(dir) = &self.data_dir {
            profiles::schedule(dir, &profiles::profile_name(session));
        }
    }

    /// Bonjour du serveur : sessions existantes. Les profils des autres (sessions supprimées
    /// pendant que la fenêtre était fermée) sont notés, et effacés tout de suite si le
    /// navigateur n'a pas encore démarré (sinon au prochain démarrage). Rien n'est effacé pour une
    /// autre base que celle de ces profils.
    fn reconcile_profiles(&mut self, sessions: &[String], base: &str) {
        let Some(dir) = self.data_dir.clone() else { return };
        if self.engine == Engine::Simulated || !profiles::belongs_to(&dir, base) {
            return;
        }
        for name in profiles::stale(&dir, sessions) {
            profiles::schedule(&dir, &name);
        }
        #[cfg(windows)]
        let started = self.views.is_some();
        #[cfg(not(windows))]
        let started = false;
        if !started {
            profiles::purge(&dir);
        }
    }

    fn navigate(&mut self, id: &str, url: &str) {
        if let Some(t) = self.tab_mut(id) {
            t.url = url.to_owned();
            t.loading = true;
        }
        self.cmds.push(Cmd::Load { tab: id.to_owned(), url: url.to_owned() });
    }

    pub(crate) fn back(&mut self) {
        if let Some(id) = self.active_id().map(str::to_owned) {
            self.cmds.push(Cmd::Back(id));
        }
    }

    pub(crate) fn forward(&mut self) {
        if let Some(id) = self.active_id().map(str::to_owned) {
            self.cmds.push(Cmd::Forward(id));
        }
    }

    pub(crate) fn reload(&mut self) {
        if let Some(id) = self.active_id().map(str::to_owned) {
            if let Some(t) = self.tab_mut(&id) {
                t.loading = true;
            }
            self.cmds.push(Cmd::Reload(id));
        }
    }

    pub(crate) fn accept_download(&mut self) {
        if let Some(d) = self.download.take() {
            self.cmds.push(Cmd::AllowDownload { tab: d.tab, url: d.url });
        }
    }

    pub(crate) fn dismiss_download(&mut self) {
        self.download = None;
    }

    // --- Serveur ---------------------------------------------------------------------

    fn apply(&mut self, e: HostEvent) {
        match e {
            HostEvent::Hello { per_session, sessions, base } => {
                if per_session != self.per_session {
                    // Les onglets d'avant suivent : partagés (clé None) face à un ancien serveur.
                    self.per_session = per_session;
                    if !per_session {
                        for t in &mut self.tabs {
                            t.session = None;
                        }
                        let first = self.tabs.first().map(|t| t.id.clone());
                        self.actives.retain(|k, _| k.is_none());
                        if let (None, Some(f)) = (self.actives.get(&None), first) {
                            self.actives.insert(None, f);
                        }
                    }
                    self.ctx.request_repaint();
                }
                if let (true, Some(list), Some(base)) = (per_session, sessions, base) {
                    self.reconcile_profiles(&list, &base);
                }
            }
            HostEvent::Open { tab_id, url, foreground, session } => {
                let session = if self.per_session { session } else { None };
                self.new_tab(tab_id, url, foreground, session)
            }
            HostEvent::Close { tab_id } => self.close_tab(&tab_id),
            HostEvent::Select { tab_id } => self.select(&tab_id),
            // Seule la session affichée ouvre le panneau (une autre travaille hors écran).
            HostEvent::Show { session } => {
                if !self.per_session || session == self.session {
                    self.set_open(true)
                }
            }
            HostEvent::Activity { tab_id, label } => {
                self.activity.set(tab_id, label);
                self.ctx.request_repaint();
            }
            HostEvent::Forget { session } => self.forget_session(&session),
        }
    }

    /// État de l'hôte (contrat §1.2) : avec `perSession`, la session de chaque onglet, son
    /// statut d'onglet actif de sa session, s'il est rendu, et la session affichée.
    fn host_state(&self) -> Value {
        let tabs: Vec<Value> = self
            .tabs
            .iter()
            .map(|t| {
                json!({
                    "tabId": t.id,
                    "url": if address::is_blank(&t.url) { address::BLANK } else { t.url.as_str() },
                    "title": t.title,
                    "loading": t.loading,
                    "sessionId": t.session,
                    "active": self.actives.get(&t.session) == Some(&t.id),
                    "rendered": self.tab_rendered(&t.id),
                })
            })
            .collect();
        json!({
            "cdpPort": if self.started { self.cdp_port } else { None },
            "tabs": tabs,
            "activeTab": self.active_id(),
            "visible": self.visible,
            "paneOpen": self.open,
            "error": self.error,
            "perSession": self.per_session,
            "session": self.view_key(),
        })
    }

    /// La page de l'onglet est-elle rendue (à l'écran, ou hors de la zone visible pendant que
    /// le modèle agit) ? Une capture l'attend.
    fn tab_rendered(&self, id: &str) -> bool {
        match self.engine {
            Engine::Simulated => (self.visible && self.active_id() == Some(id)) || self.renders_offscreen(id),
            #[cfg(windows)]
            Engine::Native => self.views.as_ref().is_some_and(|v| v.rendered(id)),
            #[cfg(not(windows))]
            Engine::Native => false,
        }
    }

    /// Onglet à rendre hors de la zone visible : le modèle y agit et il n'est pas à l'écran.
    fn renders_offscreen(&self, id: &str) -> bool {
        self.activity.acting_on(id) && !(self.visible && self.active_id() == Some(id))
    }

    // --- Vues ------------------------------------------------------------------------

    fn run_commands(&mut self, window: &impl HasWindowHandle) {
        if !self.later.is_empty() {
            let now = Instant::now();
            let (due, wait): (Vec<_>, Vec<_>) = std::mem::take(&mut self.later).into_iter().partition(|(at, _)| *at <= now);
            self.later = wait;
            if let Some(next) = self.later.iter().map(|(at, _)| *at).min() {
                self.ctx.request_repaint_after(next - now);
            }
            for (_, c) in due.into_iter().rev() {
                self.cmds.insert(0, c);
            }
        }
        if self.avail != Avail::Ready || self.cmds.is_empty() {
            return;
        }
        let cmds = std::mem::take(&mut self.cmds);
        match self.engine {
            Engine::Simulated => {
                for c in cmds {
                    self.simulate(c);
                }
                self.started = true;
            }
            Engine::Native => self.run_native(window, cmds),
        }
    }

    /// Vues simulées : l'adresse est chargée aussitôt, sans titre (celui de la page manque).
    fn simulate(&mut self, c: Cmd) {
        match &c {
            Cmd::Create { tab, .. } | Cmd::Reload(tab) => {
                if let Some(t) = self.tab_mut(tab) {
                    t.loading = false;
                }
            }
            Cmd::ClearData(_) => {}
            Cmd::Load { tab, url } => {
                if let Some(t) = self.tab_mut(tab) {
                    t.sim_history.truncate(t.sim_pos + 1);
                    t.sim_history.push(url.clone());
                    t.sim_pos = t.sim_history.len() - 1;
                    t.url = url.clone();
                    t.title = String::new();
                    t.loading = false;
                }
            }
            Cmd::Back(tab) | Cmd::Forward(tab) => {
                let back = matches!(c, Cmd::Back(_));
                if let Some(t) = self.tab_mut(tab) {
                    let pos = if back { t.sim_pos.checked_sub(1) } else { Some(t.sim_pos + 1).filter(|p| *p < t.sim_history.len()) };
                    if let Some(p) = pos {
                        t.sim_pos = p;
                        t.url = t.sim_history[p].clone();
                        t.title = String::new();
                    }
                }
            }
            Cmd::Close(_) | Cmd::AllowDownload { .. } | Cmd::Focus(_) => {}
        }
        for t in &mut self.tabs {
            t.can_back = t.sim_pos > 0;
            t.can_forward = t.sim_pos + 1 < t.sim_history.len();
        }
    }

    #[cfg(windows)]
    fn run_native(&mut self, window: &impl HasWindowHandle, cmds: Vec<Cmd>) {
        let (Some(dir), Some(port)) = (self.data_dir.clone(), self.cdp_port) else { return };
        let views = self.views.get_or_insert_with(|| native::Views::new(&self.ctx, dir, port));
        // Création différée tant qu'une vue hors écran est montrée ou vient de l'être (voir
        // `Views::defer_creation`) ; le serveur attend l'onglet jusqu'à 15 s.
        let mut cmds = cmds;
        if cmds.iter().any(|c| matches!(c, Cmd::Create { .. })) && views.defer_creation(CREATE_SETTLE) {
            let (create, rest): (Vec<Cmd>, Vec<Cmd>) = cmds.into_iter().partition(|c| matches!(c, Cmd::Create { .. }));
            cmds = rest;
            for c in create {
                self.later.push((Instant::now() + CREATE_SETTLE, c));
            }
            self.ctx.request_repaint_after(CREATE_SETTLE);
        }
        for c in cmds {
            match c {
                Cmd::Create { tab, url, profile } => {
                    if self.tabs.iter().all(|t| t.id != tab) {
                        continue;
                    }
                    match views.create(window, &tab, &url, profile.as_deref()) {
                        Ok(()) => {
                            self.started = true;
                            self.error = None;
                        }
                        Err(e) => {
                            eprintln!("[navigateur] vue WebView2 impossible à créer : {e}");
                            self.error = Some(format!("WebView2 n’a pas pu créer la vue : {e}"));
                        }
                    }
                }
                Cmd::ClearData(tab) => views.clear_profile_data(&tab),
                Cmd::Load { tab, url } => views.load(&tab, &url),
                Cmd::Back(tab) => views.back(&tab),
                Cmd::Forward(tab) => views.forward(&tab),
                Cmd::Reload(tab) => views.reload(&tab),
                Cmd::Close(tab) => views.close(&tab),
                Cmd::AllowDownload { tab, url } => views.allow_download(&tab, &url),
                Cmd::Focus(tab) => views.focus(&tab),
            }
        }
    }

    #[cfg(not(windows))]
    fn run_native(&mut self, _window: &impl HasWindowHandle, _cmds: Vec<Cmd>) {}

    /// Événements des vues : titres, chargements, nouveaux onglets, téléchargements.
    fn poll_views(&mut self) {
        #[cfg(windows)]
        {
            let active = self.active_id().map(str::to_owned);
            let Some(views) = self.views.as_mut() else { return };
            let events = views.drain();
            let polled = active.as_deref().and_then(|id| views.poll(id, URL_POLL).map(|p| (id.to_owned(), p)));
            let mut remark = Vec::new();
            // Fond par défaut de chaque vue selon l'adresse chargée (page : blanc).
            let mut fits: Vec<(String, String)> = Vec::new();
            for e in events {
                match e {
                    native::ViewEvent::Title { tab, title } => {
                        if let Some(t) = self.tab_mut(&tab) {
                            t.title = title;
                        }
                    }
                    native::ViewEvent::Load { tab, started, url } => {
                        fits.push((tab.clone(), url.clone()));
                        if let Some(t) = self.tab_mut(&tab) {
                            t.loading = started;
                            if !url.is_empty() {
                                t.url = url;
                            }
                        }
                        if !started {
                            remark.push(tab);
                        }
                    }
                    native::ViewEvent::NewTab { tab, url } => {
                        // La vue est créée un peu plus tard : WebView2 n'achève jamais la création
                        // d'une vue lancée juste après une demande de nouvelle fenêtre refusée
                        // (fil d'interface bloqué dans `build_as_child`, constaté avec WebView2 158).
                        // Le nouvel onglet reste dans la session (et le profil) de la page.
                        let id = address::new_tab_id();
                        let session = self.tab(&tab).and_then(|t| t.session.clone());
                        self.new_tab(id.clone(), url, true, session);
                        if let Some(i) = self.cmds.iter().position(|c| matches!(c, Cmd::Create { tab, .. } if *tab == id)) {
                            let c = self.cmds.remove(i);
                            self.later.push((Instant::now() + NEW_TAB_DELAY, c));
                            self.ctx.request_repaint_after(NEW_TAB_DELAY);
                        }
                    }
                    native::ViewEvent::Download { tab, url, file } => self.download = Some(DownloadAsk { tab, url, file }),
                }
            }
            if let Some((id, (url, back, fwd))) = polled {
                fits.push((id.clone(), url.clone()));
                if let Some(t) = self.tab_mut(&id) {
                    if !url.is_empty() {
                        t.url = url;
                    }
                    t.can_back = back;
                    t.can_forward = fwd;
                }
            }
            if let Some(views) = self.views.as_mut() {
                for tab in remark {
                    views.mark(&tab);
                }
                for (tab, url) in fits {
                    views.fit_background(&tab, &url);
                }
            }
        }
    }

    fn active_view_ready(&self) -> bool {
        match self.engine {
            Engine::Simulated => true,
            #[cfg(windows)]
            Engine::Native => self.active_id().is_some_and(|id| self.views.as_ref().is_some_and(|v| v.has(id))),
            #[cfg(not(windows))]
            Engine::Native => false,
        }
    }

    /// Place la vue de l'onglet actif de la session affichée sur la zone de la page. Les autres
    /// prennent la taille d'un écran d'ordinateur ([`OFFSCREEN_PAGE`]) : cachées, ou rendues
    /// hors de la zone visible de la fenêtre pendant que le modèle y agit (une vue enfant hors
    /// de la zone cliente n'est pas vue). Une page vue par le modèle hors écran s'affiche
    /// donc comme dans un navigateur de bureau, et ses captures sont en paysage.
    fn place_views(&mut self, ctx: &Context, page: Option<Rect>, show: bool) {
        #[cfg(windows)]
        {
            let on_screen = if show { self.active_id().map(str::to_owned) } else { None };
            let px = page.map(|r| px_rect(ctx, r));
            let hidden = offscreen_size(ctx.pixels_per_point());
            let offscreen = [-(hidden[2] + 64), 0, hidden[2], hidden[3]];
            // Une création de vue attend : rien n'est rendu hors écran d'ici là.
            let creating = self.later.iter().any(|(_, c)| matches!(c, Cmd::Create { .. }));
            let plan: Vec<(String, [i32; 4], bool)> = self
                .tabs
                .iter()
                .map(|t| {
                    if on_screen.as_deref() == Some(t.id.as_str()) {
                        (t.id.clone(), px.unwrap_or(hidden), true)
                    } else if self.activity.acting_on(&t.id) && !creating {
                        (t.id.clone(), offscreen, true)
                    } else {
                        (t.id.clone(), hidden, false)
                    }
                })
                .collect();
            let Some(views) = self.views.as_mut() else { return };
            views.sync_theme(hector_core::theme::is_dark());
            for (id, rect, visible) in plan {
                views.place(&id, Some(rect), visible);
            }
        }
        #[cfg(not(windows))]
        let _ = (ctx, page, show);
    }

    /// Un clic dans l'interface hors de la page rend le clavier à egui (la vue l'avait).
    fn focus_on_click(&mut self, ctx: &Context, page: Option<Rect>, show: bool) {
        #[cfg(windows)]
        {
            let Some(views) = self.views.as_ref() else { return };
            if views.is_empty() {
                return;
            }
            // Sans effet si la fenêtre d'egui a déjà le clavier.
            let outside = ctx.input(|i| i.pointer.any_pressed() && i.pointer.interact_pos().is_some_and(|p| !(show && page.is_some_and(|r| r.contains(p)))));
            if outside {
                views.focus_parent();
            }
        }
        #[cfg(not(windows))]
        let _ = (ctx, page, show);
    }

    /// Le panneau note la zone de la page de cette image.
    pub(crate) fn note_page(&mut self, rect: Rect) {
        self.drawn.page = Some(rect);
    }

    pub(crate) fn engine_is_simulated(&self) -> bool {
        self.engine == Engine::Simulated
    }
}

/// La zone de la page est-elle couverte par une couche d'egui au-dessus (menu, fenêtre
/// surgissante, fenêtre modale et son voile) ? La vue native, toujours au-dessus d'egui,
/// doit alors être cachée.
fn occluded(ctx: &Context, page: Rect) -> bool {
    if ctx.memory(|m| m.top_modal_layer()).is_some() {
        return true;
    }
    ctx.memory(|m| {
        m.areas()
            .visible_layer_ids()
            .into_iter()
            .filter(|l| l.order == egui::Order::Foreground || l.order == egui::Order::Middle)
            .filter_map(|l| m.area_rect(l.id))
            .any(|r| r.intersects(page.shrink(1.0)))
    })
}

/// Place des vues qui ne sont pas à l'écran (pixels physiques : gauche, haut, largeur,
/// hauteur) : [`OFFSCREEN_PAGE`] à l'échelle `ppp` de la fenêtre.
#[cfg(windows)]
fn offscreen_size(ppp: f32) -> [i32; 4] {
    [0, 0, (OFFSCREEN_PAGE.0 * ppp).round() as i32, (OFFSCREEN_PAGE.1 * ppp).round() as i32]
}

/// Rectangle en points → pixels physiques de la fenêtre (gauche, haut, largeur, hauteur).
#[cfg(windows)]
fn px_rect(ctx: &Context, r: Rect) -> [i32; 4] {
    let ppp = ctx.pixels_per_point();
    let (x0, y0) = ((r.min.x * ppp).round() as i32, (r.min.y * ppp).round() as i32);
    let (x1, y1) = ((r.max.x * ppp).round() as i32, (r.max.y * ppp).round() as i32);
    [x0, y0, (x1 - x0).max(1), (y1 - y0).max(1)]
}

/// Port libre de 127.0.0.1 (choisi par le système, puis relâché).
fn free_port() -> Option<u16> {
    std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).ok()?.local_addr().ok().map(|a| a.port())
}

#[cfg(all(test, windows))]
mod offscreen_tests {
    use super::*;

    #[test]
    fn views_off_screen_get_a_landscape_desktop_size() {
        // 1280 × 800 pixels CSS, quelle que soit l'échelle de la fenêtre (n° 32 des essais :
        // 972 × 1285 en portrait, la taille de la colonne du panneau).
        assert_eq!(offscreen_size(1.0), [0, 0, 1280, 800]);
        assert_eq!(offscreen_size(1.5), [0, 0, 1920, 1200]);
        let [_, _, w, h] = offscreen_size(1.25);
        assert!(w > h, "paysage attendu : {w} × {h}");
    }

    #[test]
    fn pages_without_background_are_white_and_blank_tabs_follow_the_theme() {
        // n° 31 : une page sans couleur de fond était capturée sur le fond sombre du thème.
        assert_eq!(native::page_background(false), *hector_core::theme::WEB_PAGE_BG);
        assert_eq!(native::page_background(true), *hector_core::theme::BG);
        assert_eq!(hector_core::theme::WEB_PAGE_BG.light, hector_core::theme::WEB_PAGE_BG.dark);
    }
}
