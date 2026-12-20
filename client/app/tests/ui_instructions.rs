//! Onglet « Instructions » des réglages, contre le vrai serveur (données jetables) :
//! ajout, titre, texte, portée, ordre, interrupteur, enregistrement puis relecture,
//! suppression, erreur du serveur affichée ; en clair et en sombre.

mod support;

use std::time::{Duration, Instant};

use egui::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use hector_core::{Request, SettingsTab};
use hectorllm::HectorApp;
use serde_json::{Value, json};
use support::*;

const SIZE: egui::Vec2 = egui::vec2(1200.0, 860.0);

fn start(tag: &str, scenario: &str, theme: egui::Theme, before: impl FnOnce(&FixtureServer)) -> (FixtureServer, Harness<'static, HectorApp>) {
    let server = FixtureServer::start(tag, scenario);
    before(&server);
    let mut h = harness_in(&server, SIZE, theme);
    settle(&mut h, "réglages chargés", |h| h.state().shared().is_some_and(|s| s.settings.is_loaded()));
    (server, h)
}

/// Laisse tourner l'interface (réponses du serveur, animations).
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

fn toggled(h: &Harness<'_, HectorApp>, role: Role, label: &str) -> bool {
    h.query_all_by_role_and_label(role, label).any(|n| n.accesskit_node().toggled() == Some(egui::accesskit::Toggled::True))
}

/// Amène l'élément à l'écran, puis clique dessus.
fn click(h: &mut Harness<'_, HectorApp>, role: Role, label: &str) {
    h.query_all_by_role_and_label(role, label).next().unwrap_or_else(|| panic!("« {label} » introuvable")).scroll_to_me();
    pause(h, 300);
    h.get_by_role_and_label(role, label).click();
    h.step();
    h.step();
}

/// Comme [`click`], pour le dernier élément de ce nom (« Hector Code » : onglet de la
/// navigation, puis portée de chaque instruction, dans l'ordre).
fn click_last(h: &mut Harness<'_, HectorApp>, role: Role, label: &str) {
    h.query_all_by_role_and_label(role, label).last().unwrap_or_else(|| panic!("« {label} » introuvable")).scroll_to_me();
    pause(h, 300);
    h.query_all_by_role_and_label(role, label).last().unwrap().click();
    h.step();
    h.step();
}

/// Clique un champ vide puis y tape `text`.
fn type_into(h: &mut Harness<'_, HectorApp>, role: Role, label: &str, text: &str) {
    click(h, role, label);
    h.get_by_role_and_label(role, label).type_text(text);
    h.step();
    h.step();
}

fn value(h: &Harness<'_, HectorApp>, role: Role, label: &str) -> Option<String> {
    h.query_all_by_role_and_label(role, label).next().and_then(|n| n.value())
}

fn open_tab(h: &mut Harness<'_, HectorApp>) {
    h.state_mut().shared_mut().expect("état partagé").request(Request::OpenSettings(SettingsTab::Instructions));
    h.step();
    settle(h, "onglet Instructions", |h| exists(h, Role::Button, "Ajouter une instruction") && toggled(h, Role::Tab, "Instructions"));
}

fn settings_open(h: &Harness<'_, HectorApp>) -> bool {
    exists(h, Role::Tab, "Fournisseurs & modèle")
}

fn saved(server: &FixtureServer) -> Vec<Value> {
    server.api().get("/api/settings").expect("réglages")["customInstructions"].as_array().cloned().unwrap_or_default()
}

#[test]
fn add_save_reread_and_delete() {
    let _gpu = gpu();
    let (server, mut h) = start("instructions_flow", "demo", test_theme(), |_| {});
    open_tab(&mut h);
    assert!(has_text(&h, "Aucune instruction pour l’instant"));
    capture(&mut h, "instructions-00-vide");

    // Deux instructions ; la seconde pour Hector Code seulement, puis remontée.
    click(&mut h, Role::Button, "Ajouter une instruction");
    settle(&mut h, "première instruction", |h| exists(h, Role::TextInput, "Titre de l’instruction 1"));
    type_into(&mut h, Role::TextInput, "Titre de l’instruction 1", "Mon métier");
    type_into(&mut h, Role::MultilineTextInput, "Texte de l’instruction 1", "Je suis infirmière de nuit.");
    click(&mut h, Role::Button, "Ajouter une instruction");
    settle(&mut h, "seconde instruction", |h| exists(h, Role::TextInput, "Titre de l’instruction 2"));
    type_into(&mut h, Role::TextInput, "Titre de l’instruction 2", "Code");
    type_into(&mut h, Role::MultilineTextInput, "Texte de l’instruction 2", "Réponds avec du Rust idiomatique.");
    click_last(&mut h, Role::Tab, "Hector Code");
    click(&mut h, Role::Button, "Monter l’instruction 2");
    settle(&mut h, "ordre changé", |h| value(h, Role::TextInput, "Titre de l’instruction 1").as_deref() == Some("Code"));
    click(&mut h, Role::Switch, "Instruction 2 active");
    settle(&mut h, "désactivée", |h| !toggled(h, Role::Switch, "Instruction 2 active"));
    assert!(toggled(&h, Role::Switch, "Instruction 1 active"));
    pause(&mut h, 200);
    capture(&mut h, "instructions-01-deux");
    assert!(saved(&server).is_empty(), "rien n'est envoyé avant « Enregistrer »");

    click(&mut h, Role::Button, "Enregistrer");
    settle(&mut h, "fenêtre fermée", |h| !settings_open(h));
    let list = saved(&server);
    assert_eq!(list.len(), 2, "{list:?}");
    let id = list[0]["id"].as_str().filter(|s| !s.is_empty()).expect("identifiant complété par le serveur").to_owned();
    assert_eq!(
        (list[0]["title"].as_str(), list[0]["text"].as_str(), list[0]["scope"].as_str(), list[0]["enabled"].as_bool()),
        (Some("Code"), Some("Réponds avec du Rust idiomatique."), Some("code"), Some(true))
    );
    assert_eq!((list[1]["title"].as_str(), list[1]["scope"].as_str(), list[1]["enabled"].as_bool()), (Some("Mon métier"), Some("all"), Some(false)));

    // Relecture.
    open_tab(&mut h);
    settle(&mut h, "instructions relues", |h| value(h, Role::TextInput, "Titre de l’instruction 1").as_deref() == Some("Code"));
    assert_eq!(value(&h, Role::TextInput, "Titre de l’instruction 2").as_deref(), Some("Mon métier"));
    assert!(toggled(&h, Role::Switch, "Instruction 1 active") && !toggled(&h, Role::Switch, "Instruction 2 active"));
    assert!(toggled(&h, Role::Tab, "Hector Code"), "portée relue");
    capture(&mut h, "instructions-02-relu");

    // Suppression.
    click(&mut h, Role::Button, "Supprimer l’instruction 2");
    settle(&mut h, "supprimée", |h| !exists(h, Role::TextInput, "Titre de l’instruction 2"));
    click(&mut h, Role::Button, "Enregistrer");
    settle(&mut h, "fenêtre fermée", |h| !settings_open(h));
    let list = saved(&server);
    assert_eq!(list.len(), 1);
    assert_eq!(list[0]["id"].as_str(), Some(id.as_str()), "identifiant conservé");
    assert_no_panic(&h);
}

#[test]
fn server_error_is_shown() {
    let _gpu = gpu();
    let (server, mut h) = start("instructions_error", "demo+instructions", test_theme(), |_| {});
    open_tab(&mut h);
    click(&mut h, Role::Button, "Ajouter une instruction");
    settle(&mut h, "instruction", |h| exists(h, Role::TextInput, "Titre de l’instruction 1"));
    type_into(&mut h, Role::TextInput, "Titre de l’instruction 1", "Refus attendu");
    type_into(&mut h, Role::MultilineTextInput, "Texte de l’instruction 1", "Texte quelconque.");
    click(&mut h, Role::Button, "Enregistrer");
    settle(&mut h, "erreur affichée", |h| has_text(h, "Instruction 1 : refusée par le serveur de test."));
    assert!(settings_open(&h), "la fenêtre reste ouverte");
    assert_eq!(value(&h, Role::TextInput, "Titre de l’instruction 1").as_deref(), Some("Refus attendu"), "le brouillon est gardé");
    capture(&mut h, "instructions-03-erreur");
    assert!(saved(&server).is_empty());
    assert_no_panic(&h);
}

#[test]
fn dark_instructions() {
    let _gpu = gpu();
    let (_server, mut h) = start("instructions_dark", "demo", egui::Theme::Dark, |server| {
        server
            .api()
            .post(
                "/api/settings",
                &json!({ "customInstructions": [
                    { "title": "Ton", "text": "Réponds brièvement, sans formules de politesse.", "enabled": true, "scope": "all" },
                    { "title": "Projet", "text": "Le site vitrine est en HTML et CSS, sans framework.", "enabled": false, "scope": "chat" }
                ] }),
            )
            .expect("instructions");
    });
    open_tab(&mut h);
    settle(&mut h, "instructions chargées", |h| value(h, Role::TextInput, "Titre de l’instruction 2").as_deref() == Some("Projet"));
    assert!(!toggled(&h, Role::Switch, "Instruction 2 active"));
    pause(&mut h, 200);
    capture(&mut h, "dark-instructions-10-liste");
    click(&mut h, Role::Button, "Ajouter une instruction");
    settle(&mut h, "troisième", |h| exists(h, Role::TextInput, "Titre de l’instruction 3"));
    pause(&mut h, 200);
    capture(&mut h, "dark-instructions-11-ajout");
    assert_no_panic(&h);
}
