//! Choix du dossier de travail (`NewSessionDialog.jsx`) : nouvelle session (mode
//! `Create`) ou dossier additionnel (mode `Pick`, `/add-dir`).
//!  - « Parcourir… » : sélecteur natif ; le navigateur de dossiers du serveur
//!    (`GET /api/code/fs`) reste accessible à côté (le sélecteur natif ne se pilote
//!    pas dans les tests, et il dépanne quand le dialogue système est indisponible) ;
//!  - dossiers récents (clic : choisir, double-clic : valider) ;
//!  - moteur Hector ou Claude Code · abonnement (état de connexion, « Se connecter »),
//!    choix mémorisé (clé `hector-code-engine`) ; modèle de Claude Code ; titre ;
//!  - « Sans dossier » (nouvelle session seulement) : pas de chemin à donner, le serveur
//!    crée un espace vide qui n'appartient qu'à la session et l'efface avec elle.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use egui::{Align, CornerRadius, CursorIcon, Frame, Id, Layout, Margin, RichText, Role, ScrollArea, Sense, Stroke, StrokeKind, Ui, WidgetInfo, pos2, vec2};
use hector_code_model::{ClaudeCodeStatus, ClaudeModel, CodeInfo, Engine, FsListing, Loadable};
use hector_core::theme::*;
use hector_core::widgets::{self, Btn, Dialog, IconBtn, Input, focus_ring, hover_wash};
use hector_core::{Task, icons, motion, native, task};

use crate::paint;
use crate::sidebar::base_name;

/// Clé des préférences : moteur choisi la dernière fois.
pub const ENGINE_KEY: &str = "hector-code-engine";
const INSTALL_URL: &str = "https://code.claude.com/docs/en/setup";
/// Connexion en cours dans le terminal : revérification toutes les 4 s, 2 min au plus.
const LOGIN_POLL: Duration = Duration::from_secs(4);
const LOGIN_MAX: Duration = Duration::from_secs(120);

/// Usage du dialogue.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DialogMode {
    Create,
    Pick,
}

struct Texts {
    title: &'static str,
    hint: &'static str,
    hint_claude: &'static str,
    hint_scratch: &'static str,
    hint_scratch_claude: &'static str,
    submit: &'static str,
    busy: &'static str,
}

fn texts(mode: DialogMode) -> Texts {
    match mode {
        DialogMode::Create => Texts {
            title: "Nouvelle session",
            hint: "Hector travaillera dans ce dossier : il pourra y lire les fichiers et, selon le mode de permission, les modifier et y exécuter des commandes.",
            hint_claude: "Claude Code travaillera dans ce dossier : il pourra y lire les fichiers et, selon le mode de permission, les modifier et y exécuter des commandes.",
            hint_scratch: "Hector travaillera dans un espace vide qui n’appartient qu’à cette session et sera effacé avec elle : pour une question, un essai, un script jetable. Selon le mode de permission, il pourra y créer des fichiers et y exécuter des commandes.",
            hint_scratch_claude: "Claude Code travaillera dans un espace vide qui n’appartient qu’à cette session et sera effacé avec elle : pour une question, un essai, un script jetable. Selon le mode de permission, il pourra y créer des fichiers et y exécuter des commandes.",
            submit: "Créer la session",
            busy: "Création…",
        },
        DialogMode::Pick => Texts {
            title: "Ajouter un dossier de travail",
            hint: "Hector pourra aussi lire et modifier les fichiers de ce dossier pendant cette session, avec les mêmes règles de permission.",
            hint_claude: "Hector pourra aussi lire et modifier les fichiers de ce dossier pendant cette session, avec les mêmes règles de permission.",
            hint_scratch: "",
            hint_scratch_claude: "",
            submit: "Ajouter le dossier",
            busy: "Ajout…",
        },
    }
}

/// Moteur mémorisé (Hector par défaut).
pub fn stored_engine(v: Option<&str>) -> Engine {
    if v == Some("claude-code") { Engine::ClaudeCode } else { Engine::Hector }
}

/// Méthode de connexion lisible.
pub fn auth_label(method: Option<&str>) -> String {
    match method {
        Some("claude.ai") => "abonnement Claude".into(),
        Some("apiKey" | "api_key") => "clé API".into(),
        Some("oauth_token") => "jeton de connexion".into(),
        Some(m) if !m.is_empty() => m.into(),
        _ => "compte Claude".into(),
    }
}

/// Version sans le suffixe « (Claude Code) ».
pub fn short_version(v: &str) -> String {
    let t = v.trim_end();
    t.strip_suffix("(Claude Code)").map_or(t, str::trim_end).to_owned()
}

/// Chemin saisi, sans les guillemets d'un collage (`"C:\x"`).
pub fn clean_path(s: &str) -> String {
    let t = s.trim();
    t.strip_prefix('"').and_then(|x| x.strip_suffix('"')).unwrap_or(t).to_owned()
}

/// Lecteur Windows à la racine (« C:\ »).
pub fn is_drive(p: &str) -> bool {
    let b = p.as_bytes();
    (b.len() == 2 || (b.len() == 3 && (b[2] == b'\\' || b[2] == b'/'))) && b[0].is_ascii_alphabetic() && b[1] == b':'
}

/// Ce que le dialogue demande à l'espace de travail.
#[derive(Clone, Debug, PartialEq)]
pub enum NsAction {
    Close,
    /// `scratch` : session sans dossier (`root` vide).
    Submit { root: String, title: Option<String>, engine: Engine, model: Option<String>, scratch: bool },
    /// Navigateur de dossiers du serveur (None : lecteurs et dossier personnel).
    Browse(Option<String>),
    /// État de Claude Code (`true` : revérifier).
    CheckClaude(bool),
    Login,
}

/// Ce que le dialogue doit savoir.
pub struct NsView<'a> {
    pub info: Option<&'a CodeInfo>,
    pub recent: &'a [String],
    pub fs: &'a Loadable<FsListing>,
    pub claude: &'a Loadable<ClaudeCodeStatus>,
    pub claude_models: &'a [ClaudeModel],
}

/// État du dialogue.
pub struct NewSessionDialog {
    pub mode: DialogMode,
    pub path: String,
    /// Nouvelle session sans dossier.
    pub scratch: bool,
    title: String,
    pub engine: Engine,
    claude_model: Option<String>,
    /// Envoi en cours (création, ajout).
    pub busy: bool,
    pub error: Option<String>,
    browser: bool,
    browser_filter: String,
    picking: Option<Task<Option<PathBuf>>>,
    focus_path: bool,
    claude_checked: bool,
    /// Connexion de Claude Code ouverte dans un terminal : depuis quand.
    pub waiting_login: Option<Instant>,
    last_check: Option<Instant>,
}

impl NewSessionDialog {
    pub fn new(mode: DialogMode, engine: Engine) -> Self {
        NewSessionDialog {
            mode,
            path: String::new(),
            scratch: false,
            title: String::new(),
            engine,
            claude_model: None,
            busy: false,
            error: None,
            browser: false,
            browser_filter: String::new(),
            picking: None,
            focus_path: true,
            claude_checked: false,
            waiting_login: None,
            last_check: None,
        }
    }

    fn claude(&self) -> bool {
        self.mode == DialogMode::Create && self.engine == Engine::ClaudeCode
    }

    /// Session sans dossier (création seulement).
    fn without_folder(&self) -> bool {
        self.mode == DialogMode::Create && self.scratch
    }

    fn submit(&mut self, root: Option<String>, out: &mut Vec<NsAction>) {
        let scratch = self.without_folder() && root.is_none();
        let value = if scratch { String::new() } else { clean_path(&root.unwrap_or_else(|| self.path.clone())) };
        if value.is_empty() && !scratch {
            self.error = Some("Indiquez le chemin du dossier.".into());
            self.focus_path = true;
            return;
        }
        self.busy = true;
        self.error = None;
        let title = Some(self.title.trim().to_owned()).filter(|t| !t.is_empty());
        let claude = self.claude();
        out.push(NsAction::Submit {
            root: value,
            title,
            engine: if claude { Engine::ClaudeCode } else { Engine::Hector },
            model: if claude { self.claude_model.clone() } else { None },
            scratch,
        });
    }

    /// Dessine le dialogue ; renvoie les demandes.
    pub fn show(&mut self, ctx: &egui::Context, view: &NsView<'_>) -> Vec<NsAction> {
        let mut out = Vec::new();
        // Sélecteur natif.
        if let Some(chosen) = task::poll(&mut self.picking) {
            if let Some(p) = chosen {
                self.path = p.display().to_string();
                self.focus_path = true;
            }
        }
        // Claude Code : état vérifié à l'ouverture, puis pendant une connexion.
        if self.claude() && !self.claude_checked {
            self.claude_checked = true;
            out.push(NsAction::CheckClaude(false));
        }
        if let Some(since) = self.waiting_login {
            if view.claude.value.as_ref().is_some_and(|s| s.logged_in) || since.elapsed() > LOGIN_MAX {
                self.waiting_login = None;
            } else if self.last_check.is_none_or(|t| t.elapsed() >= LOGIN_POLL) {
                self.last_check = Some(Instant::now());
                out.push(NsAction::CheckClaude(true));
            } else {
                ctx.request_repaint_after(LOGIN_POLL);
            }
        }
        let t = texts(self.mode);
        let busy = self.busy;
        let claude_phase = match &view.claude.value {
            None => u8::from(view.claude.loading),
            Some(s) if !s.installed => 2,
            Some(s) if !s.logged_in => 3,
            Some(_) => 4,
        };
        let fs = &view.fs;
        let key = paint::layout_key((
            self.mode == DialogMode::Pick,
            self.engine.id(),
            self.browser,
            fs.loading,
            fs.error.is_some(),
            fs.value.as_ref().map(|l| l.entries.len().min(13)),
            self.claude().then_some(claude_phase),
            self.waiting_login.is_some(),
            self.error.is_some(),
            view.recent.len(),
            self.without_folder(),
        ));
        let close = Dialog::new(("code-new-session", key), t.title).width(600.0).closable(!busy).show(ctx, |d| {
            d.body(|ui| {
                ui.spacing_mut().item_spacing.y = 14.0;
                if self.mode == DialogMode::Create && !busy {
                    // Où travaille la session : un dossier choisi, ou un espace à elle.
                    let places = [(false, "Dans un dossier", Some("folder")), (true, "Sans dossier", Some("folder-dashed"))];
                    if widgets::segmented(ui, &mut self.scratch, &places) {
                        self.error = None;
                        self.focus_path = !self.scratch;
                    }
                }
                let hint = match (self.without_folder(), self.claude()) {
                    (true, true) => t.hint_scratch_claude,
                    (true, false) => t.hint_scratch,
                    (false, true) => t.hint_claude,
                    (false, false) => t.hint,
                };
                widgets::hint(ui, hint);
                if !self.without_folder() {
                    self.path_field(ui, view, &mut out);
                    if self.browser {
                        self.browser_ui(ui, view, &mut out);
                    }
                }
                if self.mode == DialogMode::Create {
                    self.engine_ui(ui, view, &mut out);
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 4.0;
                        widgets::field_label(ui, "Titre (facultatif)");
                        Input::new(&mut self.title).hint("Donné automatiquement après le premier échange").id_salt("code-ns-title").char_limit(200).show(ui).accessible_name("Titre (facultatif)");
                    });
                }
                if !view.recent.is_empty() && !self.without_folder() {
                    self.recent_ui(ui, view.recent, t.submit, &mut out);
                }
                if let Some(e) = self.error.clone() {
                    paint::error_text(ui, &e);
                }
            });
            d.footer(|ui| {
                let label = if busy { t.busy } else { t.submit };
                let ready = self.without_folder() || !self.path.trim().is_empty();
                if Btn::primary(label).enabled(!busy && ready).show(ui).clicked() {
                    self.submit(None, &mut out);
                }
                if Btn::ghost("Annuler").enabled(!busy).show(ui).clicked() {
                    out.push(NsAction::Close);
                }
            });
        });
        if close && !busy {
            out.push(NsAction::Close);
        }
        out
    }

    fn path_field(&mut self, ui: &mut Ui, view: &NsView<'_>, out: &mut Vec<NsAction>) {
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            widgets::field_label(ui, "Dossier");
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let browse_w = paint::text_width(ui, "Parcourir…", body(14.0)) + 16.0 + 6.0 + 28.0;
                let w = ui.available_width() - browse_w - 34.0 - 16.0;
                let placeholder = if view.info.is_none_or(|i| i.platform == "win32") { "C:\\Users\\vous\\projets\\mon-app" } else { "/home/vous/projets/mon-app" };
                let resp = Input::new(&mut self.path).hint(placeholder).mono().width(w).id_salt("code-ns-path").show(ui).accessible_name("Dossier");
                if std::mem::take(&mut self.focus_path) {
                    resp.request_focus();
                }
                if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) && !self.busy {
                    self.submit(None, out);
                }
                if Btn::ghost("Parcourir…").icon("folder-open").enabled(!self.busy && self.picking.is_none()).tooltip("Choisir le dossier avec le sélecteur du système").show(ui).clicked() {
                    self.error = None;
                    let start = Some(PathBuf::from(clean_path(&self.path))).filter(|p| p.is_absolute()).or_else(|| view.info.map(|i| PathBuf::from(&i.homedir)));
                    self.picking = Some(native::pick_directory(ui.ctx(), "Choisir le dossier de travail", start));
                }
                let toggle = IconBtn::new("hard-drive", "Naviguer dans les dossiers").size(34.0, 16.0).active(self.browser).enabled(!self.busy).show(ui);
                if toggle.clicked() {
                    self.browser = !self.browser;
                    if self.browser {
                        self.browser_filter.clear();
                        let p = clean_path(&self.path);
                        out.push(NsAction::Browse((!p.is_empty()).then_some(p)));
                    }
                }
            });
        });
    }

    fn browser_ui(&mut self, ui: &mut Ui, view: &NsView<'_>, out: &mut Vec<NsAction>) {
        let fs = view.fs;
        let listing = fs.value.as_ref();
        let path = listing.and_then(|l| l.path.clone());
        let width = ui.available_width();
        let inner = Frame::new().fill(*BG).stroke(Stroke::new(1.0, BORDER)).corner_radius(RADIUS_SM).show(ui, |ui| {
            ui.set_width(width);
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
            // En-tête : parent, chemin, « Choisir ce dossier ».
            Frame::new().fill(*BG_ELEV).inner_margin(Margin::symmetric(8, 6)).show(ui, |ui| {
                ui.set_width(width - 16.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    let up = IconBtn::new("corner-left-up", "Dossier parent").size(26.0, 15.0).enabled(path.is_some() && !fs.loading).show(ui);
                    if up.clicked() {
                        out.push(NsAction::Browse(listing.and_then(|l| l.parent.clone())));
                    }
                    let choose_w = paint::text_width(ui, "Choisir ce dossier", strong(13.0)) + 20.0;
                    let room = ui.available_width() - choose_w - 8.0;
                    let shown = path.clone().unwrap_or_else(|| "Lecteurs et dossier personnel".into());
                    let g = paint::one_line(ui, &shown, mono(12.5), TEXT_DIM, room);
                    let (r, resp) = ui.allocate_exact_size(vec2(room, 26.0), Sense::hover());
                    paint::galley_left_center(ui, r.left(), r.center().y, g, TEXT_DIM);
                    resp.on_hover_text(&shown);
                    if Btn::primary("Choisir ce dossier").small().enabled(path.is_some() && !fs.loading).show(ui).clicked() {
                        if let Some(p) = &path {
                            self.path = p.clone();
                            self.browser = false;
                            self.focus_path = true;
                        }
                    }
                });
            });
            paint::rule(ui);
            let entries = listing.map(|l| l.entries.as_slice()).unwrap_or(&[]);
            if entries.len() > 12 {
                Frame::new().inner_margin(Margin { left: 8, right: 8, top: 6, bottom: 0 }).show(ui, |ui| {
                    Input::new(&mut self.browser_filter).hint("Filtrer…").id_salt("code-ns-browser-filter").fill(BG_ELEV).show(ui).accessible_name("Filtrer les dossiers");
                });
            }
            let q = self.browser_filter.trim().to_lowercase();
            let mut shown: Vec<_> = entries.iter().filter(|e| q.is_empty() || e.name.to_lowercase().contains(&q)).collect();
            // Dossiers cachés (.git, $Recycle.Bin…) après les autres, estompés.
            shown.sort_by_key(|e| e.hidden);
            ScrollArea::vertical().id_salt("code-ns-browser").max_height(240.0).auto_shrink([false, true]).show(ui, |ui| {
                Frame::new().inner_margin(Margin::same(4)).show(ui, |ui| {
                    ui.set_width(width - 8.0);
                    if fs.loading {
                        paint::empty_hint(ui, "Chargement…");
                    } else if let Some(e) = &fs.error {
                        Frame::new().inner_margin(Margin::same(8)).show(ui, |ui| {
                            ui.label(RichText::new(e).size(13.0).color(DANGER));
                        });
                    } else if shown.is_empty() {
                        paint::empty_hint(ui, "Aucun sous-dossier.");
                    } else {
                        for e in shown {
                            let is_drive = path.is_none() && is_drive(&e.path);
                            let is_home = path.is_none() && view.info.is_some_and(|i| !i.homedir.is_empty() && i.homedir == e.path);
                            let icon = if is_drive { "hard-drive" } else if is_home { "house" } else { "folder" };
                            let name = if e.name.is_empty() { &e.path } else { &e.name };
                            let resp = entry_row(ui, icon, name, &e.path, e.hidden);
                            if resp.double_clicked() {
                                self.path = e.path.clone();
                                self.browser = false;
                            } else if resp.clicked() {
                                self.browser_filter.clear();
                                out.push(NsAction::Browse(Some(e.path.clone())));
                            }
                        }
                    }
                });
            });
        });
        inner.response.widget_info(|| WidgetInfo::labeled(Role::Group, true, "Navigateur de dossiers"));
    }

    fn engine_ui(&mut self, ui: &mut Ui, view: &NsView<'_>, out: &mut Vec<NsAction>) {
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 10.0;
            widgets::field_label(ui, "Moteur");
            let w = ui.available_width();
            let two = w >= 2.0 * 220.0 + 8.0;
            let card_w = if two { (w - 8.0) / 2.0 } else { w };
            // Côte à côte, les cartes ont la hauteur de la plus haute.
            let desc_h = if two { ENGINE_DESCS.iter().map(|d| desc_height(ui, d, card_w)).fold(0.0, f32::max) } else { 0.0 };
            let mut pick = None;
            let mut cards = |ui: &mut Ui| {
                if engine_card(ui, (card_w, desc_h), self.engine == Engine::Hector, "bot", "Hector", ENGINE_DESCS[0]).clicked() {
                    pick = Some(Engine::Hector);
                }
                if engine_card(
                    ui,
                    (card_w, desc_h),
                    self.engine == Engine::ClaudeCode,
                    "cloud",
                    "Claude Code · abonnement",
                    ENGINE_DESCS[1],
                )
                .clicked()
                {
                    pick = Some(Engine::ClaudeCode);
                }
            };
            if two {
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    cards(ui);
                });
            } else {
                ui.spacing_mut().item_spacing.y = 8.0;
                cards(ui);
            }
            if let Some(e) = pick {
                if e != self.engine {
                    self.engine = e;
                    if e == Engine::ClaudeCode && !self.claude_checked {
                        self.claude_checked = true;
                        out.push(NsAction::CheckClaude(false));
                    }
                }
            }
            if self.claude() {
                self.claude_status(ui, view.claude, out);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 4.0;
                    widgets::field_label(ui, "Modèle");
                    let options: Vec<(Option<String>, String)> = view.claude_models.iter().map(|m| (m.id.clone(), m.label.clone())).collect();
                    widgets::select(ui, "code-ns-claude-model", &mut self.claude_model, &options, ui.available_width());
                });
            }
        });
    }

    /// État du Claude Code officiel : installé ? connecté ?
    fn claude_status(&mut self, ui: &mut Ui, st: &Loadable<ClaudeCodeStatus>, out: &mut Vec<NsAction>) {
        let ok = st.value.as_ref().is_some_and(|s| s.logged_in);
        let width = ui.available_width();
        let frame = Frame::new().inner_margin(Margin::symmetric(10, 8)).corner_radius(RADIUS_SM);
        let inner = frame.show(ui, |ui| {
            ui.set_width(width - 20.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                let refresh = |ui: &mut Ui, loading: bool| Btn::ghost("Revérifier").icon("refresh").small().enabled(!loading).show(ui).clicked();
                match &st.value {
                    None if st.loading => {
                        ui.label(RichText::new("Vérification de Claude Code…").size(13.0).color(MUTED));
                    }
                    None => {
                        let e = st.error.as_deref().map(|e| format!(" : {e}")).unwrap_or_default();
                        ui.label(RichText::new(format!("État de Claude Code illisible{e}.")).size(13.0).color(DANGER));
                        if refresh(ui, st.loading) {
                            out.push(NsAction::CheckClaude(true));
                        }
                    }
                    Some(s) if !s.installed => {
                        ui.label(RichText::new("Claude Code n’est pas installé sur cette machine.").size(13.0).color(TEXT));
                        ui.hyperlink_to(RichText::new("Guide d’installation").size(13.0), INSTALL_URL);
                        if refresh(ui, st.loading) {
                            out.push(NsAction::CheckClaude(true));
                        }
                    }
                    Some(s) if !s.logged_in => {
                        let v = s.version.as_deref().map(|v| format!(" {}", short_version(v))).unwrap_or_default();
                        let mut text = format!("Claude Code{v} est installé mais n’est connecté à aucun compte.");
                        if self.waiting_login.is_some() {
                            text.push_str(" Terminez la connexion dans la fenêtre de terminal ouverte : l’état se met à jour tout seul.");
                        }
                        ui.add(egui::Label::new(RichText::new(text).size(13.0).color(TEXT)).wrap());
                        if Btn::primary("Se connecter").small().enabled(self.waiting_login.is_none()).show(ui).clicked() {
                            out.push(NsAction::Login);
                        }
                        if refresh(ui, st.loading) {
                            out.push(NsAction::CheckClaude(true));
                        }
                    }
                    Some(s) => {
                        icons::show(ui, "check", 14.0, ACCENT_HOVER);
                        ui.label(RichText::new(format!("Connecté · {}", auth_label(s.auth_method.as_deref()))).size(13.0).color(TEXT));
                        if let Some(v) = &s.version {
                            ui.label(RichText::new(format!("· Claude Code {}", short_version(v))).size(13.0).color(MUTED));
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if refresh(ui, st.loading) {
                                out.push(NsAction::CheckClaude(true));
                            }
                        });
                    }
                }
            });
            if st.value.is_some() {
                if let Some(e) = &st.error {
                    ui.label(RichText::new(e).size(13.0).color(DANGER));
                }
            }
        });
        let r = inner.response.rect;
        if ok {
            ui.painter().rect_stroke(r, CornerRadius::same(RADIUS_SM), Stroke::new(1.0, BORDER), StrokeKind::Inside);
        } else {
            paint::dashed_round_rect(ui, r.shrink(0.5), RADIUS_SM as f32, Stroke::new(1.0, BORDER));
        }
        inner.response.widget_info(|| WidgetInfo::labeled(Role::Status, true, "État de Claude Code"));
    }

    fn recent_ui(&mut self, ui: &mut Ui, recent: &[String], submit: &str, out: &mut Vec<NsAction>) {
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 6.0;
            widgets::field_label(ui, "Dossiers récents");
            ui.spacing_mut().item_spacing.y = 2.0;
            for d in recent {
                let tip = format!("{d}\nDouble-clic : {}", submit.to_lowercase());
                let resp = recent_item(ui, d, *d == self.path, !self.busy, &tip);
                if resp.double_clicked() && !self.busy {
                    self.path = d.clone();
                    self.submit(Some(d.clone()), out);
                } else if resp.clicked() {
                    self.path = d.clone();
                }
            }
        });
    }
}

/// Ligne d'un dossier récent : icône, nom, chemin complet (CSS `.code-recent-item`).
pub fn recent_item(ui: &mut Ui, dir: &str, selected: bool, enabled: bool, tip: &str) -> egui::Response {
    let width = ui.available_width();
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(vec2(width, 32.0), sense);
    let name = base_name(dir);
    resp.widget_info(|| WidgetInfo::selected(Role::Button, enabled, selected, dir));
    let resp = resp.on_hover_text(tip);
    let resp = if enabled { resp.on_hover_cursor(CursorIcon::PointingHand) } else { resp };
    paint::pick_ground(ui, &resp, rect, selected, enabled);
    focus_ring(ui, &resp, RADIUS_SM);
    let cy = rect.center().y;
    let x = rect.left() + 9.0;
    icons::paint_centered(ui, pos2(x + 7.0, cy), 14.0, "folder", ACCENT_HOVER);
    let ng = paint::one_line(ui, &name, strong(13.5), TEXT, width * 0.4);
    let nw = ng.size().x;
    paint::galley_left_center(ui, x + 14.0 + 8.0, cy, ng, TEXT);
    let px = x + 14.0 + 8.0 + nw + 8.0;
    let pg = paint::one_line(ui, dir, mono(11.5), MUTED, (rect.right() - 9.0 - px).max(10.0));
    paint::galley_left_center(ui, px, cy, pg, MUTED);
    resp
}

/// Ligne du navigateur de dossiers.
fn entry_row(ui: &mut Ui, icon: &str, name: &str, path: &str, hidden: bool) -> egui::Response {
    let width = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(vec2(width, 30.0), Sense::click());
    resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, name));
    let resp = resp.on_hover_text(path).on_hover_cursor(CursorIcon::PointingHand);
    hover_wash(ui, &resp, rect, RADIUS_XS, resp.hovered() || resp.has_focus());
    let alpha = if hidden { 0.6 } else { 1.0 };
    icons::paint_centered(ui, pos2(rect.left() + 8.0 + 7.5, rect.center().y), 15.0, icon, ACCENT_HOVER.gamma_multiply(alpha));
    let g = paint::one_line(ui, name, body(13.5), TEXT, width - 40.0);
    paint::galley_left_center(ui, rect.left() + 8.0 + 15.0 + 8.0, rect.center().y, g, TEXT.gamma_multiply(alpha));
    resp
}

/// Descriptions des moteurs (Hector, Claude Code).
const ENGINE_DESCS: [&str; 2] = [
    "Le modèle choisi dans vos fournisseurs (local ou cloud), avec les outils d’Hector Code.",
    "Votre Claude Code officiel, avec votre abonnement Claude (Pro/Max). HectorLLM ne voit jamais vos identifiants.",
];
/// Marges et bords d'une carte de moteur, de gauche à droite.
const ENGINE_CARD_PAD: f32 = 2.0 * (12.0 + 1.0);

fn desc_text(desc: &str) -> RichText {
    RichText::new(desc).size(12.5).color(TEXT_DIM).line_height(Some(18.0))
}

/// Hauteur d'une description dans une carte de cette largeur.
fn desc_height(ui: &Ui, desc: &str, width: f32) -> f32 {
    egui::WidgetText::from(desc_text(desc)).into_galley(ui, Some(egui::TextWrapMode::Wrap), width - ENGINE_CARD_PAD, egui::TextStyle::Body).size().y
}

/// Carte de choix du moteur (CSS `.code-engine-card`) : largeur, et hauteur au moins de
/// la description.
fn engine_card(ui: &mut Ui, (width, desc_h): (f32, f32), selected: bool, icon: &str, title: &str, desc: &str) -> egui::Response {
    let id = Id::unique(("code-engine-card", title));
    let hovered = ui.ctx().read_response(id).is_some_and(|r| r.hovered());
    let lit = motion::hover(ui.ctx(), id.with("lit"), selected || hovered);
    let on = motion::toward(ui.ctx(), id.with("on"), selected, motion::BASE);
    let stroke = Stroke::new(1.0, motion::mix(BORDER, ACCENT_HOVER, on));
    let inner = Frame::new().fill(motion::mix(BG_ELEV, BG_ELEV_2, lit)).stroke(stroke).corner_radius(RADIUS_SM).inner_margin(Margin::symmetric(12, 10)).show(ui, |ui| {
        ui.set_width(width - ENGINE_CARD_PAD);
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                icons::show(ui, icon, 15.0, ACCENT_HOVER);
                ui.label(RichText::new(title).font(strong(13.5)).color(TEXT));
            });
            let label = ui.add(egui::Label::new(desc_text(desc)).wrap());
            ui.add_space((desc_h - label.rect.height()).max(0.0));
        });
    });
    let resp = ui.interact(inner.response.rect, id, Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
    resp.widget_info(|| WidgetInfo::selected(Role::RadioButton, true, selected, title));
    if resp.has_focus() {
        ui.painter().rect_stroke(inner.response.rect.expand(1.0), CornerRadius::same(RADIUS_SM + 1), Stroke::new(2.0, ACCENT), StrokeKind::Outside);
    }
    resp
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_helpers() {
        assert_eq!(stored_engine(Some("claude-code")), Engine::ClaudeCode);
        assert_eq!(stored_engine(Some("autre")), Engine::Hector);
        assert_eq!(stored_engine(None), Engine::Hector);
        assert_eq!(auth_label(Some("claude.ai")), "abonnement Claude");
        assert_eq!(auth_label(Some("api_key")), "clé API");
        assert_eq!(auth_label(Some("sso")), "sso");
        assert_eq!(auth_label(None), "compte Claude");
        assert_eq!(short_version("2.1.3 (Claude Code)"), "2.1.3");
        assert_eq!(short_version("2.1.3"), "2.1.3");
        assert_eq!(clean_path("  \"C:\\Mes projets\\app\"  "), "C:\\Mes projets\\app");
        assert!(is_drive("C:\\") && is_drive("d:") && is_drive("E:/") && !is_drive("C:\\x") && !is_drive("/home"));
    }

    #[test]
    fn empty_path_is_refused() {
        let mut d = NewSessionDialog::new(DialogMode::Create, Engine::Hector);
        let mut out = Vec::new();
        d.path = "   ".into();
        d.submit(None, &mut out);
        assert!(out.is_empty() && !d.busy);
        assert_eq!(d.error.as_deref(), Some("Indiquez le chemin du dossier."));
        d.path = "\"C:\\p\"".into();
        d.title = "  Titre  ".into();
        d.engine = Engine::ClaudeCode;
        d.claude_model = Some("opus".into());
        d.submit(None, &mut out);
        assert!(d.busy && d.error.is_none());
        assert_eq!(out, [NsAction::Submit { root: "C:\\p".into(), title: Some("Titre".into()), engine: Engine::ClaudeCode, model: Some("opus".into()), scratch: false }]);
        // Dossier additionnel : jamais de moteur ni de modèle.
        let mut p = NewSessionDialog::new(DialogMode::Pick, Engine::ClaudeCode);
        let mut out = Vec::new();
        p.submit(Some("D:\\x".into()), &mut out);
        assert_eq!(out, [NsAction::Submit { root: "D:\\x".into(), title: None, engine: Engine::Hector, model: None, scratch: false }]);
    }

    #[test]
    fn a_session_without_folder_needs_no_path() {
        let mut d = NewSessionDialog::new(DialogMode::Create, Engine::Hector);
        d.scratch = true;
        d.path = "C:\\oublié".into();
        let mut out = Vec::new();
        d.submit(None, &mut out);
        assert!(d.busy && d.error.is_none());
        assert_eq!(out, [NsAction::Submit { root: String::new(), title: None, engine: Engine::Hector, model: None, scratch: true }]);
        // Un dossier récent choisi reste un vrai dossier ; « Sans dossier » ne vaut pas pour /add-dir.
        let mut out = Vec::new();
        d.busy = false;
        d.submit(Some("C:\\récent".into()), &mut out);
        assert!(matches!(&out[0], NsAction::Submit { scratch: false, root, .. } if root == "C:\\récent"));
        let mut p = NewSessionDialog::new(DialogMode::Pick, Engine::Hector);
        p.scratch = true;
        let mut out = Vec::new();
        p.submit(None, &mut out);
        assert!(out.is_empty(), "un dossier additionnel a toujours un chemin");
    }
}
