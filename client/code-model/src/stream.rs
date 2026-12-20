//! Abonnement au flux d'événements d'une session (`GET /sessions/:id/events?since=N`),
//! portage de `subscribeEvents` (`codeApi.js`).
//!
//! Le flux est « détaché » du tour : le fermer n'interrompt pas le travail d'Hector.
//! - reconnexion automatique (500, 1000, 2000, 4000 ms, au plus 6 s) en reprenant à
//!   `since=<dernier seq reçu>` ;
//! - délai de silence : le serveur envoie un commentaire keep-alive toutes les 15 s ;
//!   au-delà de 45 s sans un octet, la connexion est considérée morte et relancée ;
//! - dédoublonnage : un événement de seq déjà vu est ignoré ;
//! - un seq ≤ `since` sur une connexion signifie que le compteur du serveur a été
//!   remis à zéro (serveur redémarré, tampon de rejeu expiré : événement `resync`) :
//!   [`StreamMsg::Reset`] demande alors une resynchronisation complète (état REST +
//!   rejeu du tour courant) plutôt que de perdre des événements ;
//! - 404 : session disparue ([`StreamMsg::Gone`]).

use std::cell::{Cell, RefCell};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use hector_core::api::{Api, Cancel, Flow, StreamOptions, enc};

use crate::event::{CodeEvent, EventKind};

/// Délais de reconnexion successifs.
pub const RETRY_DELAYS: [Duration; 4] = [Duration::from_millis(500), Duration::from_millis(1000), Duration::from_millis(2000), Duration::from_millis(4000)];
/// Délai maximal entre deux tentatives.
pub const RETRY_MAX: Duration = Duration::from_millis(6000);
/// Silence maximal (le serveur envoie un keep-alive toutes les 15 s).
pub const STALL: Duration = Duration::from_secs(45);

/// État de la connexion au flux.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum Connection {
    Connecting,
    Open,
    /// Reconnexion en cours (coupure, veille, serveur redémarré…).
    Retrying,
    #[default]
    Closed,
}

/// Message d'un abonnement.
#[derive(Clone, Debug, PartialEq)]
pub enum StreamMsg {
    Status(Connection),
    /// Événement nouveau (ni doublon ni d'une autre session).
    Event(Box<CodeEvent>),
    /// Compteur remis à zéro côté serveur : relire l'état complet. L'abonnement est clos.
    Reset,
    /// Session introuvable (404). L'abonnement est clos.
    Gone,
}

/// Réglages (les tests raccourcissent les délais).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SubscribeOptions {
    pub retry_delays: Vec<Duration>,
    pub retry_max: Duration,
    pub stall: Duration,
}

impl Default for SubscribeOptions {
    fn default() -> Self {
        SubscribeOptions { retry_delays: RETRY_DELAYS.to_vec(), retry_max: RETRY_MAX, stall: STALL }
    }
}

impl SubscribeOptions {
    /// Délai avant la tentative `attempt` (0 = première reprise).
    pub fn retry_delay(&self, attempt: usize) -> Duration {
        let d = self.retry_delays.get(attempt.min(self.retry_delays.len().saturating_sub(1))).copied().unwrap_or(self.retry_max);
        d.min(self.retry_max)
    }
}

/// Verdict sur un événement reçu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Deliver,
    Skip,
    Reset,
}

/// Dédoublonnage par `seq` et détection d'une remise à zéro du compteur.
#[derive(Clone, Debug)]
pub struct SeqFilter {
    session_id: String,
    last_seq: u64,
    conn_since: u64,
}

impl SeqFilter {
    pub fn new(session_id: &str, since: u64) -> Self {
        SeqFilter { session_id: session_id.to_owned(), last_seq: since, conn_since: since }
    }

    /// Nouvelle connexion : renvoie le `since` à demander.
    pub fn begin_connection(&mut self) -> u64 {
        self.conn_since = self.last_seq;
        self.conn_since
    }

    pub fn last_seq(&self) -> u64 {
        self.last_seq
    }

    pub fn check(&mut self, ev: &CodeEvent) -> Verdict {
        if ev.session_id.as_deref().is_some_and(|s| s != self.session_id) {
            return Verdict::Skip;
        }
        match (&ev.kind, ev.seq) {
            // `idle` porte le seq courant (déjà vu) : ni doublon ni remise à zéro.
            (EventKind::Idle, Some(seq)) => {
                if seq > self.last_seq {
                    self.last_seq = seq;
                }
            }
            (EventKind::Idle, None) => {}
            (_, Some(seq)) => {
                if self.conn_since > 0 && seq <= self.conn_since {
                    return Verdict::Reset;
                }
                if seq <= self.last_seq {
                    return Verdict::Skip; // doublon (rejeu + direct)
                }
                self.last_seq = seq;
            }
            (_, None) => {}
        }
        Verdict::Deliver
    }
}

/// Attend `d` en vérifiant l'annulation ; faux si annulé.
fn sleep_cancellable(d: Duration, cancel: &Cancel) -> bool {
    let end = Instant::now() + d;
    while Instant::now() < end {
        if cancel.is_cancelled() {
            return false;
        }
        std::thread::sleep((end - Instant::now()).min(Duration::from_millis(25)));
    }
    !cancel.is_cancelled()
}

/// Boucle d'abonnement BLOQUANTE (fil de travail) : rend la main quand `cancel` est
/// levé, ou après [`StreamMsg::Reset`] / [`StreamMsg::Gone`]. `last_seq` (facultatif)
/// reçoit le dernier seq vu.
pub fn run_subscription(api: &Api, session_id: &str, since: u64, cancel: &Cancel, opts: &SubscribeOptions, last_seq: Option<&AtomicU64>, emit: &mut dyn FnMut(StreamMsg)) {
    let mut filter = SeqFilter::new(session_id, since);
    let attempt = Cell::new(0usize);
    let emit = RefCell::new(emit);
    let send = |m: StreamMsg| (emit.borrow_mut())(m);
    loop {
        if cancel.is_cancelled() {
            return;
        }
        let conn_since = filter.begin_connection();
        send(StreamMsg::Status(if attempt.get() == 0 { Connection::Connecting } else { Connection::Retrying }));
        let path = format!("/api/code/sessions/{}/events?since={conn_since}", enc(session_id));
        let stream_opts = StreamOptions { cancel: Some(cancel.clone()), idle_timeout: Some(opts.stall) };
        let mut reset = false;
        let res = api.stream_with_open(
            "GET",
            &path,
            None,
            &stream_opts,
            || {
                attempt.set(0);
                send(StreamMsg::Status(Connection::Open));
            },
            |raw| {
                if cancel.is_cancelled() {
                    return Flow::Stop;
                }
                let Some(ev) = raw.decode_typed().as_ref().and_then(CodeEvent::from_value) else { return Flow::Continue };
                let verdict = filter.check(&ev);
                if let Some(l) = last_seq {
                    l.store(filter.last_seq(), Ordering::SeqCst);
                }
                match verdict {
                    Verdict::Deliver => {
                        send(StreamMsg::Event(Box::new(ev)));
                        Flow::Continue
                    }
                    Verdict::Skip => Flow::Continue,
                    Verdict::Reset => {
                        reset = true;
                        Flow::Stop
                    }
                }
            },
        );
        if cancel.is_cancelled() {
            return;
        }
        if reset {
            // Compteur remis à zéro côté serveur : resynchronisation complète.
            send(StreamMsg::Status(Connection::Closed));
            send(StreamMsg::Reset);
            return;
        }
        if let Err(e) = &res {
            if e.status == 404 {
                send(StreamMsg::Status(Connection::Closed));
                send(StreamMsg::Gone);
                return;
            }
        }
        // Fin du flux, coupure, veille, délai de silence dépassé, statut d'erreur : on se reconnecte.
        send(StreamMsg::Status(Connection::Retrying));
        let delay = opts.retry_delay(attempt.get());
        attempt.set(attempt.get() + 1);
        if !sleep_cancellable(delay, cancel) {
            return;
        }
    }
}

/// Abonnement sur son propre fil de travail (`subscribeEvents`).
pub struct EventSubscription {
    cancel: Cancel,
    last_seq: Arc<AtomicU64>,
}

impl EventSubscription {
    /// Lance l'abonnement ; `sink` reçoit les messages sur le fil de travail (en
    /// général `Outbox::send`, qui réveille l'interface).
    pub fn spawn(api: Api, session_id: String, since: u64, opts: SubscribeOptions, mut sink: impl FnMut(StreamMsg) + Send + 'static) -> Self {
        let cancel = Cancel::new();
        let last_seq = Arc::new(AtomicU64::new(since));
        let (c, l) = (cancel.clone(), last_seq.clone());
        std::thread::Builder::new()
            .name("hector-code-events".into())
            .spawn(move || run_subscription(&api, &session_id, since, &c, &opts, Some(&l), &mut sink))
            .expect("création d'un fil de travail");
        EventSubscription { cancel, last_seq }
    }

    /// Ferme l'abonnement (le tour continue côté serveur).
    pub fn close(&self) {
        self.cancel.cancel();
    }

    /// Dernier seq reçu.
    pub fn last_seq(&self) -> u64 {
        self.last_seq.load(Ordering::SeqCst)
    }
}

impl Drop for EventSubscription {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

#[cfg(test)]
#[path = "stream_tests.rs"]
mod tests;
