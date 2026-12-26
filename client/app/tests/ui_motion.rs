//! Mouvement de l'interface (`hector_core::motion`) contre le vrai serveur : les entrées
//! se jouent (formes transformées après leur tessellation) puis se posent exactement
//! (plus aucune transformation au repos), et « Animations : Réduites » pose tout
//! directement à sa place. Avec `HECTOR_CAPTURE`, la suite enregistre aussi des images
//! intermédiaires (« pellicules ») pour juger le mouvement à l'œil.

mod support;

use egui::Key;
use egui::emath::TSTransform;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use hector_core::motion::{self, MotionPref};
use hectorllm::HectorApp;
use support::*;

const SIZE: egui::Vec2 = egui::vec2(1280.0, 820.0);

/// Formes encore déplacées ou mises à l'échelle à la dernière image.
fn transformed(h: &Harness<'_, HectorApp>) -> usize {
    h.output().shapes.iter().filter(|c| c.transform_after_tessellation != TSTransform::IDENTITY).count()
}

/// Joue `n` images ; renvoie le plus grand nombre de formes transformées vu, et
/// enregistre chaque image sous `name-<i>` (pellicule) si `name` est donné.
fn play(h: &mut Harness<'_, HectorApp>, n: usize, name: Option<&str>) -> usize {
    let mut most = 0;
    for i in 0..n {
        h.step();
        most = most.max(transformed(h));
        if let Some(name) = name {
            capture_now(h, &format!("{name}-{i:02}"));
        }
    }
    most
}

/// La préférence est globale au processus : elle revient à « Système » en fin de test,
/// même en cas d'échec.
struct RestorePref(egui::Context);

impl Drop for RestorePref {
    fn drop(&mut self) {
        motion::set_pref(&self.0, MotionPref::System);
    }
}

fn send(h: &mut Harness<'_, HectorApp>, text: &str) {
    h.get_by_label("Votre message").focus();
    h.step();
    h.get_by_label("Votre message").type_text(text);
    h.step();
    h.key_press(Key::Enter);
}

/// Attend la fin de la réponse (bouton « Envoyer » revenu, dernier mot écrit).
fn wait_reply(h: &mut Harness<'_, HectorApp>) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(40);
    while !(h.query_all_by_label("Envoyer").next().is_some() && has_text(h, "modèle de test.")) {
        assert!(std::time::Instant::now() < deadline, "la réponse ne se termine pas");
        h.step();
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

#[test]
fn entrances_play_then_settle_exactly() {
    let _gpu = gpu();
    let server = FixtureServer::start("motion_play", "demo");
    let mut h = harness(&server, SIZE);
    let _restore = RestorePref(h.ctx.clone());
    motion::set_pref(&h.ctx, MotionPref::Full);

    // Le harnais joue le démarrage en se construisant : l'application est chargée et posée.
    settle(&mut h, "discussion active chargée", |h| has_text(h, "Question rapide") && has_text(h, "15 h"));
    play(&mut h, 30, None);
    assert_eq!(transformed(&h), 0, "au repos, plus rien ne bouge");

    // Ouverture d'une autre discussion : ses messages montent en cascade, la pastille de
    // la barre latérale glisse jusqu'à elle.
    h.get_by_label("Réponse riche en Markdown").click();
    let opened = play(&mut h, 14, Some("motion-00-ouverture"));
    assert!(opened > 0, "les messages entrent en scène");
    play(&mut h, 30, None);
    assert_eq!(transformed(&h), 0, "discussion posée");

    // Nouvelle discussion puis envoi : la bulle éclot, la réponse monte.
    h.get_by_label("Nouvelle discussion").click();
    settle(&mut h, "discussion vide", |h| has_text(h, "Bonjour Alex"));
    play(&mut h, 30, None);
    assert_eq!(transformed(&h), 0, "accueil posé");
    send(&mut h, "Bonjour Hector, réfléchis puis réponds lentement");
    let sent = play(&mut h, 12, Some("motion-01-envoi"));
    assert!(sent > 0, "la bulle envoyée entre en scène");
    wait_reply(&mut h);
    play(&mut h, 30, None);
    assert_eq!(transformed(&h), 0, "réponse terminée : tout est posé");
    capture(&mut h, "motion-02-repos");

    // Fenêtre des réglages : elle éclot, puis se pose.
    h.get_by_label("Réglages").click();
    let popped = play(&mut h, 8, Some("motion-03-reglages"));
    assert!(popped > 0, "la fenêtre des réglages éclot");
    play(&mut h, 20, None);
    assert_eq!(transformed(&h), 0, "fenêtre posée");

    // Fermeture : elle s'efface en se retirant, sans plus rien recevoir, puis disparaît.
    h.get_by_label("Annuler").click();
    let mut leaving = 0;
    for i in 0..12 {
        h.step();
        leaving = leaving.max(motion::leaving_count(&h.ctx));
        capture_now(&mut h, &format!("motion-04-fermeture-{i:02}"));
    }
    assert!(leaving > 0, "la fenêtre se retire au lieu de disparaître d'un coup");
    h.run();
    assert_eq!(motion::leaving_count(&h.ctx), 0, "il n'en reste rien");
    assert_eq!(transformed(&h), 0, "l'écran est posé");
    assert_no_panic(&h);
}

#[test]
fn reduced_motion_places_everything_at_once() {
    let _gpu = gpu();
    let server = FixtureServer::start("motion_reduced", "demo");
    let mut h = harness(&server, SIZE);
    let _restore = RestorePref(h.ctx.clone());
    motion::set_pref(&h.ctx, MotionPref::Reduced);

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while !(has_text(&h, "Question rapide") && has_text(&h, "15 h")) {
        assert!(std::time::Instant::now() < deadline, "discussion active jamais chargée");
        h.step();
        assert_eq!(transformed(&h), 0, "aucune entrée animée au démarrage");
        std::thread::sleep(std::time::Duration::from_millis(15));
    }
    h.get_by_label("Nouvelle discussion").click();
    settle(&mut h, "discussion vide", |h| has_text(h, "Bonjour Alex"));
    send(&mut h, "Bonjour Hector, réponds lentement");
    assert_eq!(play(&mut h, 10, None), 0, "la bulle est directement à sa place");
    wait_reply(&mut h);
    h.get_by_label("Réglages").click();
    assert_eq!(play(&mut h, 6, None), 0, "la fenêtre des réglages s'ouvre sans éclore");
    h.get_by_label("Annuler").click();
    assert_eq!(play(&mut h, 4, None), 0, "elle se ferme d'un coup");
    assert_eq!(motion::leaving_count(&h.ctx), 0, "aucune fermeture animée");
    assert_no_panic(&h);
}

/// Onde d'appui : chaque élément cliquable en a une, qui naît au point d'appui, tient
/// tant que le bouton est enfoncé, s'efface au relâchement et ne laisse rien derrière
/// elle ; pas d'onde dans une zone de texte, ni avec « Réduites ».
#[test]
fn every_press_ripples_then_fades() {
    let _gpu = gpu();
    let server = FixtureServer::start("motion_ripple", "demo");
    let mut h = harness(&server, SIZE);
    let _restore = RestorePref(h.ctx.clone());
    motion::set_pref(&h.ctx, MotionPref::Full);
    settle(&mut h, "discussion active chargée", |h| has_text(h, "Question rapide") && has_text(h, "15 h"));
    h.run();
    let press = |h: &mut Harness<'_, HectorApp>, p: egui::Pos2, down: bool| {
        h.input_mut().events.push(egui::Event::PointerMoved(p));
        h.input_mut().events.push(egui::Event::PointerButton { pos: p, button: egui::PointerButton::Primary, pressed: down, modifiers: egui::Modifiers::NONE });
        h.step();
    };

    // Bouton « Nouvelle discussion » : appui tenu, l'onde grandit et reste.
    let button = h.get_by_label("Nouvelle discussion").rect();
    let at = egui::pos2(button.left() + 20.0, button.center().y);
    press(&mut h, at, true);
    assert_eq!(motion::ripple_count(&h.ctx), 1, "onde à l'appui");
    for i in 0..4 {
        h.step();
        capture_now(&mut h, &format!("motion-ripple-{i:02}"));
    }
    assert_eq!(motion::ripple_count(&h.ctx), 1, "l'onde tient tant que le bouton est enfoncé");
    press(&mut h, at, false);
    for i in 4..10 {
        h.step();
        capture_now(&mut h, &format!("motion-ripple-{i:02}"));
    }
    h.run();
    assert_eq!(motion::ripple_count(&h.ctx), 0, "effacée après le relâchement");

    // Zone de texte : pas d'onde (on y pose le curseur, on y sélectionne).
    let field = h.get_by_label("Votre message").rect();
    press(&mut h, field.center(), true);
    assert_eq!(motion::ripple_count(&h.ctx), 0, "pas d'onde dans une zone de texte");
    press(&mut h, field.center(), false);
    h.run();

    // Activé au clavier : onde depuis le centre, effacée d'elle-même.
    h.get_by_label("Nouvelle discussion").focus();
    h.step();
    h.key_press(Key::Enter);
    h.step();
    assert!(motion::ripple_count(&h.ctx) <= 1);
    h.run();
    assert_eq!(motion::ripple_count(&h.ctx), 0);

    // Animations réduites : aucune onde.
    motion::set_pref(&h.ctx, MotionPref::Reduced);
    let row = h.get_by_label("Question rapide").rect();
    press(&mut h, row.center(), true);
    assert_eq!(motion::ripple_count(&h.ctx), 0, "« Réduites » : pas d'onde");
    press(&mut h, row.center(), false);
    assert_no_panic(&h);
}
