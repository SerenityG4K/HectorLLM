//! Outils communs des tests d'interface : vrai serveur HectorLLM sur des données
//! jetables (tests/fixtures/server.js), application rendue hors écran avec
//! egui_kittest + wgpu, captures PNG.
//!
//! `HECTOR_CAPTURE=<dossier> cargo test -p hectorllm --test <nom>` enregistre les
//! captures : regardez-les après tout changement d'interface, les défauts de mise
//! en page ne font échouer aucun test logique.

#![allow(dead_code)]

use std::io::{BufRead, BufReader};
use std::net::{Ipv4Addr, TcpListener};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use egui::Theme;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use hector_core::Api;
use hector_core::prefs::Prefs;
use hector_core::theme::{self, Appearance};
use hectorllm::{HectorApp, ServerSource};

/// Créer plusieurs périphériques wgpu en parallèle fait planter certains pilotes.
static GPU: Mutex<()> = Mutex::new(());

pub fn gpu() -> MutexGuard<'static, ()> {
    GPU.lock().unwrap_or_else(|e| e.into_inner())
}

/// Serveur de test (arrêté et nettoyé à la fin du test).
pub struct FixtureServer {
    child: Child,
    pub port: u16,
    pub data: PathBuf,
}

impl FixtureServer {
    /// `scenario` : « fresh » (premier démarrage) ou « demo » (données remplies).
    pub fn start(tag: &str, scenario: &str) -> Self {
        let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap().local_addr().unwrap().port();
        let data = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("ui_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&data);
        let script = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests").join("fixtures").join("server.js");
        let mut child = Command::new("node")
            .arg(&script)
            .arg(port.to_string())
            .arg(&data)
            .arg(scenario)
            .env("FIXTURE_WATCH_STDIN", "1")
            .env_remove("HECTOR_DATA_DIR")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("node introuvable : les tests d'interface lancent le vrai serveur");
        for pipe in [child.stdout.take().map(|p| Box::new(p) as Box<dyn std::io::Read + Send>), child.stderr.take().map(|p| Box::new(p) as Box<dyn std::io::Read + Send>)]
            .into_iter()
            .flatten()
        {
            std::thread::spawn(move || {
                for line in BufReader::new(pipe).lines().map_while(Result::ok) {
                    eprintln!("[fixture] {line}");
                }
            });
        }
        let api = Api::local(port);
        let deadline = Instant::now() + Duration::from_secs(30);
        while !api.health() {
            assert!(Instant::now() < deadline, "le serveur de test n'a pas démarré");
            if let Ok(Some(status)) = child.try_wait() {
                panic!("le serveur de test s'est arrêté : {status}");
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        FixtureServer { child, port, data }
    }

    pub fn api(&self) -> Api {
        Api::local(self.port)
    }
}

impl Drop for FixtureServer {
    fn drop(&mut self) {
        drop(self.child.stdin.take());
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            if let Ok(Some(_)) = self.child.try_wait() {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.data);
    }
}

/// Thème des tests : clair, ou sombre avec `HECTOR_TEST_THEME=dark` (toute la suite
/// rejouée en sombre, pour regarder ses captures).
pub fn test_theme() -> Theme {
    if std::env::var("HECTOR_TEST_THEME").is_ok_and(|t| t == "dark") { Theme::Dark } else { Theme::Light }
}

/// Fixe le thème d'un contexte et des jetons (le thème est global au processus :
/// les tests qui dessinent tiennent `gpu()`).
pub fn apply_theme(ctx: &egui::Context, t: Theme) {
    theme::set_appearance(ctx, if t == Theme::Dark { Appearance::Dark } else { Appearance::Light });
}

/// Application branchée sur le serveur de test, rendue hors écran.
pub fn harness(server: &FixtureServer, size: egui::Vec2) -> Harness<'static, HectorApp> {
    harness_in(server, size, test_theme())
}

/// Comme [`harness`], dans un thème donné. L'application le reprend à chaque image
/// (`theme::sync`), comme elle suit Windows en mode « Système ».
pub fn harness_in(server: &FixtureServer, size: egui::Vec2, t: Theme) -> Harness<'static, HectorApp> {
    let api = server.api();
    Harness::builder()
        .allow_missing_glyphs()
        .with_size(size)
        .with_step_dt(0.05)
        .with_max_steps(400)
        .with_theme(t)
        .wgpu()
        .build_eframe(move |cc| HectorApp::new(cc, ServerSource::Attach(api), Prefs::in_memory()))
}

/// Fait tourner l'interface jusqu'à ce que `ok` soit vrai (20 s au plus).
pub fn settle(h: &mut Harness<'_, HectorApp>, what: &str, ok: impl Fn(&Harness<'_, HectorApp>) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        h.step();
        if ok(h) {
            // Quelques images de plus pour laisser retomber les animations.
            for _ in 0..4 {
                h.step();
            }
            return;
        }
        if Instant::now() >= deadline {
            // L'écran au moment de l'échec dit souvent pourquoi.
            capture_now(h, &format!("echec-{}", what.replace([' ', '/', '’'], "-")));
            panic!("délai dépassé : {what}");
        }
        std::thread::sleep(Duration::from_millis(15));
    }
}

/// Un nœud d'accessibilité contient-il ce texte ?
pub fn has_text(h: &Harness<'_, HectorApp>, text: &str) -> bool {
    h.query_all_by_label_contains(text).next().is_some()
}

fn pointer(pos: egui::Pos2, pressed: bool) -> egui::Event {
    egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE }
}

/// Sélectionne le texte d'un libellé (son nom contient `label`) par glissement du
/// pointeur, comme l'utilisateur : egui ne sélectionne dans un libellé qu'ainsi, et
/// n'annonce l'extrait qu'une fois le bouton relâché.
pub fn select_text(h: &mut Harness<'_, HectorApp>, label: &str) {
    let rect = h.get_by_label_contains(label).rect();
    let from = egui::pos2(rect.left() + 1.0, rect.center().y);
    let mid = egui::pos2(rect.center().x, rect.center().y);
    let to = egui::pos2(rect.right() - 1.0, rect.center().y);
    for ev in [egui::Event::PointerMoved(from), pointer(from, true), egui::Event::PointerMoved(mid), egui::Event::PointerMoved(to), pointer(to, false)] {
        h.input_mut().events.push(ev);
        h.step();
    }
    // Deux images de plus : egui règle la sélection puis l'annonce.
    h.step();
    h.step();
}

/// Comme l'utilisateur dans l'application : sélectionne un libellé par glissement puis,
/// sans bouger la souris (donc sans image entre les deux, l'application ne redessinant
/// qu'à l'événement suivant), fait un clic droit là où il a relâché.
pub fn select_then_right_click(h: &mut Harness<'_, HectorApp>, label: &str) {
    let rect = h.get_by_label_contains(label).rect();
    let from = egui::pos2(rect.left() + 1.0, rect.center().y);
    let to = egui::pos2(rect.right() - 1.0, rect.center().y);
    for ev in [egui::Event::PointerMoved(from), pointer(from, true), egui::Event::PointerMoved(rect.center()), egui::Event::PointerMoved(to), pointer(to, false)] {
        h.input_mut().events.push(ev);
        h.step();
    }
    for pressed in [true, false] {
        h.input_mut().events.push(egui::Event::PointerButton { pos: to, button: egui::PointerButton::Secondary, pressed, modifiers: egui::Modifiers::NONE });
    }
    h.step();
}

/// Images jouées avant une capture : les entrées (messages, lignes, menus) durent au
/// plus ≈ 0,7 s (`hector_core::motion`), une capture ne les montre pas à mi-course.
pub const SETTLE_STEPS: usize = 16;

/// Enregistre une capture si `HECTOR_CAPTURE` est défini (une fois les animations
/// d'entrée terminées).
pub fn capture(h: &mut Harness<'_, HectorApp>, name: &str) {
    let Some(dir) = std::env::var_os("HECTOR_CAPTURE") else { return };
    for _ in 0..SETTLE_STEPS {
        h.step();
    }
    save_png(h, &PathBuf::from(dir), name);
}

/// Enregistre l'image courante telle quelle (images intermédiaires d'une animation),
/// si `HECTOR_CAPTURE` est défini.
pub fn capture_now(h: &mut Harness<'_, HectorApp>, name: &str) {
    if let Some(dir) = std::env::var_os("HECTOR_CAPTURE") {
        save_png(h, &PathBuf::from(dir), name);
    }
}

fn save_png(h: &mut Harness<'_, HectorApp>, dir: &std::path::Path, name: &str) {
    std::fs::create_dir_all(dir).unwrap();
    let image = h.render().expect("rendu");
    image.save(dir.join(format!("{name}.png"))).unwrap();
}

/// Aucun incident d'affichage rattrapé.
pub fn assert_no_panic(h: &Harness<'_, HectorApp>) {
    assert_eq!(h.state().panic_count(), 0, "un incident d'affichage a été rattrapé (voir la sortie)");
}
