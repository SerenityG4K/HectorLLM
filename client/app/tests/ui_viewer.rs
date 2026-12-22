//! Visionneuse d'images et de vidéos (`hector_core::viewer`) dans l'application complète,
//! contre le vrai serveur (scénario `demo+media`) et le vrai lecteur de Windows
//! (`platform::WinMedia`) : vignettes des fichiers rendus par l'IA dans le chat et dans
//! Hector Code, ouverture, zoom, groupe, lecture d'une vidéo (son coupé), clavier, fermeture.
//! Les pixels dessinés sont vérifiés, pas seulement les libellés.
//!
//! `HECTOR_CAPTURE=<dossier> cargo test -p hectorllm --test ui_viewer`
#![cfg(windows)]

mod support;

use std::time::{Duration, Instant};

use egui::{Key, Theme};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use hectorllm::HectorApp;
use support::*;

const SIZE: egui::Vec2 = egui::vec2(1280.0, 820.0);

fn exact(h: &Harness<'_, HectorApp>, label: &str) -> bool {
    h.query_all_by_label(label).next().is_some()
}

fn steps(h: &mut Harness<'_, HectorApp>, n: usize) {
    for _ in 0..n {
        h.step();
    }
}

/// Clique l'élément de ce nom : le bouton plutôt que son infobulle, qui porte le même texte.
fn click(h: &mut Harness<'_, HectorApp>, label: &str) {
    let nodes: Vec<_> = h.query_all_by_label(label).collect();
    let node = nodes.iter().find(|n| n.accesskit_node().role() == egui::accesskit::Role::Button).or(nodes.first());
    node.unwrap_or_else(|| panic!("« {label} » introuvable")).click();
    steps(h, 3);
}

/// Amène un élément à l'écran, puis le clique.
fn reach(h: &mut Harness<'_, HectorApp>, label: &str) {
    h.query_all_by_label(label).next().unwrap_or_else(|| panic!("« {label} » introuvable")).scroll_to_me();
    steps(h, 6);
    click(h, label);
}

/// Application prête, lecteur de Windows installé, son coupé d'avance.
fn app(server: &FixtureServer, t: Theme) -> Harness<'static, HectorApp> {
    hector_core::media::install(Box::new(hectorllm::platform::WinMedia));
    let mut h = harness_in(server, SIZE, t);
    settle(&mut h, "application prête", |h| exact(h, "Nouvelle discussion"));
    h.state_mut().shared_mut().unwrap().prefs.set("viewer.muted", true);
    h
}

fn open_from_sidebar(h: &mut Harness<'_, HectorApp>, title: &str) {
    settle(h, title, |h| has_text(h, title));
    h.query_all_by_label_contains(title).next().unwrap().scroll_to_me();
    steps(h, 4);
    h.query_all_by_label_contains(title).next().unwrap().click();
}

/// Couleur dessinée en un point de la fenêtre.
fn pixel(h: &mut Harness<'_, HectorApp>, x: f32, y: f32) -> [u8; 3] {
    let img = h.render().expect("rendu");
    let k = img.width() as f32 / SIZE.x;
    let p = img.get_pixel((x * k) as u32, (y * k) as u32).0;
    [p[0], p[1], p[2]]
}

fn hue([r, _, b]: [u8; 3]) -> &'static str {
    match (r, b) {
        (r, b) if r > 150 && b < 90 => "rouge",
        (r, b) if b > 150 && r < 90 => "bleu",
        _ => "autre",
    }
}

/// Fait tourner l'interface jusqu'à voir cette couleur près du haut de la scène (le bouton de
/// lecture couvre le centre en pause).
fn until_hue(h: &mut Harness<'_, HectorApp>, want: &str) {
    let end = Instant::now() + Duration::from_secs(15);
    loop {
        h.step();
        let p = pixel(h, SIZE.x / 2.0, 250.0);
        if hue(p) == want {
            return;
        }
        assert!(Instant::now() < end, "image {want} attendue, vu {p:?}");
        std::thread::sleep(Duration::from_millis(15));
    }
}

fn moved(h: &mut Harness<'_, HectorApp>, at: egui::Pos2) {
    h.input_mut().events.push(egui::Event::PointerMoved(at));
    h.step();
}

fn button(h: &mut Harness<'_, HectorApp>, at: egui::Pos2, pressed: bool) {
    h.input_mut().events.push(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE });
    h.step();
}

fn viewing(h: &Harness<'_, HectorApp>) -> bool {
    h.state().viewer().is_open()
}

#[test]
fn chat_media_open_in_the_viewer() {
    let _gpu = gpu();
    let server = FixtureServer::start("viewer_chat", "demo+media");
    let mut h = app(&server, test_theme());
    open_from_sidebar(&mut h, "Images et vidéos rendues");
    settle(&mut h, "fichiers rendus", |h| exact(h, "Voir l’image rendu.png") && exact(h, "Lire la vidéo animation.mp4") && exact(h, "Voir l’image schema.svg"));
    // Les médias ont leur vignette ; le rapport garde sa carte de téléchargement.
    assert!(exact(&h, "Télécharger rapport.md") && !exact(&h, "Télécharger rendu.png"));
    std::thread::sleep(Duration::from_millis(1200));
    capture(&mut h, "viewer-01-chat");

    // --- Image : ouverte sur le groupe, ajustée, zoomée --------------------------------
    reach(&mut h, "Voir l’image rendu.png");
    settle(&mut h, "image ouverte", |h| exact(h, "rendu.png (1600 × 900)"));
    assert!(viewing(&h));
    assert!(has_text(&h, "1600 × 900 · ") && has_text(&h, "1 sur 2"));
    capture(&mut h, "viewer-02-image");
    let zoom = |h: &Harness<'_, HectorApp>| h.query_all_by_label_contains("Taille réelle : ").next().and_then(|n| n.accesskit_node().label()).unwrap_or_default();
    let fitted = zoom(&h);
    h.key_press(Key::Plus);
    steps(&mut h, 25);
    assert_ne!(zoom(&h), fitted, "agrandie");
    let label = zoom(&h);
    click(&mut h, &label);
    steps(&mut h, 25);
    assert_eq!(zoom(&h), "Taille réelle : 100 %");
    capture(&mut h, "viewer-03-taille-reelle");
    h.key_press(Key::Num0);
    steps(&mut h, 25);
    assert_eq!(zoom(&h), fitted, "ajustée de nouveau");
    // Molette au bord gauche : ce bord reste sous le pointeur ; glisser déplace l'image.
    let left = egui::pos2(110.0, 400.0);
    moved(&mut h, left);
    // (Le rendu dessine le pointeur : les couleurs sont lues au-dessus de lui.)
    let edge = pixel(&mut h, 110.0, 390.0);
    for _ in 0..6 {
        h.input_mut().events.push(egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: egui::vec2(0.0, 80.0), modifiers: egui::Modifiers::NONE, phase: egui::TouchPhase::Move, source: egui::MouseWheelSource::Wheel });
        h.step();
    }
    steps(&mut h, 25);
    let near = |a: [u8; 3], b: [u8; 3]| a.iter().zip(b).all(|(x, y)| x.abs_diff(y) < 12);
    let after = pixel(&mut h, 110.0, 390.0);
    assert_ne!(zoom(&h), fitted, "agrandie à la molette");
    assert!(near(edge, after), "{edge:?} → {after:?}");
    let before = pixel(&mut h, 640.0, 290.0);
    moved(&mut h, egui::pos2(640.0, 300.0));
    button(&mut h, egui::pos2(640.0, 300.0), true);
    moved(&mut h, egui::pos2(560.0, 300.0));
    moved(&mut h, egui::pos2(440.0, 300.0));
    button(&mut h, egui::pos2(440.0, 300.0), false);
    let there = pixel(&mut h, 440.0, 290.0);
    assert!(near(before, there), "l'image suit la main : {before:?} → {there:?}");
    h.key_press(Key::Num0);
    steps(&mut h, 25);

    // --- Vidéo du serveur, au média suivant : elle se lit toute seule -------------------
    h.key_press(Key::ArrowRight);
    settle(&mut h, "vidéo ouverte", |h| exact(h, "Vidéo animation.mp4") && exact(h, "Pause (Espace)"));
    until_hue(&mut h, "rouge");
    capture_now(&mut h, "viewer-04-video");
    until_hue(&mut h, "bleu");
    h.key_press(Key::Space);
    settle(&mut h, "pause", |h| exact(h, "Lire (Espace)"));
    // Recherche au clavier, en pause : retour dans la moitié rouge.
    h.key_press(Key::ArrowLeft);
    until_hue(&mut h, "rouge");
    capture(&mut h, "viewer-05-pause");

    // Échap ferme la visionneuse, le chat reste là ; la fenêtre au repos ne dessine plus.
    h.key_press(Key::Escape);
    steps(&mut h, 3);
    assert!(!viewing(&h));
    assert!(exact(&h, "Votre message"));
    steps(&mut h, 20);
    assert!(h.try_run().is_ok() || h.try_run().is_ok(), "au repos une fois fermée");

    // --- SVG, puis l'image jointe par l'utilisateur ---------------------------------------
    reach(&mut h, "Voir l’image schema.svg");
    settle(&mut h, "SVG ouvert", |h| exact(h, "schema.svg (320 × 200)"));
    capture(&mut h, "viewer-06-svg");
    click(&mut h, "Fermer (Échap)");
    assert!(!viewing(&h));
    reach(&mut h, "Voir l’image croquis.png");
    settle(&mut h, "image jointe", |h| exact(h, "croquis.png (400 × 400)"));
    capture(&mut h, "viewer-07-transparence");
    h.key_press(Key::Escape);
    steps(&mut h, 3);
    assert_no_panic(&h);
}

#[test]
fn code_media_open_in_the_viewer() {
    let _gpu = gpu();
    let server = FixtureServer::start("viewer_code", "demo+media");
    let mut h = app(&server, Theme::Dark);
    click(&mut h, "Code");
    open_from_sidebar(&mut h, "Rendus de la scène");
    settle(&mut h, "rendus remis", |h| exact(h, "Voir l’image paysage.png") && exact(h, "Lire la vidéo bande-annonce.mp4"));
    // Groupe : une grille nommée, sans cartes. Média seul : sa vignette et sa carte.
    assert!(!exact(&h, "Ouvrir paysage.png") && exact(&h, "Ouvrir bande-annonce.mp4") && exact(&h, "Afficher bande-annonce.mp4 dans l’explorateur"));
    h.get_by_label("Voir l’image paysage.png").scroll_to_me();
    std::thread::sleep(Duration::from_millis(1200));
    capture(&mut h, "viewer-10-code");

    // --- Groupe : quatre médias, en boucle dans les deux sens ----------------------------
    reach(&mut h, "Voir l’image portrait.png");
    settle(&mut h, "portrait", |h| exact(h, "portrait.png (600 × 1000)"));
    assert!(has_text(&h, "2 sur 4"));
    capture(&mut h, "viewer-11-portrait");
    click(&mut h, "Suivant");
    settle(&mut h, "détourage", |h| exact(h, "detourage.png (400 × 400)"));
    click(&mut h, "Précédent");
    h.key_press(Key::PageUp);
    settle(&mut h, "paysage", |h| exact(h, "paysage.png (1600 × 900)"));
    h.key_press(Key::PageUp);
    settle(&mut h, "film", |h| exact(h, "Vidéo film.mp4") && exact(h, "Pause (Espace)"));
    until_hue(&mut h, "rouge");
    // Plein écran : la vidéo prend toute la fenêtre ; les commandes s'effacent quand la souris
    // ne bouge plus, et reviennent. Échap en sort sans fermer la visionneuse.
    click(&mut h, "Lire en boucle");
    h.key_press(Key::F);
    settle(&mut h, "plein écran", |h| exact(h, "Quitter le plein écran (F)"));
    capture_now(&mut h, "viewer-14-plein-ecran");
    moved(&mut h, egui::pos2(600.0, 300.0));
    steps(&mut h, 70);
    assert!(!exact(&h, "Quitter le plein écran (F)"), "commandes effacées");
    capture_now(&mut h, "viewer-15-plein-ecran-seul");
    moved(&mut h, egui::pos2(640.0, 320.0));
    settle(&mut h, "commandes revenues", |h| exact(h, "Quitter le plein écran (F)"));
    h.key_press(Key::Escape);
    settle(&mut h, "fenêtre", |h| exact(h, "Plein écran (F)"));
    assert!(viewing(&h));
    // Vitesse, puis position choisie sur la barre de lecture.
    click(&mut h, "Vitesse de lecture : 1×");
    settle(&mut h, "menu des vitesses", |h| exact(h, "0,5×"));
    capture(&mut h, "viewer-16-vitesse");
    click(&mut h, "0,5×");
    settle(&mut h, "au ralenti", |h| exact(h, "Vitesse de lecture : 0,5×"));
    click(&mut h, "Pause (Espace)");
    let bar = h.get_by_label("Position dans la vidéo").rect();
    for (x, want) in [(0.9, "bleu"), (0.1, "rouge")] {
        let at = egui::pos2(bar.left() + bar.width() * x, bar.center().y);
        moved(&mut h, at);
        button(&mut h, at, true);
        button(&mut h, at, false);
        until_hue(&mut h, want);
    }
    click(&mut h, "Vitesse de lecture : 0,5×");
    settle(&mut h, "menu des vitesses", |h| exact(h, "1×"));
    click(&mut h, "1×");
    click(&mut h, "Ne plus lire en boucle");
    click(&mut h, "Lire (Espace)");
    // Boucle, puis fin et relecture sans elle.
    click(&mut h, "Lire en boucle");
    assert!(exact(&h, "Ne plus lire en boucle"));
    click(&mut h, "Ne plus lire en boucle");
    settle(&mut h, "fin", |h| exact(h, "Relire (Espace)"));
    capture(&mut h, "viewer-12-fin");
    click(&mut h, "Relire (Espace)");
    until_hue(&mut h, "rouge");
    h.key_press(Key::Escape);
    steps(&mut h, 3);
    assert!(!viewing(&h));

    // --- Chemin cité dans la réponse : la visionneuse, pas une autre application ----------
    h.query_all_by_label_contains("est le rendu principal").next().expect("réponse").scroll_to_me();
    steps(&mut h, 8);
    let line = h.query_all_by_label_contains("est le rendu principal").next().unwrap().rect();
    let at = egui::pos2(line.left() + 30.0, line.center().y);
    moved(&mut h, at);
    button(&mut h, at, true);
    button(&mut h, at, false);
    settle(&mut h, "image citée", |h| exact(h, "paysage.png (1600 × 900)"));
    settle(&mut h, "taille lue à part", |h| h.query_all_by_label_contains("1600 × 900 · ").next().is_some());
    h.key_press(Key::Escape);
    steps(&mut h, 3);

    // --- Fichier abîmé : la raison, et de quoi l'ouvrir ailleurs ----------------------------
    reach(&mut h, "Voir l’image abimee.png");
    settle(&mut h, "image abîmée", |h| has_text(h, "Image illisible"));
    assert!(exact(&h, "Ouvrir avec l’application par défaut"));
    capture(&mut h, "viewer-13-abimee");
    h.key_press(Key::Escape);
    steps(&mut h, 3);
    assert!(!viewing(&h));
    assert_no_panic(&h);
}
