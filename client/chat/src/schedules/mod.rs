//! Tâches planifiées du chat : formats et formulaire (`model`), fenêtre de gestion
//! (`panel`) et relève des exécutions terminées pour les notifications (`notify`).

mod model;
mod notify;
mod panel;

pub use model::Run;
pub use notify::RunWatcher;
pub use panel::SchedulesPanel;
