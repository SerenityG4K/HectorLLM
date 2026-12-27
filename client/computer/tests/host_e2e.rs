//! Protocole hôte de bout en bout (docs/contrat-ordinateur.md §1) : VRAI serveur de test
//! (scénario `demo+computer`, outils Computer* réels exécutés par `/fixture/computer/tool`) ↔
//! VRAI `ComputerHost`, sur un ordinateur SIMULÉ (aucune entrée réelle : la souris et le
//! clavier de l'utilisateur ne bougent pas). Vérifie que les formes JSON des deux côtés
//! concordent : accès, capture, coordonnées, pastille (place publiée, évitement), saisie,
//! arbre d'accessibilité, presse-papiers, arrêt.

use std::io::{BufRead, BufReader};
use std::net::{Ipv4Addr, TcpListener};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use hector_computer::{ComputerHost, Corner};
use hector_core::Api;
use hector_core::computer::{self, App, Computer, Display, Element, ElementAction, Node, Overlay, Rect, Step, Window};
use parking_lot::Mutex;
use serde_json::{Value, json};

// ---------------------------------------------------------------------------
// Serveur de test (même lancement que app/tests/support).

struct Server {
    child: Child,
    port: u16,
    data: PathBuf,
}

impl Server {
    fn start() -> Self {
        let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap().local_addr().unwrap().port();
        let data = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("computer_e2e_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&data);
        let script = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..").join("app").join("tests").join("fixtures").join("server.js");
        let mut child = Command::new("node")
            .arg(&script)
            .arg(port.to_string())
            .arg(&data)
            .arg("demo+computer")
            .env("FIXTURE_WATCH_STDIN", "1")
            .env_remove("HECTOR_DATA_DIR")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("node introuvable");
        for pipe in [child.stdout.take().map(|p| Box::new(p) as Box<dyn std::io::Read + Send>), child.stderr.take().map(|p| Box::new(p) as Box<dyn std::io::Read + Send>)].into_iter().flatten() {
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
        Server { child, port, data }
    }
}

impl Drop for Server {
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

// ---------------------------------------------------------------------------
// Ordinateur simulé : un écran 2000×1000, Paint au premier plan sur tout l'écran.

#[derive(Default)]
struct Log {
    steps: Vec<Step>,
    excluded: Vec<bool>,
    escape: Vec<bool>,
    clipboard: String,
    values: Vec<(String, String)>,
    /// Saisies « lentes » coupées par `abort_input`.
    cut: u32,
    /// La souris traverse la fenêtre (`click_through`), place du pointeur, réglages reçus.
    through: bool,
    pointer: Option<(i32, i32)>,
    overlays: Vec<Overlay>,
    yielded: u32,
    expected: Vec<Option<u64>>,
}

struct Fake(Arc<Mutex<Log>>, Arc<AtomicBool>);

fn paint() -> Window {
    Window { id: 42, title: "Sans titre - Paint".into(), exe: "mspaint.exe".into(), path: Some("C:\\Windows\\System32\\mspaint.exe".into()), pid: 7, rect: Rect { x: 0, y: 0, width: 2000, height: 1000 }, minimized: false }
}

impl Computer for Fake {
    fn displays(&self) -> Vec<Display> {
        vec![Display { id: 0, primary: true, rect: Rect { x: 0, y: 0, width: 2000, height: 1000 }, scale: 1.0 }]
    }
    fn capture(&self, r: Rect) -> Result<(u32, u32, Vec<u8>), String> {
        Ok((r.width as u32, r.height as u32, vec![180; (r.width * r.height * 4) as usize]))
    }
    fn foreground(&self) -> Option<Window> {
        Some(paint())
    }
    fn window_at(&self, x: i32, y: i32) -> Option<Window> {
        paint().rect.contains(x, y).then(paint)
    }
    fn windows(&self) -> Vec<Window> {
        vec![paint()]
    }
    fn click_through(&self) -> bool {
        self.0.lock().through
    }
    fn pointer(&self) -> Option<(i32, i32)> {
        self.0.lock().pointer
    }
    fn set_overlay(&self, overlay: Overlay) {
        let mut log = self.0.lock();
        if log.overlays.last() != Some(&overlay) {
            log.overlays.push(overlay);
        }
    }
    fn yield_foreground(&self) {
        self.0.lock().yielded += 1;
    }
    fn input(&self, steps: &[Step], expect: Option<u64>) -> Result<(i32, i32), String> {
        self.0.lock().expected.push(expect);
        // Un texte « lent » se tape pendant 3 s, sauf arrêt (comme `platform/input.rs`).
        if steps.iter().any(|s| matches!(s, Step::Text(t) if t == "lent")) {
            self.1.store(false, Ordering::SeqCst);
            let end = Instant::now() + Duration::from_secs(3);
            while Instant::now() < end {
                if self.1.load(Ordering::SeqCst) {
                    self.0.lock().cut += 1;
                    return Err("Stopped".into());
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            return Ok((0, 0));
        }
        let mut log = self.0.lock();
        log.steps.extend_from_slice(steps);
        let at = log.steps.iter().rev().find_map(|s| if let Step::Move(x, y) = s { Some((*x, *y)) } else { None });
        log.pointer = at.or(log.pointer);
        Ok(at.unwrap_or((0, 0)))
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
    fn tree(&self, window: u64, _interactive: bool, _max: usize) -> Result<(Vec<Node>, bool), String> {
        assert_eq!(window, 42);
        Ok((
            vec![
                Node { reference: "ref_1".into(), role: "button".into(), name: "Enregistrer".into(), value: None, states: vec![], rect: Some(Rect { x: 100, y: 100, width: 80, height: 30 }), depth: 0 },
                Node { reference: "ref_2".into(), role: "edit".into(), name: "Nom".into(), value: Some("".into()), states: vec!["focused".into()], rect: Some(Rect { x: 100, y: 200, width: 300, height: 30 }), depth: 1 },
            ],
            false,
        ))
    }
    fn element(&self, reference: &str, action: ElementAction, value: Option<&str>) -> Result<Element, String> {
        let (name, point) = match reference {
            "ref_1" => ("Enregistrer", (140, 115)),
            "ref_2" => ("Nom", (250, 215)),
            _ => return Err(format!("Unknown ref {reference}: read the screen again with ComputerReadScreen.")),
        };
        if action == ElementAction::SetValue {
            self.0.lock().values.push((reference.into(), value.unwrap_or_default().into()));
        }
        Ok(Element { point: Some(point), window: Some(paint()), name: name.into() })
    }
    fn clipboard(&self, write: Option<&str>) -> Result<String, String> {
        let mut log = self.0.lock();
        if let Some(t) = write {
            log.clipboard = t.into();
        }
        Ok(log.clipboard.clone())
    }
    fn set_capture_excluded(&self, excluded: bool) {
        self.0.lock().excluded.push(excluded);
    }
    fn abort_input(&self) {
        self.1.store(true, Ordering::SeqCst);
    }
    fn watch_escape(&self, _on_escape: Box<dyn Fn() + Send + Sync>) {}
    fn set_escape_watch(&self, watching: bool) {
        self.0.lock().escape.push(watching);
    }
}

// ---------------------------------------------------------------------------

/// Place simulée de la pastille selon son coin (ce que fait la coquille).
fn pill_rect(corner: Corner) -> Rect {
    match corner {
        Corner::TopRight => Rect { x: 1700, y: 20, width: 280, height: 50 },
        Corner::TopLeft => Rect { x: 20, y: 20, width: 280, height: 50 },
        Corner::BottomRight => Rect { x: 1700, y: 900, width: 280, height: 50 },
        Corner::BottomLeft => Rect { x: 20, y: 900, width: 280, height: 50 },
    }
}

/// Exécute `f` sur un autre fil en faisant tourner l'hôte (et la « coquille ») sur celui-ci.
fn pump<T: Send + 'static>(host: &mut ComputerHost, f: impl FnOnce() -> T + Send + 'static) -> T {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(f());
    });
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        host.poll();
        let rect = host.pill().map(|p| pill_rect(p.corner));
        host.set_pill_rect(rect, false);
        if let Ok(v) = rx.try_recv() {
            return v;
        }
        assert!(Instant::now() < deadline, "délai dépassé");
        std::thread::sleep(Duration::from_millis(15));
    }
}

fn tool(api: &Api, name: &str, input: Value) -> Value {
    api.post("/fixture/computer/tool", &json!({ "name": name, "input": input })).unwrap_or_else(|e| json!({ "error": e.message }))
}

#[test]
fn server_and_window_speak_the_same_protocol() {
    let server = Server::start();
    let api = Api::local(server.port);
    let log = Arc::new(Mutex::new(Log::default()));
    computer::install(Box::new(Fake(log.clone(), Arc::new(AtomicBool::new(false)))));
    let ctx = egui::Context::default();
    let mut host = ComputerHost::start(api.clone(), &ctx);

    // Connexion et état publié (écrans).
    let a = api.clone();
    let info = pump(&mut host, move || {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let info = a.get("/fixture/computer/info").unwrap();
            if info["connected"] == json!(true) && info["state"]["available"] == json!(true) && info["state"]["displays"].as_array().is_some_and(|d| !d.is_empty()) {
                return info;
            }
            assert!(Instant::now() < deadline, "état jamais publié : {info}");
            std::thread::sleep(Duration::from_millis(50));
        }
    });
    assert_eq!(info["state"]["displays"][0]["width"], json!(2000));

    // Accès : la carte va à l'utilisateur (accordée par le complément), niveau complet.
    let a = api.clone();
    let r = pump(&mut host, move || tool(&a, "ComputerAccess", json!({ "apps": ["Paint"], "reason": "dessiner un carré" })));
    assert!(r.get("error").is_none(), "{r}");
    assert_eq!(r["display"]["decision"], json!("allow"), "{r}");
    let a = api.clone();
    let info = pump(&mut host, move || a.get("/fixture/computer/info").unwrap());
    assert_eq!(info["asked"][0]["preview"]["type"], json!("computer_access"));
    assert_eq!(info["asked"][0]["preview"]["apps"][0]["exe"], json!("mspaint.exe"));
    assert_eq!(info["asked"][0]["preview"]["apps"][0]["tier"], json!("full"));

    // Capture : image réduite à 1568 px, vignette, pastille entrée (exclue des captures).
    let a = api.clone();
    let r = pump(&mut host, move || tool(&a, "ComputerAction", json!({ "action": "screenshot" })));
    assert!(r.get("error").is_none(), "{r}");
    assert_eq!(r["images"], json!(1));
    assert_eq!((r["display"]["image"]["width"].as_u64(), r["display"]["image"]["height"].as_u64()), (Some(1568), Some(784)));
    assert!(r["display"]["image"]["thumb"].as_str().is_some_and(|t| t.starts_with("data:image/jpeg;base64,")));
    assert!(host.pill().is_some(), "mode pastille pendant le pilotage");
    assert_eq!(log.lock().excluded.first(), Some(&true));
    assert_eq!(log.lock().escape.first(), Some(&true));

    // Clic en coordonnées d'image → pixels physiques (×2000/1568).
    let a = api.clone();
    let r = pump(&mut host, move || tool(&a, "ComputerAction", json!({ "action": "left_click", "coordinate": [784, 392] })));
    assert!(r.get("error").is_none(), "{r}");
    let moved = log.lock().steps.iter().find_map(|s| if let Step::Move(x, y) = s { Some((*x, *y)) } else { None });
    let (x, y) = moved.expect("déplacement du pointeur");
    assert!((x - 1000).abs() <= 2 && (y - 500).abs() <= 2, "({x}, {y})");
    assert!(log.lock().steps.contains(&Step::Down(hector_core::computer::Button::Left)));

    // Clic sur la pastille (coin haut droit) : elle s'écarte d'abord, le clic a lieu.
    assert_eq!(host.pill().map(|p| p.corner), Some(Corner::TopRight));
    log.lock().steps.clear();
    let a = api.clone();
    let r = pump(&mut host, move || tool(&a, "ComputerAction", json!({ "action": "left_click", "coordinate": [1411, 31] })));
    assert!(r.get("error").is_none(), "{r}");
    assert_eq!(host.pill().map(|p| p.corner), Some(Corner::BottomLeft), "pastille éloignée du clic");
    assert!(log.lock().steps.iter().any(|s| matches!(s, Step::Move(x, _) if *x > 1700)));

    // Fenêtre que la souris traverse : le clic part à travers la vue, qui ne bouge plus et
    // s'estompe tant que l'utilisateur n'a pas repris la souris.
    log.lock().through = true;
    let a = api.clone();
    pump(&mut host, move || {
        let deadline = Instant::now() + Duration::from_secs(10);
        while a.get("/fixture/computer/info").unwrap()["state"]["passthrough"] != json!(true) {
            assert!(Instant::now() < deadline, "souris traversante jamais publiée");
            std::thread::sleep(Duration::from_millis(50));
        }
    });
    assert_eq!(log.lock().overlays.last(), Some(&Overlay::Through));
    log.lock().steps.clear();
    let a = api.clone();
    // [79, 721] → (101, 920) : sous la vue, en bas à gauche.
    let r = pump(&mut host, move || tool(&a, "ComputerAction", json!({ "action": "left_click", "coordinate": [79, 721] })));
    assert!(r.get("error").is_none(), "{r}");
    assert_eq!(host.pill().map(|p| p.corner), Some(Corner::BottomLeft), "la vue reste en place");
    assert_eq!(log.lock().overlays.last(), Some(&Overlay::Faded), "estompée : le pointeur du modèle est dessous");
    // L'utilisateur bouge la souris au-dessus de la vue : elle prend ses clics.
    log.lock().pointer = Some((110, 925));
    pump(&mut host, || std::thread::sleep(Duration::from_millis(60)));
    assert_eq!(log.lock().overlays.last(), Some(&Overlay::Solid));
    log.lock().pointer = Some((900, 500));
    pump(&mut host, || std::thread::sleep(Duration::from_millis(60)));
    assert_eq!(log.lock().overlays.last(), Some(&Overlay::Through));
    assert!(log.lock().yielded >= 1, "premier plan rendu à l'appli pilotée");

    // Saisie et touches.
    log.lock().steps.clear();
    let a = api.clone();
    let r = pump(&mut host, move || tool(&a, "ComputerAction", json!({ "action": "type", "text": "héllo\n" })));
    assert!(r.get("error").is_none(), "{r}");
    let a = api.clone();
    let r = pump(&mut host, move || tool(&a, "ComputerAction", json!({ "action": "key", "text": "ctrl+s" })));
    assert!(r.get("error").is_none(), "{r}");
    let steps = log.lock().steps.clone();
    assert_eq!(log.lock().expected.last(), Some(&Some(42)), "la fenêtre vérifiée doit rester devant");
    assert!(steps.contains(&Step::Text("héllo\n".into())), "{steps:?}");
    assert!(steps.iter().any(|s| matches!(s, Step::Keys(k) if k.iter().any(|x| x == "s"))), "{steps:?}");

    // Arbre d'accessibilité, puis action sur une ref.
    let a = api.clone();
    let r = pump(&mut host, move || tool(&a, "ComputerReadScreen", json!({ "app": "Paint" })));
    assert!(r.get("error").is_none(), "{r}");
    let out = r["output"].as_str().unwrap_or_default();
    assert!(out.contains("ref_1") && out.contains("Enregistrer") && out.contains("ref_2"), "{out}");
    let a = api.clone();
    let r = pump(&mut host, move || tool(&a, "ComputerAction", json!({ "action": "set_value", "ref": "ref_2", "text": "Carré" })));
    assert!(r.get("error").is_none(), "{r}");
    assert_eq!(log.lock().values, vec![("ref_2".to_owned(), "Carré".to_owned())]);
    let a = api.clone();
    let r = pump(&mut host, move || tool(&a, "ComputerAction", json!({ "action": "left_click", "ref": "ref_9" })));
    assert!(r["error"].as_str().is_some_and(|e| e.contains("ref_9")), "{r}");

    // Presse-papiers.
    let a = api.clone();
    pump(&mut host, move || tool(&a, "ComputerAction", json!({ "action": "write_clipboard", "text": "copié" })));
    let a = api.clone();
    let r = pump(&mut host, move || tool(&a, "ComputerAction", json!({ "action": "read_clipboard" })));
    assert!(r["output"].as_str().is_some_and(|o| o.contains("copié")), "{r}");

    // Tour interrompu pendant une longue saisie : le serveur annule la requête (`cancel`), la
    // fenêtre coupe la saisie au lieu de taper jusqu'au bout.
    let a = api.clone();
    let started = Instant::now();
    let r = pump(&mut host, move || {
        a.post("/fixture/computer/tool", &json!({ "name": "ComputerAction", "input": { "action": "type", "text": "lent" }, "abortAfterMs": 300 }))
            .unwrap_or_else(|e| json!({ "error": e.message }))
    });
    assert!(r.get("error").is_some(), "la requête abandonnée échoue côté serveur : {r}");
    let l = log.clone();
    pump(&mut host, move || {
        let deadline = Instant::now() + Duration::from_secs(5);
        while l.lock().cut == 0 {
            assert!(Instant::now() < deadline, "saisie jamais coupée");
            std::thread::sleep(Duration::from_millis(10));
        }
    });
    assert!(started.elapsed() < Duration::from_millis(2500), "coupée avant la fin des 3 s : {:?}", started.elapsed());

    // « Agrandir » : fenêtre normale, publiée au serveur ; les actions suivantes ne remettent
    // pas la pastille tant que le tour de la session continue.
    host.expand();
    assert!(host.pill().is_none());
    let a = api.clone();
    let expanded = pump(&mut host, move || {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let info = a.get("/fixture/computer/info").unwrap();
            if info["state"]["expanded"] == json!("fixture-computer") {
                return true;
            }
            assert!(Instant::now() < deadline, "session agrandie jamais publiée : {info}");
            std::thread::sleep(Duration::from_millis(50));
        }
    });
    assert!(expanded);
    let a = api.clone();
    let started = Instant::now();
    let r = pump(&mut host, move || tool(&a, "ComputerAction", json!({ "action": "screenshot" })));
    assert!(r.get("error").is_none(), "{r}");
    assert!(host.pill().is_none(), "pas de pastille après « Agrandir »");
    assert!(started.elapsed() < Duration::from_millis(1200), "le serveur n'attend pas la pastille");

    // Fin du tour : la session n'est plus « agrandie », l'action suivante remet la pastille.
    let a = api.clone();
    pump(&mut host, move || a.post("/fixture/computer/idle", &json!({})).unwrap());
    let a = api.clone();
    let r = pump(&mut host, move || tool(&a, "ComputerAction", json!({ "action": "screenshot" })));
    assert!(r.get("error").is_none(), "{r}");
    assert!(host.pill().is_some(), "pastille de retour au tour suivant");

    // « Arrêter » : le serveur reçoit l'arrêt de la session, la pastille disparaît.
    host.stop();
    assert!(host.pill().is_none());
    let a = api.clone();
    let stops = pump(&mut host, move || {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let info = a.get("/fixture/computer/info").unwrap();
            if info["stops"].as_array().is_some_and(|s| !s.is_empty()) {
                return info["stops"].clone();
            }
            assert!(Instant::now() < deadline, "arrêt jamais reçu");
            std::thread::sleep(Duration::from_millis(50));
        }
    });
    assert_eq!(stops, json!(["fixture-computer"]));
    assert_eq!(log.lock().excluded.last(), Some(&false), "fenêtre de nouveau visible aux captures");
    assert_eq!(log.lock().overlays.last(), Some(&Overlay::Off), "fenêtre de nouveau ordinaire");
    host.shutdown();
}
