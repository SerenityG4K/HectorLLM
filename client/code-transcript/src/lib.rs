//! Hector Code — rendu de la transcription et des demandes en attente.
//!
//! Interface consommée par l'espace de travail (`hector-code`). Les signatures
//! publiques ci-dessous sont un contrat : ne les changez qu'en accord avec lui.
//! Elles dessinent à partir de l'état de `hector-code-model` et **ne font aucun
//! appel réseau** : toute action remonte à l'appelant (valeur de retour).
//!
//! Portage de `frontend/src/code/{Transcript,DiffView,PermissionPrompt,QuestionPrompt,
//! PlanPrompt,TodoPanel}.jsx` et `blocks/*` (styles `code-transcript.css`,
//! `code-prompts.css`).
//!
//! # Utilisation (espace de travail)
//!
//! ```ignore
//! let agent = store.agent();
//! let ctx = TranscriptCtx { state: store.state(), root: &session.root, agent: &agent };
//! for action in transcript(ui, &mut self.view, &ctx) { /* ouvrir, montrer, rewind, kill */ }
//! if let Some(p) = store.pending().cloned() {
//!     if let Some(r) = pending_prompt(ui, &mut self.prompt, &p, &agent) {
//!         store.respond(&p.request_id, &r); // Outcome::Responded { ok: false } → self.prompt.release()
//!     }
//! }
//! todo_panel_for(ui, &store.state().todos, &mut prefs, &agent);
//! // Session changée : self.view.reset() (la carte se remet à zéro seule à chaque demande).
//! ```
//!
//! # Organisation
//!
//! - `transcript` : conteneur défilant, fenêtre des longues sessions, suivi du bas ;
//! - `message` : messages utilisateur / assistant / système, raisonnement, indicateur ;
//! - `autonomous` : tours autonomes (notifications de tâches, tâches planifiées) ;
//! - `orchestrator` : messages d'un agent extérieur qui pilote la session (MCP) ;
//! - `tool` + `tools/*` : blocs d'appels d'outils par famille ;
//! - `common`, `rich` : briques (lignes « ⎿ », sorties repliables, liens de chemins) ;
//! - `diff` : diff coloré ; `prompt/*` : cartes de demande ; `todo` : panneau des tâches.

mod autonomous;
mod common;
mod diff;
mod env;
mod message;
mod orchestrator;
mod prompt;
mod rich;
mod style;
mod todo;
mod tool;
mod tools;
mod transcript;

use hector_code_model::{Agent, CodeState, HECTOR_AGENT, PendingRequest, RequestResponse, Todo};
use hector_core::prefs::Prefs;
use serde_json::Value;

pub use prompt::PromptView;
pub use todo::TODOS_COLLAPSED_KEY;
pub use transcript::TranscriptView;

/// Action demandée depuis la transcription, exécutée par l'espace de travail.
#[derive(Clone, Debug, PartialEq)]
pub enum TranscriptAction {
    /// « Revenir ici » sur un message de l'utilisateur : ouvrir la boîte de rewind.
    Rewind { message_id: String },
    /// Lien de chemin cliqué : ouvrir le fichier (application par défaut). Chemin absolu.
    OpenPath { path: String, line: Option<u32> },
    /// Montrer un fichier ou un dossier dans l'explorateur. Chemin absolu.
    RevealPath { path: String },
    /// Arrêter une tâche lancée en arrière-plan (commande, sous-agent, moniteur, workflow).
    KillShell { shell_id: String },
    /// Adresse web cliquée dans un bloc d'outil du navigateur : l'ouvrir dans le panneau du
    /// navigateur intégré (nouvel onglet au premier plan). http(s) uniquement.
    OpenUrl { url: String },
    /// « Voir dans le terminal » d'un bloc Terminal* : ouvrir le panneau du terminal
    /// intégré sur cet onglet.
    OpenTerminal { tab_id: String },
    /// « Joindre comme contexte » : citer cet extrait en tête de la zone de saisie.
    Quote { text: String },
    /// « Voir les échanges » (bloc Agent ou SendMessage, notification d'un sous-agent) :
    /// ouvrir la fenêtre des échanges entre agents sur cet agent (None : la liste).
    OpenAgents { agent_id: Option<String> },
}

/// Ce que la transcription doit savoir de la session.
pub struct TranscriptCtx<'a> {
    pub state: &'a CodeState,
    /// Dossier racine de la session (chemins relatifs, liens).
    pub root: &'a str,
    /// Libellés selon le moteur (« Hector » / « Claude Code »).
    pub agent: &'a Agent,
}

/// Dessine la transcription (zone défilante, suit le bas pendant un tour).
pub fn transcript(ui: &mut egui::Ui, view: &mut TranscriptView, ctx: &TranscriptCtx<'_>) -> Vec<TranscriptAction> {
    transcript::show(ui, view, ctx, false)
}

/// Petite vue de la transcription (pendant que le modèle pilote l'ordinateur) : même fil, en
/// colonne étroite et en lecture seule. Ni « Copier », ni « Revenir ici », ni bouton d'action ;
/// seules remontent les adresses cliquées ([`TranscriptAction::OpenUrl`]).
pub fn transcript_mini(ui: &mut egui::Ui, view: &mut TranscriptView, ctx: &TranscriptCtx<'_>) -> Vec<TranscriptAction> {
    transcript::show(ui, view, ctx, true)
}

/// Dessine la carte de la demande en attente (permission, question ou plan).
/// Renvoie la réponse choisie par l'utilisateur, une seule fois (la carte reste
/// ensuite inactive ; [`PromptView::release`] la réactive si l'envoi échoue).
pub fn pending_prompt(ui: &mut egui::Ui, view: &mut PromptView, request: &PendingRequest, agent: &Agent) -> Option<RequestResponse> {
    prompt::show(ui, view, request, agent)
}

/// Panneau des tâches au-dessus de la saisie (repli mémorisé dans les préférences,
/// clé `hector.code.todosCollapsed`). Ne dessine rien sans tâche.
pub fn todo_panel(ui: &mut egui::Ui, todos: &[Todo], prefs: &mut Prefs) {
    todo::show(ui, todos, prefs, &HECTOR_AGENT);
}

/// Comme [`todo_panel`], avec le libellé accessible de l'agent de la session
/// (« Tâches de Claude Code »).
pub fn todo_panel_for(ui: &mut egui::Ui, todos: &[Todo], prefs: &mut Prefs, agent: &Agent) {
    todo::show(ui, todos, prefs, agent);
}

/// Caches d'une réponse dessinée hors de la transcription (images, chronomètre du
/// raisonnement) : un par panneau.
#[derive(Default)]
pub struct AnswerView {
    images: env::ImageCache,
    clocks: env::Clocks,
}

/// Réponse du modèle hors de la transcription (questions à côté, « /btw ») : raisonnement
/// `<think>` repliable puis Markdown, chemins cliquables comme dans la transcription.
/// `key` : identifiant stable de la réponse (dépliage, chronomètre).
pub fn answer(ui: &mut egui::Ui, view: &mut AnswerView, text: &str, streaming: bool, key: &str, root: &str, agent: &Agent) -> Vec<TranscriptAction> {
    let mut env = env::Env {
        root,
        agent,
        shells: &[],
        tasks: &[],
        now_ms: hector_core::util::now_ms(),
        time: ui.input(|i| i.time),
        actions: Vec::new(),
        animate: false,
        tick: false,
        images: &mut view.images,
        clocks: &mut view.clocks,
        compact: false,
    };
    message::text_block(ui, &mut env, text, streaming, key);
    if env.animate {
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(50));
    }
    std::mem::take(&mut env.actions)
}

/// Diff d'un fichier (`FileChange::diff` : `{ hunks, added, removed, binary? }`).
pub fn diff_view(ui: &mut egui::Ui, diff: &Value, path: &str, max_lines: usize) {
    diff::diff_view_ex(ui, diff, path, max_lines, 560.0);
}

/// Résumé « +N −M » d'un diff.
pub fn diff_stat(ui: &mut egui::Ui, added: u64, removed: u64) {
    diff::diff_stat_ui(ui, added as i64, removed as i64);
}
