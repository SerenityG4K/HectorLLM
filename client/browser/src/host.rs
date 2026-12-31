//! Protocole hôte (contrat §1) : la fenêtre d'Hector héberge les vues, le serveur les
//! pilote par CDP. Le client écoute `GET /api/code/browser/host/events` (flux SSE : hello,
//! open, close, select, show, activity, forget) sur un fil de travail, et publie son état par
//! `POST /api/code/browser/host/state` (à la connexion, puis à chaque changement,
//! regroupé ~150 ms ; tout de suite quand l'onglet affiché ou la visibilité changent).

use std::time::{Duration, Instant};

use hector_core::api::{Api, ApiError, Cancel, Flow, StreamEnd, StreamOptions};
use hector_core::{Inbox, Outbox, Task};
use serde_json::Value;

use crate::address::valid_tab_id;

/// Flux des événements de l'hôte.
pub const EVENTS_PATH: &str = "/api/code/browser/host/events";
/// État de l'hôte.
pub const STATE_PATH: &str = "/api/code/browser/host/state";
/// Regroupement des changements d'état.
pub const COALESCE: Duration = Duration::from_millis(150);

/// Événement envoyé par le serveur (contrat §1.1).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostEvent {
    /// `per_session` : le serveur sépare les navigateurs par session (sinon : onglets partagés,
    /// ancien serveur) ; `sessions` : sessions existantes (profils des autres effacés) ; `base` :
    /// identité de la base qui les contient.
    Hello { per_session: bool, sessions: Option<Vec<String>>, base: Option<String> },
    /// Créer un onglet (une vue) : `url` vide = onglet vierge ; `session` : sa session (None :
    /// aucune) ; `foreground` : il devient l'onglet actif de sa session.
    Open { tab_id: String, url: String, foreground: bool, session: Option<String> },
    Close { tab_id: String },
    Select { tab_id: String },
    /// Ouvrir le panneau (le modèle commence à utiliser le navigateur) : `session` est celle
    /// qui le demande (seule la session affichée ouvre le panneau).
    Show { session: Option<String> },
    /// Le modèle agit sur cet onglet (`label`), ou a fini (`None`).
    Activity { tab_id: Option<String>, label: Option<String> },
    /// Session supprimée : fermer ses onglets, effacer son profil.
    Forget { session: String },
}

/// Identifiant de session acceptable (texte court, sans caractère de contrôle).
pub fn valid_session_id(s: &str) -> bool {
    !s.is_empty() && s.chars().count() <= 200 && !s.chars().any(char::is_control)
}

/// Lit un événement du flux (None : inconnu ou invalide, ignoré).
pub fn parse_event(v: &Value) -> Option<HostEvent> {
    let s = |k: &str| v.get(k).and_then(Value::as_str);
    let tab = || s("tabId").filter(|t| valid_tab_id(t)).map(str::to_owned);
    let session = || s("sessionId").filter(|x| valid_session_id(x)).map(str::to_owned);
    match s("type")? {
        "hello" => Some(HostEvent::Hello {
            per_session: v.get("perSession").and_then(Value::as_bool) == Some(true),
            sessions: v.get("sessions").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).filter(|x| valid_session_id(x)).map(str::to_owned).collect()),
            base: s("base").filter(|b| valid_session_id(b)).map(str::to_owned),
        }),
        "open" => Some(HostEvent::Open { tab_id: tab()?, url: s("url").unwrap_or_default().to_owned(), foreground: v.get("foreground").and_then(Value::as_bool) != Some(false), session: session() }),
        "close" => Some(HostEvent::Close { tab_id: tab()? }),
        "select" => Some(HostEvent::Select { tab_id: tab()? }),
        "show" => Some(HostEvent::Show { session: session() }),
        "activity" => Some(HostEvent::Activity { tab_id: tab(), label: s("label").map(str::trim).filter(|l| !l.is_empty()).map(str::to_owned) }),
        "forget" => Some(HostEvent::Forget { session: session()? }),
        _ => None,
    }
}

/// Message du fil d'écoute au fil d'interface.
#[derive(Debug)]
pub(crate) enum HostMsg {
    /// Flux ouvert : l'état doit être publié tout de suite.
    Connected,
    Event(HostEvent),
    /// Flux fermé (le serveur repasse en Edge sans fenêtre et oublie les onglets).
    Disconnected,
}

/// Liaison avec le serveur : écoute du flux, publication de l'état.
pub(crate) struct HostLink {
    api: Api,
    ctx: egui::Context,
    inbox: Inbox<HostMsg>,
    cancel: Cancel,
    connected: bool,
    /// Dernier état publié (None : à republier).
    sent: Option<Value>,
    /// État à publier, et quand.
    want: Option<Value>,
    due: Option<Instant>,
    inflight: Option<Task<Result<Value, ApiError>>>,
    /// Erreur de la dernière publication (affichée dans la console, une fois).
    last_error: Option<String>,
}

impl HostLink {
    /// Ouvre le flux sur un fil de travail (reconnexion automatique).
    pub fn start(api: Api, ctx: &egui::Context) -> Self {
        let inbox = Inbox::new(ctx);
        let cancel = Cancel::new();
        let (a, c) = (api.clone(), cancel.clone());
        inbox.sender().spawn(move |out| listen(a, c, out));
        HostLink { api, ctx: ctx.clone(), inbox, cancel, connected: false, sent: None, want: None, due: None, inflight: None, last_error: None }
    }

    pub fn connected(&self) -> bool {
        self.connected
    }

    /// Messages arrivés depuis la dernière image.
    pub fn drain(&mut self) -> Vec<HostMsg> {
        let msgs = self.inbox.drain();
        for m in &msgs {
            match m {
                HostMsg::Connected => {
                    self.connected = true;
                    // Nouvelle connexion : l'état est republié tout de suite.
                    self.sent = None;
                }
                HostMsg::Disconnected => {
                    self.connected = false;
                    self.sent = None;
                    self.want = None;
                    self.due = None;
                }
                HostMsg::Event(_) => {}
            }
        }
        msgs
    }

    /// État courant de l'hôte : publié s'il a changé (`urgent` : sans attendre).
    pub fn set_state(&mut self, state: Value, urgent: bool) {
        if !self.connected {
            return;
        }
        let pending = self.want.as_ref().or(self.sent.as_ref());
        if pending == Some(&state) {
            return;
        }
        let now = Instant::now();
        // Première publication après la connexion : immédiate.
        let urgent = urgent || self.sent.is_none();
        let due = if urgent { now } else { self.due.unwrap_or(now + COALESCE) };
        self.due = Some(self.due.map_or(due, |d| d.min(due)));
        self.want = Some(state);
    }

    /// Envoie l'état dû ; renvoie le délai avant le prochain envoi prévu.
    pub fn tick(&mut self) -> Option<Duration> {
        if let Some(t) = self.inflight.as_mut() {
            match t.take() {
                Some(Ok(_)) => {
                    self.inflight = None;
                    self.last_error = None;
                }
                Some(Err(e)) => {
                    self.inflight = None;
                    if self.last_error.as_deref() != Some(e.message.as_str()) {
                        eprintln!("[navigateur] état de l’hôte refusé : {}", e.message);
                        self.last_error = Some(e.message.clone());
                    }
                    // Erreur réseau : republication au prochain changement ou à la reconnexion.
                    if e.is_network() {
                        self.sent = None;
                    }
                }
                None if t.is_pending() => return Some(Duration::from_millis(50)),
                None => self.inflight = None,
            }
        }
        let due = self.due?;
        let now = Instant::now();
        if now < due {
            return Some(due - now);
        }
        let state = self.want.take()?;
        self.due = None;
        self.sent = Some(state.clone());
        let api = self.api.clone();
        self.inflight = Some(Task::spawn(&self.ctx, move || api.post(STATE_PATH, &state)));
        Some(Duration::from_millis(50))
    }

    /// Ferme le flux (fin de l'application).
    pub fn stop(&mut self) {
        self.cancel.cancel();
        self.connected = false;
    }
}

impl Drop for HostLink {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

/// Fil d'écoute : flux SSE, reconnexion avec attente croissante.
fn listen(api: Api, cancel: Cancel, out: Outbox<HostMsg>) {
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
                out.send(HostMsg::Connected);
            },
            |ev| {
                if let Some(e) = parse_event(&ev.json()) {
                    if !out.send(HostMsg::Event(e)) {
                        return Flow::Stop;
                    }
                }
                Flow::Continue
            },
        );
        if cancel.is_cancelled() {
            return;
        }
        if opened.get() && !out.send(HostMsg::Disconnected) {
            return;
        }
        delay = match &res {
            // Route absente (serveur plus ancien) : on réessaie rarement.
            Err(e) if e.status == 404 => Duration::from_secs(60),
            // Fermeture propre : une autre fenêtre a pris la place, ou le serveur s'arrête.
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn events_of_the_contract() {
        // Ancien serveur : bonjour sans rien, onglets partagés.
        assert_eq!(parse_event(&json!({"type":"hello"})), Some(HostEvent::Hello { per_session: false, sessions: None, base: None }));
        assert_eq!(
            parse_event(&json!({"type":"hello","perSession":true,"base":"7","sessions":["s1","s2",3]})),
            Some(HostEvent::Hello { per_session: true, sessions: Some(vec!["s1".into(), "s2".into()]), base: Some("7".into()) })
        );
        assert_eq!(
            parse_event(&json!({"type":"open","tabId":"t1a2b3","url":"https://ex.org","foreground":true,"sessionId":"s1"})),
            Some(HostEvent::Open { tab_id: "t1a2b3".into(), url: "https://ex.org".into(), foreground: true, session: Some("s1".into()) })
        );
        assert_eq!(parse_event(&json!({"type":"open","tabId":"t1a2b3","url":"","sessionId":null})), Some(HostEvent::Open { tab_id: "t1a2b3".into(), url: String::new(), foreground: true, session: None }));
        assert_eq!(parse_event(&json!({"type":"open","tabId":"t1a2b3","foreground":false})).map(|e| matches!(e, HostEvent::Open { foreground: false, .. })), Some(true));
        assert_eq!(parse_event(&json!({"type":"close","tabId":"tabcdef"})), Some(HostEvent::Close { tab_id: "tabcdef".into() }));
        assert_eq!(parse_event(&json!({"type":"select","tabId":"tabcdef"})), Some(HostEvent::Select { tab_id: "tabcdef".into() }));
        assert_eq!(parse_event(&json!({"type":"show"})), Some(HostEvent::Show { session: None }));
        assert_eq!(parse_event(&json!({"type":"show","sessionId":"s1"})), Some(HostEvent::Show { session: Some("s1".into()) }));
        assert_eq!(parse_event(&json!({"type":"forget","sessionId":"s1"})), Some(HostEvent::Forget { session: "s1".into() }));
        assert_eq!(parse_event(&json!({"type":"forget"})), None);
        assert_eq!(
            parse_event(&json!({"type":"activity","tabId":"tabcdef","label":"Clic sur « Envoyer »"})),
            Some(HostEvent::Activity { tab_id: Some("tabcdef".into()), label: Some("Clic sur « Envoyer »".into()) })
        );
        assert_eq!(parse_event(&json!({"type":"activity","tabId":"tabcdef","label":null})), Some(HostEvent::Activity { tab_id: Some("tabcdef".into()), label: None }));
    }

    #[test]
    fn invalid_events_are_ignored() {
        assert_eq!(parse_event(&json!({"type":"open","tabId":"../x","url":""})), None);
        assert_eq!(parse_event(&json!({"type":"close"})), None);
        assert_eq!(parse_event(&json!({"type":"inconnu"})), None);
        assert_eq!(parse_event(&json!({})), None);
    }
}
