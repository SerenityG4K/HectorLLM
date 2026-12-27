//! Réglages de HectorLLM (fournisseurs et modèle, confidentialité et mémoire,
//! instructions personnalisées, outils du chat, connecteurs, Hector Code) et assistant de premier
//! démarrage, portés de
//! `SettingsModal.jsx`, `ProvidersPanel.jsx`, `InferenceSettings.jsx`,
//! `ToolSettings.jsx`, `CodeSettings.jsx`, `MemoryModal.jsx` et `Onboarding.jsx`.
//!
//! Interfaces appelées par la coquille : [`SettingsWindow`] (`new`, `open_tab`, `show`)
//! et [`Onboarding`] (`new`, `ui`).

mod agent_logic;
mod agent_tab;
mod code_logic;
mod code_tab;
mod connectors_logic;
mod connectors_tab;
mod draft;
mod inference;
mod instructions_tab;
mod memory;
mod memory_import;
mod onboarding;
mod provider_form;
mod provider_logic;
mod providers_panel;
mod tools_tab;
mod ui;
mod update_tab;
mod voice_tab;
mod window;

pub use onboarding::Onboarding;
pub use window::SettingsWindow;
