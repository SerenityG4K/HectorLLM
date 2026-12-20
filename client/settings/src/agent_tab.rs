//! Onglet « Hector Code », outils de l'agent : suivi des tâches, chargement des outils,
//! travail en arrière-plan (réveil automatique, tâches planifiées, notifications de
//! bureau), workflow, intelligence de code (serveurs de langage détectés et ajoutés) et
//! serveurs MCP (ceux de l'utilisateur, et ceux d'un projet, à approuver ou refuser).
//!
//! Le brouillon ([`AgentDraft`]) part avec « Enregistrer » ; l'état des serveurs vient du
//! serveur (`GET /api/code/lsp/servers`, `GET /api/code/mcp/servers`) et les décisions
//! sur les serveurs de projet sont enregistrées tout de suite (`POST /project-decision`).

use egui::{Align, Color32, Frame, Label, Layout, Margin, RichText, Stroke, Ui, vec2};
use hector_code_model::{ACTIVE_KEY, CodeApi, LspServerInfo, McpServerList, McpServerStatus, path_key};
use hector_core::task::{self, Task};
use hector_core::theme::*;
use hector_core::widgets::{self, Btn, IconBtn, Input};
use hector_core::{ApiError, Shared};

use crate::agent_logic::*;
use crate::ui;

type Fetch<T> = Option<Task<Result<T, ApiError>>>;

/// État des listes venues du serveur et de l'édition en cours.
#[derive(Default)]
pub struct AgentTab {
    /// « Gérer les connecteurs » cliqué : la fenêtre ouvre l'onglet des connecteurs.
    pub open_connectors: bool,
    started: bool,
    /// `Ok(None)` : la fonction n'existe pas sur ce serveur (404).
    lsp: Option<Result<Option<Vec<LspServerInfo>>, String>>,
    lsp_task: Fetch<Option<Vec<LspServerInfo>>>,
    mcp: Option<Result<McpServerList, ApiError>>,
    mcp_task: Fetch<McpServerList>,
    /// Projet dont on montre les serveurs `.mcp.json`.
    mcp_root: Option<String>,
    /// Dossier de la session ouverte dans le mode Code (lu une fois).
    active_root: Option<String>,
    active_task: Option<Task<Option<String>>>,
    /// Action immédiate (décision, reconnexion) : libellé du succès et résultat.
    action_task: Option<Task<(String, Result<(), ApiError>)>>,
    action_msg: Option<Result<String, String>>,
    /// Serveur MCP en cours de modification (indice dans le brouillon).
    open_mcp: Option<usize>,
}

impl AgentTab {
    fn start(&mut self, shared: &Shared, recent: &[String]) {
        self.started = true;
        self.fetch_lsp(shared);
        match shared.prefs.str(ACTIVE_KEY).filter(|s| !s.is_empty()).map(str::to_owned) {
            // Session ouverte dans le mode Code : son dossier est le « projet courant ».
            Some(id) => {
                let api = CodeApi::new(shared.api.clone());
                self.active_task = Some(Task::spawn(&shared.ctx, move || api.list_sessions().ok().and_then(|l| l.into_iter().find(|s| s.id == id)).map(|s| s.root)));
            }
            None => {
                self.mcp_root = recent.first().cloned();
                self.fetch_mcp(shared);
            }
        }
    }

    fn fetch_lsp(&mut self, shared: &Shared) {
        let api = CodeApi::new(shared.api.clone());
        self.lsp_task = Some(Task::spawn(&shared.ctx, move || api.lsp_servers()));
    }

    fn fetch_mcp(&mut self, shared: &Shared) {
        let api = CodeApi::new(shared.api.clone());
        let root = self.mcp_root.clone();
        self.mcp_task = Some(Task::spawn(&shared.ctx, move || api.mcp_servers(root.as_deref())));
    }

    fn act(&mut self, shared: &Shared, done: String, f: impl FnOnce(&CodeApi) -> Result<(), ApiError> + Send + 'static) {
        let api = CodeApi::new(shared.api.clone());
        self.action_msg = None;
        self.action_task = Some(Task::spawn(&shared.ctx, move || {
            let r = f(&api);
            (done, r)
        }));
    }

    fn poll(&mut self, shared: &Shared, recent: &[String]) {
        if let Some(r) = task::poll(&mut self.lsp_task) {
            self.lsp = Some(r.map_err(|e| e.message));
        }
        if let Some(r) = task::poll(&mut self.mcp_task) {
            self.mcp = Some(r);
        }
        if let Some(root) = task::poll(&mut self.active_task) {
            self.active_root = root;
            self.mcp_root = self.active_root.clone().or_else(|| recent.first().cloned());
            self.fetch_mcp(shared);
        }
        if let Some((done, r)) = task::poll(&mut self.action_task) {
            self.action_msg = Some(r.map(|()| done).map_err(|e| e.message));
            self.fetch_mcp(shared);
        }
    }

    pub fn show(&mut self, ui: &mut Ui, a: &mut AgentDraft, recent: &[String], shared: &Shared, touched: &mut Vec<&'static str>) {
        if !self.started {
            self.start(shared, recent);
        }
        self.poll(shared, recent);

        // --- Tâches et outils ---
        ui::h3(ui, "Tâches et outils", false);
        let options: Vec<(String, String)> = TASK_TOOLS.iter().map(|(id, l)| ((*id).to_owned(), (*l).to_owned())).collect();
        if ui::setting_row(
            ui,
            "Suivi des tâches",
            "Liste simple : Hector tient une liste qu’il réécrit à chaque étape. Tâches détaillées : il crée, met à jour et relie des tâches (dépendances), utile pour les longs travaux.",
            vec2(250.0, 34.0),
            true,
            |ui| widgets::select(ui, "code-task-tools", &mut a.task_tools, &options, 250.0),
        ) {
            touched.push("taskTools");
        }
        let help = TOOL_SEARCH.iter().find(|(id, _, _)| *id == a.tool_search).map_or(TOOL_SEARCH[0].2, |(_, _, h)| *h);
        let options: Vec<(String, String)> = TOOL_SEARCH.iter().map(|(id, l, _)| ((*id).to_owned(), (*l).to_owned())).collect();
        if ui::setting_row(ui, "Chargement des outils", help, vec2(210.0, 34.0), true, |ui| widgets::select(ui, "code-tool-search", &mut a.tool_search, &options, 210.0)) {
            touched.push("toolSearch");
        }

        // --- Travail en arrière-plan ---
        ui::h3(ui, "Travail en arrière-plan", false);
        if ui::switch_row(
            ui,
            &mut a.auto_wake,
            "Réveil automatique",
            "Quand une commande, un agent ou un moniteur lancé en arrière-plan se termine pendant que la session est au repos, Hector reprend la main de lui-même pour en tenir compte. Désactivé, la nouvelle attend votre prochain message.",
        ) {
            touched.push("autoWake");
        }
        if ui::switch_row(
            ui,
            &mut a.cron,
            "Tâches planifiées",
            "Hector peut programmer des demandes récurrentes ou différées (CronCreate, /loop). Désactivées, elles ne se déclenchent plus ; celles qui existent restent visibles dans le panneau des tâches.",
        ) {
            touched.push("cron");
        }
        if ui::switch_row(
            ui,
            &mut a.push_notifications,
            "Notifications de bureau",
            "Hector peut vous prévenir quand il a besoin de vous ou qu’un long travail se termine : un message s’affiche dans l’application et son icône clignote dans la barre des tâches.",
        ) {
            touched.push("pushNotifications");
        }

        // --- Workflow ---
        ui::h3(ui, "Workflow", false);
        if ui::switch_row(
            ui,
            &mut a.workflow,
            "Outil Workflow",
            "Pour les grands travaux, Hector peut orchestrer plusieurs sous-agents avec un script : phases successives, travail en parallèle.",
        ) {
            touched.push("workflow");
        }
        if a.workflow {
            let mut options: Vec<(Option<i64>, String)> = vec![(None, "Automatique".to_owned())];
            options.extend(CONCURRENCY_CHOICES.map(|n| (Some(n), n.to_string())));
            if let Some(n) = a.workflow_concurrency.filter(|n| !CONCURRENCY_CHOICES.contains(n)) {
                options.push((Some(n), n.to_string()));
            }
            let mut changed = false;
            ui::sub_block(ui, |ui| {
                ui.add_space(6.0);
                changed = ui::setting_body(
                    ui,
                    "Sous-agents simultanés",
                    "Automatique : un seul avec un modèle local (le processeur graphique n’est pas partagé), quatre avec un fournisseur cloud.",
                    vec2(150.0, 34.0),
                    true,
                    |ui| widgets::select(ui, "code-workflow-concurrency", &mut a.workflow_concurrency, &options, 150.0),
                );
                ui.add_space(14.0);
            });
            if changed {
                touched.push("workflowConcurrency");
            }
        }

        // --- Intelligence de code ---
        ui::h3(ui, "Intelligence de code", false);
        if ui::switch_row(
            ui,
            &mut a.lsp,
            "Intelligence de code (LSP)",
            "Hector interroge des serveurs de langage : définitions, références, symboles, et erreurs signalées après chaque modification. Les serveurs installés sur cette machine sont détectés d’office.",
        ) {
            touched.push("lsp");
        }
        if a.lsp {
            let mut changed = false;
            ui::sub_block(ui, |ui| {
                ui.add_space(4.0);
                changed = self.lsp_section(ui, a, shared);
                ui.add_space(14.0);
            });
            if changed {
                touched.push("lspServers");
            }
        }

        // --- Serveurs MCP ---
        ui::h3(ui, "Serveurs MCP", false);
        ui::desc(
            ui,
            "Le Model Context Protocol ajoute des outils externes à Hector : un serveur « stdio » est un programme lancé sur cette machine, un serveur « http » est joint à son adresse. Leurs outils restent soumis aux permissions (règle `mcp__nom`).",
        );
        ui.add_space(10.0);
        if self.mcp_user_section(ui, a, shared) {
            touched.push("mcpServers");
        }
        self.mcp_connectors_section(ui);
        self.mcp_project_section(ui, recent, shared);

        // --- Expérimental ---
        ui::h3(ui, "Expérimental", false);
        if ui::switch_row(
            ui,
            &mut a.code_mode,
            "Code Mode (REPL)",
            "Hector peut enchaîner plusieurs appels d’outils dans un script JavaScript ; chaque appel reste soumis aux permissions. Expérimental.",
        ) {
            touched.push("codeMode");
        }
    }

    // --- Serveurs de langage ------------------------------------------------------------

    fn lsp_section(&mut self, ui: &mut Ui, a: &mut AgentDraft, shared: &Shared) -> bool {
        let mut changed = false;
        ui.horizontal(|ui| {
            widgets::field_label(ui, "Serveurs détectés");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let busy = self.lsp_task.is_some();
                if IconBtn::new("refresh", "Actualiser les serveurs de langage").size(24.0, 14.0).enabled(!busy).show(ui).clicked() {
                    self.fetch_lsp(shared);
                }
            });
        });
        match &self.lsp {
            None => ui::muted_hint(ui, "Recherche des serveurs de langage…"),
            Some(Ok(None)) => ui::muted_hint(ui, "La liste des serveurs de langage n’est pas disponible sur ce serveur."),
            Some(Err(e)) => ui::error_line(ui, &format!("Serveurs de langage illisibles : {e}"), 12.5),
            Some(Ok(Some(list))) if list.is_empty() => ui::muted_hint(ui, "Aucun serveur de langage connu."),
            Some(Ok(Some(list))) => {
                ui.add_space(4.0);
                for s in list {
                    lsp_row(ui, s);
                }
            }
        }
        ui.add_space(12.0);
        widgets::field_label(ui, "Serveurs ajoutés");
        ui.add_space(2.0);
        ui::desc(ui, "Pour un langage que Hector ne connaît pas : la commande doit parler le protocole LSP sur son entrée et sa sortie standard.");
        let mut remove = None;
        for (i, s) in a.lsp_servers.iter_mut().enumerate() {
            ui.add_space(8.0);
            let (c, r) = lsp_card(ui, i, s);
            changed |= c;
            if r {
                remove = Some(i);
            }
        }
        if let Some(i) = remove {
            a.lsp_servers.remove(i);
            changed = true;
        }
        ui.add_space(8.0);
        if Btn::ghost("Ajouter un serveur de langage").small().icon("plus").show(ui).clicked() {
            a.lsp_servers.push(LspServerDraft::default());
            changed = true;
        }
        changed
    }

    // --- Serveurs MCP de l'utilisateur ------------------------------------------------------

    /// Statut d'un serveur de l'utilisateur, d'après la dernière lecture.
    fn user_status(&self, name: &str) -> Option<&McpServerStatus> {
        match &self.mcp {
            Some(Ok(list)) => list.servers.iter().find(|s| s.source == "user" && s.name.eq_ignore_ascii_case(name.trim())),
            _ => None,
        }
    }

    fn mcp_user_section(&mut self, ui: &mut Ui, a: &mut AgentDraft, shared: &Shared) -> bool {
        let mut changed = false;
        let mut remove = None;
        let mut reconnect = None;
        let listed = matches!(self.mcp, Some(Ok(_)));
        if a.mcp_servers.is_empty() {
            ui::muted_hint(ui, "Aucun serveur MCP ajouté.");
        }
        for i in 0..a.mcp_servers.len() {
            ui.add_space(8.0);
            let status = self.user_status(&a.mcp_servers[i].name).cloned();
            let open = self.open_mcp == Some(i);
            let out = mcp_card(ui, i, &mut a.mcp_servers[i], status.as_ref(), listed, open);
            changed |= out.changed;
            if out.toggle_open {
                self.open_mcp = if open { None } else { Some(i) };
            }
            if out.remove {
                remove = Some(i);
            }
            if out.reconnect {
                reconnect = Some(a.mcp_servers[i].name.trim().to_owned());
            }
        }
        if let Some(i) = remove {
            a.mcp_servers.remove(i);
            self.open_mcp = None;
            changed = true;
        }
        if let Some(name) = reconnect {
            let n = name.clone();
            self.act(shared, format!("Reconnexion de « {name} » demandée."), move |api| api.mcp_reconnect(&n, None));
        }
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            if Btn::ghost("Ajouter un serveur MCP").small().icon("plus").show(ui).clicked() {
                a.mcp_servers.push(McpServerDraft::new());
                self.open_mcp = Some(a.mcp_servers.len() - 1);
                changed = true;
            }
            let busy = self.mcp_task.is_some();
            if Btn::subtle(if busy { "Actualisation…" } else { "Actualiser l’état" }).small().icon("refresh").enabled(!busy).show(ui).clicked() {
                self.fetch_mcp(shared);
            }
        });
        match &self.mcp {
            Some(Err(e)) if e.status == 404 => ui::muted_hint(ui, "L’état des serveurs MCP n’est pas disponible sur ce serveur."),
            Some(Err(e)) => {
                ui.add_space(6.0);
                ui::error_line(ui, &format!("État des serveurs MCP illisible : {}", e.message), 12.5);
            }
            _ => {}
        }
        changed
    }

    // --- Connecteurs (Réglages › Connecteurs) ------------------------------------------------

    /// Connecteurs activés pour Hector Code : lecture seule, gérés dans leur onglet.
    fn mcp_connectors_section(&mut self, ui: &mut Ui) {
        let list: Vec<McpServerStatus> = match &self.mcp {
            Some(Ok(l)) => l.servers.iter().filter(|s| s.source == "connector").cloned().collect(),
            _ => Vec::new(),
        };
        ui.add_space(18.0);
        widgets::field_label(ui, "Connecteurs");
        ui.add_space(4.0);
        ui::desc(ui, "Services reliés à HectorLLM et partagés avec le chat. Leurs outils (mcp__identifiant__outil) suivent les autorisations choisies dans l’onglet « Connecteurs » : « Toujours » s’exécute sans demande, « Demander » passe par les permissions d’Hector Code.");
        for st in &list {
            ui.add_space(8.0);
            card(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    hector_core::icons::show(ui, "plug", 15.0, TEXT);
                    ui.label(RichText::new(st.label.as_deref().unwrap_or(&st.name)).font(strong(14.0)).color(TEXT));
                    pill(ui, &st.name, "neutral");
                    let (label, kind) = match st.status.as_str() {
                        "needs_auth" => ("connexion requise", "wait"),
                        "connecting" => ("connexion…", "wait"),
                        _ if st.shadowed => ("masqué", "neutral"),
                        other => (mcp_status_label(other), status_tone(other)),
                    };
                    pill(ui, label, kind);
                    if st.status == "connected" {
                        ui.label(RichText::new(hector_code_model::format::plural(st.tools as i64, "outil", "outils")).size(12.5).color(TEXT_DIM));
                    }
                });
                if st.shadowed {
                    ui.add_space(4.0);
                    warning_line(ui, &format!("Masqué par le serveur MCP « {} » de vos réglages (même nom).", st.name));
                } else if let Some(e) = &st.error {
                    ui.add_space(4.0);
                    ui::error_line(ui, e, 12.0);
                }
            });
        }
        if list.is_empty() {
            ui::muted_hint(ui, "Aucun connecteur activé pour Hector Code.");
        }
        ui.add_space(6.0);
        if ui::link_row(ui, "Gérer les connecteurs").clicked() {
            self.open_connectors = true;
        }
    }

    // --- Serveurs MCP des projets ----------------------------------------------------------

    fn mcp_project_section(&mut self, ui: &mut Ui, recent: &[String], shared: &Shared) {
        ui.add_space(18.0);
        widgets::field_label(ui, "Serveurs des projets");
        ui.add_space(2.0);
        ui::desc(
            ui,
            "Déclarés par le fichier .mcp.json d’un projet : ils ne sont lancés qu’avec votre accord, donné ici projet par projet et enregistré tout de suite.",
        );
        ui.add_space(8.0);
        // Projets proposés : la session ouverte, puis les dossiers récents.
        let mut roots: Vec<String> = Vec::new();
        for r in self.active_root.iter().chain(recent.iter()) {
            if !roots.iter().any(|x| path_key(x) == path_key(r)) {
                roots.push(r.clone());
            }
        }
        if roots.is_empty() {
            ui::muted_hint(ui, "Aucun projet ouvert récemment : ouvrez un dossier dans Hector Code pour gérer ses serveurs.");
            return;
        }
        let options: Vec<(Option<String>, String)> = roots
            .iter()
            .map(|r| {
                let current = self.active_root.as_deref().is_some_and(|a| path_key(a) == path_key(r));
                (Some(r.clone()), if current { format!("{r} (session ouverte)") } else { r.clone() })
            })
            .collect();
        let mut root = self.mcp_root.clone();
        let picked = ui::setting_body(ui, "Projet", "", vec2(330.0, 34.0), true, |ui| widgets::select(ui, "code-mcp-root", &mut root, &options, 330.0));
        if picked {
            self.mcp_root = root;
            self.action_msg = None;
            self.fetch_mcp(shared);
        }
        ui.add_space(8.0);
        let project: Vec<McpServerStatus> = match &self.mcp {
            Some(Ok(list)) => list.servers.iter().filter(|s| s.is_project()).cloned().collect(),
            _ => Vec::new(),
        };
        match &self.mcp {
            None => ui::muted_hint(ui, "Lecture des serveurs…"),
            Some(Ok(list)) if list.project_error.is_some() => {
                ui::error_line(ui, &format!("Fichier .mcp.json du projet illisible : {}", list.project_error.as_deref().unwrap_or_default()), 12.5);
            }
            Some(Ok(_)) if project.is_empty() => ui::muted_hint(ui, "Ce projet ne déclare aucun serveur MCP."),
            _ => {}
        }
        let root = self.mcp_root.clone().unwrap_or_default();
        let busy = self.action_task.is_some();
        for s in &project {
            ui.add_space(6.0);
            match project_row(ui, s, busy) {
                Some(ProjectAct::Decide(approved)) => {
                    let (r, name) = (root.clone(), s.name.clone());
                    let done = if approved { format!("« {name} » est approuvé pour ce projet.") } else { format!("« {name} » est refusé pour ce projet.") };
                    self.act(shared, done, move |api| api.mcp_project_decision(&r, &name, approved));
                }
                Some(ProjectAct::Reconnect) => {
                    let (r, name) = (root.clone(), s.name.clone());
                    self.act(shared, format!("Reconnexion de « {name} » demandée."), move |api| api.mcp_reconnect(&name, Some(&r)));
                }
                None => {}
            }
        }
        match &self.action_msg {
            Some(Ok(m)) => {
                ui.add_space(8.0);
                ui::status_line(ui, m);
            }
            Some(Err(e)) => {
                ui.add_space(8.0);
                ui::error_line(ui, e, 12.5);
            }
            None => {}
        }
    }
}

// --- Éléments ------------------------------------------------------------------------------

/// Couleurs (texte, fond, bordure) d'une pastille d'état.
pub(crate) fn tone(kind: &str) -> (Color32, Color32, Color32) {
    match kind {
        "ok" => (*OK_TEXT, *ADD_BG, *ADD_STRONG),
        "error" => (*DANGER_TEXT, *ERROR_BG, *ERROR_BORDER),
        "wait" => (*WARN_TEXT, *WARN_BG, *WARN_BORDER),
        _ => (*TEXT_DIM, *BG_ELEV_2, *BORDER),
    }
}

fn status_tone(status: &str) -> &'static str {
    match status {
        "connected" => "ok",
        "error" => "error",
        "pending" => "wait",
        _ => "neutral",
    }
}

pub(crate) fn pill(ui: &mut Ui, text: &str, kind: &str) {
    let (fg, bg, border) = tone(kind);
    ui::pill(ui, text, fg, bg, border);
}

pub(crate) fn card<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    Frame::new()
        .fill(*BG_ELEV)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(RADIUS_SM)
        .inner_margin(Margin::symmetric(12, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        })
        .inner
}

/// Une ligne de texte tronquée (chasse fixe ou non).
pub(crate) fn one_line(ui: &mut Ui, text: &str, font: egui::FontId, color: impl Into<Color32>, width: f32) {
    let color: Color32 = color.into();
    widgets::truncated_label(ui, text, font, color, width.max(40.0));
}

fn lsp_row(ui: &mut Ui, s: &LspServerInfo) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        let pills_w = 190.0;
        let w = ui.available_width() - pills_w;
        ui.allocate_ui_with_layout(vec2(w, 22.0), Layout::left_to_right(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            ui.label(RichText::new(&s.name).font(strong(13.5)).color(TEXT));
            let exts = s.extensions.join(" ");
            let room = ui.available_width();
            one_line(ui, &exts, mono(12.0), TEXT_DIM, room);
        });
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            if s.available {
                pill(ui, "Disponible", "ok");
            } else {
                pill(ui, "Introuvable", "neutral");
            }
            if s.running {
                pill(ui, "Actif", "wait");
            }
            if s.source == "user" {
                pill(ui, "Ajouté", "neutral");
            }
        });
    })
    .response
    .on_hover_text(match (&s.path, s.available) {
        (Some(p), true) => format!("{} · {p}", s.command),
        _ => format!("Commande attendue : {} (à installer et à rendre accessible dans le PATH)", s.command),
    });
    ui.add_space(4.0);
}

/// Champ étiqueté de largeur fixe.
pub(crate) fn field(ui: &mut Ui, label: &str, width: f32, add: impl FnOnce(&mut Ui) -> bool) -> bool {
    ui.allocate_ui_with_layout(vec2(width, 0.0), Layout::top_down(Align::Min), |ui| {
        ui.set_width(width);
        ui::field(ui, label, add)
    })
    .inner
}

pub(crate) fn input(ui: &mut Ui, value: &mut String, hint: &str, salt: (&str, usize), name: &str, mono: bool) -> bool {
    let mut i = Input::new(value).hint(hint).id_salt(salt);
    if mono {
        i = i.mono();
    }
    i.show(ui).accessible_name(name).changed()
}

/// Carte d'un serveur de langage ajouté ; renvoie (modifié, à supprimer).
fn lsp_card(ui: &mut Ui, i: usize, s: &mut LspServerDraft) -> (bool, bool) {
    let mut changed = false;
    let mut remove = false;
    card(ui, |ui| {
        let gap = 10.0;
        let full = ui.available_width() - 34.0;
        let half = (full - gap) / 2.0;
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            changed |= field(ui, "Nom", half, |ui| input(ui, &mut s.name, "vue", ("lsp-name", i), "Nom du serveur de langage", false));
            changed |= field(ui, "Extensions", half, |ui| input(ui, &mut s.extensions, ".vue .svelte", ("lsp-ext", i), "Extensions du serveur de langage", true));
            ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                ui.add_space(0.0);
                let label = if s.name.trim().is_empty() { "Supprimer ce serveur de langage".to_owned() } else { format!("Supprimer le serveur de langage {}", s.name.trim()) };
                if IconBtn::new("trash", &label).size(26.0, 14.0).danger().show(ui).clicked() {
                    remove = true;
                }
            });
        });
        ui.add_space(8.0);
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            changed |= field(ui, "Commande", half, |ui| input(ui, &mut s.command, "vue-language-server", ("lsp-cmd", i), "Commande du serveur de langage", true));
            changed |= field(ui, "Arguments", half, |ui| input(ui, &mut s.args, "--stdio", ("lsp-args", i), "Arguments du serveur de langage", true));
        });
        if let Err(e) = lsp_to_json(s) {
            ui.add_space(6.0);
            ui::error_line(ui, &e, 12.5);
        }
    });
    (changed, remove)
}

#[derive(Default)]
struct McpCardOut {
    changed: bool,
    toggle_open: bool,
    remove: bool,
    reconnect: bool,
}

/// Carte d'un serveur MCP de l'utilisateur (résumé, et formulaire quand elle est ouverte).
fn mcp_card(ui: &mut Ui, i: usize, s: &mut McpServerDraft, status: Option<&McpServerStatus>, listed: bool, open: bool) -> McpCardOut {
    let mut out = McpCardOut::default();
    let name = s.name.trim().to_owned();
    let shown = if name.is_empty() { "Nouveau serveur".to_owned() } else { name.clone() };
    card(ui, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let label = format!("Activer le serveur MCP {shown}");
            if widgets::toggle(ui, &mut s.enabled, &label).changed() {
                out.changed = true;
            }
            ui.label(RichText::new(&shown).font(strong(14.0)).color(if name.is_empty() { MUTED } else { TEXT }));
            pill(ui, &s.transport, "neutral");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                if IconBtn::new("trash", &format!("Supprimer le serveur MCP {shown}")).size(26.0, 14.0).danger().show(ui).clicked() {
                    out.remove = true;
                }
                let saved = status.is_some();
                if IconBtn::new("refresh", &format!("Reconnecter le serveur MCP {shown}")).size(26.0, 14.0).enabled(saved && s.enabled).show(ui).clicked() {
                    out.reconnect = true;
                }
                if IconBtn::new(if open { "chevron-up" } else { "pencil" }, &format!("{} le serveur MCP {shown}", if open { "Replier" } else { "Modifier" })).size(26.0, 14.0).active(open).show(ui).clicked() {
                    out.toggle_open = true;
                }
                ui.add_space(6.0);
                match status {
                    Some(st) => pill(ui, mcp_status_label(&st.status), status_tone(&st.status)),
                    None if listed && !name.is_empty() => pill(ui, "Non enregistré", "neutral"),
                    None => {}
                }
            });
        });
        let target = s.target();
        if !target.is_empty() {
            ui.add_space(4.0);
            let w = ui.available_width();
            one_line(ui, &target, mono(12.0), TEXT_DIM, w);
        }
        if let Some(st) = status {
            for w in &st.warnings {
                ui.add_space(4.0);
                warning_line(ui, w);
            }
            if let Some(e) = &st.error {
                ui.add_space(4.0);
                ui::error_line(ui, e, 12.0);
            } else if st.status == "connected" {
                ui.add_space(4.0);
                let tools = hector_code_model::format::plural(st.tools as i64, "outil", "outils");
                let text = if st.resources > 0 { format!("{tools} · {}", hector_code_model::format::plural(st.resources as i64, "ressource", "ressources")) } else { tools };
                let r = ui.add(Label::new(RichText::new(text).size(12.5).color(TEXT_DIM)));
                if !st.tool_names.is_empty() {
                    r.on_hover_text(st.tool_names.join(", "));
                }
            }
        }
        if open {
            ui.add_space(10.0);
            out.changed |= mcp_form(ui, i, s);
        } else if let Err(e) = mcp_to_json(s) {
            ui.add_space(6.0);
            ui::error_line(ui, &e, 12.5);
        }
    });
    out
}

/// Formulaire d'un serveur MCP ; renvoie vrai si un champ a changé.
fn mcp_form(ui: &mut Ui, i: usize, s: &mut McpServerDraft) -> bool {
    let mut changed = false;
    let gap = 10.0;
    let full = ui.available_width();
    let half = (full - gap) / 2.0;
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = gap;
        changed |= field(ui, "Nom", half, |ui| input(ui, &mut s.name, "github", ("mcp-name", i), "Nom du serveur MCP", false));
        field(ui, "Type", half, |ui| {
            let options: Vec<(String, &str, Option<&str>)> = MCP_TRANSPORTS.iter().map(|(id, l, icon)| ((*id).to_owned(), *l, Some(*icon))).collect();
            let c = widgets::segmented(ui, &mut s.transport, &options);
            changed |= c;
            c
        });
    });
    ui.add_space(4.0);
    let help = match s.transport.as_str() {
        "stdio" => "Programme lancé sur cette machine ; il dialogue par son entrée et sa sortie standard.",
        "sse" => "Ancien protocole par flux d’événements : utile seulement pour un serveur qui l’exige (« http » s’y replie de lui-même au besoin).",
        _ => "Serveur joint à son adresse (protocole HTTP « streamable »).",
    };
    ui::desc(ui, help);
    ui.add_space(8.0);
    if s.remote() {
        changed |= field(ui, "Adresse", full, |ui| input(ui, &mut s.url, "https://exemple.org/mcp", ("mcp-url", i), "Adresse du serveur MCP", true));
        ui.add_space(10.0);
        changed |= kv_editor(ui, &mut s.headers, i, true);
    } else {
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            changed |= field(ui, "Commande", half, |ui| input(ui, &mut s.command, "npx", ("mcp-cmd", i), "Commande du serveur MCP", true));
            changed |= field(ui, "Arguments", half, |ui| input(ui, &mut s.args, "-y @modelcontextprotocol/server-memory", ("mcp-args", i), "Arguments du serveur MCP", true));
        });
        ui.add_space(8.0);
        changed |= field(ui, "Dossier de travail (facultatif)", full, |ui| input(ui, &mut s.cwd, "Dossier du projet de la session", ("mcp-cwd", i), "Dossier de travail du serveur MCP", true));
        ui.add_space(10.0);
        changed |= kv_editor(ui, &mut s.env, i, false);
    }
    if let Err(e) = mcp_to_json(s) {
        ui.add_space(8.0);
        ui::error_line(ui, &e, 12.5);
    }
    changed
}

/// Variables d'environnement (`header` faux) ou en-têtes d'un serveur MCP : une ligne par
/// nom / valeur. Une valeur secrète déjà enregistrée n'est jamais affichée : son champ
/// (masqué) reste vide avec « Valeur enregistrée (…abcd) » en indication, et elle n'est
/// remplacée que si l'utilisateur y tape une nouvelle valeur.
pub(crate) fn kv_editor(ui: &mut Ui, rows: &mut Vec<KvDraft>, server: usize, header: bool) -> bool {
    let mut changed = false;
    let (title, one, key_hint, value_hint, add) = if header {
        ("En-têtes", "l’en-tête", "Authorization", "Bearer …", "Ajouter un en-tête")
    } else {
        ("Variables d’environnement", "la variable d’environnement", "API_KEY", "valeur", "Ajouter une variable")
    };
    widgets::field_label(ui, title);
    let gap = 8.0;
    let mut remove = None;
    for (n, row) in rows.iter_mut().enumerate() {
        ui.add_space(5.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            let full = ui.available_width() - 26.0 - gap;
            let key_w = (full * 0.4).floor();
            let value_w = full - key_w - gap;
            let kind = if header { "mcp-hdr" } else { "mcp-env" };
            let r = Input::new(&mut row.key).mono().hint(key_hint).width(key_w).id_salt((kind, "k", server, n)).show(ui).accessible_name(format!("Nom de {one} {}", n + 1));
            changed |= r.changed();
            // Secret : saisie masquée ; valeur enregistrée gardée tant que rien n'est tapé.
            let secret = row.saved.is_some() || is_secret_name(&row.key);
            let hint = row.saved_hint().unwrap_or_else(|| value_hint.to_owned());
            let r = Input::new(&mut row.value).mono().password(secret).hint(&hint).width(value_w).id_salt((kind, "v", server, n)).show(ui).accessible_name(format!("Valeur de {one} {}", n + 1));
            changed |= r.changed();
            if IconBtn::new("trash", &format!("Retirer {one} {}", n + 1)).size(26.0, 14.0).danger().show(ui).clicked() {
                remove = Some(n);
            }
        });
    }
    if let Some(n) = remove {
        rows.remove(n);
        changed = true;
    }
    ui.add_space(6.0);
    if Btn::subtle(add).small().icon("plus").show(ui).clicked() {
        rows.push(KvDraft::default());
        changed = true;
    }
    changed
}

/// Avertissement d'un serveur (outil ignoré…).
pub(crate) fn warning_line(ui: &mut Ui, text: &str) {
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        hector_core::icons::show(ui, "alert", 14.0, WARN_TEXT);
        let w = ui.available_width();
        ui.allocate_ui_with_layout(vec2(w, 0.0), Layout::top_down(Align::Min), |ui| {
            ui.add(Label::new(RichText::new(text).size(12.0).color(WARN_TEXT)).wrap());
        });
    });
}

enum ProjectAct {
    Decide(bool),
    Reconnect,
}

/// Serveur déclaré par un projet : décision et état.
fn project_row(ui: &mut Ui, s: &McpServerStatus, busy: bool) -> Option<ProjectAct> {
    let mut act = None;
    card(ui, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            ui.label(RichText::new(&s.name).font(strong(14.0)).color(TEXT));
            pill(ui, &s.transport, "neutral");
            let approval = s.approval.as_deref();
            let kind = match approval {
                Some("approved") => "ok",
                Some("denied") => "error",
                _ => "wait",
            };
            pill(ui, approval_label(approval), kind);
            if approval == Some("approved") {
                pill(ui, mcp_status_label(&s.status), status_tone(&s.status));
            }
        });
        let target = s.url.clone().or_else(|| s.command.clone()).unwrap_or_default();
        if !target.is_empty() {
            ui.add_space(4.0);
            let w = ui.available_width();
            one_line(ui, &target, mono(12.0), TEXT_DIM, w);
        }
        if let Some(e) = &s.error {
            ui.add_space(4.0);
            ui::error_line(ui, e, 12.0);
        }
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let approved = s.approval.as_deref() == Some("approved");
            let denied = s.approval.as_deref() == Some("denied");
            if !approved && Btn::primary("Approuver").small().enabled(!busy).show(ui).accessible_name(format!("Approuver le serveur MCP {}", s.name)).clicked() {
                act = Some(ProjectAct::Decide(true));
            }
            if !denied && Btn::ghost("Refuser").small().enabled(!busy).show(ui).accessible_name(format!("Refuser le serveur MCP {}", s.name)).clicked() {
                act = Some(ProjectAct::Decide(false));
            }
            if approved && Btn::ghost("Reconnecter").small().icon("refresh").enabled(!busy).show(ui).accessible_name(format!("Reconnecter le serveur MCP {}", s.name)).clicked() {
                act = Some(ProjectAct::Reconnect);
            }
        });
    });
    act
}
