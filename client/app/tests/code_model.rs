//! Couche modèle d'Hector Code contre le VRAI serveur (scénario `demo+code`, sans GPU
//! ni interface : un `egui::Context` par défaut suffit) : création d'une session dans
//! un dossier jetable, tours suivis en SSE (lecture, permission, liste de tâches),
//! réponse à une demande, transcription reconstruite par le réducteur identique à
//! celle relue par REST, commandes, retour en arrière, suppression.
//!
//! `timeout 1200 cargo test -p hectorllm --test code_model`

mod support;

use std::path::PathBuf;
use std::time::{Duration, Instant};

use hector_code_model::*;
use hector_core::prefs::Prefs;
use support::FixtureServer;

/// Magasin piloté comme par l'interface : `poll` à chaque « image ».
struct Pilot {
    store: CodeStore,
    prefs: Prefs,
    outcomes: Vec<Outcome>,
}

impl Pilot {
    fn new(server: &FixtureServer, ctx: &egui::Context, prefs: Prefs) -> Self {
        Pilot { store: CodeStore::new(server.api(), ctx, &prefs), prefs, outcomes: Vec::new() }
    }

    fn pump(&mut self) {
        self.store.poll(&mut self.prefs);
        self.outcomes.extend(self.store.take_outcomes());
    }

    /// Fait tourner jusqu'à ce que `ok` soit vrai (30 s au plus).
    fn until(&mut self, what: &str, ok: impl Fn(&CodeStore) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            self.pump();
            if ok(&self.store) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "délai dépassé : {what}\nerreur : {:?}\nconnexion : {:?}\ntranscription : {:#?}",
                self.store.error(),
                self.store.connection(),
                projection(self.store.messages())
            );
            std::thread::sleep(Duration::from_millis(15));
        }
    }

    /// Résultat de l'action `ticket`.
    fn outcome(&mut self, ticket: Ticket) -> Outcome {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            if let Some(i) = self.outcomes.iter().position(|o| o.ticket() == ticket) {
                return self.outcomes.remove(i);
            }
            assert!(Instant::now() < deadline, "résultat attendu (ticket {ticket:?}) ; erreur : {:?}", self.store.error());
            std::thread::sleep(Duration::from_millis(15));
            self.pump();
        }
    }

    /// Envoie une demande ; renvoie l'identifiant du tour ouvert.
    fn send(&mut self, text: &str) -> String {
        self.store.push_history(text);
        let t = self.store.send(text, Vec::new());
        match self.outcome(t) {
            Outcome::Sent { result: SendResult::Started { turn_id }, .. } => turn_id,
            other => panic!("tour non ouvert : {other:?}"),
        }
    }

    /// Attend la fin du tour `turn_id` ; renvoie la transcription construite par les
    /// seuls événements (la relecture REST demandée par `turn_end` n'est pas encore là).
    fn turn_end(&mut self, turn_id: &str) -> Vec<String> {
        self.until("fin du tour", |s| !s.running() && s.state().last_turn.as_ref().is_some_and(|t| t.turn_id.as_deref() == Some(turn_id)));
        let lt = self.store.state().last_turn.clone().unwrap();
        assert_eq!(lt.status, TurnStatus::Completed, "tour en échec : {:?}", lt.error);
        projection(self.store.messages())
    }
}

/// Forme comparable d'une transcription.
fn projection(messages: &[Message]) -> Vec<String> {
    messages
        .iter()
        .map(|m| {
            let blocks: Vec<String> = m
                .blocks
                .iter()
                .map(|b| match b {
                    Block::Text(t) => format!("texte « {t} »"),
                    Block::Tool(t) => format!("outil {} {} {} ({} car.)", t.id, t.name, t.status.id(), t.output.as_deref().map_or(0, |o| o.chars().count())),
                    Block::Other(_) => "autre".into(),
                })
                .collect();
            let text = if m.role == Role::User { m.shown_text() } else { "" };
            format!("{}/{} {} « {text} » [{}]", m.role.id(), m.kind.id(), m.id, blocks.join(" ; "))
        })
        .collect()
}

fn last_tool(store: &CodeStore) -> Option<ToolBlock> {
    store.messages().iter().rev().find_map(|m| m.tools().last().cloned())
}

#[test]
fn code_session_end_to_end() {
    let server = FixtureServer::start("code_model", "demo+code");
    let work = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("code_model_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&work);
    let root = work.join("projet");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("LISEZMOI.md"), "# Projet de test\n\nUn petit projet pour Hector.\n").unwrap();

    let ctx = egui::Context::default();
    let mut p = Pilot::new(&server, &ctx, Prefs::in_memory());

    // --- Démarrage : aucune session mémorisée ---------------------------------------
    p.until("démarrage", |s| s.booted() && s.sessions_loaded() && s.info().is_some());
    assert_eq!(p.store.active_id(), None);
    assert!(p.store.sessions().is_empty());
    assert_eq!(p.store.connection(), Connection::Closed);
    assert!(p.store.info().unwrap().modes.contains(&"bypassPermissions".to_owned()));
    assert!(p.store.commands().iter().any(|c| c.name == "model"), "commandes client toujours présentes");

    // --- Création -------------------------------------------------------------------
    let t = p.store.create_session(&NewSession { root: format!("\"{}\"", root.display()), ..Default::default() });
    let session = match p.outcome(t) {
        Outcome::SessionCreated { result: Ok(s), .. } => s,
        other => panic!("session non créée : {other:?}"),
    };
    assert_eq!(p.store.active_id(), Some(session.id.as_str()));
    assert_eq!((session.mode, session.engine, session.model.as_deref()), (PermissionMode::Default, Engine::Hector, Some("modele-test")));
    p.until("session chargée, flux ouvert", |s| !s.loading() && s.connection() == Connection::Open);
    assert_eq!(p.prefs.str(ACTIVE_KEY), Some(session.id.as_str()), "session active mémorisée");
    assert!(p.store.messages().is_empty());
    assert_eq!(p.store.context_length(), Some(65536), "taille annoncée par le faux fournisseur (seeds/code.js)");
    let need = p.store.context_need().expect("ce que demande la session");
    assert!(need.fixed < need.minimum && need.minimum < need.comfortable && need.advice.contains("LM Studio"), "{need:?}");
    p.until("dossier récent", |s| s.recent_dirs().iter().any(|d| path_key(d) == path_key(&root.display().to_string())));

    // --- Tour 1 : lecture de fichier (sans permission) -------------------------------
    p.store.push_history("lis le fichier LISEZMOI.md");
    let t = p.store.send("lis le fichier LISEZMOI.md", Vec::new());
    let optimistic = p.store.messages().last().unwrap().clone();
    assert!(optimistic.optimistic && optimistic.transient, "demande affichée tout de suite");
    let turn1 = match p.outcome(t) {
        Outcome::Sent { result: SendResult::Started { turn_id }, .. } => turn_id,
        other => panic!("tour non ouvert : {other:?}"),
    };
    assert!(p.store.busy());
    let after1 = p.turn_end(&turn1);
    let msgs = p.store.messages();
    assert_eq!(msgs.len(), 2, "{after1:#?}");
    assert_eq!(msgs[0].id, optimistic.id, "le message optimiste est remplacé par celui du serveur");
    assert!(!msgs[0].optimistic && !msgs[0].transient);
    let reply = &msgs[1];
    assert_eq!(reply.role, Role::Assistant);
    let read = reply.tools().next().expect("appel Read");
    assert_eq!((read.name.as_str(), &read.status), ("Read", &ToolStatus::Success));
    assert_eq!(format::input_path(&read.input).as_deref(), Some("LISEZMOI.md"));
    assert!(format::count_cat_lines(read.output.as_deref().unwrap_or_default()) >= 3, "sortie de Read : {:?}", read.output);
    let texts: Vec<&str> = reply.blocks.iter().filter_map(Block::as_text).collect();
    assert_eq!(texts.first().map(|t| t.trim()), Some("Je lis le fichier demandé."));
    assert_eq!(format::assistant_text(reply), "Je lis le fichier demandé.\n\nJ’ai lu LISEZMOI.md : il présente le projet.");
    assert!(p.store.token_count() > 0);
    let title = p.store.session().unwrap().title.clone();
    assert!(!title.is_empty() && title != "Nouvelle session", "titre provisoire : {title}");
    assert_eq!(p.store.sessions()[0].title, title, "liste à jour");
    assert!(!p.store.sessions()[0].busy);

    // --- Tour 2 : écriture soumise à permission --------------------------------------
    let turn2 = p.send("écris le fichier bonjour.txt");
    p.until("demande de permission", |s| s.pending().is_some());
    let pending = p.store.pending().unwrap().clone();
    assert_eq!(pending.kind, PendingKind::Permission);
    let PendingBody::Permission { tool, preview, .. } = &pending.body else { panic!("{pending:?}") };
    assert_eq!(tool, "Write");
    assert!(preview.is_some(), "aperçu du diff");
    assert!(p.store.running());
    let waiting = last_tool(&p.store).unwrap();
    assert_eq!((waiting.name.as_str(), &waiting.status), ("Write", &ToolStatus::Waiting));
    assert_eq!(waiting.id, pending.tool_use_id.clone().unwrap());
    assert!(!root.join("bonjour.txt").exists());
    let t = p.store.respond(&pending.request_id, &RequestResponse::allow());
    assert!(p.store.pending().is_none(), "carte fermée tout de suite");
    assert!(matches!(p.outcome(t), Outcome::Responded { ok: true, .. }));
    let after2 = p.turn_end(&turn2);
    assert_eq!(std::fs::read_to_string(root.join("bonjour.txt")).unwrap(), "Bonjour, Hector !\n");
    let written = last_tool(&p.store).unwrap();
    assert_eq!((written.name.as_str(), &written.status), ("Write", &ToolStatus::Success));

    // --- Tour 3 : liste de tâches ------------------------------------------------------
    let turn3 = p.send("planifie les tâches");
    let live = p.turn_end(&turn3);
    let todos = &p.store.state().todos;
    assert_eq!(todos.len(), 3);
    assert_eq!((todos[1].content.as_str(), &todos[1].status), ("Écrire les tests", &TodoStatus::InProgress));
    assert_eq!(p.store.history(), ["lis le fichier LISEZMOI.md", "écris le fichier bonjour.txt", "planifie les tâches"]);

    // --- Relecture REST : même transcription que celle construite en direct ------------
    let mut prefs = Prefs::in_memory();
    prefs.set(ACTIVE_KEY, session.id.clone());
    let mut fresh = Pilot::new(&server, &ctx, prefs);
    fresh.until("session restaurée", |s| s.booted() && !s.loading() && s.connection() == Connection::Open);
    assert_eq!(fresh.store.active_id(), Some(session.id.as_str()));
    let rest = projection(fresh.store.messages());
    assert_eq!(rest, live, "transcription REST ≠ transcription construite par le réducteur");
    assert_eq!(rest[..2], after1[..], "tour 1 construit en direct");
    assert_eq!(rest[..4], after2[..], "tour 2 construit en direct");
    assert_eq!(fresh.store.state().todos, p.store.state().todos);
    assert_eq!(fresh.store.history(), p.store.history(), "historique reconstitué depuis la transcription");
    // La première interface converge aussi après sa relecture de fin de tour.
    p.until("relecture de fin de tour", |s| projection(s.messages()) == rest);
    drop(fresh);

    // --- Commande d'information pendant qu'aucun tour ne tourne ------------------------
    let t = p.store.send("/status", Vec::new());
    assert!(matches!(p.outcome(t), Outcome::Sent { result: SendResult::Done, .. }));
    p.until("encart /status", |s| s.messages().iter().any(|m| m.is_notice() && m.markdown));
    // Commande gérée par l'interface : renvoyée à la vue.
    let t = p.store.send("/model", Vec::new());
    match p.outcome(t) {
        Outcome::Sent { result: SendResult::Client { action, .. }, .. } => assert_eq!(action, "model"),
        other => panic!("commande client attendue : {other:?}"),
    }

    // --- Mode de permission ------------------------------------------------------------
    let t = p.store.set_mode(PermissionMode::Plan);
    assert_eq!(p.store.current_mode(), PermissionMode::Plan, "optimiste");
    assert!(matches!(p.outcome(t), Outcome::ModeChanged { ok: true, .. }));
    p.until("mode diffusé", |s| s.sessions().iter().any(|x| x.id == session.id && x.mode == PermissionMode::Plan));
    let t = p.store.cycle_mode().unwrap();
    assert!(matches!(p.outcome(t), Outcome::ModeChanged { mode: PermissionMode::Default, ok: true, .. }));

    // --- Modifications de la session ---------------------------------------------------
    p.store.load_changes();
    p.until("modifications", |s| s.changes.value.is_some());
    let changes = p.store.changes.value.clone().unwrap();
    assert_eq!(changes.len(), 1);
    assert_eq!((changes[0].display_path.as_str(), changes[0].status.as_str()), ("bonjour.txt", "added"));
    assert_eq!(format::diff_stats(&changes[0].diff), (1, 0));

    // --- Fichiers « @ » -----------------------------------------------------------------
    p.store.search_files("lisez");
    p.until("recherche @", |s| !s.file_search.loading && s.file_search.query == "lisez");
    assert_eq!(p.store.file_search.files.first().map(String::as_str), Some("LISEZMOI.md"));

    // --- Retour en arrière avant l'écriture ---------------------------------------------
    let write_request = p.store.messages().iter().find(|m| m.role == Role::User && m.content.contains("écris")).unwrap().id.clone();
    let t = p.store.rewind(&write_request, true, true);
    let report = match p.outcome(t) {
        Outcome::Rewound { result: Ok(r), .. } => r,
        other => panic!("retour en arrière : {other:?}"),
    };
    assert_eq!(report.text, "écris le fichier bonjour.txt");
    assert_eq!(report.deleted.len(), 1);
    assert!(!root.join("bonjour.txt").exists());
    let kept: Vec<&Role> = p.store.messages().iter().map(|m| &m.role).collect();
    assert_eq!(kept, [&Role::User, &Role::Assistant], "seul le premier tour reste");

    // --- Suppression --------------------------------------------------------------------
    let t = p.store.delete_session(&session.id);
    assert!(matches!(p.outcome(t), Outcome::SessionDeleted { ok: true, .. }));
    assert_eq!(p.store.active_id(), None);
    assert!(p.store.sessions().is_empty());
    p.pump();
    assert_eq!(p.prefs.str(ACTIVE_KEY), None);
    assert_eq!(p.store.connection(), Connection::Closed);

    drop(p);
    let _ = std::fs::remove_dir_all(&work);
}

/// Espace de travail d'une session (contrat des outils), contre le vrai serveur et son
/// registre de fond (graine `tasks`) : tâches, worktree et tâches planifiées de l'état
/// REST, détail et arrêt d'une tâche, événements `tasks` / `push` / `crons` / `worktree`,
/// tour autonome de notification absent de l'historique ; routes MCP et LSP (graine
/// `tools`), et serveur qui ne les a pas (404 sans erreur).
#[test]
fn workspace_tasks_routes_and_events() {
    use serde_json::json;
    let server = FixtureServer::start("code_model_tasks", "demo+code+tasks+tools");
    let api = CodeApi::new(server.api());
    let sid = "s-taches";

    // --- État REST : tâches (la plus récente d'abord), worktree, tâches planifiées ---------
    let snap = api.get_session(sid).expect("session de la graine");
    let tasks = snap.tasks.clone().expect("champ tasks");
    assert_eq!(tasks.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(), ["shell_1", "agent_1", "monitor_1"]);
    assert_eq!((tasks[0].kind.clone(), tasks[0].shell.as_deref(), tasks[0].activity.as_str()), (TaskKind::Shell, Some("bash"), "Surveille les fichiers du projet"));
    assert_eq!((tasks[1].subagent_type.as_deref(), tasks[1].steps, tasks[1].duration_ms(0)), (Some("Explore"), 12, Some(45_000)));
    assert_eq!((tasks[2].status.clone(), tasks[2].exit_code), (TaskStatus::Failed, Some(1)));
    let wt = snap.worktree.clone().flatten().expect("worktree");
    assert_eq!((wt.branch.as_deref(), wt.base_label().as_deref(), wt.label.as_deref()), (Some("hector/essai-paiement"), Some("main"), Some("essai-paiement")));
    assert!(wt.root().ends_with("essai-paiement") && wt.base.as_deref().is_some_and(|b| b.len() == 40));
    // Tâches planifiées : forme CronList calculée par le serveur (fréquence en clair,
    // prochaine exécution), de la plus proche à la plus lointaine.
    let crons = snap.crons.clone().expect("tâches planifiées");
    assert_eq!(crons.len(), 2, "{crons:?}");
    assert_eq!((crons[0].id.as_str(), crons[0].schedule.as_str(), crons[0].recurring), ("cron_1", "du lundi au vendredi à 9 h", true));
    assert!(crons[0].next_run.is_some_and(|n| n > crons[0].created_at.unwrap_or(0)));
    assert!(!crons[1].recurring && crons[1].schedule.starts_with("une fois"), "{:?}", crons[1]);
    assert_eq!(api.tasks(sid).expect("liste").len(), 3);

    // --- Détail : fin du fichier de sortie, rapport de l'agent --------------------------------
    let d = api.task_detail(sid, "agent_1").expect("détail");
    assert!(d.result.as_deref().is_some_and(|r| r.starts_with("## Module de paiement")), "{d:?}");
    assert!(d.output.contains("Read src/paiement.rs"));
    assert_eq!(d.task.map(|t| t.kind), Some(TaskKind::Agent));
    assert_eq!(api.task_detail(sid, "inconnue").unwrap_err().status, 404);

    // --- Magasin : session restaurée, tâches et shells connus ---------------------------------
    let ctx = egui::Context::default();
    let mut prefs = Prefs::in_memory();
    prefs.set(ACTIVE_KEY, sid);
    let mut p = Pilot::new(&server, &ctx, prefs);
    p.until("session restaurée", |s| s.booted() && !s.loading() && s.connection() == Connection::Open);
    assert_eq!(p.store.running_tasks(), 1);
    assert_eq!(p.store.worktree().map(WorktreeInfo::name), Some("hector/essai-paiement"));
    assert_eq!(p.store.crons().len(), 2);
    assert!(p.store.state().shells.iter().any(|s| s.id == "shell_1" && s.is_running()), "le bloc Bash peut proposer « Arrêter »");
    p.store.load_task_detail("agent_1");
    p.until("détail chargé", |s| s.task_detail.value.as_ref().is_some_and(|d| d.result.is_some()) && s.task_detail_id() == Some("agent_1"));

    // --- Arrêt : suivi par l'événement `tasks` (sans relecture) ---------------------------------
    let t = p.store.stop_task("shell_1");
    assert!(matches!(p.outcome(t), Outcome::TaskStopped { result: Ok(()), .. }));
    p.until("arrêt diffusé", |s| s.tasks().iter().any(|t| t.id == "shell_1" && t.status == TaskStatus::Killed));
    assert_eq!(p.store.running_tasks(), 0);
    assert!(!p.store.state().shells.iter().any(|s| s.id == "shell_1" && s.is_running()), "plus de bouton « Arrêter »");
    let t = p.store.stop_task("shell_1");
    assert!(matches!(p.outcome(t), Outcome::TaskStopped { result: Err(_), .. }), "déjà terminée");
    assert_eq!(p.store.error(), None, "404 : la liste fait foi, sans bandeau");

    // --- Fin de tâche notifiée : tour autonome, absent de l'historique des saisies -------------
    p.until("tour autonome de notification", |s| !s.running() && s.messages().iter().any(|m| m.kind == MessageKind::Notification) && s.messages().iter().any(|m| m.role == Role::Assistant));
    let note = p.store.messages().iter().find(|m| m.kind == MessageKind::Notification).unwrap();
    assert!(note.content.contains("<task-notification>") && note.shown_text().contains("shell_1"), "{note:?}");
    assert!(p.store.history().is_empty(), "notification : rien de tapé par l'utilisateur");

    // --- Événements de l'espace de travail -------------------------------------------------------
    let emit = |v: serde_json::Value| server.api().post(&format!("/fake/emit/{sid}"), &v).expect("événement");
    emit(json!({"type": "push", "title": "Build terminé", "message": "Les 42 tests passent."}));
    let mut pushes = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(20);
    while pushes.is_empty() {
        assert!(Instant::now() < deadline, "notification de bureau attendue");
        p.pump();
        pushes.extend(p.store.take_pushes());
        std::thread::sleep(Duration::from_millis(15));
    }
    assert_eq!(pushes.len(), 1);
    assert_eq!(pushes[0].text(), "Build terminé — Les 42 tests passent.");
    // Suppression d'une tâche planifiée (/crons delete) : liste suivie par l'événement `crons`.
    let t = p.store.delete_cron("cron_2").expect("session libre");
    assert!(matches!(p.outcome(t), Outcome::Sent { result: SendResult::Done, .. }));
    p.until("tâche planifiée supprimée", |s| s.crons().len() == 1 && s.crons()[0].id == "cron_1");
    assert!(p.store.delete_cron("cron 1").is_none(), "identifiant invalide");
    assert!(p.store.history().is_empty(), "la commande n'entre pas dans l'historique");
    let t = p.store.delete_cron("cron_1").expect("session libre");
    assert!(matches!(p.outcome(t), Outcome::Sent { result: SendResult::Done, .. }));
    emit(json!({"type": "worktree", "worktree": null}));
    p.until("tâches planifiées et worktree à jour", |s| s.crons().is_empty() && s.worktree().is_none());
    for _ in 0..10 {
        p.pump();
        assert!(p.store.take_pushes().is_empty(), "montrée une seule fois");
    }
    drop(p);

    // --- Serveurs de langage et MCP ------------------------------------------------------------
    let lsp = api.lsp_servers().expect("serveurs de langage").expect("fonction présente");
    assert!(lsp.iter().any(|s| s.name == "rust-analyzer" && s.available && s.running));
    let root = server.data.join("projet-mcp").display().to_string();
    let mcp = api.mcp_servers(Some(&root)).expect("serveurs MCP");
    assert_eq!(mcp.project_error, None);
    let fichiers = mcp.servers.iter().find(|s| s.name == "fichiers").expect("serveur utilisateur");
    assert_eq!((fichiers.status.as_str(), fichiers.tools, fichiers.resources, fichiers.is_project()), ("connected", 3, 1, false));
    assert_eq!((fichiers.tool_names.len(), fichiers.warnings.len()), (3, 1));
    let docs = mcp.servers.iter().find(|s| s.name == "docs").expect("serveur http");
    assert_eq!((docs.status.as_str(), docs.tools), ("error", 0), "outils comptés seulement une fois connecté");
    let project = mcp.servers.iter().find(|s| s.is_project()).expect("serveur du projet");
    assert_eq!((project.name.as_str(), project.approval.as_deref()), ("base-de-donnees", Some("pending")));
    let refused = api.mcp_reconnect("base-de-donnees", Some(&root)).unwrap_err();
    assert_eq!((refused.status, refused.message.contains("attend votre accord")), (409, true), "en attente : 409 avec un message français");
    api.mcp_project_decision(&root, "base-de-donnees", true).expect("décision");
    let mcp = api.mcp_servers(Some(&root)).unwrap();
    assert_eq!(mcp.servers.iter().find(|s| s.is_project()).and_then(|s| s.approval.as_deref()), Some("approved"));
    let settings = server.api().get("/api/settings").unwrap();
    assert_eq!(settings["code"]["mcpProjectServers"][root.as_str()]["base-de-donnees"], json!("approved"));
    api.mcp_reconnect("fichiers", None).expect("reconnexion");
    assert_eq!(server.api().get("/fake/mcp/reconnects").unwrap(), json!(["fichiers"]));
    assert_eq!(api.mcp_reconnect("inconnu", None).unwrap_err().status, 404);
    assert!(api.mcp_servers(None).unwrap().servers.iter().all(|s| !s.is_project()), "sans projet : serveurs de l'utilisateur seulement");

    // --- Serveur sans ces routes : 404, fonction indisponible sans erreur ------------------------
    let old = FixtureServer::start("code_model_tools_absent", "demo+tools-absent");
    let old_api = CodeApi::new(old.api());
    assert_eq!(old_api.lsp_servers().expect("pas d'erreur"), None);
    assert_eq!(old_api.mcp_servers(None).unwrap_err().status, 404);
}

/// Suppression d'un dossier de la barre latérale : toutes ses sessions partent, la
/// session ouverte est fermée d'abord (la vue ne se replie sur aucune autre session, ni
/// du dossier ni d'ailleurs), les autres dossiers restent, les fichiers ne sont pas
/// touchés.
#[test]
fn deleting_a_folder_removes_all_its_sessions() {
    let server = FixtureServer::start("code_model_folder", "demo+code");
    let work = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("code_model_folder_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&work);
    let (root, other) = (work.join("projet"), work.join("autre"));
    for d in [&root, &other] {
        std::fs::create_dir_all(d).unwrap();
        std::fs::write(d.join("LISEZMOI.md"), "# Projet\n").unwrap();
    }
    let create = |dir: &PathBuf, title: &str| -> String {
        let v = server.api().post("/api/code/sessions", &serde_json::json!({ "root": dir.display().to_string(), "title": title })).expect("session créée");
        v.get("id").and_then(serde_json::Value::as_str).expect("identifiant").to_owned()
    };
    let a = create(&root, "Première");
    let b = create(&root, "Deuxième");
    let c = create(&other, "Ailleurs");

    let ctx = egui::Context::default();
    let mut p = Pilot::new(&server, &ctx, Prefs::in_memory());
    p.until("sessions listées", |s| s.booted() && s.sessions().len() == 3);
    p.store.select_session(&a);
    p.until("session ouverte", |s| s.active_id() == Some(a.as_str()));

    let t = p.store.delete_sessions(&[a.clone(), b.clone()]);
    assert_eq!(p.store.active_id(), None, "session ouverte fermée avant les suppressions");
    match p.outcome(t) {
        Outcome::SessionsDeleted { deleted, failed, .. } => {
            assert_eq!(deleted, [a.clone(), b.clone()]);
            assert!(failed.is_empty(), "{failed:?}");
        }
        other => panic!("suppression du dossier : {other:?}"),
    }
    // Quelques images de plus : aucun flux ne rouvre une session derrière.
    for _ in 0..20 {
        p.pump();
        std::thread::sleep(Duration::from_millis(15));
    }
    assert_eq!(p.store.active_id(), None, "aucune session ne s'ouvre à la place");
    assert_eq!(p.store.sessions().iter().map(|s| s.id.clone()).collect::<Vec<_>>(), [c.clone()], "l'autre dossier reste");
    assert_eq!(p.store.error(), None);
    let listed = server.api().get("/api/code/sessions").expect("sessions");
    assert_eq!(listed.as_array().map(Vec::len), Some(1), "le serveur n'a plus que l'autre dossier");
    assert!(root.join("LISEZMOI.md").exists(), "fichiers du dossier intacts");

    drop(p);
    let _ = std::fs::remove_dir_all(&work);
}
