//! Petite vue de la discussion pendant que le modèle pilote l'ordinateur
//! (docs/contrat-ordinateur.md §4), application entière contre le vrai serveur
//! (`demo+code+computer`), ordinateur SIMULÉ : aucune entrée réelle, aucune fenêtre ouverte.
//! La place de la fenêtre, que Windows donnerait, est rejouée par le test.
//!
//! `HECTOR_CAPTURE=<dossier> cargo test -p hectorllm --test ui_computer`

mod support;

use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use hector_core::computer::{self, App, Computer, Display, Element, ElementAction, Node, Overlay, Rect, Step, Window};
use hector_core::Api;
use hectorllm::HectorApp;
use parking_lot::Mutex;
use serde_json::{Value, json};
use support::*;

const SIZE: egui::Vec2 = egui::vec2(1280.0, 820.0);
const PANEL: egui::Vec2 = hector_computer::PANEL_SIZE;
const BAR: egui::Vec2 = hector_computer::PILL_SIZE;

#[derive(Default)]
struct Seen {
    pointer: Option<(i32, i32)>,
    overlays: Vec<Overlay>,
    excluded: Vec<bool>,
}

fn seen() -> &'static Arc<Mutex<Seen>> {
    static SEEN: OnceLock<Arc<Mutex<Seen>>> = OnceLock::new();
    SEEN.get_or_init(Default::default)
}

struct Fake;

fn paint() -> Window {
    Window { id: 42, title: "Sans titre - Paint".into(), exe: "mspaint.exe".into(), path: None, pid: 7, rect: Rect { x: 0, y: 0, width: 1920, height: 1040 }, minimized: false }
}

impl Computer for Fake {
    fn displays(&self) -> Vec<Display> {
        vec![Display { id: 0, primary: true, rect: Rect { x: 0, y: 0, width: 1920, height: 1080 }, scale: 1.0 }]
    }
    fn capture(&self, r: Rect) -> Result<(u32, u32, Vec<u8>), String> {
        // Une « page » claire sur un fond bleuté : la vignette se reconnaît dans le fil.
        let mut px = Vec::with_capacity((r.width * r.height * 4) as usize);
        for y in 0..r.height {
            for x in 0..r.width {
                let page = x > r.width / 5 && x < r.width * 4 / 5 && y > r.height / 5 && y < r.height * 4 / 5;
                px.extend_from_slice(if page { &[250, 250, 250, 255] } else { &[70, 110, 160, 255] });
            }
        }
        Ok((r.width as u32, r.height as u32, px))
    }
    fn foreground(&self) -> Option<Window> {
        Some(paint())
    }
    fn window_at(&self, _x: i32, _y: i32) -> Option<Window> {
        Some(paint())
    }
    fn windows(&self) -> Vec<Window> {
        vec![paint()]
    }
    fn click_through(&self) -> bool {
        true
    }
    fn pointer(&self) -> Option<(i32, i32)> {
        seen().lock().pointer
    }
    fn set_overlay(&self, overlay: Overlay) {
        let mut s = seen().lock();
        if s.overlays.last() != Some(&overlay) {
            s.overlays.push(overlay);
        }
    }
    fn input(&self, _steps: &[Step], _expect: Option<u64>) -> Result<(i32, i32), String> {
        Ok((0, 0))
    }
    fn focus(&self, _id: u64) -> Result<Window, String> {
        Ok(paint())
    }
    fn apps(&self) -> Vec<App> {
        vec![App { name: "Paint".into(), exe: "mspaint.exe".into(), target: "C:\\Paint.lnk".into() }]
    }
    fn launch(&self, _app: &App) -> Result<(), String> {
        Ok(())
    }
    fn tree(&self, _window: u64, _interactive: bool, _max: usize) -> Result<(Vec<Node>, bool), String> {
        Ok((vec![], false))
    }
    fn element(&self, _reference: &str, _action: ElementAction, _value: Option<&str>) -> Result<Element, String> {
        Err("sans objet".into())
    }
    fn clipboard(&self, _write: Option<&str>) -> Result<String, String> {
        Ok(String::new())
    }
    fn set_capture_excluded(&self, excluded: bool) {
        seen().lock().excluded.push(excluded);
    }
    fn abort_input(&self) {}
    fn watch_escape(&self, _on_escape: Box<dyn Fn() + Send + Sync>) {}
    fn set_escape_watch(&self, _watching: bool) {}
}

/// Une image de l'interface, la fenêtre étant là où l'application l'a mise (rôle de Windows).
fn step(h: &mut Harness<'_, HectorApp>, pos: &mut egui::Pos2) {
    h.step();
    let moved = h.output().viewport_output.get(&egui::ViewportId::ROOT).and_then(|v| {
        v.commands.iter().rev().find_map(|c| if let egui::ViewportCommand::OuterPosition(p) = c { Some(*p) } else { None })
    });
    if let Some(p) = moved {
        *pos = p;
    }
    let size = h.ctx.content_rect().size();
    let viewport = h.input_mut().viewports.entry(egui::ViewportId::ROOT).or_default();
    viewport.outer_rect = Some(egui::Rect::from_min_size(*pos, size));
    viewport.inner_rect = viewport.outer_rect;
}

fn until(h: &mut Harness<'_, HectorApp>, pos: &mut egui::Pos2, what: &str, ok: impl Fn(&Harness<'_, HectorApp>) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        step(h, pos);
        if ok(h) {
            return;
        }
        if Instant::now() >= deadline {
            // L'écran au moment de l'échec dit souvent pourquoi.
            capture_now(h, &format!("echec-ordinateur-{}", what.replace([' ', '/', '’'], "-")));
            panic!("délai dépassé : {what}");
        }
        std::thread::sleep(Duration::from_millis(15));
    }
}

fn shot(h: &mut Harness<'_, HectorApp>, pos: &mut egui::Pos2, name: &str) {
    for _ in 0..SETTLE_STEPS {
        step(h, pos);
    }
    capture_now(h, name);
}

fn label(h: &Harness<'_, HectorApp>, label: &str) -> bool {
    h.query_all_by_label(label).next().is_some()
}

fn size(h: &Harness<'_, HectorApp>) -> egui::Vec2 {
    h.ctx.content_rect().size()
}

fn post(api: &Api, path: &str, body: Value) -> Value {
    api.post(path, &body).unwrap_or_else(|e| panic!("{path} : {e:?}"))
}

/// Outil exécuté par le serveur, l'interface tournant pendant ce temps (elle lui répond).
fn tool(h: &mut Harness<'_, HectorApp>, pos: &mut egui::Pos2, api: &Api, body: Value) {
    let api = api.clone();
    let job = std::thread::spawn(move || post(&api, "/fixture/computer/tool", body));
    until(h, pos, "outil exécuté", |_| job.is_finished());
    job.join().unwrap();
}

#[test]
fn small_view_of_the_discussion_while_the_model_drives() {
    let _gpu = gpu();
    computer::install(Box::new(Fake));
    let server = FixtureServer::start("computer", "demo+code+computer");
    let api = server.api();
    let session = post(&api, "/api/code/sessions", json!({ "title": "Dessin", "root": server.data.display().to_string() }));
    let id = session["id"].as_str().expect("identifiant de session").to_owned();

    // L'application reste en mode Chat : la vue suit la session qui pilote, pas l'écran ouvert.
    let mut h = harness(&server, SIZE);
    let mut pos = egui::pos2(200.0, 100.0);
    until(&mut h, &mut pos, "mode Chat", |h| label(h, "Nouvelle discussion"));
    until(&mut h, &mut pos, "fenêtre branchée", |_| api.get("/fixture/computer/info").is_ok_and(|v| v["state"]["available"] == json!(true)));

    // Accès accordé, puis un vrai tour : capture d'écran, réponse lente.
    tool(&mut h, &mut pos, &api, json!({ "name": "ComputerAccess", "sessionId": id, "input": { "apps": ["Paint"] } }));
    post(&api, &format!("/api/code/sessions/{id}/turn"), json!({ "text": "Pilote Paint et dessine un cercle." }));
    until(&mut h, &mut pos, "petite vue", |h| has_text(h, "Hector pilote l’ordinateur") && size(h) == PANEL);
    until(&mut h, &mut pos, "message de l'utilisateur", |h| has_text(h, "dessine un cercle"));
    until(&mut h, &mut pos, "réponse en direct", |h| has_text(h, "Paint est ouvert"));
    assert_eq!(pos, egui::pos2(1920.0 - 16.0 - PANEL.x, 16.0), "coin haut droit");
    assert_eq!(seen().lock().excluded.last(), Some(&true), "cachée aux captures du modèle");
    assert_eq!(seen().lock().overlays.last(), Some(&Overlay::Through), "la souris du modèle la traverse");
    assert!(!label(&h, "Copier"), "lecture seule : aucune action sur les messages");
    shot(&mut h, &mut pos, "ordinateur_vue_discussion");

    // Repliée : une ligne ; le choix est gardé.
    h.get_by_label("Replier la discussion").click();
    until(&mut h, &mut pos, "vue repliée", |h| size(h) == BAR);
    assert!(!has_text(&h, "dessine un cercle"));
    assert_eq!(pos, egui::pos2(1920.0 - 16.0 - BAR.x, 16.0));
    shot(&mut h, &mut pos, "ordinateur_vue_repliee");
    h.get_by_label("Afficher la discussion").click();
    until(&mut h, &mut pos, "vue dépliée, à jour", |h| size(h) == PANEL && has_text(h, "dessine un cercle"));

    // Tirée par l'en-tête : elle suit le pointeur, puis reste là, même repliée.
    let grab = egui::pos2(60.0, 20.0);
    let start = pos;
    let screen = |p: egui::Pos2| (p.x as i32, p.y as i32);
    let press = |pressed| egui::Event::PointerButton { pos: grab, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
    seen().lock().pointer = Some(screen(start + grab.to_vec2()));
    h.input_mut().events.extend([egui::Event::PointerMoved(grab), press(true)]);
    step(&mut h, &mut pos);
    h.input_mut().events.push(egui::Event::PointerMoved(grab + egui::vec2(-12.0, 12.0)));
    step(&mut h, &mut pos);
    seen().lock().pointer = Some(screen(start + grab.to_vec2() + egui::vec2(-600.0, 300.0)));
    for _ in 0..4 {
        step(&mut h, &mut pos);
    }
    assert_eq!(pos, start + egui::vec2(-600.0, 300.0), "la vue suit le pointeur");
    h.input_mut().events.push(press(false));
    for _ in 0..4 {
        step(&mut h, &mut pos);
    }
    assert_eq!(pos, start + egui::vec2(-600.0, 300.0), "la vue reste où elle a été posée");

    // Fin du tour : la fenêtre redevient celle d'avant.
    until(&mut h, &mut pos, "fin du tour", |h| size(h) == SIZE && label(h, "Nouvelle discussion"));
    assert_eq!(pos, egui::pos2(200.0, 100.0));
    assert_eq!(seen().lock().excluded.last(), Some(&false));
    assert_eq!(seen().lock().overlays.last(), Some(&Overlay::Off));

    // Au tour suivant, la vue revient là où l'utilisateur l'avait mise.
    post(&api, &format!("/api/code/sessions/{id}/turn"), json!({ "text": "Pilote Paint encore une fois." }));
    until(&mut h, &mut pos, "petite vue de nouveau", |h| size(h) == PANEL && has_text(h, "encore une fois"));
    assert_eq!(pos, start + egui::vec2(-600.0, 300.0));
    h.get_by_label("Agrandir").click();
    until(&mut h, &mut pos, "fenêtre rendue par « Agrandir »", |h| size(h) == SIZE && label(h, "Nouvelle discussion"));
    assert_no_panic(&h);
}
