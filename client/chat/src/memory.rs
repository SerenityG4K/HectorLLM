//! Mémoire automatique (reprise de `App.jsx`) : deux modes au choix de
//! l'utilisateur, soit après une période d'INACTIVITÉ, soit TOUS LES X MESSAGES.
//! Dans les deux cas le serveur revoit les derniers messages et décide d'ajouter
//! ou non (`POST /api/memory/review`). Jamais pendant une réponse.

use std::time::{Duration, Instant};

use serde_json::Value;

/// Intervalle de vérification du mode inactivité (comme le `setInterval` de 5 s).
pub const CHECK_EVERY: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Idle,
    Messages,
}

/// Réglages `privacy.autoMemory*`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Config {
    pub enabled: bool,
    pub mode: Mode,
    pub idle_secs: u64,
    pub every: u32,
}

impl Config {
    pub fn from_settings(settings: Option<&Value>) -> Config {
        let privacy = settings.and_then(|s| s.get("privacy"));
        let get = |k: &str| privacy.and_then(|p| p.get(k));
        let positive = |k: &str| get(k).and_then(|v| v.as_f64().or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))).filter(|n| *n > 0.0);
        Config {
            enabled: get("autoMemory").and_then(Value::as_bool).unwrap_or(false),
            mode: if get("autoMemoryMode").and_then(Value::as_str) == Some("messages") { Mode::Messages } else { Mode::Idle },
            idle_secs: positive("autoMemoryIdleSeconds").map(|n| n as u64).unwrap_or(120).max(1),
            every: positive("autoMemoryEveryMessages").map(|n| n as u32).unwrap_or(20).max(1),
        }
    }
}

/// Raison d'une revue (libellé du journal côté serveur).
pub type Reason = &'static str;

pub struct AutoMemory {
    last_activity: Instant,
    /// Évite une revue tant qu'il n'y a pas eu d'activité.
    idle_reviewed: bool,
    sent_since_review: u32,
    pending_review: bool,
    was_streaming: bool,
    last_check: Instant,
}

impl AutoMemory {
    pub fn new(now: Instant) -> Self {
        AutoMemory { last_activity: now, idle_reviewed: true, sent_since_review: 0, pending_review: false, was_streaming: false, last_check: now }
    }

    fn mark_activity(&mut self, now: Instant) {
        self.last_activity = now;
        self.idle_reviewed = false;
    }

    /// Un message vient d'être envoyé.
    pub fn on_send(&mut self, now: Instant, cfg: &Config) {
        self.mark_activity(now);
        if cfg.enabled && cfg.mode == Mode::Messages {
            self.sent_since_review += 1;
            if self.sent_since_review >= cfg.every {
                self.sent_since_review = 0;
                self.pending_review = true;
            }
        }
    }

    /// À appeler à chaque image : renvoie la raison d'une revue à lancer.
    pub fn tick(&mut self, now: Instant, cfg: &Config, streaming: bool) -> Option<Reason> {
        // Fin d'une réponse : activité, et revue « tous les X messages » en attente.
        let was = std::mem::replace(&mut self.was_streaming, streaming);
        if was && !streaming {
            self.mark_activity(now);
            if cfg.enabled && cfg.mode == Mode::Messages && self.pending_review {
                self.pending_review = false;
                return Some("messages");
            }
        }
        if !cfg.enabled || cfg.mode != Mode::Idle {
            return None;
        }
        if now.duration_since(self.last_check) < CHECK_EVERY {
            return None;
        }
        self.last_check = now;
        if streaming || self.idle_reviewed {
            return None;
        }
        if now.duration_since(self.last_activity) >= Duration::from_secs(cfg.idle_secs) {
            self.idle_reviewed = true;
            return Some("idle");
        }
        None
    }

    /// Faut-il réveiller l'interface pour la prochaine vérification ?
    pub fn wants_timer(&self, cfg: &Config) -> bool {
        cfg.enabled && cfg.mode == Mode::Idle && !self.idle_reviewed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn idle(secs: u64) -> Config {
        Config { enabled: true, mode: Mode::Idle, idle_secs: secs, every: 20 }
    }

    #[test]
    fn reads_settings_with_defaults() {
        let c = Config::from_settings(Some(&json!({"privacy": {"autoMemory": true, "autoMemoryMode": "messages", "autoMemoryEveryMessages": "3"}})));
        assert_eq!(c, Config { enabled: true, mode: Mode::Messages, idle_secs: 120, every: 3 });
        let c = Config::from_settings(None);
        assert!(!c.enabled && c.mode == Mode::Idle && c.idle_secs == 120 && c.every == 20);
    }

    #[test]
    fn idle_review_needs_activity_then_silence() {
        let t0 = Instant::now();
        let cfg = idle(60);
        let mut m = AutoMemory::new(t0);
        // Pas d'activité : jamais de revue.
        assert_eq!(m.tick(t0 + Duration::from_secs(600), &cfg, false), None);
        m.on_send(t0 + Duration::from_secs(600), &cfg);
        assert_eq!(m.tick(t0 + Duration::from_secs(606), &cfg, true), None, "pendant la réponse");
        assert_eq!(m.tick(t0 + Duration::from_secs(612), &cfg, false), None, "fin de réponse = activité");
        assert_eq!(m.tick(t0 + Duration::from_secs(640), &cfg, false), None, "trop tôt");
        assert_eq!(m.tick(t0 + Duration::from_secs(680), &cfg, false), Some("idle"));
        assert_eq!(m.tick(t0 + Duration::from_secs(800), &cfg, false), None, "une seule fois");
    }

    #[test]
    fn every_x_messages_waits_for_the_pause() {
        let t0 = Instant::now();
        let cfg = Config { enabled: true, mode: Mode::Messages, idle_secs: 120, every: 2 };
        let mut m = AutoMemory::new(t0);
        m.on_send(t0, &cfg);
        assert_eq!(m.tick(t0, &cfg, true), None);
        assert_eq!(m.tick(t0, &cfg, false), None, "un seul message");
        m.on_send(t0, &cfg);
        assert_eq!(m.tick(t0, &cfg, true), None, "jamais en pleine réponse");
        assert_eq!(m.tick(t0, &cfg, false), Some("messages"));
        assert_eq!(m.tick(t0, &cfg, false), None);
    }

    #[test]
    fn disabled_does_nothing() {
        let t0 = Instant::now();
        let cfg = Config { enabled: false, ..idle(1) };
        let mut m = AutoMemory::new(t0);
        m.on_send(t0, &cfg);
        assert_eq!(m.tick(t0 + Duration::from_secs(30), &cfg, false), None);
        assert!(!m.wants_timer(&cfg));
    }
}
