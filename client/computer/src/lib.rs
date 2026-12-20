//! Contrôle de l'ordinateur d'Hector Code (contrat `docs/contrat-ordinateur.md`, §1, §4, §6).
//!
//! Le **serveur décide** (accès par appli, vérifications, coordonnées) ; le client **agit** sur
//! sa machine par le trait natif [`hector_core::computer::Computer`], installé par la coquille.
//! [`ComputerHost`] écoute `GET /api/code/computer/host/events` sur un fil de travail, exécute
//! les requêtes une à une sur un autre fil (jamais celui de l'interface), répond par
//! `POST host/result`, publie son état (écrans, place de la pastille) par `POST host/state` et
//! signale l'arrêt demandé par l'utilisateur (« Arrêter », Échap physique) par `POST host/stop`.
//!
//! Pastille : pendant que le modèle pilote, la fenêtre d'Hector se réduit en une pastille
//! toujours au premier plan, invisible aux captures. Ce crate tient son état ([`Pill`]) ; la
//! coquille applique les commandes de fenêtre et la dessine ([`pill_ui`]).

pub mod exec;

use std::sync::Arc;
use std::sync::mpsc::{self, Sender};
use std::time::{Duration, Instant};

use hector_core::api::{Api, ApiError, Cancel, Flow, StreamEnd, StreamOptions};
use hector_core::computer::{self, Rect};
use hector_core::{Inbox, Outbox, Task};
use parking_lot::Mutex;
use serde_json::{Value, json};

pub const EVENTS_PATH: &str = "/api/code/computer/host/events";
pub const RESULT_PATH: &str = "/api/code/computer/host/result";
pub const STATE_PATH: &str = "/api/code/computer/host/state";
pub const STOP_PATH: &str = "/api/code/computer/host/stop";

/// Coin de l'écran principal où se tient la pastille.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Corner {
    TopRight,
    TopLeft,
    BottomRight,
    BottomLeft,
}

impl Corner {
    /// Coin le plus éloigné d'un point (pixels physiques) dans un écran.
    pub fn away_from(x: i32, y: i32, screen: Rect) -> Corner {
        let right = x < screen.x + screen.width / 2;
        let bottom = y < screen.y + screen.height / 2;
        match (right, bottom) {
            (true, false) => Corner::TopRight,
            (false, false) => Corner::TopLeft,
            (true, true) => Corner::BottomRight,
            (false, true) => Corner::BottomLeft,
        }
    }
}

/// Mode pastille actif : session qui pilote, action en cours, coin.
#[derive(Clone, Debug, PartialEq)]
pub struct Pill {
    pub session: String,
    pub label: Option<String>,
    pub corner: Corner,
}

/// Événement du serveur (contrat §1.1).
#[derive(Clone, Debug, PartialEq)]
pub enum HostEvent {
    Hello,
    Request { id: String, op: String, args: Value },
    Pill { session: String, active: bool, label: Option<String>, avoid: Option<(i32, i32)> },
    Forget { session: String },
    /// Requête abandonnée par le serveur (tour interrompu, délai dépassé) : une saisie en cours
    /// s'arrête, une requête pas encore commencée n'est pas exécutée.
    Cancel { id: String },
}

fn valid_session(s: &str) -> bool {
    !s.is_empty() && s.chars().count() <= 200 && !s.chars().any(char::is_control)
}

/// Lit un événement du flux (None : inconnu ou invalide, ignoré).
pub fn parse_event(v: &Value) -> Option<HostEvent> {
    let s = |k: &str| v.get(k).and_then(Value::as_str);
    let session = || s("sessionId").filter(|x| valid_session(x)).map(str::to_owned);
    match s("type")? {
        "hello" => Some(HostEvent::Hello),
        "request" => Some(HostEvent::Request {
            id: s("id").filter(|i| !i.is_empty() && i.len() <= 40)?.to_owned(),
            op: s("op")?.to_owned(),
            args: v.get("args").cloned().unwrap_or_else(|| json!({})),
        }),
        "pill" => Some(HostEvent::Pill {
            session: session()?,
            active: v.get("active").and_then(Value::as_bool) == Some(true),
            label: s("label").map(|l| l.chars().take(120).collect()),
            avoid: v.get("avoid").and_then(|a| Some((a.get("x")?.as_i64()? as i32, a.get("y")?.as_i64()? as i32))),
        }),
        "forget" => Some(HostEvent::Forget { session: session()? }),
        "cancel" => Some(HostEvent::Cancel { id: s("id").filter(|i| !i.is_empty() && i.len() <= 40)?.to_owned() }),
        _ => None,
    }
}

enum Msg {
    Connected,
    Disconnected,
    Event(HostEvent),
}

/// Requête à exécuter sur le fil de travail.
struct Job {
    id: String,
    op: String,
    args: Value,
}

/// Requêtes vues par le fil de travail : celle qui s'exécute, et celles que le serveur a
/// annulées avant qu'elles commencent (gardées un temps, au plus `CANCELED_KEPT`).
#[derive(Default)]
struct Jobs {
    running: Option<String>,
    canceled: Vec<String>,
}

const CANCELED_KEPT: usize = 32;

/// Lien avec le serveur et état de la pastille.
pub struct ComputerHost {
    api: Api,
    ctx: egui::Context,
    inbox: Inbox<Msg>,
    cancel: Cancel,
    connected: bool,
    jobs: Option<Sender<Job>>,
    pill: Option<Pill>,
    /// Session dont l'utilisateur a agrandi la fenêtre (« Agrandir ») : ses événements de
    /// pastille sont ignorés jusqu'à la fin du tour.
    expanded: Option<String>,
    /// Session de la pastille, lue par le crochet d'Échap (autre fil).
    current: Arc<Mutex<Option<String>>>,
    /// Place de la pastille (pixels physiques), donnée par la coquille.
    pill_rect: Option<Rect>,
    sent: Option<Value>,
    want: Option<Value>,
    inflight: Option<Task<Result<Value, ApiError>>>,
    /// Dernière lecture des écrans (relue au plus toutes les 5 s).
    displays: Option<(Instant, Value)>,
    /// Requête en cours et requêtes annulées, partagées avec le fil de travail.
    jobs_state: Arc<Mutex<Jobs>>,
}

impl ComputerHost {
    /// Ouvre le flux et le fil d'exécution (reconnexion automatique).
    pub fn start(api: Api, ctx: &egui::Context) -> Self {
        let inbox = Inbox::new(ctx);
        let cancel = Cancel::new();
        let (a, c) = (api.clone(), cancel.clone());
        inbox.sender().spawn(move |out| listen(a, c, out));
        let (tx, rx) = mpsc::channel::<Job>();
        let worker_api = api.clone();
        let jobs_state = Arc::new(Mutex::new(Jobs::default()));
        let worker_jobs = jobs_state.clone();
        std::thread::Builder::new()
            .name("hector-computer".into())
            .spawn(move || {
                while let Ok(job) = rx.recv() {
                    let skipped = {
                        let mut j = worker_jobs.lock();
                        let at = j.canceled.iter().position(|c| *c == job.id);
                        if let Some(i) = at {
                            j.canceled.remove(i);
                        } else {
                            j.running = Some(job.id.clone());
                        }
                        at.is_some()
                    };
                    let body = match computer::get() {
                        _ if skipped => json!({ "id": job.id, "ok": false, "error": "Canceled before it started." }),
                        Some(c) => match exec::execute(c, &job.op, &job.args) {
                            Ok(result) => json!({ "id": job.id, "ok": true, "result": result }),
                            Err(error) => json!({ "id": job.id, "ok": false, "error": error }),
                        },
                        None => json!({ "id": job.id, "ok": false, "error": "Computer use is unavailable on this system." }),
                    };
                    worker_jobs.lock().running = None;
                    if let Err(e) = worker_api.post(RESULT_PATH, &body) {
                        eprintln!("[ordinateur] réponse non transmise : {}", e.message);
                    }
                }
            })
            .ok();
        let current = Arc::new(Mutex::new(None::<String>));
        if let Some(c) = computer::get() {
            let (stop_api, session) = (api.clone(), current.clone());
            c.watch_escape(Box::new(move || {
                let Some(s) = session.lock().clone() else { return };
                // La saisie en cours s'arrête tout de suite, sans attendre le serveur.
                if let Some(c) = computer::get() {
                    c.abort_input();
                }
                let api = stop_api.clone();
                std::thread::spawn(move || {
                    let _ = api.post(STOP_PATH, &json!({ "sessionId": s }));
                });
            }));
        }
        ComputerHost {
            api,
            ctx: ctx.clone(),
            inbox,
            cancel,
            connected: false,
            jobs: Some(tx),
            pill: None,
            expanded: None,
            current,
            pill_rect: None,
            sent: None,
            want: None,
            inflight: None,
            displays: None,
            jobs_state,
        }
    }

    pub fn connected(&self) -> bool {
        self.connected
    }

    /// Pastille active (la coquille réduit la fenêtre et la dessine).
    pub fn pill(&self) -> Option<&Pill> {
        self.pill.as_ref()
    }

    /// Place de la pastille à l'écran (pixels physiques), à chaque image où elle est affichée.
    pub fn set_pill_rect(&mut self, rect: Option<Rect>) {
        self.pill_rect = rect;
    }

    /// « Arrêter » : le serveur interrompt le tour de la session.
    pub fn stop(&mut self) {
        if let Some(p) = &self.pill {
            if let Some(c) = computer::get() {
                c.abort_input();
            }
            let (api, s) = (self.api.clone(), p.session.clone());
            std::thread::spawn(move || {
                let _ = api.post(STOP_PATH, &json!({ "sessionId": s }));
            });
        }
        self.leave_pill();
    }

    /// « Agrandir » : fenêtre normale, le tour continue sans pastille.
    pub fn expand(&mut self) {
        if let Some(p) = &self.pill {
            self.expanded = Some(p.session.clone());
        }
        self.leave_pill();
    }

    fn leave_pill(&mut self) {
        if self.pill.take().is_some() {
            *self.current.lock() = None;
            if let Some(c) = computer::get() {
                c.set_capture_excluded(false);
                c.set_escape_watch(false);
            }
        }
        self.pill_rect = None;
    }

    fn enter_pill(&mut self, session: String, label: Option<String>, avoid: Option<(i32, i32)>) {
        let screen = computer::get().and_then(|c| c.displays().into_iter().next()).map(|d| d.rect).unwrap_or_default();
        let corner = match (avoid, &self.pill) {
            (Some((x, y)), _) => Corner::away_from(x, y, screen),
            (None, Some(p)) => p.corner,
            (None, None) => Corner::TopRight,
        };
        if self.pill.is_none() {
            if let Some(c) = computer::get() {
                c.set_capture_excluded(true);
                c.set_escape_watch(true);
            }
        }
        *self.current.lock() = Some(session.clone());
        self.pill = Some(Pill { session, label, corner });
    }

    /// À chaque image : événements du serveur, requêtes, publication de l'état.
    pub fn poll(&mut self) {
        for m in self.inbox.drain() {
            match m {
                Msg::Connected => {
                    self.connected = true;
                    self.sent = None;
                    self.displays = None;
                }
                Msg::Disconnected => {
                    self.connected = false;
                    self.sent = None;
                    self.want = None;
                    self.leave_pill();
                }
                Msg::Event(HostEvent::Hello) => self.sent = None,
                Msg::Event(HostEvent::Request { id, op, args }) => {
                    if let Some(tx) = &self.jobs {
                        let _ = tx.send(Job { id, op, args });
                    }
                }
                Msg::Event(HostEvent::Pill { session, active, label, avoid }) => {
                    if !active {
                        if self.expanded.as_deref() == Some(session.as_str()) {
                            self.expanded = None;
                        }
                        if self.pill.as_ref().is_some_and(|p| p.session == session) {
                            self.leave_pill();
                        }
                    } else if self.expanded.as_deref() != Some(session.as_str()) {
                        self.enter_pill(session, label, avoid);
                    }
                }
                Msg::Event(HostEvent::Forget { session }) => {
                    if self.pill.as_ref().is_some_and(|p| p.session == session) {
                        self.leave_pill();
                    }
                }
                Msg::Event(HostEvent::Cancel { id }) => {
                    let mut j = self.jobs_state.lock();
                    if j.running.as_deref() == Some(id.as_str()) {
                        if let Some(c) = computer::get() {
                            c.abort_input();
                        }
                    } else {
                        if j.canceled.len() >= CANCELED_KEPT {
                            j.canceled.remove(0);
                        }
                        j.canceled.push(id);
                    }
                }
            }
        }
        self.publish();
    }

    fn state(&mut self) -> Value {
        let fresh = self.displays.as_ref().is_some_and(|(at, _)| at.elapsed() < Duration::from_secs(5));
        if !fresh {
            let list = computer::get().map(|c| c.displays().iter().map(exec::display_json).collect::<Vec<_>>()).unwrap_or_default();
            self.displays = Some((Instant::now(), json!(list)));
        }
        let displays = self.displays.as_ref().map(|(_, v)| v.clone()).unwrap_or_else(|| json!([]));
        let available = computer::available();
        json!({
            "available": available,
            "error": if available { Value::Null } else { json!("Computer use is only available in the Hector desktop app on Windows.") },
            "displays": displays,
            "pill": if self.pill.is_some() { self.pill_rect.as_ref().map(exec::rect_json).unwrap_or(Value::Null) } else { Value::Null },
            // Session agrandie par l'utilisateur : le serveur n'attend plus de pastille pour elle.
            "expanded": self.expanded,
        })
    }

    fn publish(&mut self) {
        if let Some(t) = self.inflight.as_mut() {
            match t.take() {
                Some(Ok(_)) => self.inflight = None,
                Some(Err(e)) => {
                    self.inflight = None;
                    if e.is_network() {
                        self.sent = None;
                    }
                }
                None if t.is_pending() => return,
                None => self.inflight = None,
            }
        }
        if !self.connected {
            return;
        }
        let state = self.state();
        if self.sent.as_ref() == Some(&state) {
            return;
        }
        self.want = Some(state.clone());
        self.sent = Some(state.clone());
        let api = self.api.clone();
        self.inflight = Some(Task::spawn(&self.ctx, move || api.post(STATE_PATH, &state)));
    }

    /// Fin de l'application.
    pub fn shutdown(&mut self) {
        self.leave_pill();
        self.cancel.cancel();
        self.jobs = None;
    }
}

impl Drop for ComputerHost {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

/// Fil d'écoute : flux SSE, reconnexion avec attente croissante.
fn listen(api: Api, cancel: Cancel, out: Outbox<Msg>) {
    let mut delay = Duration::from_secs(1);
    loop {
        if cancel.is_cancelled() {
            return;
        }
        let opts = StreamOptions { cancel: Some(cancel.clone()), idle_timeout: Some(Duration::from_secs(45)) };
        let opened = std::cell::Cell::new(false);
        let started = Instant::now();
        let res = api.stream_with_open(
            "GET",
            EVENTS_PATH,
            None,
            &opts,
            || {
                opened.set(true);
                out.send(Msg::Connected);
            },
            |ev| {
                if let Some(e) = parse_event(&ev.json()) {
                    if !out.send(Msg::Event(e)) {
                        return Flow::Stop;
                    }
                }
                Flow::Continue
            },
        );
        if cancel.is_cancelled() {
            return;
        }
        if opened.get() && !out.send(Msg::Disconnected) {
            return;
        }
        delay = match &res {
            Err(e) if e.status == 404 => Duration::from_secs(60),
            Ok(StreamEnd::Closed) | Ok(StreamEnd::Stopped) => Duration::from_secs(10),
            Err(_) if opened.get() && started.elapsed() > Duration::from_secs(30) => Duration::from_secs(1),
            Err(_) => (delay * 2).min(Duration::from_secs(5)),
        };
        let until = Instant::now() + delay;
        while Instant::now() < until {
            if cancel.is_cancelled() {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

/// Taille de la pastille (points logiques).
pub const PILL_SIZE: egui::Vec2 = egui::vec2(300.0, 56.0);

/// Ce que l'utilisateur a demandé depuis la pastille.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PillAction {
    Stop,
    Expand,
}

/// Dessine le contenu de la pastille (la fenêtre entière en mode pastille).
pub fn pill_ui(ui: &mut egui::Ui, pill: &Pill) -> Option<PillAction> {
    use hector_core::theme::{ACCENT, BG_ELEV, BORDER, TEXT, TEXT_DIM};
    use hector_core::widgets::Btn;
    let mut action = None;
    let frame = egui::Frame::new().fill(*BG_ELEV).stroke(egui::Stroke::new(1.0, BORDER)).corner_radius(12).inner_margin(egui::Margin::symmetric(12, 8));
    frame.show(ui, |ui| {
        ui.set_min_size(ui.available_size());
        ui.horizontal_centered(|ui| {
            hector_core::motion::spinner(ui, 14.0, ACCENT);
            ui.add_space(6.0);
            ui.vertical(|ui| {
                ui.label(egui::RichText::new("Hector pilote l’ordinateur").size(12.0).color(TEXT_DIM));
                let label = pill.label.as_deref().unwrap_or("En cours…");
                ui.add(egui::Label::new(egui::RichText::new(label).size(13.0).color(TEXT)).truncate());
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if Btn::primary("Arrêter").show(ui).on_hover_text("Arrête le tour (ou appuyez sur Échap)").clicked() {
                    action = Some(PillAction::Stop);
                }
                if Btn::ghost("Agrandir").show(ui).on_hover_text("Revenir à la fenêtre d’Hector ; le tour continue").clicked() {
                    action = Some(PillAction::Expand);
                }
            });
        });
    });
    action
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_of_the_contract() {
        assert_eq!(parse_event(&json!({"type":"hello"})), Some(HostEvent::Hello));
        assert_eq!(
            parse_event(&json!({"type":"request","id":"r1","op":"screenshot","args":{"display":0}})),
            Some(HostEvent::Request { id: "r1".into(), op: "screenshot".into(), args: json!({"display":0}) })
        );
        assert_eq!(
            parse_event(&json!({"type":"pill","sessionId":"s1","active":true,"label":"Clic","avoid":{"x":10,"y":20}})),
            Some(HostEvent::Pill { session: "s1".into(), active: true, label: Some("Clic".into()), avoid: Some((10, 20)) })
        );
        assert_eq!(parse_event(&json!({"type":"pill","sessionId":"s1","active":false,"label":null})), Some(HostEvent::Pill { session: "s1".into(), active: false, label: None, avoid: None }));
        assert_eq!(parse_event(&json!({"type":"forget","sessionId":"s1"})), Some(HostEvent::Forget { session: "s1".into() }));
        assert_eq!(parse_event(&json!({"type":"cancel","id":"r7"})), Some(HostEvent::Cancel { id: "r7".into() }));
        assert_eq!(parse_event(&json!({"type":"cancel"})), None);
        assert_eq!(parse_event(&json!({"type":"request","op":"x"})), None);
        assert_eq!(parse_event(&json!({"type":"pill","active":true})), None);
        assert_eq!(parse_event(&json!({"type":"inconnu"})), None);
    }

    #[test]
    fn the_pill_moves_to_the_corner_away_from_a_click() {
        let s = Rect { x: 0, y: 0, width: 2000, height: 1000 };
        assert_eq!(Corner::away_from(1800, 40, s), Corner::BottomLeft);
        assert_eq!(Corner::away_from(100, 40, s), Corner::BottomRight);
        assert_eq!(Corner::away_from(100, 900, s), Corner::TopRight);
        assert_eq!(Corner::away_from(1900, 900, s), Corner::TopLeft);
    }
}
