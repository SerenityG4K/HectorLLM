//! Captures du README (`docs/images/`), sur des données de démonstration inventées
//! (scénario `fresh+screenshots`). Ignoré par défaut : il écrit dans le dépôt. Depuis
//! `client/` :
//!
//! `cargo test -p hectorllm --test ui_screenshots -- --ignored`
//!
//! (`HECTOR_CAPTURE=<dossier>` pour les enregistrer ailleurs.) Regardez les images avant de
//! les publier.

mod support;

use std::path::PathBuf;

use egui::{Theme, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use hector_core::buddy::{Wardrobe, snow};
use hector_core::prefs::Prefs;
use hector_core::theme::Appearance;
use hectorllm::{HectorApp, ServerSource};
use support::*;

/// GitHub réduit les images plus larges que sa colonne : une fenêtre ordinaire y reste lisible.
const SIZE: egui::Vec2 = vec2(1280.0, 820.0);
/// Taille d'une image, au plus : le README doit s'ouvrir vite.
const MAX_BYTES: u64 = 400 * 1024;

fn images() -> PathBuf {
    std::env::var_os("HECTOR_CAPTURE").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs/images"))
}

/// Application dans un thème donné, sans rien qui dépende du jour (tenue de saison, neige).
fn open(server: &FixtureServer, theme: Theme) -> Harness<'static, HectorApp> {
    let api = server.api();
    let mut prefs = Prefs::in_memory();
    prefs.set(Appearance::PREF_KEY, if theme == Theme::Dark { "dark" } else { "light" });
    prefs.set(Wardrobe::PREF_KEY, "none");
    prefs.set(snow::PREF_KEY, false);
    let mut h = Harness::builder()
        .with_size(SIZE)
        .with_step_dt(0.05)
        .with_max_steps(400)
        .with_theme(theme)
        .wgpu()
        .build_eframe(move |cc| HectorApp::new(cc, ServerSource::Attach(api), prefs));
    settle(&mut h, "mode Chat", |h| has_text(h, "Lire un gros fichier CSV") && has_text(h, "ventes.csv"));
    h
}

/// Passe en mode Code et ouvre la session de démonstration.
fn open_session(h: &mut Harness<'_, HectorApp>) {
    h.get_by_label("Code").click();
    settle(h, "sessions d'Hector Code", |h| has_text(h, "Total du panier faux"));
    h.query_all_by_label("Total du panier faux").next().unwrap().click();
    settle(h, "tour affiché", |h| has_text(h, "multiplie maintenant chaque prix") && has_text(h, "Panneau Git, branche main"));
}

fn save(h: &mut Harness<'_, HectorApp>, name: &str) {
    // Sans pointeur : le banc d'essai dessinerait le sien là où il a cliqué.
    h.input_mut().events.push(egui::Event::PointerGone);
    for _ in 0..SETTLE_STEPS {
        h.step();
    }
    // Les couleurs du code arrivent un peu après lui.
    settle(h, "code coloré", |_| !hector_core::highlight::is_preparing());
    for _ in 0..SETTLE_STEPS {
        h.step();
    }
    assert_no_panic(h);
    let user = std::env::var("USERNAME").unwrap_or_default();
    assert!(user.is_empty() || !has_text(h, &user), "le nom de l'utilisateur de la machine est à l'écran");
    let path = images().join(format!("{name}.png"));
    std::fs::create_dir_all(images()).unwrap();
    h.render().expect("rendu").save(&path).unwrap();
    let size = std::fs::metadata(&path).unwrap().len();
    assert!(size < MAX_BYTES, "{name}.png : {} Ko", size / 1024);
}

#[test]
#[ignore = "écrit les captures du README dans docs/images"]
fn readme_images() {
    let _gpu = gpu();
    let server = FixtureServer::start("screenshots", "fresh+screenshots");

    let mut h = open(&server, Theme::Dark);
    save(&mut h, "chat");
    open_session(&mut h);
    save(&mut h, "hector-code");
    drop(h);

    let mut h = open(&server, Theme::Light);
    open_session(&mut h);
    h.get_by_label("Git").click();
    settle(&mut h, "panneau Git", |h| has_text(h, "Modifié : src/panier.js"));
    h.get_by_label("Inclure src/panier.js dans le commit").click();
    settle(&mut h, "fichier coché", |h| has_text(h, "Commiter (1)"));
    h.get_by_label("Message du commit").focus();
    h.run_steps(2);
    h.get_by_label("Message du commit").type_text("Compte les quantités dans le total");
    h.get_by_label("Modifié : src/panier.js").click();
    // Le même diff est déjà dans la transcription ; celui du panneau est relu une fois le
    // fichier coché.
    let shown = std::cell::Cell::new(0);
    settle(&mut h, "diff du panneau", |h| {
        shown.set(if h.query_all_by_label_contains("Modifications : 1 ligne").count() == 2 { shown.get() + 1 } else { 0 });
        shown.get() == 40
    });
    save(&mut h, "git-light");
}
