//! Relève des exécutions de tâches planifiées (`GET /api/schedules/runs?since=N`)
//! sur un fil de travail : toutes les 12 s, ou toutes les 2 s pendant trois minutes
//! après « Exécuter maintenant ». La première relève fixe le point de départ sans
//! rien signaler. Le fil s'arrête quand l'interface lâche le veilleur.

use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use hector_core::{Api, Inbox};

use super::model::{Cursor, Run, parse_runs};

/// Intervalle ordinaire entre deux relèves.
const EVERY: Duration = Duration::from_secs(12);
/// Intervalle rapproché après une exécution manuelle…
const FAST: Duration = Duration::from_secs(2);
/// … pendant cette durée.
const FAST_FOR: Duration = Duration::from_secs(180);

/// Veilleur des exécutions terminées.
pub struct RunWatcher {
    inbox: Inbox<Vec<Run>>,
    nudge: Sender<()>,
}

impl RunWatcher {
    pub fn start(api: Api, ctx: &egui::Context) -> Self {
        let inbox = Inbox::new(ctx);
        let (nudge, rx) = mpsc::channel::<()>();
        inbox.sender().spawn(move |out| {
            let mut cursor = Cursor::default();
            let mut fast_until: Option<Instant> = None;
            let mut first = true;
            loop {
                if !first {
                    let wait = if fast_until.is_some_and(|t| Instant::now() < t) { FAST } else { EVERY };
                    match rx.recv_timeout(wait) {
                        Ok(()) => {
                            fast_until = Some(Instant::now() + FAST_FOR);
                            continue;
                        }
                        Err(RecvTimeoutError::Timeout) => {}
                        // L'interface a lâché le veilleur.
                        Err(RecvTimeoutError::Disconnected) => return,
                    }
                }
                first = false;
                // Serveur injoignable : on retentera à la prochaine relève.
                if let Ok(v) = api.get(&cursor.path()) {
                    let (runs, last) = parse_runs(&v);
                    let fresh = cursor.advance(runs, last);
                    if !fresh.is_empty() && !out.send(fresh) {
                        return;
                    }
                }
            }
        });
        RunWatcher { inbox, nudge }
    }

    /// Une exécution vient d'être lancée : relèves rapprochées pendant un moment.
    pub fn nudge(&self) {
        let _ = self.nudge.send(());
    }

    /// Exécutions terminées arrivées depuis la dernière image.
    pub fn drain(&self) -> Vec<Run> {
        self.inbox.drain().into_iter().flatten().collect()
    }
}
