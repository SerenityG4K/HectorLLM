//! Connecteurs, contre le vrai serveur (données jetables) et un faux service MCP protégé
//! par OAuth 2.1 (complément `connectors` du serveur de test) : ajout d'un connecteur
//! personnalisé, connexion du compte (le « navigateur » est joué par le serveur de test),
//! outils et autorisations ; demande d'accord dans le chat (autoriser, refuser) ; menu
//! des outils du chat ; galerie en thème clair et en thème sombre.

mod support;

use std::time::{Duration, Instant};

use egui::{Key, Modifiers, Role};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use hector_core::{JsonExt, Request, SettingsTab};
use hectorllm::HectorApp;
use serde_json::{Value, json};
use support::*;

const SIZE: egui::Vec2 = egui::vec2(1280.0, 900.0);

fn pause(h: &mut Harness<'_, HectorApp>, ms: u64) {
    let until = Instant::now() + Duration::from_millis(ms);
    while Instant::now() < until {
        h.step();
        std::thread::sleep(Duration::from_millis(15));
    }
}

fn exists(h: &Harness<'_, HectorApp>, role: Role, label: &str) -> bool {
    h.query_all_by_role_and_label(role, label).next().is_some()
}

fn click(h: &mut Harness<'_, HectorApp>, role: Role, label: &str) {
    h.query_all_by_role_and_label(role, label).next().unwrap_or_else(|| panic!("« {label} » introuvable")).scroll_to_me();
    pause(h, 200);
    h.get_by_role_and_label(role, label).click();
    h.step();
    h.step();
}

fn fill(h: &mut Harness<'_, HectorApp>, label: &str, text: &str) {
    // Le champ, pas son étiquette (même texte) ; un secret a le rôle d'un mot de passe.
    let role = if h.query_all_by_role_and_label(Role::PasswordInput, label).next().is_some() { Role::PasswordInput } else { Role::TextInput };
    h.query_all_by_role_and_label(role, label).next().unwrap_or_else(|| panic!("champ « {label} » introuvable")).scroll_to_me();
    pause(h, 150);
    h.get_by_role_and_label(role, label).focus();
    h.step();
    h.key_combination_modifiers(Modifiers::COMMAND, &[Key::A]);
    h.step();
    h.get_by_role_and_label(role, label).type_text(text);
    h.step();
    h.step();
}

fn send(h: &mut Harness<'_, HectorApp>, text: &str) {
    h.get_by_label("Votre message").focus();
    h.step();
    h.get_by_label("Votre message").type_text(text);
    h.step();
    h.key_press(Key::Enter);
    h.step();
}

fn open_settings(h: &mut Harness<'_, HectorApp>, tab: SettingsTab) {
    h.state_mut().shared_mut().expect("état partagé").request(Request::OpenSettings(tab));
    h.step();
}

fn service_url(server: &FixtureServer) -> String {
    server.api().get("/fake/oauth/url").expect("adresse du faux service").str_of("url").to_owned()
}

fn stats(server: &FixtureServer) -> Value {
    server.api().get("/fake/oauth/stats").expect("statistiques du faux service")
}

fn connector(server: &FixtureServer, id: &str) -> Value {
    server.api().get(&format!("/api/connectors/{id}")).expect("connecteur")["connector"].clone()
}

/// Crée le connecteur « Wiki » et connecte son compte par l'API (avant l'interface).
fn connected_wiki(server: &FixtureServer) {
    let api = server.api();
    api.post("/api/connectors", &json!({ "name": "Wiki", "url": service_url(server) })).expect("création");
    let started = api.post("/api/connectors/wiki/connect", &json!({})).expect("connexion");
    assert!(started.opt_str("authorizationUrl").is_some(), "adresse d'autorisation attendue : {started}");
    assert_eq!(api.post("/fake/oauth/browser", &json!({})).expect("navigateur simulé").i64_of("status"), Some(200));
    let deadline = Instant::now() + Duration::from_secs(20);
    while connector(server, "wiki").str_of("status") != "connected" {
        assert!(Instant::now() < deadline, "connecteur jamais connecté : {}", connector(server, "wiki"));
        let _ = api.get("/api/connectors/wiki?probe=1");
        std::thread::sleep(Duration::from_millis(200));
    }
}

#[test]
fn add_connector_sign_in_and_tool_permissions() {
    let _gpu = gpu();
    let server = FixtureServer::start("connectors_tab", "demo+connectors");
    let url = service_url(&server);
    let mut h = harness(&server, SIZE);
    settle(&mut h, "chat chargé", |h| has_text(h, "Question rapide"));

    open_settings(&mut h, SettingsTab::Connectors);
    settle(&mut h, "onglet des connecteurs", |h| exists(h, Role::Tab, "Connecteurs") && has_text(h, "Aucun connecteur"));
    capture(&mut h, "connectors-01-vide");

    // Ajout : catalogue, puis connecteur personnalisé.
    click(&mut h, Role::Button, "Ajouter un connecteur");
    settle(&mut h, "catalogue", |h| exists(h, Role::RadioButton, "Notion") && exists(h, Role::RadioButton, "Connecteur personnalisé"));
    capture(&mut h, "connectors-02-catalogue");
    fill(&mut h, "Rechercher un service", "ticket");
    settle(&mut h, "recherche dans le catalogue", |h| exists(h, Role::RadioButton, "Linear") && !exists(h, Role::RadioButton, "Notion"));
    click(&mut h, Role::RadioButton, "Connecteur personnalisé");
    settle(&mut h, "formulaire", |h| exists(h, Role::Button, "Ajouter et connecter"));
    // Erreur locale : adresse manquante.
    fill(&mut h, "Nom du connecteur", "Wiki");
    click(&mut h, Role::Button, "Ajouter et connecter");
    settle(&mut h, "erreur d'adresse", |h| has_text(h, "Adresse invalide"));
    fill(&mut h, "Adresse du serveur MCP", &url);
    capture(&mut h, "connectors-03-formulaire");
    click(&mut h, Role::Button, "Ajouter et connecter");

    // Le compte se connecte dans le navigateur : l'onglet attend son retour.
    settle(&mut h, "attente du navigateur", |h| has_text(h, "Terminez la connexion dans votre navigateur ; cette fiche se mettra à jour toute seule."));
    assert_eq!(connector(&server, "wiki")["auth"]["pending"], json!(true));
    capture(&mut h, "connectors-04-attente");
    assert_eq!(stats(&server).i64_of("registrations"), Some(1), "client enregistré à la demande");
    assert_eq!(server.api().post("/fake/oauth/browser", &json!({})).unwrap().i64_of("status"), Some(200));
    settle(&mut h, "connecté", |h| has_text(h, "« Wiki » est connecté.") && has_text(h, "3 outils"));
    capture(&mut h, "connectors-05-connecte");

    // Outils et autorisations.
    click(&mut h, Role::Button, "Outils et autorisations");
    settle(&mut h, "outils", |h| has_text(h, "delete_page") && has_text(h, "destructif"));
    capture(&mut h, "connectors-06-outils");
    // Troisième outil (delete_page) : « Jamais ».
    let jamais: Vec<_> = h.query_all_by_role_and_label(Role::Tab, "Jamais").collect();
    assert_eq!(jamais.len(), 3, "un choix par outil");
    jamais[2].click();
    h.step();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let tools = server.api().get("/api/connectors/wiki/tools").unwrap();
        let del = tools.arr_of("tools").iter().find(|t| t.str_of("name") == "delete_page").cloned().unwrap();
        if del.str_of("policy") == "deny" {
            assert!(del.bool_of("custom"));
            break;
        }
        assert!(Instant::now() < deadline, "politique non enregistrée : {del}");
        pause(&mut h, 100);
    }
    // Catégorie « qui modifient » : toujours autoriser.
    click(&mut h, Role::ComboBox, "Demander à chaque fois");
    settle(&mut h, "options de politique", |h| exists(h, Role::MenuItemCheckBox, "Toujours autoriser"));
    h.get_by_role_and_label(Role::MenuItemCheckBox, "Toujours autoriser").click();
    h.step();
    let deadline = Instant::now() + Duration::from_secs(10);
    while connector(&server, "wiki").str_of("writePolicy") != "allow" {
        assert!(Instant::now() < deadline, "politique de catégorie non enregistrée");
        pause(&mut h, 100);
    }

    // Disponibilité : plus dans Hector Code.
    click(&mut h, Role::CheckBox, "Hector Code");
    let deadline = Instant::now() + Duration::from_secs(10);
    while connector(&server, "wiki")["code"] != json!(false) {
        assert!(Instant::now() < deadline, "disponibilité non enregistrée");
        pause(&mut h, 100);
    }

    // Déconnexion du compte.
    click(&mut h, Role::Button, "Déconnecter");
    settle(&mut h, "compte déconnecté", |h| has_text(h, "Le compte de « Wiki » est déconnecté de HectorLLM."));
    assert_eq!(connector(&server, "wiki")["auth"]["tokens"], json!(false));

    // Retrait (avec confirmation).
    click(&mut h, Role::Button, "Retirer Wiki");
    settle(&mut h, "confirmation", |h| has_text(h, "Retirer « Wiki » ?"));
    click(&mut h, Role::Button, "Retirer");
    settle(&mut h, "retiré", |h| has_text(h, "« Wiki » a été retiré."));
    assert!(server.api().get("/api/connectors").unwrap().arr_of("connectors").is_empty());
    assert_no_panic(&h);
}

#[test]
fn chat_asks_before_running_a_connector_tool() {
    let _gpu = gpu();
    for theme in [egui::Theme::Light, egui::Theme::Dark] {
        let suffix = if theme == egui::Theme::Dark { "-sombre" } else { "" };
        let server = FixtureServer::start(&format!("connectors_chat{suffix}"), "demo+connectors");
        connected_wiki(&server);
        let mut h = harness_in(&server, SIZE, theme);
        settle(&mut h, "chat chargé", |h| has_text(h, "Question rapide"));

        // Menu des outils : le connecteur y figure.
        click(&mut h, Role::Button, "Outils activés");
        settle(&mut h, "menu des outils", |h| exists(h, Role::Switch, "Wiki"));
        capture(&mut h, &format!("connectors-07-menu{suffix}"));
        h.key_press(Key::Escape);
        h.step();
        pause(&mut h, 200);

        // Demande d'accord, puis « Autoriser une fois ».
        send(&mut h, "Crée une page wiki pour le projet");
        settle(&mut h, "demande d'accord", |h| exists(h, Role::Button, "Autoriser une fois") && has_text(h, "Hector veut utiliser « create_page » (Wiki)"));
        assert!(has_text(&h, "Plan du projet"), "paramètres de l'appel affichés");
        assert!(stats(&server).arr_of("calls").is_empty(), "rien n'est exécuté avant l'accord");
        capture(&mut h, &format!("connectors-08-demande{suffix}"));
        click(&mut h, Role::Button, "Autoriser une fois");
        settle(&mut h, "outil exécuté", |h| has_text(h, "Résultat du connecteur : Page « Plan du projet » créée.") && exists(h, Role::Button, "Envoyer"));
        capture(&mut h, &format!("connectors-09-autorise{suffix}"));
        assert_eq!(stats(&server).arr_of("calls").len(), 1);

        if theme == egui::Theme::Light {
            // Refus : l'outil n'est pas exécuté, le modèle reçoit le refus.
            send(&mut h, "Encore une page wiki");
            settle(&mut h, "nouvelle demande", |h| exists(h, Role::Button, "Refuser"));
            click(&mut h, Role::Button, "Refuser");
            settle(&mut h, "refus transmis", |h| has_text(h, "Appel refusé par l’utilisateur") && exists(h, Role::Button, "Envoyer"));
            assert_eq!(stats(&server).arr_of("calls").len(), 1, "toujours un seul appel exécuté");

            // Menu : désactiver le connecteur pour le chat.
            click(&mut h, Role::Button, "Outils activés");
            settle(&mut h, "menu des outils", |h| exists(h, Role::Switch, "Wiki"));
            h.get_by_role_and_label(Role::Switch, "Wiki").click();
            h.step();
            let deadline = Instant::now() + Duration::from_secs(10);
            while connector(&server, "wiki")["chat"] != json!(false) {
                assert!(Instant::now() < deadline, "disponibilité du chat non enregistrée");
                pause(&mut h, 100);
            }
        }
        assert_no_panic(&h);
    }
}

#[test]
fn one_click_catalog_and_google_access() {
    let _gpu = gpu();
    let server = FixtureServer::start("connectors_oneclick", "demo+connectors");
    let mut h = harness(&server, SIZE);
    settle(&mut h, "chat chargé", |h| has_text(h, "Question rapide"));
    open_settings(&mut h, SettingsTab::Connectors);
    settle(&mut h, "onglet des connecteurs", |h| has_text(h, "Aucun connecteur"));

    // Un clic : le service est ajouté, sa page de connexion s'ouvre, la fiche attend.
    click(&mut h, Role::Button, "Ajouter un connecteur");
    settle(&mut h, "catalogue", |h| exists(h, Role::RadioButton, "Wiki de test") && has_text(h, "Un clic sur un service"));
    click(&mut h, Role::RadioButton, "Wiki de test");
    settle(&mut h, "attente du navigateur", |h| !exists(h, Role::RadioButton, "Wiki de test") && has_text(h, "Terminez la connexion dans votre navigateur ; cette fiche se mettra à jour toute seule."));
    assert_eq!(server.api().post("/fake/oauth/browser", &json!({})).unwrap().i64_of("status"), Some(200));
    settle(&mut h, "connecté", |h| has_text(h, "« Wiki de test » est connecté.") && has_text(h, "3 outils"));
    capture(&mut h, "connectors-10-un-clic");

    // Service Google sans accès : la fenêtre propose de le configurer, puis reprend.
    click(&mut h, Role::Button, "Ajouter un connecteur");
    settle(&mut h, "catalogue", |h| exists(h, Role::RadioButton, "Gmail de test"));
    click(&mut h, Role::RadioButton, "Gmail de test");
    settle(&mut h, "accès Google", |h| exists(h, Role::Button, "Enregistrer et connecter Gmail de test") && exists(h, Role::Button, "Ouvrir la configuration Google"));
    assert_eq!(server.api().get("/api/connectors").unwrap().arr_of("connectors").len(), 1, "rien n'est créé sans accès Google");
    capture(&mut h, "connectors-11-acces-google");
    // Erreur locale : identifiant qui n'est pas un client Google.
    fill(&mut h, "Identifiant du client Google", "pas-un-client");
    click(&mut h, Role::Button, "Enregistrer et connecter Gmail de test");
    settle(&mut h, "erreur d'identifiant", |h| has_text(h, "Identifiant client invalide"));
    fill(&mut h, "Identifiant du client Google", "999-test.apps.googleusercontent.com");
    fill(&mut h, "Secret du client Google", "GOCSPX-test");
    click(&mut h, Role::Button, "Enregistrer et connecter Gmail de test");
    settle(&mut h, "attente du navigateur (Google)", |h| !exists(h, Role::Button, "Enregistrer et connecter Gmail de test") && has_text(h, "Terminez la connexion dans votre navigateur ; cette fiche se mettra à jour toute seule."));
    let g = server.api().get("/api/connectors").unwrap();
    assert_eq!(g["apps"]["google"]["clientSecret"], json!("••••test"), "secret masqué");
    let gmail = g.arr_of("connectors").iter().find(|c| c.str_of("name") == "Gmail de test").cloned().expect("connecteur créé");
    assert_eq!(gmail.str_of("status"), "needs_auth", "liste publique, appels réservés : compte à connecter");
    assert_eq!(server.api().post("/fake/oauth/browser", &json!({})).unwrap().i64_of("status"), Some(200));
    let stats = server.api().get("/fake/oauth/stats?google=1").unwrap();
    assert_eq!(stats["lastAuthorize"]["clientId"], json!("999-test.apps.googleusercontent.com"));
    assert_eq!(stats.i64_of("registrations"), Some(0));
    settle(&mut h, "Gmail de test connecté", |h| has_text(h, "« Gmail de test » est connecté.") && has_text(h, "Accès Google configuré"));
    capture(&mut h, "connectors-12-google-connecte");
    assert_no_panic(&h);
}

#[test]
fn chat_adds_a_connector_with_approval_and_sign_in() {
    let _gpu = gpu();
    let server = FixtureServer::start("connectors_ai_add", "demo+connectors");
    let mut h = harness(&server, SIZE);
    settle(&mut h, "chat chargé", |h| has_text(h, "Question rapide"));

    // Hector propose le connecteur : carte d'accord (adresse, disponibilité, raison).
    send(&mut h, "Ajoute le wiki de l'équipe");
    settle(&mut h, "demande d'ajout", |h| exists(h, Role::Button, "Ajouter") && has_text(h, "Hector veut ajouter le connecteur « Wiki IA »"));
    assert!(has_text(&h, "Chat et Hector Code"), "disponibilité affichée");
    assert!(has_text(&h, "« Pour lire et créer vos pages. »"), "raison affichée");
    assert!(!exists(&h, Role::Button, "Toujours autoriser"), "pas de « toujours » pour un connecteur");
    assert!(server.api().get("/api/connectors").unwrap().arr_of("connectors").is_empty(), "rien n'est créé avant l'accord");
    capture(&mut h, "connectors-13-ia-demande");

    // Accord : la connexion du compte attend le navigateur.
    click(&mut h, Role::Button, "Ajouter");
    settle(&mut h, "connexion du compte", |h| has_text(h, "Connectez votre compte Wiki IA") && exists(h, Role::Button, "Rouvrir la page de connexion"));
    capture(&mut h, "connectors-14-ia-connexion");
    assert_eq!(server.api().post("/fake/oauth/browser", &json!({})).unwrap().i64_of("status"), Some(200));
    settle(&mut h, "connecteur prêt", |h| has_text(h, "Connecteur : Connected (the user signed in): 3 tools") && exists(h, Role::Button, "Envoyer"));
    capture(&mut h, "connectors-15-ia-connecte");
    let c = connector(&server, "wiki-ia");
    assert_eq!(c.str_of("status"), "connected");
    assert_no_panic(&h);
}

