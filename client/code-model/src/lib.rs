//! Hector Code — couche modèle, sans dessin : API `/api/code`, abonnement SSE avec
//! reprise, réducteur des événements du serveur, formats de la transcription, et
//! [`CodeStore`], l'état du mode Code piloté image par image.
//!
//! Portage fidèle de `frontend/src/code/{codeApi,reducer,format,agent,useCode}.js`.
//! Seule dépendance d'interface : `egui::Context`, pour réveiller l'interface quand
//! un fil de travail a fini.
//!
//! # Vue d'ensemble
//!
//! ```text
//!  vues (code, code-transcript)
//!     │  lisent : store.state(), store.sessions(), store.session()…
//!     │  agissent : store.send(), store.respond(), store.set_mode()…  → Ticket
//!     ▼
//!  CodeStore ── poll(&mut prefs) à chaque image ──┐
//!     │ fils de travail (REST bloquant, api.rs)   │ Inbox : réponses + événements SSE
//!     │ abonnement SSE (stream.rs)                │ (regroupés par image)
//!     ▼                                           ▼
//!  serveur Node (/api/code)           CodeState::apply_event (reducer.rs)
//! ```
//!
//! # Utilisation (vue du mode Code)
//!
//! ```ignore
//! // Création (une fois) :
//! let mut store = CodeStore::new(shared.api.clone(), &shared.ctx, &shared.prefs);
//! // À chaque image, AVANT de dessiner :
//! store.poll(&mut shared.prefs);
//! for outcome in store.take_outcomes() { /* résultats des actions */ }
//! // Dessin :
//! for m in store.messages() { /* transcription */ }
//! if let Some(p) = store.pending() { /* carte de permission/question/plan */ }
//! ```
//!
//! # Ce qu'il faut lire pour dessiner
//!
//! - **Barre latérale** : [`CodeStore::sessions`] (épinglées d'abord ; la session
//!   active porte son état vivant : `busy`, titre, mode), [`CodeStore::active_id`],
//!   [`CodeStore::sessions_loaded`], [`CodeStore::booted`].
//! - **En-tête** : [`CodeStore::session`] ([`SessionInfo`] : titre, `root`, `cwd`,
//!   `dirs`, `provider_id`, `model`, `mode`, `engine`), [`CodeStore::current_mode`],
//!   [`CodeStore::token_count`] / [`CodeStore::context_length`],
//!   [`CodeStore::connection`] ([`Connection`]), [`CodeStore::agent`] (libellés
//!   « Hector »/« Claude Code »), [`CodeStore::info`] (`/info`), le catalogue des
//!   modèles [`CodeStore::catalog`] ([`ModelCatalog`]), [`CODE_MODES`].
//! - **Transcription** : [`CodeStore::state`] → [`CodeState`] : `messages`
//!   ([`Message`] : `role`, `kind`, `content`/`display`, `blocks` = [`Block::Text`] ou
//!   [`Block::Tool`] ([`ToolBlock`] : `name`, `label`, `input`, `status`, `output`,
//!   `display`, `preview`, `live_output`, `children`…), `attachments`, `error` ; encarts
//!   locaux : `transient`, `level`, `markdown`), `running`, `last_turn`, `todos`,
//!   `shells`, `usage`, `tasks`, `worktree`, `crons`. [`CodeStore::loading`] : rien encore à afficher. Les
//!   fonctions pures de [`format`](mod@format) interprètent blocs et sorties (raisonnement
//!   `<think>`, chemins, diffs, sorties Grep/Bash/WebFetch…). Un bloc encore actif
//!   hors tour se lit avec [`format::normalize_status`].
//! - **Demande en attente** : [`CodeStore::pending`] → [`PendingRequest`] (`kind`,
//!   `request_id`, `body` = [`PendingBody`] : permission avec `suggestions`,
//!   questions, plan).
//! - **Saisie** : [`CodeStore::busy`] (tour ou envoi en cours), [`CodeStore::queue`]
//!   (file pendant un tour, [`CodeStore::remove_queued`]), [`CodeStore::take_draft`]
//!   (texte à remettre dans la zone de saisie : file rendue après une interruption,
//!   tour en échec jamais enregistré…), [`CodeStore::history`] (flèches haut/bas),
//!   [`CodeStore::commands`] (« / »), [`CodeStore::file_search`] (« @ »).
//! - **Espace de travail** : [`CodeStore::tasks`] ([`BackgroundTask`] : commandes, agents,
//!   moniteurs, workflows en arrière-plan), [`CodeStore::worktree`] ([`WorktreeInfo`]),
//!   [`CodeStore::crons`] ([`CronJob`]), [`CodeStore::task_detail`] (sortie et résultat
//!   d'une tâche), [`CodeStore::take_pushes`] (notifications de bureau à montrer).
//! - **Erreurs** : [`CodeStore::error`] (bandeau ; [`CodeStore::clear_error`]). Les
//!   actions qui ont un retour pour la vue le donnent aussi dans leur [`Outcome`].
//!
//! # Actions
//!
//! Toutes rendent la main tout de suite (le réseau part sur un fil de travail) ; celles
//! qui renvoient un [`Ticket`] publient leur résultat dans un [`Outcome`] relevé par
//! [`CodeStore::take_outcomes`].
//!
//! | Action | Méthode | Résultat |
//! |---|---|---|
//! | Ouvrir / fermer une session | [`CodeStore::select_session`], [`CodeStore::close_session`] | — |
//! | Nouvelle session (`hector` ou `claude-code`) | [`CodeStore::create_session`] ([`NewSession`]) | [`Outcome::SessionCreated`] |
//! | Supprimer, renommer, épingler | [`CodeStore::delete_session`], [`CodeStore::rename_session`], [`CodeStore::toggle_pin`] | [`Outcome::SessionDeleted`] |
//! | Supprimer un dossier (toutes ses sessions) | [`CodeStore::delete_sessions`] | [`Outcome::SessionsDeleted`] |
//! | Envoyer (demande, « / », « ! », « # ») | [`CodeStore::send`] (après [`CodeStore::push_history`]) | [`Outcome::Sent`] ([`SendResult`] ; `Client` = commande à exécuter par la vue) |
//! | Commande client tapée (`/model`…) | [`parse_client_command`] | — |
//! | Répondre à une demande | [`CodeStore::respond`] ([`RequestResponse`]) | [`Outcome::Responded`] |
//! | Interrompre | [`CodeStore::interrupt`] | — |
//! | Retour en arrière | [`CodeStore::rewind`] | [`Outcome::Rewound`] ([`RewindReport`]) |
//! | Mode de permission | [`CodeStore::set_mode`], [`CodeStore::cycle_mode`] (Maj+Tab) | [`Outcome::ModeChanged`] |
//! | Modèle / fournisseur | [`CodeStore::set_model`], [`CodeStore::set_claude_model`] ; catalogue : [`CodeStore::load_catalog`] | [`Outcome::ModelChanged`], [`Outcome::CatalogReady`] |
//! | Raisonnement (niveau, conservation) | [`CodeStore::set_reasoning`] (`hector_core::reasoning::Pick`) | [`Outcome::ReasoningChanged`] |
//! | Dossier de travail | [`CodeStore::add_dir`] | [`Outcome::DirAdded`] |
//! | Fichiers « @ » | [`CodeStore::search_files`] | champ [`CodeStore::file_search`] |
//! | Modifications de la session | [`CodeStore::load_changes`] | champ [`CodeStore::changes`] ([`FileChange`]) |
//! | Mémoire du projet | [`CodeStore::load_memory`], [`CodeStore::save_memory`] | champ [`CodeStore::memory`], [`Outcome::MemorySaved`] |
//! | Arrêter un shell | [`CodeStore::kill_shell`] | [`Outcome::ShellKilled`] |
//! | Tâche en arrière-plan : détail, arrêt | [`CodeStore::load_task_detail`], [`CodeStore::stop_task`] | champ [`CodeStore::task_detail`], [`Outcome::TaskStopped`] |
//! | Supprimer une tâche planifiée (`/crons delete`) | [`CodeStore::delete_cron`] | [`Outcome::Sent`] |
//! | Claude Code : état, connexion | [`CodeStore::load_claude_status`], [`CodeStore::claude_login`] | champ [`CodeStore::claude_status`], [`Outcome::ClaudeLogin`] |
//! | Sélecteur de dossiers du serveur | [`CodeStore::browse`] | champ [`CodeStore::fs`] |
//! | Encart local, relecture | [`CodeStore::notify`], [`CodeStore::reload`] | — |
//!
//! # Briques réutilisables
//!
//! - [`CodeApi`] : chaque route en fonction bloquante typée (fils de travail seulement).
//! - [`stream::run_subscription`] / [`EventSubscription`] : flux SSE avec reprise
//!   (500→4000 ms, 6 s max), silence de 45 s, dédoublonnage par `seq`, remise à zéro
//!   ([`StreamMsg::Reset`]), 404 ([`StreamMsg::Gone`]).
//! - [`CodeState`] + [`reducer::Action`] : réducteur pur, testable sans réseau ;
//!   [`reducer::rebuild_state`] rejoue une liste d'événements.

mod json;

pub mod agent;
pub mod api;
pub mod btw;
pub mod catalog;
pub mod event;
pub mod format;
pub mod git;
pub mod reducer;
pub mod store;
pub mod stream;
pub mod tasks;
pub mod threads;
pub mod types;

pub use agent::{Agent, CLAUDE_AGENT, HECTOR_AGENT, agent_for};
pub use api::{
    ClaudeCodeStatus, ClaudeModel, CodeApi, CodeInfo, FileChange, FsEntry, FsListing, MemoryFile, ModelEntry, NewSession, ProviderInfo, PushRequest, RewindFailure, RewindReport,
    SlashCommand, TurnAccepted, TurnRequest,
};
pub use btw::{Exchange, Live, SideQuestions, Thread as SideThread};
pub use catalog::{ModelCatalog, ModelsEntry, ModelsStatus, claude_code_models, claude_model_label, is_remote_provider};
pub use event::{CodeEvent, EventKind};
pub use git::GitStore;
pub use reducer::{Action, CodeState, SessionPatch, SessionSnapshot, SnapshotOptions, UI_OUTPUT_MAX, clip_output, merge_transient, rebuild_state};
pub use store::{
    ACTIVE_KEY, CLIENT_COMMANDS, CodeStore, Draft, FileSearch, HISTORY_PREFIX, Loadable, Outcome, QueuedPrompt, SendResult, Ticket, fallback_commands, history_from_messages,
    is_plain_prompt, normalize_commands, parse_client_command, path_key,
};
pub use stream::{Connection, EventSubscription, StreamMsg, SubscribeOptions};
pub use tasks::{BackgroundTask, CronJob, LspServerInfo, McpServerList, McpServerStatus, PushNote, TaskDetail, TaskKind, TaskStatus, WorktreeInfo, running_count};
pub use threads::{AgentSummary, AgentThread, EntryKind, ThreadEntry};
pub use types::*;
