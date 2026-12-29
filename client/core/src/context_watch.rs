//! Fenêtre de contexte du modèle affiché, pour les compteurs de jetons du Chat et d'Hector Code.
//!
//! Un serveur local (LM Studio, llama.cpp) la fixe en chargeant le modèle : elle est relue quand
//! elle a pu changer (autre modèle, retour dans la fenêtre, début et fin d'une réponse), sans
//! interroger le serveur en continu.

use crate::JsonExt;
use crate::api::Api;
use crate::task::{self, Task};
use std::time::Duration;

/// Pendant une réponse, une fenêtre inconnue est redemandée : le serveur charge le modèle.
const LOADING_SECS: f64 = 3.0;

/// Lecture à montrer : ce qu'elle décrit, et la fenêtre lue (`None` : inconnue).
type Reading = (String, Option<Option<i64>>);

#[derive(Default)]
pub struct ContextWatch {
    key: Option<String>,
    busy: bool,
    focused: bool,
    frame: u64,
    known: bool,
    stale: bool,
    asked_at: f64,
    task: Option<Task<Reading>>,
}

impl ContextWatch {
    /// Ce que décrit la fenêtre suivie (`key` du dernier [`Self::poll`]).
    pub fn key(&self) -> Option<&str> {
        self.key.as_deref()
    }

    /// À appeler à chaque image où le compteur est à l'écran. `key` : ce qui est mesuré (session et
    /// modèle) ; `path` : route qui rend `{ contextLength }` ; `busy` : une réponse est en cours.
    /// Rend la fenêtre quand une lecture arrive (`Some(None)` : inconnue pour l'instant).
    pub fn poll(&mut self, ctx: &egui::Context, api: &Api, key: Option<&str>, path: &str, busy: bool) -> Option<Option<i64>> {
        let (now, focused) = ctx.input(|i| (i.time, i.focused));
        let mut read = None;
        if let Some((k, len)) = task::poll(&mut self.task) {
            if Some(k.as_str()) == key {
                read = len;
            }
        }
        if let Some(len) = read {
            self.known = len.is_some();
        }
        if self.due(key, busy, focused, ctx.cumulative_frame_nr(), now) {
            let (api, path, key) = (api.clone(), path.to_owned(), key.unwrap_or_default().to_owned());
            self.task = Some(Task::spawn(ctx, move || {
                // Réponse illisible : la valeur affichée reste.
                let len = api.get(&path).ok().map(|v| v.i64_of("contextLength").filter(|n| *n > 0));
                (key, len)
            }));
        }
        if busy && !self.known && key.is_some() {
            ctx.request_repaint_after(Duration::from_secs_f64(LOADING_SECS));
        }
        read
    }

    /// Faut-il relire maintenant ? Un changement pendant une lecture en demande une autre après elle.
    fn due(&mut self, key: Option<&str>, busy: bool, focused: bool, frame: u64, now: f64) -> bool {
        if self.key.as_deref() != key {
            self.key = key.map(str::to_owned);
            (self.known, self.stale) = (false, true);
        }
        // Images sautées : l'autre mode était à l'écran, un retour dans la fenêtre a pu y passer.
        let was_hidden = frame > self.frame + 1;
        let loading = busy && !self.known && now - self.asked_at >= LOADING_SECS;
        self.stale |= busy != self.busy || (focused && !self.focused) || was_hidden || loading;
        (self.busy, self.focused, self.frame) = (busy, focused, frame);
        if !self.stale || key.is_none() || self.task.is_some() {
            return false;
        }
        (self.stale, self.asked_at) = (false, now);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Suivi dont la première lecture est faite, fenêtre connue ou non.
    fn seen(known: bool) -> ContextWatch {
        let mut w = ContextWatch::default();
        assert!(w.due(Some("a"), false, true, 1, 0.0), "premier modèle affiché");
        w.known = known;
        w
    }

    #[test]
    fn it_reads_again_when_the_window_may_have_changed() {
        let mut w = seen(true);
        assert!(!w.due(Some("a"), false, true, 2, 60.0), "rien ne se passe : le serveur n'est pas interrogé");
        assert!(!w.due(Some("a"), false, false, 3, 61.0), "l'utilisateur va dans LM Studio");
        assert!(w.due(Some("a"), false, true, 4, 90.0), "il revient");
        assert!(w.due(Some("a"), true, true, 5, 91.0), "réponse commencée");
        assert!(!w.due(Some("a"), true, true, 6, 120.0));
        assert!(w.due(Some("a"), false, true, 7, 121.0), "réponse finie");
        assert!(w.due(Some("b"), false, true, 8, 122.0), "autre modèle");
        w.known = true;
        assert!(w.due(Some("b"), false, true, 40, 130.0), "l'autre mode était à l'écran");
        assert!(!w.due(None, false, true, 41, 131.0), "aucun modèle");
    }

    #[test]
    fn an_unknown_window_is_asked_again_only_while_the_model_loads() {
        let mut w = seen(false);
        assert!(!w.due(Some("a"), false, true, 2, 60.0), "au repos, on n'insiste pas");
        assert!(w.due(Some("a"), true, true, 3, 61.0));
        assert!(!w.due(Some("a"), true, true, 4, 62.0));
        assert!(w.due(Some("a"), true, true, 5, 64.5));
        w.known = true;
        assert!(!w.due(Some("a"), true, true, 6, 70.0));
    }

    #[test]
    fn a_change_during_a_read_asks_for_another_one() {
        let mut w = seen(true);
        w.task = Some(Task::ready(("a".into(), Some(Some(8192)))));
        assert!(!w.due(Some("a"), true, true, 2, 1.0), "une lecture à la fois");
        w.task = None;
        assert!(w.due(Some("a"), true, true, 3, 1.1));
    }
}
