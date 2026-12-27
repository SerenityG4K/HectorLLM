//! Navigateur intégré d'Hector Code, rendu hors écran SANS vue native :
//! - panneau seul (`Browser::simulated`) : onglets, barre d'adresse et normalisation de
//!   l'adresse, état vide, bandeau d'activité, vue masquée par un menu ;
//! - protocole hôte contre le VRAI serveur de la fixture (scénario `demo+browser`) : flux
//!   `host/events` (open, select, close, show, activity) et `POST host/state` relus par
//!   `GET /api/code/browser/state` ;
//! - un navigateur par session (n° 24 des essais Qwen4) : onglets, onglet actif, activité et
//!   panneau de la session ouverte, rendu hors écran d'un onglet d'une autre session pendant
//!   que le modèle y agit, session supprimée (`forget`), ancien serveur à onglets partagés ;
//! - état indisponible (pas de fenêtre native : pas de flux hôte) ;
//! - application complète : bouton « Navigateur » de l'en-tête, largeur et ouverture
//!   mémorisées, fenêtre étroite ;
//! - rendus de transcription des outils Browser* et Preview*, carte de permission de
//!   PreviewStart en mode « url ».
//!
//! `HECTOR_CAPTURE=<dossier> cargo test -p hectorllm --test ui_browser` puis regardez les PNG
//! (et `HECTOR_TEST_THEME=dark` pour le thème sombre).

mod support;

use std::path::PathBuf;
use std::time::{Duration, Instant};

use egui::{Frame, Theme, Vec2, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use hector_browser::{Browser, NoWindow};
use hector_code_model::*;
use hector_code_transcript::*;
use hector_core::JsonExt;
use hector_core::prefs::Prefs;
use hector_core::theme::*;
use hectorllm::{HectorApp, ServerSource};
use serde_json::{Value, json};
use support::{FixtureServer, gpu};

const SCENARIO: &str = "demo+browser";

// ---------------------------------------------------------------------------
// Harnais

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

/// Panneau seul, à droite d'une zone factice (comme dans le mode Code).
struct Pane {
    browser: Option<Browser>,
    make: Box<dyn Fn(&egui::Context) -> Browser>,
    /// Un menu (couche d'egui) recouvre la page.
    menu: bool,
    width: f32,
}

impl Pane {
    fn b(&self) -> &Browser {
        self.browser.as_ref().expect("navigateur créé à la première image")
    }
    fn b_mut(&mut self) -> &mut Browser {
        self.browser.as_mut().expect("navigateur créé à la première image")
    }
}

fn pane_ui(ui: &mut egui::Ui, s: &mut Pane) {
    if s.browser.is_none() {
        s.browser = Some((s.make)(ui.ctx()));
    }
    let width = s.width;
    let b = s.browser.as_mut().unwrap();
    let mut page_top = 0.0;
    if b.is_open() {
        let r = egui::Panel::right("browser-test").resizable(false).exact_size(width).frame(Frame::new().fill(*BG_ELEV)).show(ui, |ui| b.pane(ui));
        if r.inner.close {
            b.set_open(false);
        }
        page_top = r.response.rect.top() + 120.0;
    }
    egui::CentralPanel::no_frame().frame(Frame::new().fill(*BG)).show(ui, |ui| {
        ui.add_space(20.0);
        ui.label("Transcription de la session");
    });
    if s.menu {
        let screen = ui.ctx().content_rect();
        egui::Area::new(egui::Id::unique("menu-test")).order(egui::Order::Foreground).fixed_pos(egui::pos2(screen.right() - width - 60.0, page_top)).show(ui.ctx(), |ui| {
            hector_core::widgets::popup_frame().show(ui, |ui| {
                ui.set_width(220.0);
                hector_core::widgets::menu_item(ui, Some("globe"), "Élément de menu", false);
                hector_core::widgets::menu_item(ui, Some("x"), "Autre élément", false);
            });
        });
    }
    let ctx = ui.ctx().clone();
    s.browser.as_mut().unwrap().end_frame(&NoWindow, &ctx);
}

fn pane_harness(make: impl Fn(&egui::Context) -> Browser + 'static, size: Vec2, t: Theme) -> Harness<'static, Pane> {
    builder_in(size, t).build_ui_state(pane_ui, Pane { browser: None, make: Box::new(make), menu: false, width: 560.0 })
}

fn open_prefs() -> Prefs {
    let mut p = Prefs::in_memory();
    p.set("browser.open", true);
    p
}

/// Panneau aux vues simulées, branché sur le serveur de test.
fn simulated(server: &FixtureServer, size: Vec2, t: Theme) -> Harness<'static, Pane> {
    let api = server.api();
    pane_harness(move |ctx| Browser::simulated(api.clone(), ctx, &open_prefs()), size, t)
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

/// Fait tourner l'interface jusqu'à ce que `ok` soit vrai (20 s au plus).
fn until<S>(h: &mut Harness<'_, S>, what: &str, ok: impl Fn(&Harness<'_, S>) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        h.step();
        if ok(h) {
            steps(h, 3);
            return;
        }
        assert!(Instant::now() < deadline, "délai dépassé : {what}");
        std::thread::sleep(Duration::from_millis(15));
    }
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

fn theme_tag(t: Theme) -> &'static str {
    if t == Theme::Dark { "sombre" } else { "clair" }
}

/// État de l'hôte vu par le serveur (`GET /api/code/browser/state`).
fn server_state(server: &FixtureServer) -> Value {
    server.api().get("/api/code/browser/state").expect("état du navigateur")
}

/// Ce que le serveur a reçu par `POST host/state` (complément de la fixture).
fn host_state(server: &FixtureServer) -> Value {
    server.api().get("/fixture/browser/info").expect("état reçu")["host"].clone()
}

fn send(server: &FixtureServer, event: Value) {
    let r = server.api().post("/fixture/browser/send", &event).expect("événement envoyé");
    assert_eq!(r["sent"], true, "flux hôte ouvert pour {event}");
}

fn type_address<S>(h: &mut Harness<'_, S>, text: &str) {
    h.get_by_label("Adresse").focus();
    steps(h, 2);
    h.get_by_label("Adresse").type_text(text);
    h.step();
    h.key_press(egui::Key::Enter);
    steps(h, 3);
}

fn active_url(h: &Harness<'_, Pane>) -> String {
    let b = h.state().b();
    let id = b.active_tab().unwrap_or_default().to_owned();
    b.tabs().into_iter().find(|t| t.0 == id).map(|t| t.1).unwrap_or_default()
}

// ---------------------------------------------------------------------------
// Panneau : onglets, barre d'adresse, état vide

#[test]
fn pane_tabs_address_bar_and_empty_state() {
    let _gpu = gpu();
    let server = FixtureServer::start("browser_pane", SCENARIO);
    for t in [Theme::Light, Theme::Dark] {
        let mut h = simulated(&server, vec2(1100.0, 720.0), t);
        until(&mut h, "flux hôte ouvert", |h| h.state().browser.as_ref().is_some_and(Browser::host_connected));
        until(&mut h, "état vide", |h| exact(h, "Aucune page ouverte"));
        assert!(has(&h, "Saisissez une adresse ci-dessus"));
        for l in ["Page précédente", "Page suivante", "Actualiser", "Ouvrir dans le navigateur", "Fermer le panneau", "Nouvel onglet", "Adresse"] {
            assert!(exact(&h, l), "« {l} » absent");
        }
        shot(&mut h, &format!("browser-01-vide-{}", theme_tag(t)));

        // Sans schéma : https:// ; le serveur reçoit l'onglet.
        type_address(&mut h, "example.com");
        until(&mut h, "onglet ouvert", |h| h.state().b().tabs().len() == 1);
        assert_eq!(active_url(&h), "https://example.com");
        assert!(!exact(&h, "Aucune page ouverte"));
        let tab = h.state().b().active_tab().unwrap().to_owned();
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            h.step();
            let st = host_state(&server);
            if st["activeTab"] == json!(tab) && st["tabs"][0]["url"] == "https://example.com" {
                assert_eq!(st["visible"], true, "vue (simulée) affichée");
                assert_eq!(st["paneOpen"], true);
                break;
            }
            assert!(Instant::now() < deadline, "état non publié : {st}");
            std::thread::sleep(Duration::from_millis(30));
        }
        // localhost → http:// ; historique : page précédente.
        type_address(&mut h, "localhost:5173/app");
        until(&mut h, "adresse locale", |h| active_url(h) == "http://localhost:5173/app");
        h.get_by_label("Page précédente").click();
        until(&mut h, "retour", |h| active_url(h) == "https://example.com");
        h.get_by_label("Page suivante").click();
        until(&mut h, "avance", |h| active_url(h) == "http://localhost:5173/app");
        // Texte avec des espaces : recherche DuckDuckGo.
        type_address(&mut h, "egui scroll area");
        until(&mut h, "recherche", |h| active_url(h) == "https://duckduckgo.com/?q=egui+scroll+area");
        assert_eq!(h.get_by_label("Adresse").value().as_deref(), Some("https://duckduckgo.com/?q=egui+scroll+area"));
        shot(&mut h, &format!("browser-02-page-simulee-{}", theme_tag(t)));

        // « + » : onglet vierge au premier plan, barre d'adresse vide et focalisée.
        h.get_by_label("Nouvel onglet").click();
        until(&mut h, "deuxième onglet", |h| h.state().b().tabs().len() == 2);
        assert!(exact(&h, "Fermer l’onglet « Nouvel onglet »"));
        assert_eq!(h.get_by_label("Adresse").value().unwrap_or_default(), "");
        assert!(h.get_by_label("Adresse").is_focused(), "focus dans la barre d'adresse");
        let st = h.state().b().tabs();
        assert_eq!(st[1].1, "about:blank");
        shot(&mut h, &format!("browser-03-deux-onglets-{}", theme_tag(t)));
        // Retour au premier onglet, fermeture du second.
        h.query_all_by_label("duckduckgo.com").next().expect("onglet de la recherche").click();
        steps(&mut h, 3);
        assert_eq!(active_url(&h), "https://duckduckgo.com/?q=egui+scroll+area");
        h.get_by_label("Fermer l’onglet « Nouvel onglet »").click();
        until(&mut h, "onglet fermé", |h| h.state().b().tabs().len() == 1);
        // Fermer le dernier onglet : état vide ; fermer le panneau.
        h.get_by_label("Fermer l’onglet « duckduckgo.com »").click();
        until(&mut h, "plus d'onglet", |h| exact(h, "Aucune page ouverte"));
        h.get_by_label("Fermer le panneau").click();
        until(&mut h, "panneau fermé", |h| !h.state().b().is_open());
        h.state_mut().b_mut().shutdown();
        steps(&mut h, 2);
    }
}

// ---------------------------------------------------------------------------
// Protocole hôte contre le vrai serveur

#[test]
fn host_protocol_against_the_fixture_server() {
    let _gpu = gpu();
    let server = FixtureServer::start("browser_host", SCENARIO);
    let api = server.api();
    // Panneau fermé au départ.
    let mut h = pane_harness(move |ctx| Browser::simulated(api.clone(), ctx, &Prefs::in_memory()), vec2(1100.0, 720.0), support::test_theme());
    until(&mut h, "hôte connecté", |_| server_state(&server)["hostConnected"] == true);
    let st = server_state(&server);
    assert_eq!(st["backend"], "pane");
    assert_eq!(st["paneOpen"], false);
    assert_eq!(st["visible"], false);

    // open (arrière-plan puis premier plan), adresse vide = onglet vierge.
    send(&server, json!({ "type": "open", "tabId": "tabc123", "url": "https://ex.org/", "foreground": true }));
    send(&server, json!({ "type": "open", "tabId": "tdef456", "url": "", "foreground": false }));
    until(&mut h, "onglets ouverts", |h| h.state().b().tabs().len() == 2);
    assert_eq!(h.state().b().active_tab(), Some("tabc123"));
    until(&mut h, "onglets publiés", |_| server_state(&server).arr_of("tabs").len() == 2);
    let st = server_state(&server);
    assert_eq!(st["activeTab"], "tabc123");
    let tabs = st.arr_of("tabs");
    assert_eq!(tabs[0]["url"], "https://ex.org/");
    assert_eq!(tabs[1]["url"], "about:blank");
    assert_eq!(st["visible"], false, "panneau fermé : rien n'est affiché");
    assert_eq!(host_state(&server)["cdpPort"], Value::Null, "vues simulées : pas de port CDP");

    // show : le panneau s'ouvre, la vue devient visible (une capture l'attend ≤ 2 s).
    let t0 = Instant::now();
    send(&server, json!({ "type": "show" }));
    until(&mut h, "visible", |_| server_state(&server)["visible"] == true);
    assert!(t0.elapsed() < Duration::from_secs(2), "visible en {:?}", t0.elapsed());
    assert!(h.state().b().is_open());
    assert_eq!(server_state(&server)["paneOpen"], true);

    // select, puis activité (bandeau), fin d'activité (le bandeau reste un instant).
    send(&server, json!({ "type": "select", "tabId": "tdef456" }));
    until(&mut h, "onglet choisi", |_| server_state(&server)["activeTab"] == "tdef456");
    send(&server, json!({ "type": "activity", "tabId": "tdef456", "label": "Clic sur « Envoyer »" }));
    until(&mut h, "activité", |h| exact(h, "Hector Code agit : Clic sur « Envoyer »"));
    assert!(h.state().b().busy());
    send(&server, json!({ "type": "activity", "tabId": "tdef456", "label": null }));
    send(&server, json!({ "type": "activity", "tabId": "tdef456", "label": "Saisie de texte" }));
    until(&mut h, "activité suivante", |h| exact(h, "Hector Code agit : Saisie de texte"));
    send(&server, json!({ "type": "activity", "tabId": "tdef456", "label": null }));
    steps(&mut h, 2);
    assert!(h.state().b().busy(), "le bandeau ne clignote pas entre deux actions");
    until(&mut h, "fin d'activité", |h| !h.state().b().busy() && !has(h, "Hector Code agit"));

    // Événements invalides ignorés ; close.
    send(&server, json!({ "type": "open", "tabId": "../x", "url": "" }));
    send(&server, json!({ "type": "inconnu" }));
    send(&server, json!({ "type": "close", "tabId": "tabc123" }));
    until(&mut h, "onglet fermé", |_| server_state(&server).arr_of("tabs").len() == 1);
    assert_eq!(h.state().b().tabs().len(), 1);
    assert_eq!(server_state(&server)["activeTab"], "tdef456");

    // Titre changé : publié (CDP ne le signale pas toujours au serveur).
    let host = host_state(&server);
    assert_eq!(host["tabs"][0]["title"], "");

    // Panneau fermé par l'utilisateur : plus visible.
    h.get_by_label("Fermer le panneau").click();
    until(&mut h, "panneau fermé publié", |_| server_state(&server)["paneOpen"] == false);
    assert_eq!(server_state(&server)["visible"], false);

    // Fin de l'application : le flux est fermé, le serveur repasse sans hôte.
    h.state_mut().b_mut().shutdown();
    let deadline = Instant::now() + Duration::from_secs(10);
    while server_state(&server)["hostConnected"] != false {
        assert!(Instant::now() < deadline, "flux hôte toujours ouvert");
        h.step();
        std::thread::sleep(Duration::from_millis(50));
    }
}

// ---------------------------------------------------------------------------
// Un navigateur par session

#[test]
fn one_browser_per_session() {
    let _gpu = gpu();
    let server = FixtureServer::start("browser_sessions", SCENARIO);
    let api = server.api();
    // Panneau fermé au départ ; la session « sess-a » est ouverte dans le mode Code.
    let mut h = pane_harness(move |ctx| Browser::simulated(api.clone(), ctx, &Prefs::in_memory()), vec2(1100.0, 720.0), support::test_theme());
    until(&mut h, "hôte connecté", |_| server_state(&server)["hostConnected"] == true);
    h.state_mut().b_mut().set_session(Some("sess-a"));
    steps(&mut h, 2);

    // Un onglet pour chaque session : le panneau ne montre que celui de la session ouverte.
    send(&server, json!({ "type": "open", "tabId": "tsessa01", "url": "https://a.example/", "foreground": true, "sessionId": "sess-a" }));
    send(&server, json!({ "type": "open", "tabId": "tsessb01", "url": "https://b.example/", "foreground": true, "sessionId": "sess-b" }));
    until(&mut h, "deux onglets", |h| h.state().b().all_tabs().len() == 2);
    assert_eq!(h.state().b().tabs().into_iter().map(|t| t.0).collect::<Vec<_>>(), vec!["tsessa01".to_owned()]);
    assert_eq!(h.state().b().active_tab(), Some("tsessa01"), "l'onglet de B n'a pas pris la place de celui de A");
    until(&mut h, "état publié", |_| host_state(&server).arr_of("tabs").len() == 2);
    let host = host_state(&server);
    assert_eq!(host["perSession"], true);
    assert_eq!(host["session"], "sess-a");
    assert_eq!(host["activeTab"], "tsessa01");
    let tab = |id: &str| host.arr_of("tabs").iter().find(|t| t["tabId"] == id).cloned().unwrap();
    assert_eq!(tab("tsessb01")["sessionId"], "sess-b");
    assert_eq!(tab("tsessb01")["active"], true, "actif de sa propre session");
    assert_eq!(tab("tsessa01")["sessionId"], "sess-a");

    // « show » d'une session non affichée : le panneau reste fermé ; celui de A l'ouvre.
    send(&server, json!({ "type": "show", "sessionId": "sess-b" }));
    steps(&mut h, 5);
    assert!(!h.state().b().is_open());
    send(&server, json!({ "type": "show", "sessionId": "sess-a" }));
    until(&mut h, "panneau ouvert", |h| h.state().b().is_open() && exact(h, "Page précédente"));
    assert!(has(&h, "a.example"));
    assert!(!has(&h, "b.example"), "l'onglet de B n'apparaît pas dans le panneau de A");

    // Le modèle agit sur l'onglet de B : rien dans le panneau de A, mais la page de B est
    // rendue (hors de la zone visible) pour pouvoir être capturée.
    send(&server, json!({ "type": "activity", "tabId": "tsessb01", "label": "Capture d’écran" }));
    until(&mut h, "page de B rendue", |_| host_state(&server).arr_of("tabs").iter().any(|t| t["tabId"] == "tsessb01" && t["rendered"] == true));
    assert!(!h.state().b().busy(), "pas de bandeau d'activité pour une autre session");
    assert!(!has(&h, "Hector Code agit"));
    assert_eq!(host_state(&server)["session"], "sess-a", "la session affichée ne change pas");
    send(&server, json!({ "type": "activity", "tabId": "tsessb01", "label": null }));
    until(&mut h, "rendu terminé", |_| host_state(&server).arr_of("tabs").iter().any(|t| t["tabId"] == "tsessb01" && t["rendered"] == false));
    shot(&mut h, &format!("browser-10-session-a-{}", theme_tag(support::test_theme())));

    // L'utilisateur passe à la session B : son navigateur s'affiche.
    h.state_mut().b_mut().set_session(Some("sess-b"));
    until(&mut h, "navigateur de B", |h| has(h, "b.example") && !has(h, "a.example"));
    until(&mut h, "session B publiée", |_| host_state(&server)["session"] == "sess-b" && host_state(&server)["activeTab"] == "tsessb01");
    // Un onglet ouvert par l'utilisateur dans le panneau appartient à la session affichée.
    h.get_by_label("Nouvel onglet").click();
    until(&mut h, "onglet de l'utilisateur", |h| h.state().b().tabs().len() == 2);
    assert_eq!(h.state().b().all_tabs().iter().filter(|t| t.1.as_deref() == Some("sess-b")).count(), 2);

    // Session B supprimée : ses onglets ferment, le panneau revient à l'état vide.
    send(&server, json!({ "type": "forget", "sessionId": "sess-b" }));
    until(&mut h, "onglets de B fermés", |h| h.state().b().all_tabs().iter().all(|t| t.1.as_deref() != Some("sess-b")));
    until(&mut h, "état vide", |h| exact(h, "Aucune page ouverte"));
    assert_eq!(h.state().b().all_tabs().len(), 1, "l'onglet de A reste");

    // Ancien serveur (bonjour sans perSession) : onglets partagés, comme avant.
    send(&server, json!({ "type": "hello" }));
    until(&mut h, "onglets partagés", |h| h.state().b().tabs().len() == 1 && has(h, "a.example"));
    until(&mut h, "état sans perSession", |_| host_state(&server)["perSession"] == false);
    h.state_mut().b_mut().shutdown();
    steps(&mut h, 2);
}

// ---------------------------------------------------------------------------
// Bandeau d'activité, vue masquée par un menu

#[test]
fn activity_banner_and_menu_over_the_page() {
    let _gpu = gpu();
    let server = FixtureServer::start("browser_activity", SCENARIO);
    for t in [Theme::Light, Theme::Dark] {
        let mut h = simulated(&server, vec2(1100.0, 720.0), t);
        until(&mut h, "hôte connecté", |_| server_state(&server)["hostConnected"] == true);
        send(&server, json!({ "type": "open", "tabId": "tpage01", "url": "https://docs.example.org/guide/installation", "foreground": true }));
        until(&mut h, "page", |_| server_state(&server)["visible"] == true);
        send(&server, json!({ "type": "activity", "tabId": "tpage01", "label": "Clic sur « Installer maintenant »" }));
        until(&mut h, "bandeau", |h| exact(h, "Hector Code agit : Clic sur « Installer maintenant »"));
        shot(&mut h, &format!("browser-04-activite-{}", theme_tag(t)));
        send(&server, json!({ "type": "activity", "tabId": "tpage01", "label": null }));
        until(&mut h, "fin d'activité", |h| !h.state().b().busy());

        // Un menu par-dessus la page : la vue native est cachée (état publié), fond neutre.
        h.state_mut().menu = true;
        until(&mut h, "vue masquée", |_| server_state(&server)["visible"] == false);
        assert!(exact(&h, "Élément de menu"));
        assert!(has(&h, "Page : docs.example.org"));
        shot(&mut h, &format!("browser-05-menu-masque-{}", theme_tag(t)));
        h.state_mut().menu = false;
        until(&mut h, "vue réaffichée", |_| server_state(&server)["visible"] == true);
        h.state_mut().b_mut().shutdown();
        until(&mut h, "hôte déconnecté", |_| server_state(&server)["hostConnected"] == false);
    }
}

// ---------------------------------------------------------------------------
// Indisponible : pas de fenêtre native

#[test]
fn unavailable_without_a_native_window() {
    let _gpu = gpu();
    let server = FixtureServer::start("browser_unavailable", SCENARIO);
    let api = server.api();
    let mut h = pane_harness(move |ctx| Browser::new(api.clone(), ctx, &open_prefs()), vec2(1000.0, 640.0), support::test_theme());
    until(&mut h, "panneau indisponible", |h| exact(h, "Navigateur indisponible"));
    let why = h.state().b().unavailable().expect("raison").to_owned();
    assert!(why.contains("poignée native"), "{why}");
    assert!(has(&h, "Edge sans fenêtre"));
    // Pas de flux hôte : le serveur utilisera Edge sans fenêtre.
    steps(&mut h, 10);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(server_state(&server)["hostConnected"], false);
    assert!(!h.state().b().host_connected());
    // Un lien de la transcription part alors dans le navigateur de l'utilisateur.
    h.state_mut().b_mut().open_url("https://example.org/");
    steps(&mut h, 2);
    assert!(h.state().b().tabs().is_empty());
    shot(&mut h, &format!("browser-06-indisponible-{}", theme_tag(support::test_theme())));
}

// ---------------------------------------------------------------------------
// Application complète : en-tête, préférences, fenêtre étroite

/// Dossier de projet jetable.
fn project(tag: &str) -> PathBuf {
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("browser_proj_{tag}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("LISEZMOI.md"), "# Projet\n").unwrap();
    root
}

/// Application sur le serveur de test, ouverte en mode Code sur une session créée par l'API.
fn app(server: &FixtureServer, root: &PathBuf, size: Vec2, t: Theme, extra: &[(&str, Value)]) -> Harness<'static, HectorApp> {
    let s = server.api().post("/api/code/sessions", &json!({ "root": root.display().to_string(), "title": "Essai du navigateur" })).expect("session");
    let mut prefs = Prefs::in_memory();
    prefs.set("hector.mode", "code");
    prefs.set("hector.code.activeSession", s["id"].clone());
    for (k, v) in extra {
        prefs.set(k, v.clone());
    }
    let api = server.api();
    Harness::builder()
        .allow_missing_glyphs()
        .with_size(size)
        .with_step_dt(0.05)
        .with_max_steps(400)
        .with_theme(t)
        .wgpu()
        .build_eframe(move |cc| HectorApp::new(cc, ServerSource::Attach(api), prefs))
}

fn browser_of<'a>(h: &'a Harness<'_, HectorApp>) -> &'a Browser {
    h.state().browser().expect("navigateur de la coquille")
}

fn pref(h: &Harness<'_, HectorApp>, key: &str) -> Option<Value> {
    h.state().shared().and_then(|s| s.prefs.get(key).cloned())
}

#[test]
fn header_button_preferences_and_layout() {
    let _gpu = gpu();
    let server = FixtureServer::start("browser_app", SCENARIO);
    let root = project("app");
    let t = support::test_theme();
    let mut h = app(&server, &root, vec2(1360.0, 820.0), t, &[]);
    until(&mut h, "session ouverte", |h| exact(h, "Mode de permission : Normal") && exact(h, "Navigateur"));
    assert!(!browser_of(&h).is_open());
    assert!(!exact(&h, "Fermer le panneau"));
    // Bouton globe de l'en-tête : ouvre le panneau (indisponible : pas de fenêtre native ici).
    h.get_by_label("Navigateur").click();
    until(&mut h, "panneau ouvert", |h| exact(h, "Fermer le panneau") && exact(h, "Navigateur indisponible"));
    until(&mut h, "préférence enregistrée", |h| pref(h, "browser.open") == Some(json!(true)));
    let close = h.get_by_label("Fermer le panneau").rect();
    assert!(close.right() > 1300.0, "panneau à droite : {close:?}");
    support::capture(&mut h, &format!("browser-07-app-indisponible-{}", theme_tag(t)));
    // Largeur : bord gauche du panneau tiré de 120 px vers la gauche.
    let width0 = browser_of(&h).width();
    let edge = egui::pos2(1360.0 - width0, 500.0);
    h.hover_at(edge);
    h.step();
    h.drag_at(edge);
    h.step();
    for i in 1..=6 {
        h.hover_at(egui::pos2(edge.x - 20.0 * i as f32, 500.0));
        h.step();
    }
    h.drop_at(egui::pos2(edge.x - 120.0, 500.0));
    steps(&mut h, 4);
    let width1 = browser_of(&h).width();
    assert!((width1 - (width0 + 120.0)).abs() < 4.0, "largeur {width0} → {width1}");
    until(&mut h, "largeur enregistrée", |h| pref(h, "browser.width").and_then(|v| v.as_f64()).is_some_and(|w| (w as f32 - width1).abs() < 0.5));
    // L'en-tête le referme.
    h.get_by_label("Navigateur").click();
    until(&mut h, "panneau fermé", |h| !exact(h, "Fermer le panneau"));
    until(&mut h, "préférence fermée", |h| pref(h, "browser.open") == Some(json!(false)));
    support::assert_no_panic(&h);
    drop(h);

    // Relance avec les préférences : panneau ouvert, largeur reprise.
    let mut h = app(&server, &root, vec2(1360.0, 820.0), t, &[("browser.open", json!(true)), ("browser.width", json!(width1))]);
    until(&mut h, "panneau rouvert", |h| exact(h, "Fermer le panneau"));
    assert!(browser_of(&h).is_open());
    assert_eq!(browser_of(&h).width(), width1.round());
    let pane_left = h.get_by_label("Page précédente").rect().left();
    assert!((1360.0 - pane_left - width1).abs() < 16.0, "panneau de {width1} px : bord à {pane_left}");
    // Vues simulées dans l'application : une page, le globe signale l'activité.
    h.state_mut().simulate_browser();
    until(&mut h, "hôte connecté", |_| server_state(&server)["hostConnected"] == true);
    // Un navigateur par session : l'onglet du modèle appartient à la session ouverte.
    until(&mut h, "session du navigateur", |h| browser_of(h).session().is_some());
    let sid = browser_of(&h).session().unwrap().to_owned();
    send(&server, json!({ "type": "open", "tabId": "tapp001", "url": "http://127.0.0.1:5173/", "foreground": true, "sessionId": sid }));
    send(&server, json!({ "type": "activity", "tabId": "tapp001", "label": "Capture d’écran" }));
    until(&mut h, "page et activité", |h| exact(h, "Hector Code agit : Capture d’écran") && browser_of(h).busy());
    support::capture(&mut h, &format!("browser-08-app-large-{}", theme_tag(t)));
    send(&server, json!({ "type": "activity", "tabId": "tapp001", "label": null }));
    until(&mut h, "fin d'activité", |h| !browser_of(h).busy());
    // Fenêtre étroite : place partagée avec la transcription.
    h.set_size(vec2(880.0, 700.0));
    steps(&mut h, 6);
    let pane_left = h.get_by_label("Page précédente").rect().left();
    let avail = 880.0 - SIDEBAR_WIDTH;
    assert!((880.0 - pane_left - avail / 2.0).abs() < 16.0, "fenêtre étroite : bord à {pane_left}");
    support::capture(&mut h, &format!("browser-09-app-etroite-{}", theme_tag(t)));
    support::assert_no_panic(&h);
    let _ = std::fs::remove_dir_all(&root);
}

// ---------------------------------------------------------------------------
// Chat : un navigateur par discussion (server/utils/tools/browser.js)

/// Application sur le serveur de test, ouverte en mode Chat (discussion épinglée « Question rapide »).
fn chat_app(server: &FixtureServer, size: Vec2, t: Theme) -> Harness<'static, HectorApp> {
    let mut prefs = Prefs::in_memory();
    prefs.set("hector.mode", "chat");
    let api = server.api();
    Harness::builder()
        .allow_missing_glyphs()
        .with_size(size)
        .with_step_dt(0.05)
        .with_max_steps(400)
        .with_theme(t)
        .wgpu()
        .build_eframe(move |cc| HectorApp::new(cc, ServerSource::Attach(api), prefs))
}

fn click_first(h: &mut Harness<'_, HectorApp>, label: &str) {
    h.query_all_by_label(label).next().unwrap_or_else(|| panic!("« {label} » introuvable")).scroll_to_me();
    steps(h, 3);
    h.query_all_by_label(label).next().unwrap().click();
    steps(h, 2);
}

fn chat_tab_url(h: &Harness<'_, HectorApp>) -> Option<String> {
    let b = browser_of(h);
    let id = b.active_tab()?.to_owned();
    b.tabs().into_iter().find(|t| t.0 == id).map(|t| t.1)
}

#[test]
fn chat_has_one_browser_per_conversation() {
    let _gpu = gpu();
    let server = FixtureServer::start("browser_chat", SCENARIO);
    let t = support::test_theme();
    let mut h = chat_app(&server, vec2(1360.0, 860.0), t);
    until(&mut h, "chat prêt", |h| has(h, "Navigation enregistrée") && exact(h, "Navigateur"));
    h.state_mut().simulate_browser();
    until(&mut h, "hôte connecté", |_| server_state(&server)["hostConnected"] == true);
    until(&mut h, "session de la discussion ouverte", |h| browser_of(h).session() == Some("chat-c-court"));

    // Appels enregistrés : page ouverte, capture (miniature), fichier local refusé.
    click_first(&mut h, "Navigation enregistrée");
    until(&mut h, "appels du navigateur", |h| exact(h, "Navigation dans le navigateur — Terminé") && exact(h, "Capture de la page"));
    assert_eq!(browser_of(&h).session(), Some("chat-c-nav"));
    assert!(exact(&h, "Navigation dans le navigateur — Échec"));
    click_first(&mut h, "Navigation dans le navigateur — Échec");
    until(&mut h, "détail de l'échec", |h| has(h, "cannot open local files"));
    click_first(&mut h, "Navigation dans le navigateur — Terminé");
    until(&mut h, "détail de la page", |h| has(h, "Page ouverte : Accueil de test"));
    support::capture(&mut h, &format!("browser-10-chat-appels-{}", theme_tag(t)));

    // Le globe ouvre le panneau : navigateur de cette discussion, vide.
    h.get_by_label("Navigateur").click();
    until(&mut h, "panneau ouvert", |h| exact(h, "Fermer le panneau") && has(h, "laissez Hector ouvrir une page"));
    let site = server.api().get("/fixture/browser/info").expect("info")["siteUrl"].as_str().unwrap_or_default().to_owned();
    send(&server, json!({ "type": "open", "tabId": "tchat01", "url": site, "foreground": true, "sessionId": "chat-c-nav" }));
    send(&server, json!({ "type": "activity", "tabId": "tchat01", "label": "Lecture de la page" }));
    until(&mut h, "page et activité", |h| exact(h, "Hector agit : Lecture de la page") && chat_tab_url(h).as_deref() == Some(site.as_str()));
    support::capture(&mut h, &format!("browser-11-chat-panneau-{}", theme_tag(t)));
    send(&server, json!({ "type": "activity", "tabId": "tchat01", "label": null }));
    until(&mut h, "fin d'activité", |h| !browser_of(h).busy());

    // Une autre discussion : son propre navigateur, sans l'onglet de la première.
    click_first(&mut h, "Question rapide");
    until(&mut h, "autre navigateur", |h| browser_of(h).session() == Some("chat-c-court") && has(h, "Aucune page ouverte"));
    click_first(&mut h, "Navigation enregistrée");
    until(&mut h, "onglet retrouvé", |h| browser_of(h).session() == Some("chat-c-nav") && chat_tab_url(h).as_deref() == Some(site.as_str()));

    // Tour en direct : le modèle demande un site, carte d'accord du chat, refus.
    h.get_by_label("Votre message").focus();
    h.step();
    h.get_by_label("Votre message").type_text("Ouvre example.com dans le navigateur du chat");
    h.step();
    h.key_press(egui::Key::Enter);
    until(&mut h, "carte d'accord", |h| has(h, "Hector veut ouvrir example.com dans le navigateur") && exact(h, "Autoriser") && exact(h, "Refuser"));
    support::capture(&mut h, &format!("browser-12-chat-accord-{}", theme_tag(t)));
    h.get_by_label("Refuser").click();
    until(&mut h, "réponse après refus", |h| has(h, "Compris, je n’ouvre pas ce site."));
    let conv = server.api().get("/api/conversations/c-nav").expect("discussion");
    let tools: Vec<Value> = conv["messages"].as_array().into_iter().flatten().flat_map(|m| m["toolEvents"].as_array().cloned().unwrap_or_default()).collect();
    let refused = tools.iter().find(|e| e["approved"] == "deny").expect("appel refusé enregistré");
    assert_eq!(refused["name"], "browser_navigate");
    assert_eq!(refused["status"], "error");
    support::assert_no_panic(&h);
}

// ---------------------------------------------------------------------------
// Transcription des outils Browser* et Preview*

const ROOT: &str = r"C:\Projets\demo";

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
    let s = json!({ "id": "s1", "title": "Navigateur", "root": ROOT, "cwd": ROOT, "mode": "default", "engine": "hector", "model": "modele-test" });
    let snap = SessionSnapshot::from_value(&json!({ "session": s, "messages": messages, "busy": false, "shells": [] })).expect("état");
    let mut st = CodeState::new(Some("s1".into()));
    st.apply_snapshot(&snap, SnapshotOptions::default());
    st
}

fn tool(id: &str, name: &str, input: Value, status: &str, output: &str, display: Value) -> Value {
    let mut t = json!({ "type": "tool", "id": id, "name": name, "input": input, "status": status, "startedAt": 1_764_936_000_000i64, "finishedAt": 1_764_936_001_200i64 });
    if !output.is_empty() {
        t["output"] = json!(output);
    }
    if !display.is_null() {
        t["display"] = display;
    }
    t
}

fn child(parent: &str, id: &str, name: &str, input: Value, output: &str, display: Value) -> Value {
    let mut t = tool(id, name, input, "success", output, display);
    t["parentId"] = json!(parent);
    t
}

fn jpeg_data_url() -> String {
    let mut img = image::RgbImage::new(240, 150);
    for (x, y, p) in img.enumerate_pixels_mut() {
        *p = if y < 40 { image::Rgb([47, 111, 115]) } else if (60..90).contains(&y) && (20..140).contains(&x) { image::Rgb([220, 226, 230]) } else { image::Rgb([250, 250, 250]) };
    }
    let mut bytes = Vec::new();
    img.write_to(&mut std::io::Cursor::new(&mut bytes), image::ImageFormat::Jpeg).unwrap();
    format!("data:image/jpeg;base64,{}", b64(&bytes))
}

fn b64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            if i <= c.len() {
                out.push(T[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// Blocs aux formes `display` du serveur réel (`server/utils/code/tools/browser.js`, `preview.js`).
fn browser_state() -> CodeState {
    let shot_path = r"C:\Users\demo\.hectorllm\code-output\s1\browser\shot-1.jpg";
    let tree = "- banner\n  - heading \"Site de démonstration\" [level=1]\n- main\n  - textbox \"Nom\" [ref_1]\n  - button \"Envoyer\" [ref_2]\n  - link \"Deuxième page\" [ref_3]\n";
    let msgs = json!([
        { "id": "u1", "role": "user", "kind": "prompt", "content": "Vérifie le formulaire de la page d’accueil.", "createdAt": 1_764_936_000_000i64 },
        { "id": "a1", "role": "assistant", "kind": "turn", "blocks": [
            { "type": "text", "text": "J’ouvre la page dans le navigateur." },
            tool("n1", "BrowserNavigate", json!({ "url": "http://localhost:5173/" }), "success", "Opened http://localhost:5173/", json!({ "tabId": "t1a2b3c4", "action": "goto", "url": "http://localhost:5173/", "finalUrl": "http://localhost:5173/", "title": "Accueil de test", "status": 200, "loading": false, "backend": "pane" })),
            tool("n2", "BrowserNavigate", json!({ "url": "https://example.org/missing" }), "success", "", json!({ "tabId": "t1a2b3c4", "action": "goto", "url": "https://example.org/missing", "finalUrl": "https://example.org/missing", "title": "Introuvable", "status": 404, "loading": false, "backend": "headless" })),
            tool("r1", "BrowserReadPage", json!({ "filter": "interactive" }), "success", tree, json!({ "tabId": "t1a2b3c4", "url": "http://localhost:5173/", "title": "Accueil de test", "filter": "interactive", "refs": 3, "lines": 6, "chars": 196, "truncated": false })),
            tool("f1", "BrowserFind", json!({ "query": "bouton envoyer" }), "success", "", json!({ "tabId": "t1a2b3c4", "query": "bouton envoyer", "matches": [{ "ref": "ref_2", "role": "button", "name": "Envoyer" }, { "ref": "ref_7", "role": "link", "name": "Envoyer un message" }], "total": 2 })),
            tool("c1", "BrowserAction", json!({ "action": "left_click", "ref": "ref_3" }), "success", "", json!({ "tabId": "t1a2b3c4", "action": "left_click", "ref": "ref_3", "target": { "role": "link", "name": "Deuxième page" }, "url": "http://localhost:5173/deux", "title": "Deuxième page", "navigated": true })),
            tool("c2", "BrowserAction", json!({ "action": "type", "ref": "ref_9", "text": "motdepasse" }), "success", "", json!({ "tabId": "t1a2b3c4", "action": "type", "text": "••••", "target": { "role": "textbox", "name": "Mot de passe" }, "ref": "ref_9", "url": "http://localhost:5173/", "title": "Accueil", "navigated": false })),
            tool("s1", "BrowserAction", json!({ "action": "screenshot" }), "success", "Screenshot", json!({ "tabId": "t1a2b3c4", "action": "screenshot", "url": "http://localhost:5173/", "title": "Accueil de test", "navigated": false, "image": { "path": shot_path, "width": 1280, "height": 800, "thumb": jpeg_data_url() } })),
            tool("i1", "BrowserFormInput", json!({ "ref": "ref_1", "value": "Alex" }), "success", "", json!({ "tabId": "t1a2b3c4", "ref": "ref_1", "role": "textbox", "name": "Nom", "kind": "text", "value": "Alex" })),
            tool("i2", "BrowserFormInput", json!({ "ref": "ref_4", "value": true }), "success", "", json!({ "tabId": "t1a2b3c4", "ref": "ref_4", "role": "checkbox", "name": "J’accepte", "kind": "checkbox", "value": true })),
            tool("p1", "BrowserPageText", json!({}), "success", "Site de démonstration\nPage servie par le serveur de test.", json!({ "tabId": "t1a2b3c4", "url": "http://localhost:5173/", "title": "Accueil de test", "chars": 4210, "truncated": false, "source": "main" })),
            tool("l1", "BrowserListen", json!({ "time": "0:05-0:20" }), "success", "Listened to the video.\n[00:05] Il faut 200 g de chocolat noir.", json!({ "tabId": "t1a2b3c4", "url": "http://localhost:5173/", "title": "Recette du gâteau", "kind": "video", "state": "ok", "durationMs": 37800, "part": { "start": 5, "end": 20 }, "live": false, "lines": 1 })),
            tool("j1", "BrowserJavascript", json!({ "code": "document.title" }), "success", "", json!({ "tabId": "t1a2b3c4", "code": "document.title", "result": "Accueil de test", "type": "string" })),
            tool("j2", "BrowserJavascript", json!({ "code": "submit()" }), "error", "ReferenceError: submit is not defined", json!({ "tabId": "t1a2b3c4", "code": "submit()", "result": null, "type": "error", "error": "ReferenceError: submit is not defined" })),
            tool("o1", "BrowserConsole", json!({ "onlyErrors": false }), "success", "", json!({ "tabId": "t1a2b3c4", "entries": [
                { "level": "log", "text": "Application prête", "time": 1 },
                { "level": "warn", "text": "Image sans attribut alt", "url": "http://localhost:5173/main.js", "line": 12, "time": 2 },
                { "level": "error", "text": "Uncaught TypeError: x is undefined", "url": "http://localhost:5173/main.js", "line": 40, "time": 3 }
            ], "total": 3 })),
            tool("w1", "BrowserNetwork", json!({}), "success", "", json!({ "tabId": "t1a2b3c4", "requests": [
                { "requestId": "1", "method": "GET", "url": "http://localhost:5173/", "status": 200, "type": "Document", "mimeType": "text/html", "size": 2048, "durationMs": 31 },
                { "requestId": "2", "method": "POST", "url": "http://localhost:5173/api/envoi", "status": 500, "type": "Fetch", "mimeType": "application/json", "size": 120, "durationMs": 88 },
                { "requestId": "3", "method": "GET", "url": "http://localhost:5173/logo.png", "status": 0, "type": "Image", "mimeType": "", "failed": "net::ERR_FAILED" }
            ] })),
            tool("w2", "BrowserNetwork", json!({ "requestId": "2" }), "success", "", json!({ "tabId": "t1a2b3c4", "requests": [{ "requestId": "2", "method": "POST", "url": "http://localhost:5173/api/envoi", "status": 500, "type": "Fetch", "mimeType": "application/json" }], "body": { "requestId": "2", "mimeType": "application/json", "text": "{\"error\":\"boom\"}", "truncated": false, "base64": false } })),
            tool("z1", "BrowserResize", json!({ "preset": "mobile" }), "success", "", json!({ "tabId": "t1a2b3c4", "preset": "mobile", "width": 375, "height": 812, "colorScheme": "dark", "mobile": true })),
            tool("t1", "BrowserTabs", json!({ "action": "create", "url": "https://docs.rs/egui" }), "success", "", json!({ "action": "create", "tabId": "t9z8y7x6", "tabs": [
                { "tabId": "t1a2b3c4", "url": "http://localhost:5173/", "title": "Accueil de test", "active": false },
                { "tabId": "t9z8y7x6", "url": "https://docs.rs/egui", "title": "egui - Rust", "active": true }
            ], "backend": "pane", "visible": true })),
            tool("b1", "BrowserBatch", json!({ "actions": [{ "name": "find", "input": { "query": "Envoyer" } }, { "name": "computer", "input": { "action": "left_click", "ref": "ref_2" } }] }), "success", "", json!({ "steps": [
                { "name": "BrowserFind", "summary": "Envoyer", "ok": true, "output": "1 match" },
                { "name": "BrowserAction", "summary": "left_click ref_2", "ok": true, "output": "Clicked" }
            ], "stopped": false, "images": 0 })),
            child("b1", "b1a", "BrowserFind", json!({ "query": "Envoyer" }), "", json!({ "tabId": "t1a2b3c4", "query": "Envoyer", "matches": [{ "ref": "ref_2", "role": "button", "name": "Envoyer" }], "total": 1 })),
            child("b1", "b1b", "BrowserAction", json!({ "action": "left_click", "ref": "ref_2" }), "", json!({ "tabId": "t1a2b3c4", "action": "left_click", "ref": "ref_2", "target": { "role": "button", "name": "Envoyer" }, "url": "http://localhost:5173/", "title": "Accueil", "navigated": false })),
            tool("b2", "BrowserBatch", json!({ "actions": [{}, {}, {}] }), "success", "", json!({ "steps": [
                { "name": "BrowserNavigate", "summary": "https://ex.org", "ok": true, "output": "" },
                { "name": "BrowserAction", "summary": "left_click ref_9", "ok": false, "output": "", "error": "No element ref_9: read the page again." }
            ], "stopped": true, "images": 0 })),
            tool("v1", "PreviewStart", json!({ "name": "web" }), "success", "", json!({ "serverId": "preview_1", "name": "web", "command": "npm run dev", "url": "http://localhost:5173/", "port": 5173, "pid": 4242, "tabId": "t1a2b3c4", "reused": false, "status": "running" })),
            tool("v2", "PreviewStart", json!({ "url": "http://localhost:3000" }), "success", "", json!({ "serverId": null, "name": null, "command": null, "url": "http://localhost:3000", "port": null, "pid": null, "tabId": "t5", "reused": false, "status": "running" })),
            tool("v3", "PreviewStart", json!({ "name": "api" }), "error", "The dev server failed", json!({ "serverId": "preview_2", "name": "api", "command": "node server.js", "url": "http://localhost:4000/", "port": 4000, "pid": 99, "reused": false, "tabId": null, "status": "failed", "logTail": ["node:internal/modules/cjs/loader:1228", "Error: Cannot find module 'express'"] })),
            tool("v4", "PreviewList", json!({}), "success", "", json!({ "servers": [{ "serverId": "preview_1", "name": "web", "command": "npm run dev", "url": "http://localhost:5173/", "port": 5173, "pid": 4242, "status": "running", "startedAt": 1, "root": ROOT }], "configurations": ["web", "api"] })),
            tool("v5", "PreviewLogs", json!({ "serverId": "preview_1" }), "success", "", json!({ "serverId": "preview_1", "name": "web", "lines": ["VITE v5.4 ready in 312 ms", "  ➜  Local:   http://localhost:5173/"], "total": 2, "filtered": false })),
            tool("v6", "PreviewStop", json!({ "serverId": "preview_1" }), "success", "", json!({ "serverId": "preview_1", "name": "web", "stopped": true })),
            { "type": "text", "text": "Le formulaire fonctionne ; l’envoi échoue côté API (HTTP 500)." }
        ]}
    ]);
    state(msgs)
}

#[test]
fn transcript_renders_browser_and_preview_tools() {
    let _gpu = gpu();
    for t in [Theme::Light, Theme::Dark] {
        let mut h = scene_in(browser_state(), vec2(980.0, 1900.0), t);
        steps(&mut h, 8);
        for l in [
            "BrowserNavigate(localhost:5173)",
            "BrowserNavigate(example.org/missing) sans fenêtre",
            "BrowserReadPage(localhost:5173, éléments interactifs)",
            "BrowserFind(\"bouton envoyer\")",
            "BrowserAction(left_click « Deuxième page »)",
            "BrowserAction(type « •••• »)",
            "BrowserAction(screenshot)",
            "BrowserTabs(create docs.rs/egui) ",
            "BrowserBatch(2 étapes)",
            "BrowserListen(localhost:5173) 0:05–0:20",
            "PreviewStart(web)",
        ] {
            assert!(has(&h, l.trim_end()), "en-tête « {l} » absent");
        }
        assert!(!has(&h, "motdepasse"), "mot de passe jamais repris des arguments");
        for l in [
            "Arbre de la page : 3 éléments repérés · 6 lignes · 196 caractères",
            "2 éléments trouvés",
            "Clic sur link « Deuxième page »",
            "Saisi « •••• » dans textbox « Mot de passe »",
            "Capture 1280×800",
            "textbox « Nom » = « Alex »",
            "checkbox « J’accepte » cochée",
            "« Accueil de test » · 4\u{202F}210 caractères (contenu principal)",
            "Erreur : ReferenceError: submit is not defined",
            "3 messages dont 1 erreur",
            "3 requêtes dont 2 en échec",
            "Corps de la réponse (application/json)",
            "Affichage : 375×812 · mobile · thème sombre",
            "Onglet ouvert : docs.rs/egui",
            "2 étapes réussies sur 2",
            "Vidéo écoutée · « Recette du gâteau » · 0:05–0:20 sur 0:37 · transcription",
            "Arrêt à l’étape 2 sur 3",
            "Le serveur « api » n’a pas démarré",
            "1 serveur dont 1 en marche · 2 configurations",
            "2 lignes sur 2",
            "Serveur « web » arrêté",
        ] {
            assert!(has(&h, l), "« {l} » absent");
        }
        assert!(has(&h, "HTTP 404"));
        assert!(has(&h, "Résultat : "));
        assert!(exact(&h, "Capture de la page"), "vignette de la capture");
        shot(&mut h, &format!("browser-10-transcription-{}", theme_tag(t)));

        // Adresses : vers le panneau du navigateur (OpenUrl), jamais le navigateur externe.
        h.query_all_by_label("localhost:5173/deux").next().expect("lien de la page atteinte").click();
        steps(&mut h, 2);
        assert!(h.state().actions.contains(&TranscriptAction::OpenUrl { url: "http://localhost:5173/deux".into() }), "{:?}", h.state().actions);
        // Vignette : image complète ouverte.
        h.get_by_label("Capture de la page").click();
        steps(&mut h, 2);
        assert!(h.state().actions.iter().any(|a| matches!(a, TranscriptAction::OpenPath { path, .. } if path.ends_with("shot-1.jpg"))));
        // Détails dépliés : arbre de la page, console, réseau, étapes du lot.
        for l in ["Arbre de la page : 3 éléments repérés · 6 lignes · 196 caractères", "3 messages dont 1 erreur", "3 requêtes dont 2 en échec", "2 étapes réussies sur 2", "Arrêt à l’étape 2 sur 3", "Le serveur « api » n’a pas démarré"] {
            h.query_all_by_label(l).next().unwrap().scroll_to_me();
            steps(&mut h, 2);
            h.query_all_by_label(l).next().unwrap().click();
            steps(&mut h, 2);
        }
        assert!(has(&h, "button « Envoyer »"));
        assert!(has(&h, "[error] Uncaught TypeError: x is undefined"));
        assert!(has(&h, "POST 500"));
        assert!(has(&h, "No element ref_9"));
        assert!(has(&h, "Cannot find module 'express'"));
        h.query_all_by_label_contains("Arbre de la page").next().unwrap().scroll_to_me();
        steps(&mut h, 3);
        shot(&mut h, &format!("browser-11-transcription-details-{}", theme_tag(t)));
    }
}

#[test]
fn preview_start_url_permission_card() {
    let _gpu = gpu();
    struct Card {
        request: PendingRequest,
        view: PromptView,
        responses: Vec<RequestResponse>,
    }
    for t in [Theme::Light, Theme::Dark] {
        let request = PendingRequest::from_value(&json!({
            "type": "permission_request", "requestId": "r1", "tool": "PreviewStart", "label": "Serveur de dev",
            "input": { "url": "https://www.example.org/app" },
            "preview": { "type": "browser", "url": "https://www.example.org/app" },
            "reason": "Ouvrir example.org dans le navigateur",
            "suggestions": [{ "label": "Oui, et autoriser example.org pour cette session", "rule": "Browser(domain:example.org)", "scope": "session" }]
        }))
        .expect("demande lisible");
        let mut h = builder_in(vec2(860.0, 520.0), t).build_ui_state(
            |ui, s: &mut Card| {
                Frame::new().inner_margin(egui::Margin::symmetric(28, 16)).show(ui, |ui| {
                    if let Some(r) = pending_prompt(ui, &mut s.view, &s.request, &HECTOR_AGENT) {
                        s.responses.push(r);
                    }
                });
            },
            Card { request, view: PromptView::default(), responses: Vec::new() },
        );
        steps(&mut h, 10);
        assert!(has(&h, "Navigateur intégré"));
        assert!(has(&h, "Voulez-vous ouvrir example.org dans le navigateur ?"));
        assert!(has(&h, "Ouvrir dans le navigateur intégré"));
        assert!(has(&h, "https://www.example.org/app"));
        shot(&mut h, &format!("browser-12-permission-preview-url-{}", theme_tag(t)));
        assert!(h.state().responses.is_empty());
    }
}
