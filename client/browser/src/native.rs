//! Vues WebView2 (Windows, crate `wry`) : une vue par onglet, fenêtre enfant de la
//! fenêtre d'egui. Toutes les vues partagent les mêmes arguments du navigateur
//! (`--remote-debugging-port`) et le même dossier de données : un seul processus
//! navigateur, que le serveur pilote par CDP (contrat §1.5). Chaque session Code a son
//! profil nommé dans cet environnement (cookies et stockage à part, `profiles.rs`).
//!
//! Les rappels de WebView2 s'exécutent sur le fil d'interface, pendant la boucle des
//! messages de Windows : ils ne font qu'empiler des événements (lus à la fin de l'image)
//! et réveiller l'interface. Aucun emprunt n'est gardé pendant un appel à WebView2 (la
//! création d'une vue fait tourner une boucle de messages imbriquée).

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use raw_window_handle::HasWindowHandle;
use wry::dpi::{PhysicalPosition, PhysicalSize};
use wry::{NewWindowResponse, PageLoadEvent, Theme, WebContext, WebView, WebViewBuilder, WebViewBuilderExtWindows, WebViewExtWindows};

use crate::address;

/// Événement d'une vue.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum ViewEvent {
    Title { tab: String, title: String },
    /// Chargement commencé (`started`) ou fini.
    Load { tab: String, started: bool, url: String },
    /// Lien de l'onglet `tab` à ouvrir dans un nouvel onglet (`target=_blank`, `window.open`
    /// sans dimensions) : il reste dans la session de `tab`.
    NewTab { tab: String, url: String },
    /// Téléchargement refusé : demander à l'utilisateur.
    Download { tab: String, url: String, file: String },
}

/// Rectangle en pixels physiques de la fenêtre (gauche, haut, largeur, hauteur).
pub(crate) type PxRect = [i32; 4];

struct View {
    wv: WebView,
    bounds: Option<PxRect>,
    visible: Option<bool>,
    polled: Instant,
    /// Onglet vierge : fond du thème ; sinon fond blanc des pages (voir [`page_background`]).
    blank: bool,
}

/// Fond par défaut de la vue, montré là où la page ne peint rien (page sans couleur de fond)
/// et donc aussi dans ses captures : blanc, comme dans un navigateur, pour une page ; fond du
/// thème pour un onglet vierge (pas d'aplat blanc dans le panneau en sombre).
pub(crate) fn page_background(blank: bool) -> egui::Color32 {
    if blank {
        *hector_core::theme::BG
    } else {
        *hector_core::theme::WEB_PAGE_BG
    }
}

fn rgba(c: egui::Color32) -> (u8, u8, u8, u8) {
    (c.r(), c.g(), c.b(), 255)
}

pub(crate) struct Views {
    data_dir: PathBuf,
    port: u16,
    views: HashMap<String, View>,
    events: Rc<RefCell<Vec<ViewEvent>>>,
    /// Adresses dont le prochain téléchargement est permis (« Télécharger »).
    allow_downloads: Rc<RefCell<HashSet<String>>>,
    /// Thème annoncé aux pages (`prefers-color-scheme`) : celui de l'application.
    dark: bool,
    ctx: egui::Context,
    /// Dernière fois qu'une vue hors de la zone visible a été montrée ou cachée.
    offscreen_changed: Option<Instant>,
}

/// Version de WebView2 installée (None : runtime absent).
pub(crate) fn runtime_version() -> Option<String> {
    wry::webview_version().ok()
}

impl Views {
    /// Avant la première vue (aucun profil chargé) : les profils des sessions supprimées sont effacés.
    pub fn new(ctx: &egui::Context, data_dir: PathBuf, port: u16) -> Self {
        crate::profiles::purge(&data_dir);
        Views { data_dir, port, views: HashMap::new(), events: Default::default(), allow_downloads: Default::default(), dark: hector_core::theme::is_dark(), ctx: ctx.clone(), offscreen_changed: None }
    }

    /// La vue est-elle rendue (montrée, à l'écran ou hors de la zone visible) ?
    pub fn rendered(&self, tab: &str) -> bool {
        self.views.get(tab).is_some_and(|v| v.visible == Some(true))
    }

    /// Efface les données de navigation (cookies, stockage, cache) du profil de la vue.
    pub fn clear_profile_data(&self, tab: &str) {
        if let Some(v) = self.views.get(tab) {
            if let Err(e) = v.wv.clear_all_browsing_data() {
                eprintln!("[navigateur] données du profil impossibles à effacer : {e}");
            }
        }
    }

    pub fn has(&self, tab: &str) -> bool {
        self.views.contains_key(tab)
    }

    pub fn is_empty(&self) -> bool {
        self.views.is_empty()
    }

    /// Arguments du navigateur, identiques pour toutes les vues (ceux de wry par défaut,
    /// plus le port CDP).
    fn browser_args(&self) -> String {
        format!("--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection --remote-debugging-port={}", self.port)
    }

    /// Crée la vue d'un onglet (cachée) et charge `url` ; `profile` : profil WebView2 de sa
    /// session (None : profil par défaut, onglets sans session).
    pub fn create(&mut self, window: &impl HasWindowHandle, tab: &str, url: &str, profile: Option<&str>) -> Result<(), String> {
        if self.views.contains_key(tab) {
            return Ok(());
        }
        std::fs::create_dir_all(&self.data_dir).map_err(|e| format!("dossier du navigateur impossible à créer ({}) : {e}", self.data_dir.display()))?;
        let mut web_ctx = WebContext::new(Some(self.data_dir.clone()));
        let tab_id = tab.to_owned();
        let ctx = self.ctx.clone();

        let (ev, c, t) = (self.events.clone(), ctx.clone(), tab_id.clone());
        let on_title = move |title: String| {
            ev.borrow_mut().push(ViewEvent::Title { tab: t.clone(), title });
            c.request_repaint();
        };
        let (ev, c, t) = (self.events.clone(), ctx.clone(), tab_id.clone());
        let on_load = move |e: PageLoadEvent, url: String| {
            ev.borrow_mut().push(ViewEvent::Load { tab: t.clone(), started: matches!(e, PageLoadEvent::Started), url });
            c.request_repaint();
        };
        let (ev, c, t) = (self.events.clone(), ctx.clone(), tab_id.clone());
        let on_new_window = move |url: String, features: wry::NewWindowFeatures| {
            // Fenêtre surgissante avec dimensions (connexion OAuth…) : fenêtre WebView2 par
            // défaut, qui garde `window.opener`. Sinon : nouvel onglet du panneau.
            if features.size.is_some() {
                return NewWindowResponse::Allow;
            }
            ev.borrow_mut().push(ViewEvent::NewTab { tab: t.clone(), url });
            c.request_repaint();
            NewWindowResponse::Deny
        };
        let (ev, c, t, allow) = (self.events.clone(), ctx.clone(), tab_id.clone(), self.allow_downloads.clone());
        let on_download = move |url: String, path: &mut PathBuf| {
            if allow.borrow_mut().remove(&url) {
                return true;
            }
            let file = path.file_name().map(|f| f.to_string_lossy().into_owned()).filter(|f| !f.is_empty()).unwrap_or_else(|| file_from_url(&url));
            ev.borrow_mut().push(ViewEvent::Download { tab: t.clone(), url, file });
            c.request_repaint();
            false
        };

        let start = if url.is_empty() { address::BLANK.to_owned() } else { url.to_owned() };
        let blank = address::is_blank(&start);
        let mut builder = WebViewBuilder::new_with_web_context(&mut web_ctx);
        if let Some(name) = profile {
            builder = builder.with_profile_name(name);
        }
        let wv = builder
            .with_id(&tab_id)
            .with_url(start)
            .with_visible(false)
            .with_bounds(wry::Rect { position: PhysicalPosition::new(0, 0).into(), size: PhysicalSize::new(1u32, 1u32).into() })
            .with_background_color(rgba(page_background(blank)))
            .with_initialization_script_for_main_only(address::marker_script(&tab_id), true)
            .with_devtools(true)
            .with_document_title_changed_handler(on_title)
            .with_on_page_load_handler(on_load)
            .with_new_window_req_handler(on_new_window)
            .with_download_started_handler(on_download)
            .with_additional_browser_args(self.browser_args())
            .with_browser_accelerator_keys(true)
            .with_theme(if self.dark { Theme::Dark } else { Theme::Light })
            .build_as_child(window)
            .map_err(|e| e.to_string())?;
        self.views.insert(tab_id, View { wv, bounds: None, visible: None, polled: Instant::now(), blank });
        Ok(())
    }

    pub fn load(&self, tab: &str, url: &str) {
        if let Some(v) = self.views.get(tab) {
            let _ = v.wv.load_url(url);
        }
    }

    pub fn back(&self, tab: &str) {
        if let Some(v) = self.views.get(tab) {
            let _ = v.wv.go_back();
        }
    }

    pub fn forward(&self, tab: &str) {
        if let Some(v) = self.views.get(tab) {
            let _ = v.wv.go_forward();
        }
    }

    pub fn reload(&self, tab: &str) {
        if let Some(v) = self.views.get(tab) {
            let _ = v.wv.reload();
        }
    }

    /// Rejoue le marqueur d'onglet (document où le script d'initialisation n'a pas tourné).
    pub fn mark(&self, tab: &str) {
        if let Some(v) = self.views.get(tab) {
            let _ = v.wv.evaluate_script(&address::marker_script(tab));
        }
    }

    /// Relance un téléchargement refusé en l'autorisant une fois.
    pub fn allow_download(&self, tab: &str, url: &str) {
        self.allow_downloads.borrow_mut().insert(url.to_owned());
        self.load(tab, url);
    }

    pub fn close(&mut self, tab: &str) {
        // La vue (fenêtre enfant et contrôleur) est détruite avec l'objet.
        self.views.remove(tab);
    }

    /// Place et montre (ou cache) la vue.
    pub fn place(&mut self, tab: &str, rect: Option<PxRect>, visible: bool) {
        let Some(v) = self.views.get_mut(tab) else { return };
        if let Some(r) = rect {
            if v.bounds != Some(r) {
                let b = wry::Rect { position: PhysicalPosition::new(r[0], r[1]).into(), size: PhysicalSize::new(r[2].max(1) as u32, r[3].max(1) as u32).into() };
                if v.wv.set_bounds(b).is_ok() {
                    v.bounds = Some(r);
                }
            }
        }
        if v.visible != Some(visible) {
            let _ = v.wv.set_visible(visible);
            v.visible = Some(visible);
            if v.bounds.is_some_and(|b| b[0] < 0) {
                self.offscreen_changed = Some(Instant::now());
            }
        }
    }

    /// Une création de vue doit-elle attendre ? Oui si une vue est montrée hors de la zone
    /// visible, ou l'a été il y a moins de `settle` : WebView2 n'achève alors pas toujours la
    /// création (constaté avec WebView2 159, une fois sur deux). Les vues hors écran sont
    /// cachées en attendant.
    pub fn defer_creation(&mut self, settle: Duration) -> bool {
        let mut shown = false;
        for v in self.views.values_mut() {
            if v.visible == Some(true) && v.bounds.is_some_and(|b| b[0] < 0) {
                let _ = v.wv.set_visible(false);
                v.visible = Some(false);
                shown = true;
            }
        }
        if shown {
            self.offscreen_changed = Some(Instant::now());
        }
        shown || self.offscreen_changed.is_some_and(|t| t.elapsed() < settle)
    }

    /// Adresse et historique de la vue, relus au plus toutes les `every` (pages à une seule
    /// page qui changent d'adresse sans chargement).
    pub fn poll(&mut self, tab: &str, every: Duration) -> Option<(String, bool, bool)> {
        let v = self.views.get_mut(tab)?;
        if v.polled.elapsed() < every {
            return None;
        }
        v.polled = Instant::now();
        let url = v.wv.url().ok()?;
        Some((url, v.wv.can_go_back().unwrap_or(false), v.wv.can_go_forward().unwrap_or(false)))
    }

    /// Les pages suivent le thème de l'application (clair ou sombre).
    pub fn sync_theme(&mut self, dark: bool) {
        if self.dark == dark {
            return;
        }
        self.dark = dark;
        for v in self.views.values() {
            let _ = v.wv.set_theme(if dark { Theme::Dark } else { Theme::Light });
            if v.blank {
                let _ = v.wv.set_background_color(rgba(page_background(true)));
            }
        }
    }

    /// Adapte le fond par défaut de la vue à l'adresse chargée (`url`, vide : inchangé) :
    /// blanc pour une page, fond du thème pour un onglet vierge.
    pub fn fit_background(&mut self, tab: &str, url: &str) {
        if url.trim().is_empty() {
            return;
        }
        let Some(v) = self.views.get_mut(tab) else { return };
        let blank = address::is_blank(url);
        if v.blank != blank && v.wv.set_background_color(rgba(page_background(blank))).is_ok() {
            v.blank = blank;
        }
    }

    /// Rend le focus clavier à la fenêtre d'egui.
    pub fn focus_parent(&self) {
        if let Some(v) = self.views.values().next() {
            let _ = v.wv.focus_parent();
        }
    }

    pub fn focus(&self, tab: &str) {
        if let Some(v) = self.views.get(tab) {
            let _ = v.wv.focus();
        }
    }

    /// Événements arrivés depuis la dernière image (aucun emprunt gardé ensuite).
    pub fn drain(&self) -> Vec<ViewEvent> {
        std::mem::take(&mut *self.events.borrow_mut())
    }

    pub fn clear(&mut self) {
        self.views.clear();
    }
}

/// Nom de fichier d'une adresse (dernier segment du chemin).
fn file_from_url(url: &str) -> String {
    let path = url.split(['?', '#']).next().unwrap_or(url);
    path.rsplit('/').find(|s| !s.is_empty()).unwrap_or("fichier").to_owned()
}
