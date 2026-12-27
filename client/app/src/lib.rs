//! Application HectorLLM : coquille native (egui) et lancement du serveur local.

pub mod backend;
pub mod media_extract;
pub mod platform;
pub mod shell;
pub mod update;

pub use shell::{HectorApp, ServerSource};

/// Taille minimale de la fenêtre (points), levée en mode pastille (contrôle de l'ordinateur).
pub const MIN_WINDOW_SIZE: [f32; 2] = [720.0, 480.0];

/// Icône de la fenêtre hors de Windows (sous Windows, celle de l'exécutable, à la bonne taille :
/// [`platform::set_window_icon`]). Dessinée par `tests/icon.rs`.
pub fn window_icon() -> egui::IconData {
    eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon.png")).unwrap_or_default()
}
