//! Tenue de l'interface sur un écran chargé (scénario `demo+stress` : discussion de 240
//! messages en Markdown riche et réponse qui s'écrit au bout, session Hector Code de 120
//! messages avec lectures, diffs et sorties de commandes, barres latérales de 300
//! discussions et 80 sessions, fenêtre des réglages) :
//!  - au repos, plus aucune image n'est demandée (pas d'animation continue cachée) ;
//!  - temps de chaque image au repos, pendant un défilement et au survol, affiché (moyenne,
//!    95e centile, maximum) et borné largement.
//!
//! Comme l'application sans lecteur d'écran, les listes sautent les éléments lointains
//! (`widgets::cull_despite_accessibility`). Mesures fiables en profil release seulement :
//! `cargo test --release --target-dir target/perf -p hectorllm --test ui_perf -- --nocapture`

mod support;

use std::time::{Duration, Instant};

use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use hectorllm::HectorApp;
use support::*;

const SIZE: egui::Vec2 = egui::vec2(1280.0, 820.0);

fn label_exists(h: &Harness<'_, HectorApp>, label: &str) -> bool {
    h.query_all_by_label(label).next().is_some()
}

/// Temps des images (millisecondes) : moyenne, 95e centile, maximum.
struct Stats {
    mean: f64,
    p95: f64,
    max: f64,
}

fn stats(mut v: Vec<f64>) -> Stats {
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let mean = v.iter().sum::<f64>() / v.len() as f64;
    let p95 = v[((v.len() as f64 * 0.95) as usize).min(v.len() - 1)];
    Stats { mean, p95, max: *v.last().unwrap() }
}

fn timed(h: &mut Harness<'_, HectorApp>, frames: usize, mut before: impl FnMut(&mut Harness<'_, HectorApp>, usize)) -> Stats {
    let mut v = Vec::with_capacity(frames);
    for i in 0..frames {
        before(h, i);
        let t = Instant::now();
        h.step();
        v.push(t.elapsed().as_secs_f64() * 1000.0);
    }
    stats(v)
}

fn report(what: &str, s: &Stats) {
    println!("[perf] {what:<38} moyenne {:>6.2} ms · p95 {:>6.2} ms · max {:>6.2} ms", s.mean, s.p95, s.max);
}

/// Au repos : l'interface cesse de demander des images (sinon elle tourne pour rien et
/// le GPU, partagé avec les modèles, ne se repose jamais).
fn at_rest(h: &mut Harness<'_, HectorApp>, what: &str) {
    for _ in 0..3 {
        if h.try_run().is_ok() {
            return;
        }
    }
    panic!("{what} : l'interface demande encore des images au repos");
}

/// Mesures d'un écran : repos, défilement (molette), survol qui balaie l'écran.
fn measure(h: &mut Harness<'_, HectorApp>, what: &str, budget_ms: f64) {
    at_rest(h, what);
    let idle = timed(h, 60, |_, _| {});
    report(&format!("{what} · repos"), &idle);
    let scroll = timed(h, 80, |h, i| {
        let up = i < 40;
        h.input_mut().events.push(egui::Event::PointerMoved(egui::pos2(760.0, 400.0)));
        h.input_mut().events.push(egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: egui::vec2(0.0, if up { 120.0 } else { -120.0 }), modifiers: egui::Modifiers::NONE, phase: egui::TouchPhase::Move, source: egui::MouseWheelSource::Wheel });
    });
    report(&format!("{what} · défilement"), &scroll);
    let hover = timed(h, 80, |h, i| {
        let y = 80.0 + (i as f32 * 9.0) % 680.0;
        h.input_mut().events.push(egui::Event::PointerMoved(egui::pos2(500.0 + (i % 7) as f32 * 60.0, y)));
    });
    report(&format!("{what} · survol"), &hover);
    h.input_mut().events.push(egui::Event::PointerGone);
    at_rest(h, what);
    // Borne large (machine partagée, rendu compris) : elle attrape un écran qui s'effondre,
    // pas une variation de quelques millisecondes.
    if !cfg!(debug_assertions) {
        for (name, s) in [("repos", &idle), ("défilement", &scroll), ("survol", &hover)] {
            assert!(s.p95 < budget_ms, "{what} · {name} : p95 {:.1} ms (budget {budget_ms} ms)", s.p95);
        }
    }
}

#[test]
fn a_loaded_screen_stays_smooth_and_rests() {
    let _gpu = gpu();
    // L'application sans lecteur d'écran : egui_kittest construit toujours l'arbre
    // d'accessibilité, qui oblige les listes à tout dessiner.
    hector_core::widgets::cull_despite_accessibility(true);
    let server = FixtureServer::start("perf", "demo+stress");
    let mut h = harness(&server, SIZE);
    settle(&mut h, "mode Chat", |h| label_exists(h, "Nouvelle discussion"));

    // --- Référence : discussion courte -------------------------------------------------
    settle(&mut h, "discussions listées", |h| has_text(h, "Question rapide") && has_text(h, "Longue discussion chargée"));
    h.query_all_by_label_contains("Question rapide").next().unwrap().scroll_to_me();
    for _ in 0..4 {
        h.step();
    }
    h.query_all_by_label_contains("Question rapide").next().unwrap().click();
    settle(&mut h, "discussion courte", |h| has_text(h, "15 h"));
    measure(&mut h, "Chat (2 messages)", 20.0);

    // --- Averse de neige (l'hiver) -----------------------------------------------------
    // Le même écran au repos, mais dessiné à chaque image de l'averse.
    use hector_core::buddy::{self, Wardrobe};
    let wardrobe = buddy::wardrobe();
    buddy::set_wardrobe(&h.ctx, Wardrobe::Winter);
    let calm = timed(&mut h, 60, |_, _| {});
    buddy::snow::start(&h.ctx);
    for _ in 0..500 {
        h.step();
    }
    assert!(buddy::snow::falling(&h.ctx));
    let snow = timed(&mut h, 120, |_, _| {});
    report("Chat (2 messages) · averse", &snow);
    println!("[perf] une image d'averse coûte {:+.2} ms de plus", snow.mean - calm.mean);
    buddy::snow::set_on(&h.ctx, false);
    buddy::set_wardrobe(&h.ctx, wardrobe);
    for _ in 0..4 {
        h.step();
    }
    at_rest(&mut h, "Chat (averse coupée)");

    // --- Longue discussion -------------------------------------------------------------
    settle(&mut h, "discussion listée", |h| has_text(h, "Longue discussion chargée"));
    h.query_all_by_label_contains("Longue discussion chargée").next().unwrap().scroll_to_me();
    for _ in 0..4 {
        h.step();
    }
    h.query_all_by_label_contains("Longue discussion chargée").next().unwrap().click();
    let t = Instant::now();
    settle(&mut h, "discussion chargée", |h| has_text(h, "Question numéro 120"));
    println!("[perf] ouverture de la discussion : {:?}", t.elapsed());
    measure(&mut h, "Chat (240 messages)", 20.0);

    // Réponse qui s'écrit au bout de la longue discussion (flux lent, curseur, défilement collé).
    h.get_by_label("Votre message").focus();
    h.step();
    h.get_by_label("Votre message").type_text("Réponds lentement en markdown riche");
    h.step();
    h.key_press(egui::Key::Enter);
    let t = Instant::now();
    let mut frames = Vec::new();
    while t.elapsed() < Duration::from_secs(3) {
        let f = Instant::now();
        h.step();
        frames.push(f.elapsed().as_secs_f64() * 1000.0);
        std::thread::sleep(Duration::from_millis(8));
    }
    report("Chat (240 messages) · réponse en cours", &stats(frames));
    h.get_by_label("Stop").click();
    for _ in 0..10 {
        h.step();
    }

    // --- Session Hector Code chargée ---------------------------------------------------
    h.get_by_label("Code").click();
    settle(&mut h, "mode Code", |h| has_text(h, "Session chargée"));
    h.query_all_by_label_contains("Session chargée").next().unwrap().scroll_to_me();
    for _ in 0..4 {
        h.step();
    }
    h.query_all_by_label_contains("Session chargée").next().unwrap().click();
    let t = Instant::now();
    settle(&mut h, "session chargée", |h| has_text(h, "L’étape 60 est faite"));
    println!("[perf] ouverture de la session : {:?}", t.elapsed());
    measure(&mut h, "Code (120 messages)", 20.0);

    // --- Réglages ------------------------------------------------------------------------
    h.state_mut().shared_mut().expect("état partagé").request(hector_core::Request::OpenSettings(hector_core::SettingsTab::Code));
    settle(&mut h, "réglages ouverts", |h| h.query_all_by_role_and_label(egui::accesskit::Role::Tab, "Fournisseurs & modèle").next().is_some());
    measure(&mut h, "Réglages", 20.0);
    std::thread::sleep(Duration::from_millis(10));
    assert_no_panic(&h);
}
