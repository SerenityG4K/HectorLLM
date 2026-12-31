//! Socle du client HectorLLM : API du serveur local, tâches de fond, thème,
//! widgets et rendu Markdown, partagés par tous les domaines de l'interface.

pub mod api;
pub mod buddy;
pub mod computer;
pub mod context_watch;
pub mod desktop;
pub mod fonts;
pub mod gateway;
pub mod heights;
pub mod highlight;
mod http;
pub mod icons;
mod icons_data;
pub mod markdown;
pub mod media;
pub mod mention_picker;
pub mod mentions;
pub mod model_menu;
pub mod motion;
pub mod native;
pub mod prefs;
pub mod providers;
pub mod quote;
pub mod reasoning;
pub mod shared;
pub mod speech;
pub mod sse;
pub mod task;
pub mod theme;
pub mod util;
pub mod update;
pub mod update_card;
pub mod viewer;
pub mod widgets;

pub use api::{Api, ApiError, JsonExt};
pub use shared::{Mode, Request, SettingsTab, Shared};
pub use task::{Inbox, Outbox, Task};

/// Prépare egui pour l'application : thème, polices, chargeurs d'images, relevé de
/// l'extrait sélectionné (« Joindre comme contexte »), éclosion des fenêtres surgissantes.
pub fn install(ctx: &egui::Context) {
    egui_extras::install_image_loaders(ctx);
    ctx.set_fonts(fonts::definitions());
    theme::apply(ctx);
    highlight::install(ctx);
    quote::install(ctx);
    motion::install(ctx);
}
