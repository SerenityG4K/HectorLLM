//! Exécution de code dans le chat contre le vrai serveur (scénario `demo+runcode`) : le faux
//! modèle appelle `run_code`, que le serveur exécute vraiment dans son bac à sable.
//!  - un CSV déposé sur la fenêtre est lu par le code ; un premier essai échoue (l'encart dit
//!    la ligne et l'erreur, ce qui était imprimé), le second réussit : sortie, résultat, durée,
//!    code replié que l'on déplie, fichier produit proposé au téléchargement ;
//!  - du Python est refusé, en français pour l'utilisateur ; un code qui épuise sa mémoire est
//!    arrêté, et le dit ;
//!  - dans une fenêtre de 720 px, l'encart ouvert tient dans la largeur ;
//!  - l'interrupteur « Exécution de code » des réglages retire l'outil.
//!
//! `HECTOR_CAPTURE=<dossier> cargo test -p hectorllm --test ui_run_code`

mod support;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use egui::Key;
use egui::accesskit::{Role, Toggled};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use hector_core::JsonExt;
use hectorllm::HectorApp;
use serde_json::json;
use support::*;

const SIZE: egui::Vec2 = egui::vec2(1280.0, 900.0);
const FAILED: &str = "Exécution de code — Échec";
const DONE: &str = "Exécution de code — Terminé";

/// Fichier déposé sur la fenêtre (comme depuis l'explorateur).
#[derive(Debug)]
struct Dropped(PathBuf);

impl egui::DroppedFile for Dropped {
    fn path(&self) -> &Path {
        &self.0
    }

    fn bytes(&self) -> Result<Vec<u8>, String> {
        std::fs::read(&self.0).map_err(|e| e.to_string())
    }
}

/// Supprime les fichiers jetables à la fin du test.
struct Cleanup(PathBuf);

impl Drop for Cleanup {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn exists(h: &Harness<'_, HectorApp>, label: &str) -> bool {
    h.query_all_by_label(label).next().is_some()
}

fn click(h: &mut Harness<'_, HectorApp>, label: &str) {
    h.query_all_by_label(label).next().unwrap_or_else(|| panic!("« {label} » introuvable")).scroll_to_me();
    for _ in 0..4 {
        h.step();
    }
    h.query_all_by_label(label).next().unwrap().click();
    for _ in 0..SETTLE_STEPS {
        h.step();
    }
}

fn send(h: &mut Harness<'_, HectorApp>, message: &str) {
    h.get_by_label("Votre message").focus();
    h.step();
    h.get_by_label("Votre message").type_text(message);
    h.step();
    h.key_press(Key::Enter);
    h.step();
}

#[test]
fn code_runs_in_the_chat() {
    let _gpu = gpu();
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("run_code_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let _cleanup = Cleanup(dir.clone());
    let csv = dir.join("ventes.csv");
    std::fs::write(&csv, "ville;prix;quantite\nParis;12,50;10\nLyon;30,00;9\nNantes;7,25;12\nParis;5,00;5\nLyon;4,90;5\nNantes;13,00;6\n").unwrap();

    let server = FixtureServer::start("run_code", "demo+runcode");
    let api = server.api();
    let mut h = harness(&server, SIZE);
    settle(&mut h, "mode Chat", |h| exists(h, "Nouvelle discussion") && exists(h, "Votre message"));
    click(&mut h, "Nouvelle discussion");

    // --- Le CSV déposé est lu par le code, qui se trompe puis réussit --------------------------
    h.input_mut().dropped_files.push(Arc::new(Dropped(csv)));
    h.step();
    settle(&mut h, "fichier joint", |h| exists(h, "Retirer ventes.csv"));
    send(&mut h, "Trie les ventes par ville");
    settle(&mut h, "réponse du modèle", |h| exists(h, FAILED) && exists(h, DONE) && has_text(h, "Lyon arrive en tête"));
    settle(&mut h, "fichier produit", |h| exists(h, "Télécharger ventes triées.csv"));
    assert!(!has_text(&h, "Exécuté en"), "encarts repliés au départ");
    capture(&mut h, "runcode-01-replie");

    click(&mut h, FAILED);
    assert!(has_text(&h, "Ligne 3 : Error: mean: no column \"montant\". Columns: ville, prix, quantite"), "l'erreur dit la ligne et les colonnes");
    assert!(exists(&h, "6 lignes lues"), "ce qui était imprimé avant l'erreur");
    capture(&mut h, "runcode-02-echec");
    click(&mut h, FAILED);

    click(&mut h, DONE);
    assert!(has_text(&h, "| Lyon | 294.5 |"), "sortie du tableau");
    assert!(exists(&h, "203.17"), "valeur de la dernière ligne");
    assert!(has_text(&h, "Exécuté en"));
    assert!(!has_text(&h, "Copier le code"), "code replié");
    capture(&mut h, "runcode-03-resultat");
    click(&mut h, "Code JavaScript · 11 lignes");
    settle(&mut h, "code déplié", |h| exists(h, "Copier le code") && has_text(h, "const parVille = new Map();"));
    capture(&mut h, "runcode-04-code");

    // Le fichier produit se télécharge par le chemin des autres fichiers de la discussion.
    let conversation = api.get("/api/conversations").unwrap().as_array().unwrap().iter().map(|c| c.str_of("id").to_owned()).find(|id| api.get_bytes(&format!("/api/artifacts/{id}?path=uploads%2Fventes.csv")).is_ok()).expect("discussion");
    let saved = api.get_bytes(&format!("/api/artifacts/{conversation}?path=outputs%2Fventes%20tri%C3%A9es.csv")).expect("fichier produit");
    assert_eq!(String::from_utf8_lossy(&saved), "ville,total\nLyon,294.5\nNantes,165\nParis,150");
    let results = api.get("/fixture/runcode/results").unwrap();
    assert!(results.arr_of("results")[1].as_str().unwrap().contains("\"result\":\"203.17\""), "{results}");

    // Relue plus tard, la discussion garde le résultat et l'échec en morceaux.
    let stored = api.get(&format!("/api/conversations/{conversation}")).unwrap();
    let events = stored.arr_of("messages").iter().find(|m| m.str_of("role") == "assistant").expect("réponse enregistrée").arr_of("toolEvents").to_vec();
    assert_eq!((events[0]["run"]["line"].clone(), events[1]["result"]["result"].clone()), (json!(3), json!("203.17")), "{events:?}");

    // --- Python : refusé, dit en français --------------------------------------------------------
    send(&mut h, "Calcule l’aire en Python");
    settle(&mut h, "réponse au Python", |h| has_text(h, "Je recommence en JavaScript") && h.query_all_by_label(FAILED).count() == 2);
    let last = h.query_all_by_label(FAILED).last().unwrap();
    last.click();
    for _ in 0..SETTLE_STEPS {
        h.step();
    }
    assert!(has_text(&h, "Le modèle a écrit du Python : seul le JavaScript s’exécute ici."));
    capture(&mut h, "runcode-05-python");

    // --- Mémoire épuisée : le processus est arrêté, l'encart le dit --------------------------------
    send(&mut h, "Donne tous les couples possibles");
    settle(&mut h, "réponse après l’arrêt", |h| has_text(h, "je vais les compter") && h.query_all_by_label(FAILED).count() == 3);
    h.query_all_by_label(FAILED).last().unwrap().click();
    for _ in 0..SETTLE_STEPS {
        h.step();
    }
    assert!(has_text(&h, "Code arrêté : il utilisait trop de mémoire."));
    capture(&mut h, "runcode-07-memoire");

    // --- Fenêtre étroite : rien ne dépasse -----------------------------------------------------------
    h.set_size(egui::vec2(720.0, 900.0));
    for _ in 0..SETTLE_STEPS {
        h.step();
    }
    for label in ["Code JavaScript · 11 lignes", "203.17"] {
        let node = h.query_all_by_label(label).next().unwrap_or_else(|| panic!("« {label} » introuvable"));
        node.scroll_to_me();
        for _ in 0..4 {
            h.step();
        }
        let rect = h.query_all_by_label(label).next().unwrap().rect();
        assert!(rect.left() >= 0.0 && rect.right() <= 720.0, "« {label} » dépasse : {rect:?}");
    }
    capture(&mut h, "runcode-08-720");
    assert_no_panic(&h);
}

#[test]
fn the_setting_removes_the_tool() {
    let _gpu = gpu();
    let server = FixtureServer::start("run_code_setting", "demo+runcode");
    let api = server.api();
    let mut h = harness(&server, SIZE);
    settle(&mut h, "mode Chat", |h| exists(h, "Nouvelle discussion") && exists(h, "Votre message"));
    click(&mut h, "Outils activés");
    settle(&mut h, "menu des outils", |h| exists(h, "Tous les réglages des outils…"));
    click(&mut h, "Tous les réglages des outils…");
    settle(&mut h, "onglet Outils", |h| h.query_all_by_role_and_label(Role::Switch, "Exécution de code").next().is_some());
    let switch = h.get_by_role_and_label(Role::Switch, "Exécution de code");
    assert_eq!(switch.accesskit_node().toggled(), Some(Toggled::True), "actif par défaut");
    switch.scroll_to_me();
    for _ in 0..4 {
        h.step();
    }
    h.get_by_role_and_label(Role::Switch, "Exécution de code").click();
    h.step();
    capture(&mut h, "runcode-06-reglage");
    h.get_by_role_and_label(Role::Button, "Enregistrer").click();
    settle(&mut h, "réglage enregistré", |_| api.get("/api/settings").unwrap()["tools"]["codeExecution"] == json!(false));
    assert_no_panic(&h);
}
