//! Mode orchestrateur d'Hector Code (agent extérieur qui pilote les sessions par MCP),
//! rendu hors écran :
//! - la bulle d'un message de l'orchestrateur dans la transcription, en thème clair et en
//!   thème sombre (en-tête à son nom, Markdown, « Copier », « Revenir ici ») ;
//! - la section « Mode orchestrateur (MCP) » des réglages contre le vrai serveur de test :
//!   interrupteur (brouillon `code.orchestrator` enregistré), état de la passerelle simulé
//!   en remplissant `shared.gateway`, port (préférence locale), copie du prompt
//!   d'installation. La fenêtre des réglages est dessinée seule, sans la coquille : la
//!   passerelle réelle n'est jamais démarrée.
//!
//! `HECTOR_CAPTURE=<dossier> cargo test -p hectorllm --test ui_orchestrator` puis
//! regardez les PNG.

mod support;

use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use egui::{Role, Theme, Vec2, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use hector_code_model::*;
use hector_code_transcript::*;
use hector_core::gateway::{GatewayState, GatewayStatus, PORT_PREF, install_prompt, url};
use hector_core::prefs::Prefs;
use hector_core::{Api, SettingsTab, Shared};
use hector_settings::SettingsWindow;
use serde_json::{Value, json};
use support::{FixtureServer, gpu};

const ROOT: &str = r"C:\Projets\demo";

fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as i64
}

// ---------------------------------------------------------------------------
// Harnais communs

/// Harnais dans un thème donné (jetons et visuels egui).
fn builder_in<S>(size: Vec2, t: Theme) -> egui_kittest::HarnessBuilder<S> {
    Harness::builder()
        .with_size(size)
        .with_step_dt(0.05)
        .with_max_steps(400)
        .allow_missing_glyphs()
        .with_theme(t)
        .with_context_setup(move |ctx| {
            hector_core::install(ctx);
            support::apply_theme(ctx, t);
        })
        .wgpu()
}

fn steps<S>(h: &mut Harness<'_, S>, n: usize) {
    for _ in 0..n {
        h.step();
    }
}

fn has<S>(h: &Harness<'_, S>, text: &str) -> bool {
    h.query_all_by_label_contains(text).next().is_some()
}

fn exact<S>(h: &Harness<'_, S>, text: &str) -> bool {
    h.query_all_by_label(text).next().is_some()
}

fn shot<S>(h: &mut Harness<'_, S>, name: &str) {
    let Some(dir) = std::env::var_os("HECTOR_CAPTURE") else { return };
    // Les animations d'entrée finissent avant la capture.
    for _ in 0..support::SETTLE_STEPS {
        h.step();
    }
    let dir = PathBuf::from(dir);
    std::fs::create_dir_all(&dir).unwrap();
    let image = h.render().expect("rendu");
    image.save(dir.join(format!("{name}.png"))).unwrap();
}

/// Fait tourner l'interface jusqu'à ce que `ok` soit vrai (20 s au plus).
fn settle<S>(h: &mut Harness<'_, S>, what: &str, ok: impl Fn(&Harness<'_, S>) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        h.step();
        if ok(h) {
            steps(h, 4);
            return;
        }
        assert!(Instant::now() < deadline, "délai dépassé : {what}");
        std::thread::sleep(Duration::from_millis(15));
    }
}

/// Texte copié dans le presse-papiers pendant la dernière image, s'il y en a un.
fn clipboard<S>(h: &Harness<'_, S>) -> Option<String> {
    h.output().platform_output.commands.iter().find_map(|c| match c {
        egui::OutputCommand::CopyText(t) => Some(t.clone()),
        _ => None,
    })
}

/// Clique un élément (le premier de ce libellé) et renvoie le texte copié par ce clic.
fn click_and_copy<S>(h: &mut Harness<'_, S>, role: Role, label: &str) -> Option<String> {
    h.query_all_by_role_and_label(role, label).next().unwrap_or_else(|| panic!("« {label} » introuvable")).click();
    for _ in 0..3 {
        h.step();
        if let Some(t) = clipboard(h) {
            return Some(t);
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Transcription

struct Scene {
    state: CodeState,
    view: TranscriptView,
    agent: Agent,
    actions: Vec<TranscriptAction>,
}

fn scene_in(state: CodeState, size: Vec2, t: Theme) -> Harness<'static, Scene> {
    let agent = agent_for(state.session.as_ref());
    builder_in(size, t).build_ui_state(
        |ui, s: &mut Scene| {
            let ctx = TranscriptCtx { state: &s.state, root: ROOT, agent: &s.agent };
            let actions = transcript(ui, &mut s.view, &ctx);
            s.actions.extend(actions);
        },
        Scene { state, view: TranscriptView::default(), agent, actions: Vec::new() },
    )
}

fn state(messages: Value) -> CodeState {
    let session = json!({ "id": "s1", "title": "Validation des e-mails", "root": ROOT, "cwd": ROOT, "mode": "default", "engine": "hector", "model": "modele-test" });
    let snap = SessionSnapshot::from_value(&json!({ "session": session, "messages": messages, "busy": false, "shells": [] })).expect("état");
    let mut st = CodeState::new(Some("s1".into()));
    st.apply_snapshot(&snap, SnapshotOptions::default());
    st
}

const ORDER: &str = "Ajoute un test pour le cas **vide** de `parseEmail` dans `test/email.test.js`, puis :\n\n1. lance `npm test` ;\n2. résume le résultat en une phrase.";

fn orchestrated_state() -> CodeState {
    let t0 = 1_764_936_000_000i64;
    state(json!([
        { "id": "u1", "role": "user", "kind": "prompt", "content": "Je laisse Claude Code piloter la suite.", "createdAt": t0 },
        { "id": "a1", "role": "assistant", "kind": "turn", "blocks": [{ "type": "text", "text": "Entendu, j’attends ses instructions." }] },
        { "id": "o1", "role": "user", "kind": "orchestrator", "author": "Claude Code", "content": ORDER, "createdAt": t0 + 60_000 },
        { "id": "a2", "role": "assistant", "kind": "turn", "blocks": [
            { "type": "tool", "id": "t1", "name": "Bash", "input": { "command": "npm test", "description": "Lance la suite de tests" }, "status": "success",
              "output": "12 passing (84ms)", "startedAt": t0 + 61_000, "finishedAt": t0 + 63_400 },
            { "type": "text", "text": "Test ajouté : la suite passe (**12 tests**)." }
        ] },
        { "id": "o2", "role": "user", "kind": "orchestrator", "content": "Merci, c’est tout pour aujourd’hui.", "createdAt": t0 + 120_000 },
        { "id": "a3", "role": "assistant", "kind": "turn", "blocks": [{ "type": "text", "text": "Bonne fin de journée." }] }
    ]))
}

#[test]
fn orchestrator_bubble_in_light_and_dark() {
    let _gpu = gpu();
    for (t, name) in [(Theme::Light, "orchestrateur-transcription-clair"), (Theme::Dark, "orchestrateur-transcription-sombre")] {
        let mut h = scene_in(orchestrated_state(), vec2(900.0, 780.0), t);
        steps(&mut h, 6);
        // En-tête au nom de l'agent ; « Orchestrateur » seul quand il ne s'est pas présenté.
        assert!(exact(&h, "Claude Code · orchestrateur"), "en-tête de la bulle");
        assert!(exact(&h, "Orchestrateur"), "orchestrateur sans nom");
        assert!(!has(&h, "Orchestrateur · orchestrateur"));
        // Markdown rendu (gras, code, liste numérotée), jamais pris pour une demande de l'utilisateur.
        assert!(has(&h, "Ajoute un test pour le cas vide de"), "texte de l’orchestrateur");
        assert!(has(&h, "résume le résultat en une phrase"), "liste numérotée");
        assert!(!has(&h, "**vide**") && !has(&h, "`npm test`"), "Markdown rendu, pas brut");
        assert!(has(&h, "Vous : Je laisse Claude Code piloter la suite."), "demande de l’utilisateur intacte");
        assert!(!has(&h, "Vous : Ajoute un test"), "l’orchestrateur n’est pas « Vous »");
        // Actions au survol de la bulle (pointeur sur le texte : l'en-tête reste lisible).
        h.query_all_by_label_contains("résume le résultat en une phrase").next().unwrap().hover();
        steps(&mut h, 3);
        shot(&mut h, name);

        // « Copier » : le texte envoyé par l'agent, tel quel.
        assert_eq!(click_and_copy(&mut h, Role::Button, "Copier le message").as_deref(), Some(ORDER));
        // « Revenir ici » : demande de l'utilisateur et deux messages de l'orchestrateur.
        assert_eq!(h.query_all_by_label("Revenir ici").count(), 3);
        h.query_all_by_label("Revenir ici").nth(1).unwrap().click();
        steps(&mut h, 2);
        assert!(h.state().actions.contains(&TranscriptAction::Rewind { message_id: "o1".into() }), "{:?}", h.state().actions);
    }
}

#[test]
fn long_author_names_are_truncated() {
    let _gpu = gpu();
    let long = "Superviseur de migration du dépôt principal et des dépendances (lot 3)";
    let mut h = scene_in(
        state(json!([
            { "id": "o1", "role": "user", "kind": "orchestrator", "author": long, "content": "Commence par l’inventaire.", "createdAt": 1_764_936_000_000i64 }
        ])),
        vec2(520.0, 260.0),
        support::test_theme(),
    );
    steps(&mut h, 6);
    assert!(exact(&h, &format!("{long} · orchestrateur")), "libellé accessible complet");
    assert!(has(&h, "Commence par l’inventaire."));
    shot(&mut h, "orchestrateur-auteur-long");
}

// ---------------------------------------------------------------------------
// Réglages

/// Fenêtre des réglages seule, sur un `Shared` de test (pas de coquille).
struct Settings {
    api: Api,
    shared: Option<Shared>,
    window: Option<SettingsWindow>,
    closed: bool,
}

impl Settings {
    fn shared(&mut self) -> &mut Shared {
        self.shared.as_mut().expect("état partagé")
    }
}

fn settings_in(server: &FixtureServer, t: Theme) -> Harness<'static, Settings> {
    builder_in(vec2(1100.0, 1040.0), t).build_ui_state(
        |ui, s: &mut Settings| {
            let ctx = ui.ctx().clone();
            let shared = s.shared.get_or_insert_with(|| {
                let mut sh = Shared::new(s.api.clone(), &ctx, Prefs::in_memory());
                sh.settings.load(&s.api, &ctx);
                sh
            });
            shared.poll();
            if !shared.settings.is_loaded() || s.closed {
                return;
            }
            let w = s.window.get_or_insert_with(|| SettingsWindow::new(SettingsTab::Code, shared));
            if !w.show(&ctx, shared) {
                s.window = None;
                s.closed = true;
            }
        },
        Settings { api: server.api(), shared: None, window: None, closed: false },
    )
}

fn scroll_to<S>(h: &mut Harness<'_, S>, role: Role, label: &str) {
    h.get_by_role_and_label(role, label).scroll_to_me();
    steps(h, 8);
}

/// Remplace le contenu d'un champ puis valide par Entrée.
fn replace_text<S>(h: &mut Harness<'_, S>, label: &str, text: &str) {
    scroll_to(h, Role::TextInput, label);
    h.get_by_role_and_label(Role::TextInput, label).click();
    steps(h, 2);
    h.key_combination_modifiers(egui::Modifiers::COMMAND, &[egui::Key::A]);
    h.get_by_role_and_label(Role::TextInput, label).type_text(text);
    steps(h, 2);
    h.key_press(egui::Key::Enter);
    steps(h, 3);
}

const SWITCH: &str = "Autoriser un agent extérieur à piloter Hector Code";

#[test]
fn orchestrator_settings_section() {
    let _gpu = gpu();
    let server = FixtureServer::start("orchestrator_settings", "demo");
    let mut h = settings_in(&server, Theme::Light);
    settle(&mut h, "onglet Code", |h| has(h, "Mode par défaut des nouvelles sessions") && has(h, SWITCH));
    // Désactivé par défaut : l'interrupteur seul.
    assert!(!has(&h, "Copier le prompt d’installation"));
    scroll_to(&mut h, Role::Switch, SWITCH);
    h.get_by_role_and_label(Role::Switch, SWITCH).click();
    settle(&mut h, "section dépliée", |h| has(h, "Copier le prompt d’installation"));
    assert!(has(&h, "Désactivé"), "passerelle pas encore ouverte");
    assert!(has(&h, "La passerelle s’ouvrira quand vous aurez cliqué sur"));

    // Passerelle en écoute, simulée, avec un agent connecté.
    let now = now_ms();
    *h.state_mut().shared().gateway.lock() = GatewayStatus {
        state: GatewayState::Listening,
        port: 3002,
        client: Some("Claude Code 2.1.4".into()),
        last_activity_ms: Some(now - 12_000),
        requests: 42,
        last_tool: Some("send_message".into()),
    };
    steps(&mut h, 3);
    for t in ["En écoute sur le port 3002", "Claude Code 2.1.4", "il y a 1", "42", "send_message", "http://127.0.0.1:3002/mcp", "--mcp-stdio"] {
        assert!(has(&h, t), "« {t} » absent");
    }
    scroll_to(&mut h, Role::Button, "Copier la commande du pont");
    shot(&mut h, "orchestrateur-reglages-ecoute");

    // Aperçu repliable du prompt.
    h.get_by_role_and_label(Role::Button, "Aperçu du prompt").click();
    settle(&mut h, "aperçu du prompt", |h| has(h, "Ajoute à ta configuration le serveur MCP « hector »"));
    scroll_to(&mut h, Role::Button, "Copier la commande du pont");
    shot(&mut h, "orchestrateur-reglages-prompt");

    // Copie du prompt d'installation : texte complet, toast de confirmation.
    let exe = std::env::current_exe().unwrap().display().to_string();
    let copied = click_and_copy(&mut h, Role::Button, "Copier le prompt d’installation").expect("prompt copié");
    assert_eq!(copied, install_prompt(&url(3002), &exe));
    assert!(copied.contains("claude mcp add --transport http --scope user hector http://127.0.0.1:3002/mcp"));
    assert!(h.state_mut().shared().toasts.iter().any(|t| t.text == "Prompt d’installation copié" && !t.error), "toast de confirmation");
    // Copie de l'adresse.
    assert_eq!(click_and_copy(&mut h, Role::Button, "Copier l’adresse").as_deref(), Some("http://127.0.0.1:3002/mcp"));

    // Port refusé hors de 1024 à 65535 : la préférence ne bouge pas.
    replace_text(&mut h, "Port de la passerelle MCP", "80");
    settle(&mut h, "port refusé", |h| has(h, "Le port doit être un nombre entier entre 1024 et 65535."));
    assert_eq!(h.state_mut().shared().prefs.get(PORT_PREF), None);
    shot(&mut h, "orchestrateur-reglages-port-refuse");
    // Port valide : enregistré aussitôt, adresse et prompt suivent.
    replace_text(&mut h, "Port de la passerelle MCP", "4555");
    settle(&mut h, "port appliqué", |h| has(h, "http://127.0.0.1:4555/mcp"));
    assert!(!has(&h, "Le port doit être un nombre entier"));
    assert_eq!(h.state_mut().shared().prefs.get(PORT_PREF), Some(&json!(4555)));
    assert!(h.state_mut().shared().toasts.iter().any(|t| t.text == "Port de la passerelle : 4555"));
    let copied = click_and_copy(&mut h, Role::Button, "Copier le prompt d’installation").expect("prompt copié");
    assert!(copied.contains("hector http://127.0.0.1:4555/mcp"), "le prompt suit le port");

    // « Enregistrer » envoie `code.orchestrator` au serveur.
    h.get_by_role_and_label(Role::Button, "Enregistrer").click();
    settle(&mut h, "réglages enregistrés", |h| h.state().closed);
    let s = server.api().get("/api/settings").expect("réglages du serveur");
    assert_eq!(s["code"]["orchestrator"], json!(true));
}

#[test]
fn orchestrator_settings_error_in_dark() {
    let _gpu = gpu();
    let server = FixtureServer::start("orchestrator_settings_dark", "demo");
    let mut h = settings_in(&server, Theme::Dark);
    settle(&mut h, "onglet Code", |h| has(h, SWITCH));
    // Passerelle en erreur (port occupé) alors que le réglage est coupé dans le brouillon :
    // la section reste visible pour montrer l'erreur.
    *h.state_mut().shared().gateway.lock() = GatewayStatus {
        state: GatewayState::Error("Le port 3002 est déjà utilisé : choisissez-en un autre.".into()),
        port: 3002,
        ..Default::default()
    };
    steps(&mut h, 3);
    assert!(has(&h, "Le port 3002 est déjà utilisé : choisissez-en un autre."));
    assert!(!has(&h, "Aucun agent ne s’est encore connecté."), "rien à dire de l’activité en erreur");
    scroll_to(&mut h, Role::Button, "Copier la commande du pont");
    shot(&mut h, "orchestrateur-reglages-erreur-sombre");
    // En écoute, sans agent.
    *h.state_mut().shared().gateway.lock() = GatewayStatus { state: GatewayState::Listening, port: 3002, ..Default::default() };
    steps(&mut h, 3);
    assert!(has(&h, "En écoute sur le port 3002") && has(&h, "Aucun agent ne s’est encore connecté."));
    shot(&mut h, "orchestrateur-reglages-ecoute-sombre");
}
