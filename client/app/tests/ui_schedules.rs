//! Menu rapide des outils et tâches planifiées du chat, contre le vrai serveur
//! (données jetables) et le faux fournisseur compatible OpenAI : interrupteurs
//! appliqués aussitôt, avertissement d'un moteur de recherche incomplet, création
//! (erreurs locales et du serveur), liste, exécution avec notification, ouverture
//! de la conversation, modification, pause et suppression d'une tâche ; galerie en
//! thème clair et en thème sombre.

mod support;

use std::time::{Duration, Instant};

use egui::{Key, Modifiers, Role};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use hector_core::JsonExt;
use hectorllm::HectorApp;
use serde_json::{Value, json};
use support::*;

const SIZE: egui::Vec2 = egui::vec2(1280.0, 860.0);

fn open_in(tag: &str, scenario: &str, theme: egui::Theme, before: impl FnOnce(&FixtureServer)) -> (FixtureServer, Harness<'static, HectorApp>) {
    let server = FixtureServer::start(tag, scenario);
    before(&server);
    let mut h = harness_in(&server, SIZE, theme);
    settle(&mut h, "chat chargé", |h| has_text(h, "Question rapide") && has_text(h, "15 h"));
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

/// Amène l'élément à l'écran, puis clique dessus.
fn click(h: &mut Harness<'_, HectorApp>, role: Role, label: &str) {
    h.query_all_by_role_and_label(role, label).next().unwrap_or_else(|| panic!("« {label} » introuvable")).scroll_to_me();
    pause(h, 250);
    h.get_by_role_and_label(role, label).click();
    h.step();
    h.step();
}

/// Clique le dernier élément de ce nom : celui de la fenêtre au premier plan
/// (« Fermer » : croix de l'en-tête et bouton du pied ; « Supprimer » : fiche et
/// confirmation). Les fenêtres modales sont dessinées après ce qu'elles recouvrent.
fn click_last(h: &mut Harness<'_, HectorApp>, role: Role, label: &str) {
    h.query_all_by_role_and_label(role, label).last().unwrap_or_else(|| panic!("« {label} » introuvable")).click();
    h.step();
    h.step();
}

/// Remplace le contenu d'un champ.
fn fill(h: &mut Harness<'_, HectorApp>, role: Role, label: &str, text: &str) {
    click(h, role, label);
    h.key_combination_modifiers(Modifiers::COMMAND, &[Key::A]);
    h.step();
    h.get_by_role_and_label(role, label).type_text(text);
    h.step();
    h.step();
}

/// Choisit une option d'une liste déroulante.
fn choose(h: &mut Harness<'_, HectorApp>, combo: &str, option: &str) {
    click(h, Role::ComboBox, combo);
    settle(h, "options", |h| exists(h, Role::MenuItemCheckBox, option));
    h.get_by_role_and_label(Role::MenuItemCheckBox, option).click();
    h.step();
    settle(h, "choix fait", |h| exists(h, Role::ComboBox, option));
}

fn is_on(h: &Harness<'_, HectorApp>, label: &str) -> bool {
    h.query_all_by_role_and_label(Role::Switch, label).next().is_some_and(|n| n.accesskit_node().toggled() == Some(egui::accesskit::Toggled::True))
}

fn tools(server: &FixtureServer) -> Value {
    server.api().get("/api/settings").expect("réglages")["tools"].clone()
}

fn schedules(server: &FixtureServer) -> Vec<Value> {
    server.api().get("/api/schedules").expect("tâches").arr_of("schedules").to_vec()
}

/// Attend la fin des exécutions d'une tâche lancée par l'API.
fn wait_runs(server: &FixtureServer, count: usize) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while server.api().get("/api/schedules/runs?since=0").expect("exécutions").arr_of("runs").len() < count {
        assert!(Instant::now() < deadline, "exécution jamais terminée");
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn tools_menu_switches_apply_at_once() {
    let _gpu = gpu();
    let (server, mut h) = open_in("tools_menu", "demo", test_theme(), |_| {});
    assert!(exists(&h, Role::Button, "Outils"), "outils éteints au départ");
    click(&mut h, Role::Button, "Outils");
    settle(&mut h, "menu des outils", |h| exists(h, Role::Switch, "Recherche web") && exists(h, Role::MenuItem, "Tous les réglages des outils…"));
    for s in ["Outils", "Lecture de pages web", "Recherche approfondie", "Tâches planifiées", "Fichiers", "Widgets", "Météo", "Lieux", "Sport"] {
        assert!(exists(&h, Role::Switch, s), "interrupteur « {s} »");
    }
    assert!(is_on(&h, "Tâches planifiées") && is_on(&h, "Fichiers"), "valeurs par défaut du serveur");
    assert!(!is_on(&h, "Outils"));
    capture(&mut h, "tools-00-menu");

    // Allumer la recherche web allume aussi les appels d'outils, aussitôt enregistrés.
    h.get_by_role_and_label(Role::Switch, "Recherche web").click();
    settle(&mut h, "recherche web enregistrée", |_| {
        let t = tools(&server);
        t["webSearch"] == json!(true) && t["enabled"] == json!(true)
    });
    settle(&mut h, "bouton à jour", |h| exists(h, Role::Button, "Web activé") && is_on(h, "Outils") && is_on(h, "Recherche web"));
    assert!(exists(&h, Role::Switch, "Météo"), "le menu reste ouvert");
    capture(&mut h, "tools-01-web-active");

    h.get_by_role_and_label(Role::Switch, "Météo").click();
    settle(&mut h, "météo enregistrée", |_| tools(&server)["weather"] == json!(true));
    h.get_by_role_and_label(Role::Switch, "Tâches planifiées").click();
    settle(&mut h, "tâches planifiées éteintes", |_| tools(&server)["schedules"] == json!(false));
    h.get_by_role_and_label(Role::Switch, "Recherche web").click();
    settle(&mut h, "web éteint", |h| exists(h, Role::Button, "Outils activés"));
    // L'interrupteur général seul.
    h.get_by_role_and_label(Role::Switch, "Outils").click();
    settle(&mut h, "outils éteints", |_| tools(&server)["enabled"] == json!(false));
    let t = tools(&server);
    assert_eq!((t["weather"].as_bool(), t["webSearch"].as_bool()), (Some(true), Some(false)), "les autres réglages sont gardés");
    settle(&mut h, "bouton « Outils »", |h| exists(h, Role::Button, "Outils"));

    // Lien vers l'onglet complet.
    h.get_by_role_and_label(Role::MenuItem, "Tous les réglages des outils…").click();
    settle(&mut h, "onglet des outils", |h| {
        h.query_all_by_role_and_label(Role::Tab, "Outils du chat").next().is_some_and(|t| t.accesskit_node().toggled() == Some(egui::accesskit::Toggled::True))
    });
    assert!(has_text(&h, "Tâches planifiées"), "l'onglet a aussi l'interrupteur des tâches planifiées");
    assert_no_panic(&h);
}

#[test]
fn schedules_create_run_edit_delete() {
    let _gpu = gpu();
    let (server, mut h) = open_in("schedules_flow", "demo", test_theme(), |_| {});
    click(&mut h, Role::Button, "Tâches planifiées");
    settle(&mut h, "liste vide", |h| has_text(h, "Aucune tâche planifiée"));
    capture(&mut h, "schedules-10-vide");

    // Formulaire : erreur locale, puis erreur du serveur (date passée).
    click(&mut h, Role::Button, "Nouvelle tâche");
    settle(&mut h, "formulaire", |h| exists(h, Role::TextInput, "Titre de la tâche") && exists(h, Role::Button, "Créer la tâche"));
    click(&mut h, Role::Button, "Créer la tâche");
    settle(&mut h, "titre manquant", |h| has_text(h, "Titre manquant."));
    fill(&mut h, Role::TextInput, "Titre de la tâche", "Revue tech");
    fill(&mut h, Role::MultilineTextInput, "Consigne", "Résume l’actualité tech du jour.");
    choose(&mut h, "Tous les jours", "Une fois");
    settle(&mut h, "champ de date", |h| exists(h, Role::TextInput, "Date"));
    fill(&mut h, Role::TextInput, "Date", "2020-01-01");
    click(&mut h, Role::Button, "Créer la tâche");
    settle(&mut h, "date refusée par le serveur", |h| has_text(h, "Cette date est déjà passée"));
    capture(&mut h, "schedules-11-erreur-serveur");
    assert!(schedules(&server).is_empty());

    // Tous les jours à 7 h 30, dans une nouvelle conversation, modèle par défaut.
    choose(&mut h, "Une fois", "Tous les jours");
    fill(&mut h, Role::TextInput, "Heure", "7h30");
    assert!(has_text(&h, "Modèle par défaut du chat"));
    capture(&mut h, "schedules-12-formulaire");
    click(&mut h, Role::Button, "Créer la tâche");
    settle(&mut h, "tâche créée", |h| has_text(h, "Tous les jours à 7 h 30") && exists(h, Role::Button, "Exécuter « Revue tech » maintenant"));
    let list = schedules(&server);
    assert_eq!(list.len(), 1);
    assert_eq!((list[0].str_of("cron"), list[0].str_of("target"), list[0]["enabled"].as_bool()), ("30 7 * * *", "new", Some(true)));
    assert!(has_text(&h, "Jamais exécutée"));
    capture(&mut h, "schedules-13-liste");

    // Exécuter maintenant : notification, dernier résultat, lien vers la conversation.
    click(&mut h, Role::Button, "Exécuter « Revue tech » maintenant");
    settle(&mut h, "exécution terminée", |h| has_text(h, "Tâche « Revue tech » terminée") && has_text(h, ": réussie"));
    assert!(exists(&h, Role::Link, "Ouvrir la conversation de « Revue tech »"));
    capture(&mut h, "schedules-14-execution");
    click(&mut h, Role::Link, "Ouvrir la conversation de « Revue tech »");
    settle(&mut h, "conversation de la tâche", |h| !exists(h, Role::Button, "Nouvelle tâche") && has_text(h, "Ceci est une réponse du modèle de test."));
    assert!(has_text(&h, "Résume l’actualité tech du jour."), "la consigne envoyée comme message");
    assert!(h.query_all_by_label_contains("Revue tech · ").next().is_some(), "conversation datée dans la barre latérale");
    assert!(exists(&h, Role::Link, "Ouvrir la conversation de la tâche « Revue tech »"), "encart dans la barre latérale");
    capture(&mut h, "schedules-15-conversation");
    // L'encart se masque.
    click(&mut h, Role::Button, "Masquer la notification « Revue tech »");
    settle(&mut h, "encart masqué", |h| !exists(h, Role::Link, "Ouvrir la conversation de la tâche « Revue tech »"));

    // Modifier : formulaire prérempli, fréquence hebdomadaire.
    click(&mut h, Role::Button, "Tâches planifiées");
    settle(&mut h, "liste", |h| exists(h, Role::Button, "Modifier « Revue tech »"));
    click(&mut h, Role::Button, "Modifier « Revue tech »");
    settle(&mut h, "formulaire prérempli", |h| exists(h, Role::Button, "Enregistrer") && exists(h, Role::TextInput, "Heure"));
    assert_eq!(h.get_by_role_and_label(Role::TextInput, "Heure").value().as_deref(), Some("07:30"));
    assert_eq!(h.get_by_role_and_label(Role::TextInput, "Titre de la tâche").value().as_deref(), Some("Revue tech"));
    choose(&mut h, "Tous les jours", "Chaque semaine");
    let day = ["Lundi", "Mardi", "Mercredi", "Jeudi", "Vendredi", "Samedi", "Dimanche"].into_iter().find(|d| exists(&h, Role::ComboBox, d)).expect("jour proposé");
    if day != "Mercredi" {
        choose(&mut h, day, "Mercredi");
    }
    click(&mut h, Role::RadioButton, "Toujours la même conversation");
    capture(&mut h, "schedules-16-modification");
    click(&mut h, Role::Button, "Enregistrer");
    settle(&mut h, "tâche modifiée", |h| has_text(h, "Tous les mercredis à 7 h 30"));
    let s = &schedules(&server)[0];
    assert_eq!((s.str_of("cron"), s.str_of("target")), ("30 7 * * 3", "same"));

    // Pause.
    click(&mut h, Role::Switch, "Activer « Revue tech »");
    settle(&mut h, "en pause", |_| schedules(&server)[0]["enabled"] == json!(false));
    settle(&mut h, "affichée en pause", |h| has_text(h, "En pause"));

    // Supprimer (avec confirmation).
    click(&mut h, Role::Button, "Supprimer « Revue tech »");
    settle(&mut h, "confirmation", |h| has_text(h, "La tâche « Revue tech » sera supprimée") && exists(h, Role::Button, "Supprimer"));
    capture(&mut h, "schedules-17-suppression");
    click_last(&mut h, Role::Button, "Supprimer");
    settle(&mut h, "tâche supprimée", |h| has_text(h, "Aucune tâche planifiée"));
    assert!(schedules(&server).is_empty());
    click_last(&mut h, Role::Button, "Fermer");
    settle(&mut h, "fenêtre fermée", |h| !has_text(h, "Aucune tâche planifiée"));
    assert_no_panic(&h);
}

/// Deux tâches déjà exécutées (une réussie, une en échec), moteur de recherche
/// incomplet : liste, échec signalé, formulaire et menu des outils.
fn gallery(theme: egui::Theme, prefix: &str) {
    let _gpu = gpu();
    let (_server, mut h) = open_in(&format!("schedules_gallery_{prefix}"), "demo", theme, |server| {
        let api = server.api();
        api.post("/api/settings", &json!({ "tools": { "enabled": true, "webSearch": true, "webFetch": true, "searchProvider": "brave" } })).expect("réglages");
        let ok = api.post("/api/schedules", &json!({ "title": "Revue tech", "prompt": "Résume l’actualité tech du jour.", "frequency": "weekdays", "time": "08:00" })).expect("tâche");
        api.post("/api/schedules", &json!({ "title": "Météo du week-end", "prompt": "Quel temps fera-t-il samedi ?", "frequency": "weekly", "weekday": "vendredi", "time": "18:00", "target": "same", "providerId": "fantome", "model": "inconnu" }))
            .expect("tâche");
        api.post(&format!("/api/schedules/{}/run", ok.str_of("id")), &json!({})).expect("exécution");
        wait_runs(server, 1);
    });
    let name = |n: &str| format!("{prefix}{n}");

    // Menu des outils : web actif, moteur incomplet.
    click(&mut h, Role::Button, "Web activé");
    settle(&mut h, "avertissement", |h| has_text(h, "Brave Search API : clé d’API manquante."));
    capture(&mut h, &name("tools-02-moteur-incomplet"));
    h.get_by_role_and_label(Role::Link, "Compléter dans les réglages").click();
    settle(&mut h, "onglet des outils", |h| has_text(h, "Clé d’abonnement Brave") || has_text(h, "CLÉ D’ABONNEMENT BRAVE"));
    capture(&mut h, &name("tools-03-reglages"));
    click(&mut h, Role::Button, "Annuler");
    settle(&mut h, "réglages fermés", |h| !exists(h, Role::Tab, "Outils du chat"));

    // Liste : une réussie, une jamais exécutée ; l'échec arrive par notification.
    click(&mut h, Role::Button, "Tâches planifiées");
    settle(&mut h, "liste", |h| has_text(h, "Du lundi au vendredi à 8 h") && has_text(h, "Tous les vendredis à 18 h"));
    click(&mut h, Role::Button, "Exécuter « Météo du week-end » maintenant");
    settle(&mut h, "échec signalé", |h| has_text(h, "Tâche « Météo du week-end » en échec") && has_text(h, ": en échec"));
    pause(&mut h, 300);
    capture(&mut h, &name("schedules-20-liste"));
    click(&mut h, Role::Button, "Modifier « Météo du week-end »");
    settle(&mut h, "formulaire", |h| exists(h, Role::TextInput, "Heure") && has_text(h, "Toujours la même conversation"));
    assert_eq!(h.get_by_role_and_label(Role::TextInput, "Heure").value().as_deref(), Some("18:00"));
    assert!(exists(&h, Role::ComboBox, "Vendredi"), "jour relu de l'expression cron");
    assert!(exists(&h, Role::ComboBox, "fantome (introuvable)"), "fournisseur disparu signalé");
    capture(&mut h, &name("schedules-21-formulaire"));
    click(&mut h, Role::Button, "Annuler");
    settle(&mut h, "liste", |h| exists(h, Role::Button, "Nouvelle tâche"));
    click_last(&mut h, Role::Button, "Fermer");
    settle(&mut h, "fenêtre fermée", |h| !exists(h, Role::Button, "Nouvelle tâche"));
    pause(&mut h, 300);
    capture(&mut h, &name("schedules-22-notification"));
    assert!(has_text(&h, "Tâche « Météo du week-end » en échec"), "encart d'échec dans la barre latérale");
    assert_no_panic(&h);
}

#[test]
fn gallery_light() {
    gallery(egui::Theme::Light, "");
}

#[test]
fn gallery_dark() {
    gallery(egui::Theme::Dark, "dark-");
}
