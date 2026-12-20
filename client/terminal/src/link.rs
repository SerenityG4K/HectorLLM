//! Flux du serveur (contrat §2.3, §3.1) : écouté sur un fil de travail avec reconnexion
//! automatique. Les octets (instantanés, sorties, effacements) sont analysés SUR CE FIL,
//! directement dans les émulateurs partagés ; le fil d'interface ne reçoit que les
//! événements d'état (onglets, activité…) et une demande de nouvelle image.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use hector_core::api::{Api, Cancel, Flow, StreamEnd, StreamOptions};
use hector_core::{Inbox, Outbox};
use parking_lot::Mutex;

use crate::emu::{Emu, SharedEmu};
use crate::proto::{EVENTS_PATH, Event, parse_event};

/// Taille d'un émulateur créé avant de connaître celle de son onglet.
const FALLBACK: (u16, u16) = (120, 30);

/// Émulateurs des onglets, par identifiant.
#[derive(Clone, Default)]
pub(crate) struct Emus {
    map: Arc<Mutex<HashMap<String, SharedEmu>>>,
    /// Taille connue de chaque onglet (pour créer son émulateur).
    sizes: Arc<Mutex<HashMap<String, (u16, u16)>>>,
}

impl Emus {
    pub fn get(&self, id: &str) -> Option<SharedEmu> {
        self.map.lock().get(id).cloned()
    }

    /// Émulateur d'un onglet, créé à la taille connue s'il manque.
    fn ensure(&self, id: &str) -> SharedEmu {
        let mut map = self.map.lock();
        if let Some(e) = map.get(id) {
            return e.clone();
        }
        let (c, r) = self.sizes.lock().get(id).copied().unwrap_or(FALLBACK);
        let e = Emu::shared(c, r);
        map.insert(id.to_owned(), e.clone());
        e
    }

    fn note_size(&self, id: &str, cols: u16, rows: u16) {
        if cols > 0 && rows > 0 {
            self.sizes.lock().insert(id.to_owned(), (cols, rows));
        }
    }

    /// Applique un événement aux émulateurs (instantané, sortie, effacement…). Renvoie
    /// l'événement à transmettre à l'interface (sans les octets), s'il y a lieu.
    pub fn apply(&self, ev: Event) -> Option<Event> {
        match ev {
            Event::Hello { available, error, terminals } => {
                // Nouvelle connexion : les émulateurs sont reconstruits depuis les instantanés.
                self.map.lock().clear();
                let mut sizes = self.sizes.lock();
                sizes.clear();
                for t in &terminals {
                    if t.cols > 0 && t.rows > 0 {
                        sizes.insert(t.id.clone(), (t.cols, t.rows));
                    }
                }
                Some(Event::Hello { available, error, terminals })
            }
            Event::Snapshot { id, cols, rows, data } => {
                let (c, r) = if cols > 0 && rows > 0 { (cols, rows) } else { self.sizes.lock().get(&id).copied().unwrap_or(FALLBACK) };
                let mut emu = Emu::new(c, r);
                emu.feed(data.as_bytes());
                self.map.lock().insert(id.clone(), Arc::new(Mutex::new(emu)));
                Some(Event::Snapshot { id, cols: c, rows: r, data: String::new() })
            }
            Event::Output { id, data } => {
                self.ensure(&id).lock().feed(data.as_bytes());
                None
            }
            Event::Clear { id } => {
                if let Some(e) = self.get(&id) {
                    e.lock().clear_history();
                }
                Some(Event::Clear { id })
            }
            Event::Closed { id } => {
                self.map.lock().remove(&id);
                self.sizes.lock().remove(&id);
                Some(Event::Closed { id })
            }
            Event::Created(t) => {
                self.note_size(&t.id, t.cols, t.rows);
                self.ensure(&t.id);
                Some(Event::Created(t))
            }
            Event::Updated(t) => {
                self.note_size(&t.id, t.cols, t.rows);
                Some(Event::Updated(t))
            }
            other => Some(other),
        }
    }
}

/// Message du fil d'écoute au fil d'interface.
#[derive(Debug)]
pub(crate) enum Msg {
    /// Flux ouvert (le `hello` suit).
    Connected,
    Event(Event),
    /// Flux fermé : reconnexion en cours.
    Disconnected,
    /// Le serveur refuse le flux (route absente, terminal indisponible) : statut, message.
    Refused(u16, String),
}

/// Écoute du flux.
pub(crate) struct Link {
    pub inbox: Inbox<Msg>,
    cancel: Cancel,
}

impl Link {
    pub fn start(api: Api, ctx: &egui::Context, emus: Emus) -> Self {
        let inbox = Inbox::new(ctx);
        let cancel = Cancel::new();
        let c = cancel.clone();
        let repaint = ctx.clone();
        inbox.sender().spawn(move |out| listen(api, c, out, emus, repaint));
        Link { inbox, cancel }
    }

    pub fn stop(&self) {
        self.cancel.cancel();
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

/// Fil d'écoute : flux SSE, reconnexion avec attente croissante.
fn listen(api: Api, cancel: Cancel, out: Outbox<Msg>, emus: Emus, ctx: egui::Context) {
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
                    match emus.apply(e) {
                        Some(e) => {
                            if !out.send(Msg::Event(e)) {
                                return Flow::Stop;
                            }
                        }
                        // Sortie : l'émulateur est à jour, il reste à redessiner.
                        None => ctx.request_repaint(),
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
        if let Err(e) = &res {
            if e.status != 0 && !out.send(Msg::Refused(e.status, e.message.clone())) {
                return;
            }
        }
        delay = match &res {
            // Route absente (serveur sans terminal) : on réessaie rarement.
            Err(e) if e.status == 404 => Duration::from_secs(60),
            Err(e) if e.status >= 400 => Duration::from_secs(10),
            Ok(StreamEnd::Closed) | Ok(StreamEnd::Stopped) => Duration::from_secs(1),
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
    use crate::proto::TermInfo;

    fn info(id: &str, cols: u16, rows: u16) -> TermInfo {
        TermInfo { id: id.into(), title: id.into(), cols, rows, ..Default::default() }
    }

    #[test]
    fn snapshot_then_outputs_rebuild_the_screen() {
        let emus = Emus::default();
        assert!(matches!(emus.apply(Event::Hello { available: true, error: None, terminals: vec![info("term-1", 40, 5)] }), Some(Event::Hello { .. })));
        let snap = emus.apply(Event::Snapshot { id: "term-1".into(), cols: 40, rows: 5, data: "PS C:\\> ".into() });
        assert!(matches!(snap, Some(Event::Snapshot { ref data, cols: 40, .. }) if data.is_empty()), "octets jamais transmis à l'interface");
        assert!(emus.apply(Event::Output { id: "term-1".into(), data: "echo hi\r\nhi\r\nPS C:\\> ".into() }).is_none());
        let e = emus.get("term-1").unwrap();
        assert_eq!(e.lock().screen_text(), "PS C:\\> echo hi\nhi\nPS C:\\>");
        assert_eq!(e.lock().size().cols, 40);
        // Nouvelle connexion : tout est oublié jusqu'aux instantanés.
        emus.apply(Event::Hello { available: true, error: None, terminals: vec![] });
        assert!(emus.get("term-1").is_none());
    }

    #[test]
    fn created_tabs_get_their_size_and_closed_tabs_go_away() {
        let emus = Emus::default();
        emus.apply(Event::Created(info("term-3", 90, 20)));
        assert_eq!(emus.get("term-3").unwrap().lock().size().rows, 20);
        // Sortie d'un onglet inconnu : émulateur de secours.
        emus.apply(Event::Output { id: "term-4".into(), data: "x".into() });
        assert_eq!(emus.get("term-4").unwrap().lock().size().cols, FALLBACK.0);
        emus.apply(Event::Output { id: "term-3".into(), data: "a\r\nb\r\nc".into() });
        emus.apply(Event::Clear { id: "term-3".into() });
        emus.apply(Event::Closed { id: "term-3".into() });
        assert!(emus.get("term-3").is_none());
    }
}
