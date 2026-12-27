//! Application HectorLLM : coquille native (egui) et lancement du serveur local.

pub mod backend;
pub mod media_extract;
pub mod platform;
pub mod shell;
pub mod update;

pub use shell::{HectorApp, ServerSource};

/// Taille minimale de la fenêtre (points), levée en mode pastille (contrôle de l'ordinateur).
pub const MIN_WINDOW_SIZE: [f32; 2] = [720.0, 480.0];
