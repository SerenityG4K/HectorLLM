//! Exécution des requêtes du serveur (contrat §1.3) sur le trait natif
//! [`hector_core::computer::Computer`] : lecture des arguments JSON, appel, mise en forme du
//! résultat. Toujours sur un fil de travail (une capture ou un arbre d'accessibilité peut
//! prendre une seconde). Les messages d'erreur vont au modèle : en anglais.

use std::time::{Duration, Instant};

use hector_core::computer::{self, App, Button, Computer, Display, ElementAction, Node, Rect, Step, Window};
use serde_json::{Value, json};

/// Attente de la fenêtre d'une appli lancée.
const OPEN_WAIT: Duration = Duration::from_secs(10);

pub fn rect_json(r: &Rect) -> Value {
    json!({ "x": r.x, "y": r.y, "width": r.width, "height": r.height })
}

pub fn window_json(w: &Window) -> Value {
    json!({ "id": w.id, "title": w.title, "exe": w.exe, "path": w.path, "pid": w.pid, "rect": rect_json(&w.rect), "minimized": w.minimized })
}

pub fn display_json(d: &Display) -> Value {
    json!({ "id": d.id, "primary": d.primary, "x": d.rect.x, "y": d.rect.y, "width": d.rect.width, "height": d.rect.height, "scale": d.scale })
}

fn node_json(n: &Node) -> Value {
    let mut v = json!({ "ref": n.reference, "role": n.role, "name": n.name, "depth": n.depth });
    if let Some(value) = &n.value {
        v["value"] = json!(value);
    }
    if !n.states.is_empty() {
        v["states"] = json!(n.states);
    }
    if let Some(r) = &n.rect {
        v["rect"] = rect_json(r);
    }
    v
}

fn int(v: &Value, k: &str) -> Option<i64> {
    v.get(k).and_then(|x| x.as_i64().or_else(|| x.as_f64().map(|f| f.round() as i64)))
}

fn rect_arg(v: &Value) -> Option<Rect> {
    let r = Rect { x: int(v, "x")? as i32, y: int(v, "y")? as i32, width: int(v, "width")? as i32, height: int(v, "height")? as i32 };
    (r.width > 0 && r.height > 0).then_some(r)
}

fn button(v: &Value) -> Result<Button, String> {
    match v.as_str() {
        Some("left") => Ok(Button::Left),
        Some("right") => Ok(Button::Right),
        Some("middle") => Ok(Button::Middle),
        other => Err(format!("Unknown mouse button {other:?}.")),
    }
}

/// Étapes d'entrée du serveur → [`Step`].
pub fn parse_steps(v: &Value) -> Result<Vec<Step>, String> {
    let list = v.as_array().ok_or("steps must be an array.")?;
    let mut out = Vec::with_capacity(list.len());
    for s in list {
        let o = s.as_object().ok_or("Each step must be an object.")?;
        let (k, val) = o.iter().next().ok_or("Empty step.")?;
        let key = |x: &Value| x.as_str().map(str::to_owned).ok_or_else(|| format!("{k}: key name expected."));
        out.push(match k.as_str() {
            "move" => {
                let a = val.as_array().filter(|a| a.len() == 2).ok_or("move: [x, y] expected.")?;
                let n = |i: usize| a[i].as_f64().map(|f| f.round() as i32).ok_or("move: numbers expected.");
                Step::Move(n(0)?, n(1)?)
            }
            "down" => Step::Down(button(val)?),
            "up" => Step::Up(button(val)?),
            "wheel" => Step::Wheel { dx: int(val, "dx").unwrap_or(0) as i32, dy: int(val, "dy").unwrap_or(0) as i32 },
            "keys" => Step::Keys(val.as_array().ok_or("keys: array expected.")?.iter().map(key).collect::<Result<_, _>>()?),
            "keydown" => Step::KeyDown(key(val)?),
            "keyup" => Step::KeyUp(key(val)?),
            "text" => Step::Text(val.as_str().ok_or("text: string expected.")?.to_owned()),
            "sleep" => Step::Sleep(val.as_u64().unwrap_or(0).min(10_000)),
            other => return Err(format!("Unknown input step \"{other}\".")),
        });
    }
    Ok(out)
}

fn display_of(c: &dyn Computer, args: &Value) -> Result<Display, String> {
    let list = c.displays();
    match int(args, "display") {
        Some(id) => list.into_iter().find(|d| i64::from(d.id) == id).ok_or_else(|| format!("Unknown display {id}.")),
        None => list.into_iter().next().ok_or_else(|| "No display found.".to_owned()),
    }
}

fn shot(c: &dyn Computer, rect: Rect, args: &Value, default_side: u32) -> Result<Value, String> {
    let (w, h, rgba) = c.capture(rect)?;
    let max_side = int(args, "maxSide").map(|n| n.clamp(64, 4096) as u32).unwrap_or(default_side);
    let quality = int(args, "quality").map(|n| n.clamp(30, 95) as u8).unwrap_or(80);
    let thumb = int(args, "thumb").map(|n| n.clamp(0, 1024) as u32).unwrap_or(0);
    let e = computer::encode(w, h, rgba, max_side, quality, thumb)?;
    // Pixels physiques par pixel d'image : la capture est à la taille physique du rectangle.
    let scale = if e.width > 0 { f64::from(rect.width) / f64::from(e.width) } else { 1.0 };
    Ok(json!({ "jpeg": e.jpeg, "thumb": e.thumb, "width": e.width, "height": e.height, "origin": { "x": rect.x, "y": rect.y }, "scale": scale }))
}

fn norm(s: &str) -> String {
    s.trim().to_lowercase().trim_end_matches(".exe").to_owned()
}

/// Appli demandée par le serveur (nom résolu, exe) parmi les applis installées.
fn find_app(apps: &[App], name: &str, exe: &str) -> Option<App> {
    let (n, e) = (norm(name), norm(exe));
    apps.iter()
        .find(|a| !n.is_empty() && norm(&a.name) == n)
        .or_else(|| apps.iter().find(|a| !e.is_empty() && norm(&a.exe) == e))
        .or_else(|| apps.iter().find(|a| !n.is_empty() && norm(&a.name).starts_with(&n)))
        .cloned()
}

/// Lance une appli puis attend une fenêtre de son exécutable (ou une nouvelle fenêtre au
/// premier plan pour une appli du Store, dont l'exécutable est inconnu).
fn open_app(c: &dyn Computer, args: &Value) -> Result<Value, String> {
    let name = args.get("name").and_then(Value::as_str).unwrap_or_default();
    let exe = args.get("exe").and_then(Value::as_str).unwrap_or_default();
    let app = find_app(&c.apps(), name, exe).ok_or_else(|| format!("App \"{name}\" not found among the installed apps."))?;
    let before: Vec<u64> = c.windows().iter().map(|w| w.id).collect();
    let want = norm(if app.exe.is_empty() { exe } else { &app.exe });
    c.launch(&app)?;
    let start = Instant::now();
    while start.elapsed() < OPEN_WAIT {
        std::thread::sleep(Duration::from_millis(250));
        let found = c.windows().into_iter().find(|w| (!want.is_empty() && norm(&w.exe) == want) || (want.is_empty() && !before.contains(&w.id)));
        if let Some(w) = found {
            // Attente courte : la fenêtre finit de se dessiner, puis au premier plan.
            std::thread::sleep(Duration::from_millis(300));
            let w = c.focus(w.id).unwrap_or(w);
            return Ok(json!({ "window": window_json(&w), "launched": app.name }));
        }
    }
    Ok(json!({ "window": Value::Null, "launched": app.name }))
}

/// La requête bouge-t-elle la souris (clic, molette, déplacement) ?
pub(crate) fn uses_mouse(op: &str, args: &Value) -> bool {
    let mouse = |s: &Value| ["move", "down", "up", "wheel"].iter().any(|k| s.get(k).is_some());
    op == "input" && args.get("steps").and_then(Value::as_array).is_some_and(|l| l.iter().any(mouse))
}

/// Exécute une requête ; `Err` = message pour le modèle.
pub fn execute(c: &dyn Computer, op: &str, args: &Value) -> Result<Value, String> {
    match op {
        "screenshot" => {
            let d = display_of(c, args)?;
            let mut v = shot(c, d.rect, args, 1568)?;
            v["display"] = json!(d.id);
            Ok(v)
        }
        "zoom" => {
            let rect = args.get("rect").and_then(rect_arg).ok_or("zoom: rect {x, y, width, height} expected.")?;
            shot(c, rect, args, 1024)
        }
        "foreground" => Ok(json!({ "window": c.foreground().as_ref().map(window_json) })),
        "window_at" => {
            let (x, y) = (int(args, "x").ok_or("window_at: x expected.")?, int(args, "y").ok_or("window_at: y expected.")?);
            Ok(json!({ "window": c.window_at(x as i32, y as i32).as_ref().map(window_json) }))
        }
        "windows" => Ok(json!({ "windows": c.windows().iter().map(window_json).collect::<Vec<_>>() })),
        "input" => {
            let steps = parse_steps(args.get("steps").unwrap_or(&Value::Null))?;
            let (x, y) = c.input(&steps, int(args, "expect").map(|id| id as u64))?;
            Ok(json!({ "cursor": { "x": x, "y": y } }))
        }
        "focus" => {
            let id = int(args, "window").ok_or("focus: window id expected.")?;
            Ok(json!({ "window": window_json(&c.focus(id as u64)?) }))
        }
        "open_app" => open_app(c, args),
        "apps" => {
            let q = norm(args.get("query").and_then(Value::as_str).unwrap_or_default());
            let apps: Vec<Value> = c.apps().iter().filter(|a| q.is_empty() || norm(&a.name).contains(&q) || norm(&a.exe).contains(&q)).map(|a| json!({ "name": a.name, "exe": a.exe })).collect();
            Ok(json!({ "apps": apps }))
        }
        "tree" => {
            let id = int(args, "window").ok_or("tree: window id expected.")?;
            let interactive = args.get("filter").and_then(Value::as_str) != Some("all");
            let max = int(args, "maxNodes").map(|n| n.clamp(10, 5000) as usize).unwrap_or(800);
            let (nodes, truncated) = c.tree(id as u64, interactive, max)?;
            Ok(json!({ "nodes": nodes.iter().map(node_json).collect::<Vec<_>>(), "truncated": truncated }))
        }
        "element" => {
            let r = args.get("ref").and_then(Value::as_str).ok_or("element: ref expected.")?;
            let action = ElementAction::parse(args.get("do").and_then(Value::as_str).unwrap_or("point")).ok_or("element: unknown action.")?;
            let e = c.element(r, action, args.get("value").and_then(Value::as_str))?;
            Ok(json!({
                "point": e.point.map(|(x, y)| json!({ "x": x, "y": y })),
                "window": e.window.as_ref().map(window_json),
                "name": e.name,
            }))
        }
        "clipboard" => match args.get("write").and_then(Value::as_str) {
            Some(text) => c.clipboard(Some(text)).map(|_| json!({})),
            None => c.clipboard(None).map(|text| json!({ "text": text })),
        },
        other => Err(format!("Unknown request \"{other}\" (the Hector window may be older than the server).")),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use hector_core::computer::Element;
    use parking_lot::Mutex;

    /// Ordinateur simulé : un écran 200×100, deux fenêtres, des entrées relevées.
    #[derive(Default)]
    pub struct Fake {
        pub steps: Mutex<Vec<Step>>,
        pub expected: Mutex<Vec<Option<u64>>>,
        pub launched: Mutex<Vec<String>>,
        pub clipboard: Mutex<String>,
    }

    pub fn win(id: u64, exe: &str) -> Window {
        Window { id, title: format!("Fenêtre {id}"), exe: exe.into(), path: None, pid: 1, rect: Rect { x: 0, y: 0, width: 100, height: 100 }, minimized: false }
    }

    impl Computer for Fake {
        fn displays(&self) -> Vec<Display> {
            vec![Display { id: 0, primary: true, rect: Rect { x: 0, y: 0, width: 200, height: 100 }, scale: 1.0 }]
        }
        fn capture(&self, r: Rect) -> Result<(u32, u32, Vec<u8>), String> {
            Ok((r.width as u32, r.height as u32, vec![200; (r.width * r.height * 4) as usize]))
        }
        fn foreground(&self) -> Option<Window> {
            Some(win(1, "notepad.exe"))
        }
        fn window_at(&self, x: i32, _y: i32) -> Option<Window> {
            (x < 100).then(|| win(1, "notepad.exe"))
        }
        fn windows(&self) -> Vec<Window> {
            let mut v = vec![win(1, "notepad.exe")];
            if !self.launched.lock().is_empty() {
                v.push(win(2, "mspaint.exe"));
            }
            v
        }
        fn input(&self, steps: &[Step], expect: Option<u64>) -> Result<(i32, i32), String> {
            self.expected.lock().push(expect);
            self.steps.lock().extend_from_slice(steps);
            Ok((7, 8))
        }
        fn focus(&self, id: u64) -> Result<Window, String> {
            Ok(win(id, if id == 2 { "mspaint.exe" } else { "notepad.exe" }))
        }
        fn apps(&self) -> Vec<App> {
            vec![App { name: "Paint".into(), exe: "mspaint.exe".into(), target: "C:\\Paint.lnk".into() }]
        }
        fn launch(&self, app: &App) -> Result<(), String> {
            self.launched.lock().push(app.name.clone());
            Ok(())
        }
        fn tree(&self, _window: u64, _interactive: bool, _max: usize) -> Result<(Vec<Node>, bool), String> {
            Ok((vec![Node { reference: "ref_1".into(), role: "button".into(), name: "OK".into(), value: None, states: vec!["focused".into()], rect: None, depth: 0 }], false))
        }
        fn element(&self, reference: &str, _a: ElementAction, _v: Option<&str>) -> Result<Element, String> {
            if reference == "ref_1" { Ok(Element { point: Some((10, 20)), window: Some(win(1, "notepad.exe")), name: "OK".into() }) } else { Err("Unknown ref.".into()) }
        }
        fn clipboard(&self, write: Option<&str>) -> Result<String, String> {
            if let Some(t) = write {
                *self.clipboard.lock() = t.into();
            }
            Ok(self.clipboard.lock().clone())
        }
        fn set_capture_excluded(&self, _excluded: bool) {}
        fn watch_escape(&self, _on_escape: Box<dyn Fn() + Send + Sync>) {}
        fn set_escape_watch(&self, _watching: bool) {}
    }

    #[test]
    fn screenshot_gives_the_image_geometry() {
        let v = execute(&Fake::default(), "screenshot", &json!({ "maxSide": 100, "thumb": 20 })).unwrap();
        assert_eq!((v["width"].as_u64(), v["height"].as_u64()), (Some(100), Some(50)));
        assert_eq!(v["scale"].as_f64(), Some(2.0));
        assert_eq!(v["origin"], json!({ "x": 0, "y": 0 }));
        assert_eq!(v["display"], json!(0));
        assert!(v["thumb"].is_string());
        assert!(execute(&Fake::default(), "screenshot", &json!({ "display": 3 })).unwrap_err().contains("Unknown display 3"));
    }

    #[test]
    fn input_steps_are_parsed_and_injected() {
        let f = Fake::default();
        let v = execute(&f, "input", &json!({ "steps": [{ "move": [10, 20] }, { "down": "left" }, { "up": "left" }, { "wheel": { "dx": 0, "dy": 3 } }, { "keys": ["ctrl", "s"] }, { "text": "é\n" }, { "sleep": 5 }] })).unwrap();
        assert_eq!(v["cursor"], json!({ "x": 7, "y": 8 }));
        assert_eq!(*f.steps.lock(), vec![Step::Move(10, 20), Step::Down(Button::Left), Step::Up(Button::Left), Step::Wheel { dx: 0, dy: 3 }, Step::Keys(vec!["ctrl".into(), "s".into()]), Step::Text("é\n".into()), Step::Sleep(5)]);
        execute(&f, "input", &json!({ "steps": [{ "keys": ["enter"] }], "expect": 42 })).unwrap();
        assert_eq!(*f.expected.lock(), vec![None, Some(42)], "fenêtre à garder au premier plan");
        assert!(execute(&f, "input", &json!({ "steps": [{ "fly": 1 }] })).unwrap_err().contains("Unknown input step"));
        assert!(execute(&f, "input", &json!({ "steps": [{ "down": "thumb" }] })).unwrap_err().contains("Unknown mouse button"));
    }

    #[test]
    fn only_mouse_steps_go_through_the_view() {
        assert!(uses_mouse("input", &json!({ "steps": [{ "sleep": 5 }, { "move": [1, 2] }] })));
        assert!(uses_mouse("input", &json!({ "steps": [{ "wheel": { "dy": 1 } }] })));
        assert!(!uses_mouse("input", &json!({ "steps": [{ "keys": ["a"] }, { "text": "move" }] })));
        assert!(!uses_mouse("element", &json!({ "ref": "ref_1" })));
    }

    #[test]
    fn windows_tree_element_clipboard_and_unknown_ops() {
        let f = Fake::default();
        assert_eq!(execute(&f, "window_at", &json!({ "x": 150, "y": 5 })).unwrap(), json!({ "window": null }));
        assert_eq!(execute(&f, "foreground", &json!({})).unwrap()["window"]["exe"], json!("notepad.exe"));
        let t = execute(&f, "tree", &json!({ "window": 1 })).unwrap();
        assert_eq!(t["nodes"][0], json!({ "ref": "ref_1", "role": "button", "name": "OK", "depth": 0, "states": ["focused"] }));
        assert_eq!(execute(&f, "element", &json!({ "ref": "ref_1" })).unwrap()["point"], json!({ "x": 10, "y": 20 }));
        assert!(execute(&f, "element", &json!({ "ref": "ref_9" })).is_err());
        execute(&f, "clipboard", &json!({ "write": "collé" })).unwrap();
        assert_eq!(execute(&f, "clipboard", &json!({})).unwrap()["text"], json!("collé"));
        assert!(execute(&f, "teleport", &json!({})).unwrap_err().contains("Unknown request"));
    }

    #[test]
    fn open_app_launches_then_waits_for_its_window() {
        let f = Fake::default();
        let v = execute(&f, "open_app", &json!({ "name": "Paint", "exe": "mspaint.exe" })).unwrap();
        assert_eq!(*f.launched.lock(), vec!["Paint".to_owned()]);
        assert_eq!(v["window"]["exe"], json!("mspaint.exe"));
        assert!(execute(&f, "open_app", &json!({ "name": "Inconnue" })).unwrap_err().contains("not found"));
        assert_eq!(execute(&f, "apps", &json!({ "query": "pai" })).unwrap(), json!({ "apps": [{ "name": "Paint", "exe": "mspaint.exe" }] }));
    }
}
