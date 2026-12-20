//! Onglet « Connecteurs » : services reliés à Hector (serveurs MCP distants avec connexion
//! du compte, ou serveurs locaux), partagés par le chat et Hector Code.
//!
//! Tout passe par `/api/connectors` et s'applique aussitôt (comme les fournisseurs) :
//! ajout en un clic depuis le catalogue (création, connexion, page du service ouverte dans
//! le navigateur ; au retour, la fiche passe à « Connecté » et HectorLLM revient au premier
//! plan), ajout personnalisé, accès Google configuré une fois pour Gmail, Drive et Agenda,
//! modification, retrait, déconnexion, disponibilité (chat, Hector Code) et autorisations
//! des outils.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use egui::{Align, Label, Layout, RichText, ScrollArea, Ui, vec2};
use hector_core::api::{ApiError, enc};
use hector_core::task::{self, Task};
use hector_core::theme::*;
use hector_core::widgets::{self, Btn, Dialog, IconBtn, Input};
use hector_core::{JsonExt, Shared, icons};
use serde_json::{Value, json};

use crate::agent_tab::{card, field, input, kv_editor, one_line, pill};
use crate::connectors_logic::*;
use crate::ui;

/// Durée maximale d'attente du retour du navigateur.
const AUTH_WAIT: Duration = Duration::from_secs(10 * 60);
/// Relecture de l'état pendant l'attente.
const AUTH_POLL: Duration = Duration::from_secs(2);

type ApiTask = Task<Result<Value, ApiError>>;

/// Action en cours sur un connecteur.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Act {
    Connect,
    Disconnect,
    Toggle,
    Scopes,
    Delete,
    Policies,
    Poll,
}

/// Fenêtre d'ajout : catalogue, puis formulaire.
struct AddDialog {
    query: String,
    view: AddView,
    task: Option<(Pending, ApiTask)>,
    error: Option<String>,
}

/// Contenu de la fenêtre d'ajout.
enum AddView {
    Catalog,
    Form(Box<ConnectorForm>),
    /// Accès Google à configurer (une fois), puis le service choisi est ajouté et connecté.
    Google { entry: Option<CatalogEntry>, client_id: String, secret: String },
}

/// Envoi en cours dans la fenêtre d'ajout.
#[derive(Clone)]
enum Pending {
    /// Connecteur créé par le formulaire : la connexion suit.
    Form,
    /// Service du catalogue ajouté et connecté en un clic (`POST /catalog/:id`).
    OneClick(CatalogEntry),
    /// Accès Google enregistré (puis, s'il y en a un, service ajouté et connecté).
    Google(Option<CatalogEntry>),
}

/// Outils d'un connecteur (panneau « Outils et autorisations »).
#[derive(Default)]
struct ToolsState {
    tools: Vec<ToolInfo>,
    loading: bool,
    error: Option<String>,
}

#[derive(Default)]
pub struct ConnectorsTab {
    started: bool,
    connectors: Vec<Connector>,
    catalog: Vec<CatalogEntry>,
    redirect_url: String,
    list_task: Option<ApiTask>,
    list_error: Option<String>,
    status: Option<String>,
    error: Option<String>,
    actions: Vec<(String, Act, ApiTask)>,
    /// Modification en place (identifiant, formulaire, envoi en cours).
    editing: Option<(String, ConnectorForm, Option<ApiTask>, Option<String>)>,
    adding: Option<AddDialog>,
    confirm_delete: Option<String>,
    open_tools: Option<String>,
    tools: HashMap<String, ToolsState>,
    tools_tasks: Vec<(String, ApiTask)>,
    /// Connexion du compte en cours dans le navigateur : (identifiant, début, adresse, dernière relecture).
    waiting: Option<(String, Instant, String, Instant)>,
    /// Accès Google (client OAuth partagé par Gmail, Drive, Agenda).
    google: SharedApp,
    /// Un connecteur a changé : les réglages partagés sont relus à la fermeture.
    pub dirty: bool,
}

impl ConnectorsTab {
    fn refresh(&mut self, shared: &Shared, probe: bool) {
        let api = shared.api.clone();
        let path = if probe { "/api/connectors?probe=1" } else { "/api/connectors" };
        self.list_task = Some(Task::spawn(&shared.ctx, move || api.get(path)));
    }

    fn act(&mut self, shared: &Shared, id: &str, act: Act, f: impl FnOnce(&hector_core::Api) -> Result<Value, ApiError> + Send + 'static) {
        let api = shared.api.clone();
        self.actions.push((id.to_owned(), act, Task::spawn(&shared.ctx, move || f(&api))));
    }

    fn busy(&self, id: &str) -> Option<Act> {
        self.actions.iter().find(|(i, a, _)| i == id && *a != Act::Poll).map(|(_, a, _)| *a)
    }

    fn load_tools(&mut self, shared: &Shared, id: &str) {
        self.tools.entry(id.to_owned()).or_default().loading = true;
        let api = shared.api.clone();
        let path = format!("/api/connectors/{}/tools", enc(id));
        self.tools_tasks.push((id.to_owned(), Task::spawn(&shared.ctx, move || api.get(&path))));
    }

    fn replace(&mut self, v: &Value) {
        if let Some(c) = v.get("connector").and_then(Connector::from_json) {
            match self.connectors.iter_mut().find(|x| x.id == c.id) {
                Some(x) => *x = c,
                None => self.connectors.push(c),
            }
        }
    }

    fn name_of(&self, id: &str) -> String {
        self.connectors.iter().find(|c| c.id == id).map(|c| c.name.clone()).unwrap_or_else(|| id.to_owned())
    }

    /// Lance la connexion ; ouvre le navigateur si le serveur renvoie une adresse d'autorisation.
    fn connect(&mut self, shared: &Shared, id: &str) {
        self.status = None;
        self.error = None;
        let path = format!("/api/connectors/{}/connect", enc(id));
        self.act(shared, id, Act::Connect, move |api| api.post(&path, &json!({})));
    }

    fn poll(&mut self, shared: &mut Shared) {
        if let Some(res) = task::poll(&mut self.list_task) {
            match res {
                Ok(v) => {
                    self.connectors = Connector::list(&v);
                    self.catalog = CatalogEntry::list(&v);
                    self.google = SharedApp::google(&v);
                    self.redirect_url = v.str_of("redirectUrl").to_owned();
                    self.list_error = None;
                }
                Err(e) if e.status == 404 => self.list_error = Some("Les connecteurs ne sont pas disponibles sur ce serveur : mettez HectorLLM à jour.".into()),
                Err(e) => self.list_error = Some(format!("Liste des connecteurs indisponible : {}", e.message)),
            }
        }
        let mut still = Vec::new();
        for (id, act, mut t) in std::mem::take(&mut self.actions) {
            match t.take() {
                Some(Ok(v)) => self.done(shared, &id, act, v),
                Some(Err(e)) => {
                    if act == Act::Poll {
                        continue;
                    }
                    let name = self.name_of(&id);
                    self.error = Some(match act {
                        Act::Connect => format!("Connexion de « {name} » impossible : {}", e.message),
                        Act::Delete => format!("Retrait de « {name} » impossible : {}", e.message),
                        _ => format!("« {name} » : {}", e.message),
                    });
                    if act == Act::Connect && self.waiting.as_ref().is_some_and(|w| w.0 == id) {
                        self.waiting = None;
                    }
                    self.refresh(shared, false);
                }
                None if t.is_pending() => still.push((id, act, t)),
                None => {}
            }
        }
        self.actions.extend(still);
        let mut tools_still = Vec::new();
        for (id, mut t) in std::mem::take(&mut self.tools_tasks) {
            match t.take() {
                Some(res) => {
                    let st = self.tools.entry(id.clone()).or_default();
                    st.loading = false;
                    match res {
                        Ok(v) => {
                            st.tools = ToolInfo::list(&v);
                            st.error = None;
                            self.replace(&v);
                        }
                        Err(e) => st.error = Some(e.message),
                    }
                }
                None if t.is_pending() => tools_still.push((id, t)),
                None => {}
            }
        }
        self.tools_tasks.extend(tools_still);
        // Attente du retour du navigateur : relecture régulière de l'état.
        if let Some((id, start, _, last)) = self.waiting.clone() {
            let connected = self.connectors.iter().any(|c| c.id == id && c.status == "connected");
            if connected {
                self.waiting = None;
                self.status = Some(format!("« {} » est connecté.", self.name_of(&id)));
                // Retour automatique : la fenêtre de HectorLLM repasse devant le navigateur.
                shared.ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                if self.open_tools.as_deref() == Some(id.as_str()) {
                    self.load_tools(shared, &id);
                }
            } else if start.elapsed() > AUTH_WAIT {
                self.waiting = None;
                self.error = Some(format!("La connexion de « {} » n’a pas abouti : relancez « Connecter ».", self.name_of(&id)));
            } else {
                if last.elapsed() >= AUTH_POLL && !self.actions.iter().any(|(i, a, _)| *i == id && *a == Act::Poll) {
                    let path = format!("/api/connectors/{}?probe=1", enc(&id));
                    self.act(shared, &id, Act::Poll, move |api| api.get(&path));
                    if let Some(w) = self.waiting.as_mut() {
                        w.3 = Instant::now();
                    }
                }
                shared.ctx.request_repaint_after(AUTH_POLL);
            }
        }
    }

    fn done(&mut self, shared: &mut Shared, id: &str, act: Act, v: Value) {
        self.replace(&v);
        let name = self.name_of(id);
        match act {
            Act::Connect => self.after_connect(shared, id, &v),
            Act::Disconnect => {
                self.status = Some(format!("Le compte de « {name} » est déconnecté de HectorLLM."));
                self.tools.remove(id);
            }
            Act::Delete => {
                self.connectors.retain(|c| c.id != id);
                self.tools.remove(id);
                self.confirm_delete = None;
                if self.open_tools.as_deref() == Some(id) {
                    self.open_tools = None;
                }
                self.status = Some(format!("« {name} » a été retiré."));
            }
            Act::Policies => {
                if let Some(st) = self.tools.get_mut(id) {
                    st.tools = ToolInfo::list(&v);
                }
            }
            Act::Toggle | Act::Scopes | Act::Poll => {}
        }
        if act != Act::Poll {
            self.dirty = true;
        }
    }

    /// Suite d'une connexion : page d'autorisation ouverte dans le navigateur (et attente de
    /// son retour), ou état final.
    fn after_connect(&mut self, shared: &mut Shared, id: &str, v: &Value) {
        let name = self.name_of(id);
        if let Some(url) = v.opt_str("authorizationUrl") {
            // Connexion du compte : page d'autorisation dans le navigateur.
            shared.ctx.open_url(egui::OpenUrl::new_tab(url));
            // La carte montre l'attente (« Terminez la connexion dans votre navigateur »).
            self.waiting = Some((id.to_owned(), Instant::now(), url.to_owned(), Instant::now()));
            self.status = None;
        } else {
            let c = self.connectors.iter().find(|c| c.id == id);
            match c.map(|c| (c.status.clone(), c.error.clone())) {
                Some((s, _)) if s == "connected" => self.status = Some(format!("« {name} » est connecté.")),
                Some((_, Some(e))) => self.error = Some(format!("« {name} » : {e}")),
                _ => {}
            }
        }
        if self.open_tools.as_deref() == Some(id) {
            self.load_tools(shared, id);
        }
    }

    fn open_add(&mut self, view: AddView) {
        self.status = None;
        self.error = None;
        self.adding = Some(AddDialog { query: String::new(), view, task: None, error: None });
    }

    /// Dessine l'onglet.
    pub fn show(&mut self, ui: &mut Ui, shared: &mut Shared) {
        if !self.started {
            self.started = true;
            self.refresh(shared, true);
        }
        self.poll(shared);

        ui::h3(ui, "Connecteurs", true);
        ui::desc(
            ui,
            "Reliez Hector à vos services (Notion, Linear, GitHub…) ou à des serveurs MCP de cette machine. Leurs outils servent dans le chat et dans Hector Code ; vous choisissez lesquels s’exécutent seuls et lesquels vous demandent votre accord.",
        );
        ui.add_space(12.0);
        let tools_on = shared.settings.get().and_then(|s| s.get("tools")).is_some_and(|t| t.bool_of("enabled"));
        if !tools_on && self.connectors.iter().any(|c| c.enabled && c.chat) {
            ui::notice(ui, "alert", "Les outils du chat sont désactivés : activez-les (bouton « Outils » au-dessus de la zone de saisie) pour utiliser vos connecteurs dans le chat.", true);
            ui.add_space(10.0);
        }
        if let Some(e) = self.list_error.clone() {
            ui::error_line(ui, &e, 13.0);
            ui.add_space(10.0);
        }
        if let Some(e) = self.error.clone() {
            ui::error_line(ui, &e, 13.0);
            ui.add_space(10.0);
        }
        if let Some(s) = self.status.clone() {
            ui::status_line(ui, &s);
            ui.add_space(10.0);
        }
        if self.connectors.is_empty() && self.list_task.is_none() && self.list_error.is_none() {
            ui.add(Label::new(RichText::new("Aucun connecteur : ajoutez-en un depuis le catalogue, ou indiquez l’adresse d’un serveur MCP.").size(12.5).color(TEXT_DIM)).wrap());
            ui.add_space(10.0);
        } else if self.connectors.is_empty() && self.list_task.is_some() {
            ui.horizontal(|ui| {
                widgets::spinner(ui, 14.0);
                ui.label(RichText::new("Chargement des connecteurs…").size(12.5).color(TEXT_DIM));
            });
            ui.add_space(10.0);
        }

        let list = self.connectors.clone();
        for (i, c) in list.iter().enumerate() {
            if i > 0 {
                ui.add_space(8.0);
            }
            if self.editing.as_ref().is_some_and(|(id, ..)| *id == c.id) {
                self.edit_card(ui, shared, c);
            } else {
                self.card(ui, shared, c);
            }
        }

        ui.add_space(12.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            if Btn::primary("Ajouter un connecteur").small().icon("plus").show(ui).clicked() {
                self.open_add(AddView::Catalog);
            }
            let busy = self.list_task.is_some();
            if Btn::subtle(if busy { "Actualisation…" } else { "Actualiser l’état" }).small().icon("refresh").enabled(!busy).show(ui).clicked() {
                self.refresh(shared, true);
            }
        });
        // Accès Google : montré dès qu'il existe ou qu'un connecteur Google en dépend.
        let google_used = self.connectors.iter().any(|c| c.raw.get("oauth").and_then(|o| o.opt_str("app")) == Some("google"));
        if self.google.configured || google_used {
            ui.add_space(14.0);
            let text = if self.google.configured {
                format!("Accès Google configuré (client {}) : Gmail, Drive et Agenda se connectent en un clic.", short_client(&self.google.client_id))
            } else {
                "Accès Google à configurer : Gmail, Drive et Agenda en ont besoin.".to_owned()
            };
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                icons::show(ui, "key", 14.0, TEXT_DIM);
                ui.label(RichText::new(text).size(12.5).color(TEXT_DIM));
                let label = if self.google.configured { "Modifier l’accès Google" } else { "Configurer l’accès Google" };
                if ui::link_button(ui, label, 12.5, TEXT, ACCENT_HOVER, true).clicked() {
                    let id = self.google.client_id.clone();
                    self.open_add(AddView::Google { entry: None, client_id: id, secret: String::new() });
                }
            });
        }
        if !self.redirect_url.is_empty() {
            ui::muted_hint(
                ui,
                &format!(
                    "Les comptes se connectent dans votre navigateur (OAuth) ; HectorLLM garde les jetons sur cette machine et ne les montre jamais. Adresse de retour à déclarer pour un service qui exige un client enregistré : {}",
                    self.redirect_url
                ),
            );
        }
    }

    /// Carte d'un connecteur.
    fn card(&mut self, ui: &mut Ui, shared: &mut Shared, c: &Connector) {
        let busy = self.busy(&c.id);
        let waiting = self.waiting.as_ref().filter(|w| w.0 == c.id).map(|w| w.2.clone());
        let tools_open = self.open_tools.as_deref() == Some(c.id.as_str());
        let mut toggle_to = None;
        let mut edit = false;
        let mut ask_delete = false;
        card(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                icons::show(ui, if c.is_remote() { "globe" } else { "terminal" }, 16.0, if c.enabled { TEXT } else { MUTED });
                ui.label(RichText::new(&c.name).font(strong(14.0)).color(if c.enabled { TEXT } else { MUTED }));
                let label = if waiting.is_some() { "En attente du navigateur" } else { c.status_label() };
                pill(ui, label, if waiting.is_some() { "wait" } else { c.status_tone() });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    if IconBtn::new("trash", &format!("Retirer {}", c.name)).size(28.0, 14.0).danger().show(ui).clicked() {
                        ask_delete = true;
                    }
                    if IconBtn::new("pencil", &format!("Modifier {}", c.name)).size(28.0, 14.0).show(ui).clicked() {
                        edit = true;
                    }
                    ui.add_space(6.0);
                    let mut on = c.enabled;
                    if widgets::toggle_enabled(ui, &mut on, &format!("Activer {}", c.name), busy.is_none()).on_hover_text(if c.enabled { "Désactiver" } else { "Activer" }).changed() {
                        toggle_to = Some(on);
                    }
                });
            });
            ui.add_space(4.0);
            let w = ui.available_width();
            one_line(ui, &c.target(), mono(12.0), TEXT_DIM, w);
            ui.add_space(3.0);
            let mut facts = vec![c.scopes_label().to_owned()];
            if let Some(n) = c.tools.filter(|_| c.status == "connected") {
                facts.push(hector_code_model::format::plural(n as i64, "outil", "outils"));
            }
            match c.auth_mode.as_str() {
                "oauth" if c.has_tokens => facts.push("compte connecté".into()),
                "headers" => facts.push("clé d’API".into()),
                _ => {}
            }
            ui.label(RichText::new(facts.join(" · ")).size(12.5).color(TEXT_DIM));
            if let Some(e) = c.error.as_ref().filter(|_| c.status == "error" || (c.status == "needs_auth" && waiting.is_none())) {
                ui.add_space(4.0);
                ui::error_line(ui, e, 12.0);
            }
            if let Some(url) = &waiting {
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    widgets::spinner(ui, 13.0);
                    ui.label(RichText::new("Terminez la connexion dans votre navigateur ; cette fiche se mettra à jour toute seule.").size(12.5).color(TEXT_DIM));
                    if ui::link_button(ui, "Rouvrir la page", 12.5, TEXT, ACCENT_HOVER, true).clicked() {
                        ui.ctx().open_url(egui::OpenUrl::new_tab(url));
                    }
                    if ui::link_button(ui, "Annuler", 12.5, TEXT_DIM, TEXT, true).clicked() {
                        self.waiting = None;
                    }
                });
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                if c.enabled && c.status != "connected" && waiting.is_none() {
                    let label = match busy {
                        Some(Act::Connect) => "Connexion…",
                        _ if c.wants_sign_in() => "Connecter",
                        _ => "Reconnecter",
                    };
                    if Btn::primary(label).small().icon("plug").enabled(busy.is_none()).show(ui).clicked() {
                        self.connect(shared, &c.id);
                    }
                }
                if c.can_sign_out() && Btn::ghost(if busy == Some(Act::Disconnect) { "Déconnexion…" } else { "Déconnecter" }).small().enabled(busy.is_none()).show(ui).clicked() {
                    self.status = None;
                    let path = format!("/api/connectors/{}/disconnect", enc(&c.id));
                    self.act(shared, &c.id, Act::Disconnect, move |api| api.post(&path, &json!({})));
                }
                let label = if tools_open { "Masquer les outils" } else { "Outils et autorisations" };
                if Btn::subtle(label).small().icon(if tools_open { "chevron-up" } else { "chevron-down" }).show(ui).clicked() {
                    if tools_open {
                        self.open_tools = None;
                    } else {
                        self.open_tools = Some(c.id.clone());
                        self.load_tools(shared, &c.id);
                    }
                }
            });
            if tools_open {
                ui.add_space(10.0);
                self.tools_panel(ui, shared, c);
            }
            if self.confirm_delete.as_deref() == Some(c.id.as_str()) {
                ui.add_space(10.0);
                ui::danger_notice(ui, &format!("Retirer « {} » ? Ses réglages et la connexion du compte seront effacés de cette machine.", c.name));
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    if Btn::danger(if busy == Some(Act::Delete) { "Retrait…" } else { "Retirer" }).small().enabled(busy.is_none()).show(ui).clicked() {
                        let path = format!("/api/connectors/{}", enc(&c.id));
                        self.act(shared, &c.id, Act::Delete, move |api| api.delete(&path));
                    }
                    if Btn::ghost("Annuler").small().show(ui).clicked() {
                        self.confirm_delete = None;
                    }
                });
            }
        });
        if let Some(on) = toggle_to {
            if let Some(x) = self.connectors.iter_mut().find(|x| x.id == c.id) {
                x.enabled = on;
                x.status = if on { "disconnected".into() } else { "disabled".into() };
            }
            let path = format!("/api/connectors/{}", enc(&c.id));
            let id = c.id.clone();
            self.act(shared, &c.id, Act::Toggle, move |api| {
                let v = api.patch(&path, &json!({ "enabled": on }))?;
                // Activé : connexion aussitôt (état réel, outils).
                if on { api.get(&format!("/api/connectors/{}?probe=1", enc(&id))) } else { Ok(v) }
            });
        }
        if edit {
            self.status = None;
            self.error = None;
            self.confirm_delete = None;
            self.editing = Some((c.id.clone(), ConnectorForm::from_connector(c), None, None));
        }
        if ask_delete {
            self.confirm_delete = Some(c.id.clone());
        }
    }

    /// Disponibilité, autorisations par catégorie et par outil.
    fn tools_panel(&mut self, ui: &mut Ui, shared: &mut Shared, c: &Connector) {
        let busy = self.busy(&c.id).is_some();
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 14.0;
            ui.label(RichText::new("Disponible dans").size(12.5).color(TEXT_DIM));
            let mut chat = c.chat;
            let mut code = c.code;
            let a = widgets::checkbox(ui, &mut chat, "le chat").changed();
            let b = widgets::checkbox(ui, &mut code, "Hector Code").changed();
            if (a || b) && !busy {
                if let Some(x) = self.connectors.iter_mut().find(|x| x.id == c.id) {
                    x.chat = chat;
                    x.code = code;
                }
                let path = format!("/api/connectors/{}", enc(&c.id));
                self.act(shared, &c.id, Act::Scopes, move |api| api.patch(&path, &json!({ "chat": chat, "code": code })));
            }
        });
        ui.add_space(10.0);
        let options: Vec<(String, String)> = POLICIES.iter().map(|(v, _, l)| ((*v).to_owned(), (*l).to_owned())).collect();
        let mut send = None;
        for (key, title, desc, current) in [
            ("readPolicy", "Outils en lecture seule", "Recherche, lecture : rien n’est modifié chez le service.", c.read_policy.clone()),
            ("writePolicy", "Outils qui modifient", "Création, modification, suppression, envoi.", c.write_policy.clone()),
        ] {
            let mut value = current.clone();
            let changed = ui::setting_row(ui, title, desc, vec2(220.0, 34.0), true, |ui| widgets::select(ui, ("connector-policy", &c.id, key), &mut value, &options, 220.0));
            if changed && value != current {
                send = Some(json!({ key: value }));
            }
        }
        if let Some(body) = send {
            if let Some(x) = self.connectors.iter_mut().find(|x| x.id == c.id) {
                if let Some(p) = body.get("readPolicy").and_then(Value::as_str) {
                    x.read_policy = p.to_owned();
                }
                if let Some(p) = body.get("writePolicy").and_then(Value::as_str) {
                    x.write_policy = p.to_owned();
                }
            }
            let path = format!("/api/connectors/{}/policies", enc(&c.id));
            self.act(shared, &c.id, Act::Policies, move |api| api.put(&path, &body));
        }
        ui.add_space(6.0);
        let state = self.tools.get(&c.id);
        let loading = state.is_some_and(|s| s.loading);
        if let Some(e) = state.and_then(|s| s.error.clone()) {
            ui::error_line(ui, &format!("Outils indisponibles : {e}"), 12.5);
            return;
        }
        let tools = state.map(|s| s.tools.clone()).unwrap_or_default();
        if tools.is_empty() {
            if loading {
                ui.horizontal(|ui| {
                    widgets::spinner(ui, 13.0);
                    ui.label(RichText::new("Connexion et lecture des outils…").size(12.5).color(TEXT_DIM));
                });
            } else if c.status == "connected" {
                ui.label(RichText::new("Ce connecteur ne propose aucun outil.").size(12.5).color(TEXT_DIM));
            } else {
                ui.add(Label::new(RichText::new("Connectez le service pour voir ses outils et régler leurs autorisations.").size(12.5).color(TEXT_DIM)).wrap());
            }
            return;
        }
        ui.label(RichText::new(format!("Autorisations par outil ({})", tools.len())).size(12.5).color(TEXT_DIM));
        ui.add_space(4.0);
        let seg: Vec<(String, &str, Option<&str>)> = POLICIES.iter().map(|(v, short, _)| ((*v).to_owned(), *short, None)).collect();
        let mut change = None;
        ScrollArea::vertical().id_salt(("connector-tools", &c.id)).max_height(320.0).auto_shrink([false, true]).show(ui, |ui| {
            for t in &tools {
                ui.add_space(6.0);
                // Un identifiant par outil : les choix « Toujours / Demander / Jamais » se répètent.
                ui.push_id(("connector-tool", &c.id, &t.name), |ui| {
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    let seg_w = 230.0;
                    let text_w = (ui.available_width() - seg_w - 8.0).max(120.0);
                    ui.allocate_ui_with_layout(vec2(text_w, 0.0), Layout::top_down(Align::Min), |ui| {
                        ui.set_width(text_w);
                        ui.spacing_mut().item_spacing.y = 2.0;
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            ui.label(RichText::new(t.display()).font(strong(13.0)).color(TEXT));
                            let (badge, kind) = if t.read_only {
                                ("lecture seule", "neutral")
                            } else if t.destructive {
                                ("destructif", "error")
                            } else {
                                ("modifie", "wait")
                            };
                            pill(ui, badge, kind);
                        });
                        if !t.description.is_empty() {
                            let d: String = t.description.chars().take(220).collect();
                            ui.add(Label::new(RichText::new(if d.len() < t.description.len() { format!("{d}…") } else { d }).size(12.5).color(TEXT_DIM)).wrap());
                        }
                    });
                    let mut p = t.policy.clone();
                    ui.allocate_ui_with_layout(vec2(seg_w, 30.0), Layout::right_to_left(Align::Min), |ui| {
                        if widgets::segmented(ui, &mut p, &seg) && p != t.policy {
                            change = Some((t.clone(), p.clone()));
                        }
                    });
                });
                });
            }
        });
        if let Some((t, p)) = change {
            if let Some(st) = self.tools.get_mut(&c.id) {
                if let Some(x) = st.tools.iter_mut().find(|x| x.name == t.name) {
                    x.policy = p.clone();
                }
            }
            let body = tool_policy_body(&t, &p, &c.read_policy, &c.write_policy);
            let path = format!("/api/connectors/{}/policies", enc(&c.id));
            self.act(shared, &c.id, Act::Policies, move |api| api.put(&path, &body));
        }
        if loading {
            ui.add_space(4.0);
            ui.label(RichText::new("Actualisation…").size(12.5).color(TEXT_DIM));
        }
    }

    /// Modification en place.
    fn edit_card(&mut self, ui: &mut Ui, shared: &mut Shared, c: &Connector) {
        let Some((id, mut form, mut task, mut error)) = self.editing.take() else { return };
        let mut close = false;
        if let Some(res) = task::poll(&mut task) {
            match res {
                Ok(v) => {
                    self.replace(&v);
                    // Identifiant changé : l'ancienne carte disparaît.
                    if let Some(new_id) = v.get("connector").and_then(|c| c.opt_str("id")) {
                        if new_id != id {
                            self.connectors.retain(|x| x.id != id);
                        }
                    }
                    self.status = Some(format!("« {} » a été enregistré.", form.name.trim()));
                    self.dirty = true;
                    close = true;
                }
                Err(e) => error = Some(e.message),
            }
        }
        if close {
            return;
        }
        card(ui, |ui| {
            ui.label(RichText::new(format!("Modifier « {} »", c.name)).font(strong(14.0)).color(TEXT));
            ui.add_space(8.0);
            form_ui(ui, &mut form, &self.redirect_url, 1000);
            if let Some(e) = &error {
                ui.add_space(8.0);
                ui::error_line(ui, e, 12.5);
            }
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let sending = task.is_some();
                if Btn::primary(if sending { "Enregistrement…" } else { "Enregistrer" }).small().enabled(!sending).show(ui).clicked() {
                    match form.to_json() {
                        Ok(body) => {
                            error = None;
                            let api = shared.api.clone();
                            let path = format!("/api/connectors/{}", enc(&id));
                            task = Some(Task::spawn(&shared.ctx, move || api.patch(&path, &body)));
                        }
                        Err(e) => error = Some(e),
                    }
                }
                if Btn::ghost("Annuler").small().show(ui).clicked() {
                    close = true;
                }
            });
        });
        if !close {
            self.editing = Some((id, form, task, error));
        }
    }

    /// Fenêtre d'ajout (à dessiner après la fenêtre des réglages).
    pub fn dialogs(&mut self, ctx: &egui::Context, shared: &mut Shared) {
        let Some(mut add) = self.adding.take() else { return };
        let mut keep = true;
        if let Some((pending, mut t)) = add.task.take() {
            match t.take() {
                Some(Ok(v)) => {
                    self.dirty = true;
                    match pending {
                        Pending::Google(next) => {
                            self.google = SharedApp::google(&v);
                            match next {
                                // Accès enregistré : le service choisi est ajouté et connecté.
                                Some(e) => add.task = Some(self.one_click(shared, &e)),
                                None => {
                                    self.status = Some("Accès Google enregistré.".into());
                                    keep = false;
                                }
                            }
                        }
                        Pending::Form | Pending::OneClick(_) => {
                            self.replace(&v);
                            if let Some(id) = v.get("connector").and_then(|c| c.opt_str("id")).map(str::to_owned) {
                                let enabled = v.get("connector").is_some_and(|c| c.get("enabled") != Some(&Value::Bool(false)));
                                self.status = Some(format!("« {} » a été ajouté.", self.name_of(&id)));
                                if matches!(pending, Pending::OneClick(_)) {
                                    self.after_connect(shared, &id, &v);
                                } else if enabled {
                                    // Ajout terminé : connexion aussitôt (ouvre le navigateur si un compte est à relier).
                                    self.connect(shared, &id);
                                }
                            }
                            keep = false;
                        }
                    }
                }
                Some(Err(e)) => {
                    let code = e.data.as_ref().and_then(|d| d.opt_str("code")).unwrap_or_default().to_owned();
                    match (&pending, code.as_str()) {
                        // Service Google sans accès configuré : on le propose, puis on reprend.
                        (Pending::OneClick(entry), "google_app_required") => {
                            let id = self.google.client_id.clone();
                            add.view = AddView::Google { entry: Some(entry.clone()), client_id: id, secret: String::new() };
                            add.error = None;
                        }
                        _ => add.error = Some(e.message),
                    }
                }
                None if t.is_pending() => add.task = Some((pending, t)),
                None => {}
            }
        }
        if !keep {
            return;
        }
        let title = match &add.view {
            AddView::Form(f) if f.catalog_id.is_some() => format!("Ajouter {}", f.name),
            AddView::Form(_) => "Connecteur personnalisé".to_owned(),
            AddView::Google { .. } => "Accès Google".to_owned(),
            AddView::Catalog => "Ajouter un connecteur".to_owned(),
        };
        let busy = add.task.as_ref().map(|(p, _)| match p {
            Pending::OneClick(e) => format!("Connexion à {}…", e.name),
            Pending::Google(_) => "Enregistrement…".to_owned(),
            Pending::Form => "Ajout…".to_owned(),
        });
        let mut back = false;
        let mut submit = false;
        let mut picked: Option<Pick> = None;
        let catalog = self.catalog.clone();
        let redirect = self.redirect_url.clone();
        let google = self.google.clone();
        let closed = Dialog::new("connector-add", title).width(640.0).show(ctx, |d| {
            d.body(|ui| {
                match &mut add.view {
                    AddView::Catalog => {
                        if busy.is_none() {
                            picked = catalog_ui(ui, &catalog, &mut add.query);
                        }
                    }
                    AddView::Form(form) => {
                        if !form.description.is_empty() && form.catalog_id.is_some() {
                            ui.add(Label::new(RichText::new(&form.description).size(13.0).color(TEXT_DIM)).wrap());
                            ui.add_space(10.0);
                        }
                        form_ui(ui, form, &redirect, 2000);
                    }
                    AddView::Google { entry, client_id, secret } => google_ui(ui, entry.as_ref(), client_id, secret, &google),
                }
                if let Some(b) = &busy {
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        widgets::spinner(ui, 14.0);
                        ui.label(RichText::new(b).size(13.0).color(TEXT_DIM));
                    });
                }
                if let Some(e) = &add.error {
                    ui.add_space(8.0);
                    ui::error_line(ui, e, 12.5);
                }
            });
            d.footer(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                let sending = busy.is_some();
                match &add.view {
                    AddView::Catalog => {
                        if Btn::ghost("Fermer").show(ui).clicked() {
                            keep = false;
                        }
                    }
                    AddView::Form(_) | AddView::Google { .. } => {
                        let label = match &add.view {
                            AddView::Google { entry: Some(e), .. } => format!("Enregistrer et connecter {}", e.name),
                            AddView::Google { .. } => "Enregistrer".to_owned(),
                            _ => "Ajouter et connecter".to_owned(),
                        };
                        if Btn::primary(&label).enabled(!sending).show(ui).clicked() {
                            submit = true;
                        }
                        if Btn::ghost("Retour").enabled(!sending).show(ui).clicked() {
                            back = true;
                        }
                    }
                }
            });
        });
        match picked {
            Some(Pick::Form(f)) => {
                add.view = AddView::Form(Box::new(f));
                add.error = None;
            }
            Some(Pick::OneClick(e)) => {
                add.error = None;
                add.task = Some(self.one_click(shared, &e));
            }
            None => {}
        }
        if submit {
            match &add.view {
                AddView::Form(form) => match form.to_json() {
                    Ok(body) => {
                        add.error = None;
                        let api = shared.api.clone();
                        add.task = Some((Pending::Form, Task::spawn(&shared.ctx, move || api.post("/api/connectors", &body))));
                    }
                    Err(e) => add.error = Some(e),
                },
                AddView::Google { entry, client_id, secret } => match google_app_body(client_id, secret, google.secret_mask.as_deref().filter(|_| google.client_id == client_id.trim())) {
                    Ok(body) => {
                        add.error = None;
                        let api = shared.api.clone();
                        add.task = Some((Pending::Google(entry.clone()), Task::spawn(&shared.ctx, move || api.put("/api/connectors/apps/google", &body))));
                    }
                    Err(e) => add.error = Some(e),
                },
                AddView::Catalog => {}
            }
        }
        if back {
            add.view = AddView::Catalog;
            add.error = None;
        }
        if keep && !closed {
            self.adding = Some(add);
        }
    }

    /// Ajout en un clic d'un service du catalogue (création et connexion côté serveur).
    fn one_click(&self, shared: &Shared, e: &CatalogEntry) -> (Pending, ApiTask) {
        let api = shared.api.clone();
        let path = format!("/api/connectors/catalog/{}", enc(&e.id));
        (Pending::OneClick(e.clone()), Task::spawn(&shared.ctx, move || api.post(&path, &json!({}))))
    }
}

/// Choix fait dans le catalogue.
enum Pick {
    /// Formulaire (connecteur personnalisé, service à clé ou à client déclaré).
    Form(ConnectorForm),
    /// Ajout et connexion immédiats.
    OneClick(CatalogEntry),
}

/// Catalogue (recherche, cartes par catégorie, connecteur personnalisé).
fn catalog_ui(ui: &mut Ui, catalog: &[CatalogEntry], query: &mut String) -> Option<Pick> {
    let mut picked = None;
    Input::new(query).hint("Rechercher un service…").id_salt("connector-catalog-search").show(ui).accessible_name("Rechercher un service");
    ui.add_space(6.0);
    ui.add(Label::new(RichText::new("Un clic sur un service l’ajoute et ouvre sa page de connexion dans votre navigateur.").size(12.5).color(TEXT_DIM)).wrap());
    ui.add_space(10.0);
    if widgets::choice_card(ui, false, Some("server"), "Connecteur personnalisé", "Adresse d’un serveur MCP distant, ou commande d’un serveur MCP de cette machine.").clicked() {
        picked = Some(Pick::Form(ConnectorForm::custom()));
    }
    for (category, entries) in catalog_groups(catalog, query) {
        ui.add_space(12.0);
        ui.label(RichText::new(category.to_uppercase()).size(12.5).color(TEXT_DIM).extra_letter_spacing(0.5));
        ui.add_space(6.0);
        let col = (ui.available_width() - 8.0) / 2.0;
        for row in entries.chunks(2) {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                for e in row {
                    ui.allocate_ui_with_layout(vec2(col, 0.0), Layout::top_down(Align::Min), |ui| {
                        ui.set_width(col);
                        let desc = format!("{} · {}", e.auth_label(), e.description);
                        let icon = match e.auth.as_str() {
                            "none" => "globe",
                            "google" => "key",
                            _ => "plug",
                        };
                        if widgets::choice_card(ui, false, Some(icon), &e.name, &desc).clicked() {
                            picked = Some(if e.one_click() { Pick::OneClick((*e).clone()) } else { Pick::Form(ConnectorForm::from_catalog(e)) });
                        }
                    });
                }
            });
            ui.add_space(8.0);
        }
    }
    if catalog_groups(catalog, query).is_empty() && !query.trim().is_empty() {
        ui.add_space(8.0);
        ui.label(RichText::new("Aucun service ne correspond : utilisez un connecteur personnalisé.").size(12.5).color(TEXT_DIM));
    }
    picked
}

/// Accès Google : configuration rapide de Google (une page), puis identifiant et secret collés.
fn google_ui(ui: &mut Ui, entry: Option<&CatalogEntry>, client_id: &mut String, secret: &mut String, app: &SharedApp) {
    let intro = match entry {
        Some(e) => format!("{} passe par votre compte Google. Google n’accepte que les applications déclarées : déclarez HectorLLM une seule fois, et Gmail, Drive et Agenda se connecteront ensuite en un clic.", e.name),
        None => "Google n’accepte que les applications déclarées : cet accès, déclaré une fois, sert à Gmail, Drive et Agenda.".to_owned(),
    };
    ui.add(Label::new(RichText::new(intro).size(13.0).color(TEXT)).wrap());
    ui.add_space(12.0);
    let step = |ui: &mut Ui, n: &str, text: &str| {
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            ui.label(RichText::new(n).font(strong(13.0)).color(ACCENT_HOVER));
            ui.add(Label::new(RichText::new(text).size(13.0).color(TEXT_DIM)).wrap());
        });
        ui.add_space(6.0);
    };
    step(ui, "1", "Ouvrez la configuration rapide de Google et connectez-vous à votre compte.");
    if !app.setup_url.is_empty() {
        ui.horizontal(|ui| {
            ui.add_space(18.0);
            if Btn::new("Ouvrir la configuration Google").small().icon("external-link").show(ui).clicked() {
                ui.ctx().open_url(egui::OpenUrl::new_tab(&app.setup_url));
            }
        });
        ui.add_space(8.0);
    }
    step(ui, "2", "Nommez l’accès « HectorLLM », gardez le type « Application de bureau » et l’option d’agent d’IA cochée, puis validez.");
    step(ui, "3", "Copiez l’identifiant et le secret du client affichés par Google, puis collez-les ici.");
    ui.add_space(4.0);
    let full = ui.available_width();
    field(ui, "Identifiant du client", full, |ui| Input::new(client_id).mono().hint("…apps.googleusercontent.com").id_salt("google-client-id").show(ui).accessible_name("Identifiant du client Google").changed());
    ui.add_space(8.0);
    let hint = if app.configured && app.client_id == client_id.trim() { "Laisser vide pour garder le secret enregistré" } else { "GOCSPX-…" };
    field(ui, "Secret du client", full, |ui| Input::new(secret).mono().password(true).hint(hint).id_salt("google-client-secret").show(ui).accessible_name("Secret du client Google").changed());
    ui.add_space(8.0);
    ui::desc(ui, "Le secret reste sur cette machine. L’accès ne vaut que pour votre compte Google : Google peut afficher un avertissement « application non validée », c’est normal pour un accès personnel.");
}

/// « 1234…apps.googleusercontent.com » → « 1234… » (identifiant court affiché).
fn short_client(id: &str) -> String {
    let head: String = id.split('.').next().unwrap_or(id).chars().take(12).collect();
    format!("{head}…")
}

/// Formulaire d'un connecteur (ajout ou modification). `salt` sépare les identifiants
/// des champs de deux formulaires ouverts en même temps.
fn form_ui(ui: &mut Ui, f: &mut ConnectorForm, redirect: &str, salt: usize) {
    let gap = 10.0;
    let full = ui.available_width();
    let half = (full - gap) / 2.0;
    let from_catalog = f.catalog_id.is_some();
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = gap;
        field(ui, "Nom", half, |ui| input(ui, &mut f.name, "Mon service", ("connector-name", salt), "Nom du connecteur", false));
        if !from_catalog {
            field(ui, "Type", half, |ui| {
                let options = [("remote".to_owned(), "Distant", Some("globe")), ("local".to_owned(), "Local", Some("terminal"))];
                widgets::segmented(ui, &mut f.kind, &options)
            });
        }
    });
    ui.add_space(8.0);
    if f.is_remote() {
        if !from_catalog || f.editing.is_some() {
            field(ui, "Adresse du serveur MCP", full, |ui| input(ui, &mut f.url, "https://exemple.org/mcp", ("connector-url", salt), "Adresse du serveur MCP", true));
            ui.add_space(4.0);
            ui::desc(ui, "Adresse Streamable HTTP (ou SSE). Si le service demande un compte, HectorLLM ouvrira votre navigateur pour le connecter.");
            ui.add_space(8.0);
        } else {
            ui.label(RichText::new(&f.url).font(mono(12.0)).color(TEXT_DIM));
            ui.add_space(8.0);
        }
        if !f.token_header.is_empty() {
            let label = f.token_label.clone();
            let hint = if f.editing.is_some() { "Laisser vide pour garder la valeur enregistrée" } else { "" };
            field(ui, &label, full, |ui| Input::new(&mut f.token).password(true).mono().hint(hint).id_salt(("connector-token", salt)).show(ui).accessible_name(label.as_str()).changed());
            ui.add_space(8.0);
        }
        if f.needs_client {
            ui::notice(ui, "key", "Ce service n’accepte que les applications qu’on y a déclarées : créez-y une application (client OAuth) avec l’adresse de retour ci-dessous, puis collez son identifiant et son secret.", true);
            ui.add_space(8.0);
        }
        if !f.docs.is_empty() {
            ui::external_link(ui, "Documentation du service", &f.docs);
            ui.add_space(8.0);
        }
        ui::disclosure(ui, &mut f.show_advanced, "Avancé");
        if f.show_advanced {
            ui.add_space(8.0);
            ui::sub_block(ui, |ui| {
                let full = ui.available_width();
                let half = (full - gap) / 2.0;
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = gap;
                    field(ui, "Identifiant client OAuth", half, |ui| input(ui, &mut f.client_id, "Automatique", ("connector-client-id", salt), "Identifiant client OAuth", true));
                    let hint = f.client_secret.saved_hint().unwrap_or_else(|| "Facultatif".to_owned());
                    field(ui, "Secret client OAuth", half, |ui| {
                        Input::new(&mut f.client_secret.value).password(true).mono().hint(&hint).id_salt(("connector-client-secret", salt)).show(ui).accessible_name("Secret client OAuth").changed()
                    });
                });
                ui.add_space(8.0);
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = gap;
                    field(ui, "Portée OAuth (facultatif)", half, |ui| input(ui, &mut f.scope, "Celle du service", ("connector-scope", salt), "Portée OAuth", true));
                    field(ui, "Transport", half, |ui| {
                        let options = [("auto".to_owned(), "Auto", None), ("http".to_owned(), "HTTP", None), ("sse".to_owned(), "SSE", None)];
                        widgets::segmented(ui, &mut f.transport, &options)
                    });
                });
                if !redirect.is_empty() {
                    ui.add_space(8.0);
                    widgets::field_label(ui, "Adresse de retour (à déclarer chez le service)");
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        ui.label(RichText::new(redirect).font(mono(12.0)).color(TEXT));
                        widgets::copy_button(ui, redirect, "Copier l’adresse de retour");
                    });
                }
                ui.add_space(10.0);
                kv_editor(ui, &mut f.headers, salt, true);
                ui.add_space(4.0);
                ui::desc(ui, "Un en-tête d’authentification (Authorization, clé d’API) remplace la connexion du compte.");
            });
        }
    } else {
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            field(ui, "Commande", half, |ui| input(ui, &mut f.command, "npx", ("connector-cmd", salt), "Commande du connecteur", true));
            field(ui, "Arguments", half, |ui| input(ui, &mut f.args, "-y @modelcontextprotocol/server-memory", ("connector-args", salt), "Arguments du connecteur", true));
        });
        ui.add_space(8.0);
        field(ui, "Dossier de lancement (facultatif)", full, |ui| input(ui, &mut f.cwd, "Votre dossier personnel", ("connector-cwd", salt), "Dossier de lancement du connecteur", true));
        ui.add_space(10.0);
        kv_editor(ui, &mut f.env, salt, false);
        ui.add_space(4.0);
        ui::desc(ui, "Programme lancé sur cette machine (protocole MCP par entrée et sortie standard), partagé par le chat et Hector Code.");
    }
    ui.add_space(10.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 14.0;
        ui.label(RichText::new("Disponible dans").size(12.5).color(TEXT_DIM));
        widgets::checkbox(ui, &mut f.chat, "le chat");
        widgets::checkbox(ui, &mut f.code, "Hector Code");
    });
}
