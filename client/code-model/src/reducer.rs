//! Réducteur des événements Hector Code (spec §12), portage de `reducer.js`.
//!
//! Fonction pure sur [`CodeState`] : sans réseau ni horloge (les horodatages viennent
//! des événements ou des actions). Elle sert au direct (flux SSE) comme à la
//! reconstruction d'un état à partir d'une liste d'événements ([`rebuild_state`]).
//!
//! Règles (mêmes que le serveur, qui persiste les blocs à l'identique) :
//!  - `tool_start` d'un id déjà présent = mise à jour (fusion des champs) ;
//!  - un bloc d'appel avec `parentId` est rangé dans `children` du bloc Task parent ;
//!  - `token` s'ajoute au DERNIER bloc texte, ou ouvre un bloc texte si le dernier
//!    bloc est un outil ;
//!  - la demande en attente (`pending`) est effacée par `request_resolved` (même
//!    requestId) ou `turn_end` ; une demande résolue d'office par le serveur
//!    (changement de mode pendant le tour, `response.auto`) laisse un encart ;
//!  - les blocs d'outil vivent dans les messages assistant ET dans les messages
//!    utilisateur « ! » (commande exécutée directement, sans le modèle).

use std::collections::HashSet;

use serde_json::{Value, json};

use crate::event::{CodeEvent, EventKind};
use crate::json::*;
use crate::tasks::{BackgroundTask, CronJob, PushNote, WorktreeInfo, shell_of};
use crate::types::*;

/// Taille maximale d'une sortie d'outil gardée pour l'interface (caractères).
pub const UI_OUTPUT_MAX: usize = 20000;
const LIVE_OUTPUT_MAX: usize = 50000;
const NOTICES_MAX: usize = 50;
const PUSHES_MAX: usize = 20;

/// État de la session affichée : tout ce qu'il faut pour dessiner la transcription.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct CodeState {
    pub session_id: Option<String>,
    /// Métadonnées (titre, dossier, mode, modèle…), None avant le premier chargement.
    pub session: Option<SessionInfo>,
    /// État persistant chargé au moins une fois.
    pub loaded: bool,
    /// Transcription, dans l'ordre.
    pub messages: Vec<Message>,
    /// Un tour est en cours.
    pub running: bool,
    /// Demande en attente (permission, question, plan).
    pub pending: Option<PendingRequest>,
    pub todos: Vec<Todo>,
    pub usage: Option<Usage>,
    /// Taille de la fenêtre de contexte du modèle.
    pub context_length: Option<i64>,
    /// Shells en arrière-plan.
    pub shells: Vec<ShellInfo>,
    pub turn_id: Option<String>,
    /// Dernier tour dont `turn_start` a été reçu.
    pub last_turn_id: Option<String>,
    /// Messages du tour en cours (l'erreur d'un tour va sur SON message assistant).
    pub turn_user_id: Option<String>,
    pub turn_assistant_id: Option<String>,
    /// Incrémenté à chaque tour/message assistant ouvert : une relecture REST lancée
    /// avant (époque différente) n'écrase pas ce que les événements ont construit.
    pub epoch: u64,
    /// Incrémenté quand l'état persistant doit être relu (fin de tour, tour disparu).
    pub reload_nonce: u64,
    /// Dernier tour terminé.
    pub last_turn: Option<LastTurn>,
    /// Saisie à remettre dans la zone de saisie.
    pub restore_draft: Option<RestoreDraft>,
    /// Encarts récents (50 au plus).
    pub notices: Vec<NoticeEntry>,
    /// Tâches en arrière-plan (commandes, agents, moniteurs, workflows), la plus récente d'abord.
    pub tasks: Vec<BackgroundTask>,
    /// Worktree isolé où travaille la session (EnterWorktree), None sinon.
    pub worktree: Option<WorktreeInfo>,
    /// Tâches planifiées (CronCreate, /loop, ScheduleWakeup).
    pub crons: Vec<CronJob>,
    /// Notifications de bureau reçues (20 dernières).
    pub pushes: Vec<PushNote>,
    /// Nombre total de notifications de bureau reçues (les nouvelles se repèrent à sa hausse).
    pub push_total: u64,
    /// Plus grand `seq` d'un état REST appliqué : un événement d'état (`tasks`, `worktree`,
    /// `crons`, `push`) de seq inférieur ou égal est rejoué et déjà pris en compte.
    pub snapshot_seq: Option<u64>,
}

/// Correctif local des métadonnées de session (`local_session`).
#[derive(Clone, Debug, PartialEq, Default)]
pub struct SessionPatch {
    pub title: Option<String>,
    pub mode: Option<PermissionMode>,
    pub cwd: Option<String>,
    /// `Some(None)` : effacé.
    pub provider_id: Option<Option<String>>,
    pub model: Option<Option<String>>,
    pub dirs: Option<Vec<String>>,
    pub pinned: Option<bool>,
    pub busy: Option<bool>,
    pub updated_at: Option<i64>,
    /// Niveau de raisonnement (`Some(None)` : effacé).
    pub reasoning: Option<Option<String>>,
    /// Conservation du raisonnement (`Some(None)` : effacée).
    pub preserve_thinking: Option<Option<String>>,
}

impl SessionPatch {
    pub fn apply(&self, s: &mut SessionInfo) {
        if let Some(v) = &self.title {
            s.title = v.clone();
        }
        if let Some(v) = self.mode {
            s.mode = v;
        }
        if let Some(v) = &self.cwd {
            s.cwd = v.clone();
        }
        if let Some(v) = &self.provider_id {
            s.provider_id = v.clone();
        }
        if let Some(v) = &self.model {
            s.model = v.clone();
        }
        if let Some(v) = &self.dirs {
            s.dirs = v.clone();
        }
        if let Some(v) = self.pinned {
            s.pinned = v;
        }
        if let Some(v) = self.busy {
            s.busy = v;
        }
        if let Some(v) = self.updated_at {
            s.updated_at = v;
        }
        if let Some(v) = &self.reasoning {
            s.reasoning = v.clone();
        }
        if let Some(v) = &self.preserve_thinking {
            s.preserve_thinking = v.clone();
        }
    }
}

/// Réponse de `GET /sessions/:id` : état persistant d'une session.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct SessionSnapshot {
    pub session: SessionInfo,
    pub messages: Vec<Message>,
    /// Un tour est en cours.
    pub busy: bool,
    pub pending: Option<PendingRequest>,
    /// Dernier seq diffusé : s'abonner avec `since = busy ? 0 : seq` ne perd rien.
    pub seq: Option<u64>,
    /// None si le champ manque (la liste connue est gardée).
    pub shells: Option<Vec<ShellInfo>>,
    pub context_length: Option<i64>,
    /// Tâches en arrière-plan (None si le champ manque).
    pub tasks: Option<Vec<BackgroundTask>>,
    /// `session.state.worktree` : None si `state` manque, `Some(None)` sans worktree.
    pub worktree: Option<Option<WorktreeInfo>>,
    /// Tâches planifiées (forme CronList) : champ `crons` de la réponse, sinon (serveur plus
    /// ancien) `session.state.crons` ; None si aucun des deux n'est là.
    pub crons: Option<Vec<CronJob>>,
}

impl SessionSnapshot {
    /// None si la session n'a pas d'identifiant.
    pub fn from_value(v: &Value) -> Option<SessionSnapshot> {
        let m = v.as_object()?;
        let session = SessionInfo::from_value(m.get("session")?)?;
        // État libre de la session (`session.state`) : worktree, tâches planifiées…
        let state = session.extra.get("state").and_then(Value::as_object);
        let worktree = state.map(|s| WorktreeInfo::from_value(s.get("worktree")));
        let crons = CronJob::list(m.get("crons")).or_else(|| state.map(|s| CronJob::list(s.get("crons")).unwrap_or_default()));
        Some(SessionSnapshot {
            session,
            messages: m.get("messages").and_then(Value::as_array).map(|a| a.iter().filter_map(Message::from_value).collect()).unwrap_or_default(),
            busy: bool_field(m, "busy"),
            pending: m.get("pending").and_then(PendingRequest::from_value),
            seq: m.get("seq").and_then(seq_of),
            shells: ShellInfo::list(m.get("shells")),
            context_length: int_field(m, "contextLength"),
            tasks: BackgroundTask::list(m.get("tasks")),
            worktree,
            crons,
        })
    }
}

/// Options d'application d'un état REST (voir [`CodeState::apply_snapshot`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct SnapshotOptions {
    /// Époque au moment de la requête.
    pub epoch: Option<u64>,
    /// Relecture en cours de route.
    pub soft: bool,
    /// Après un retour en arrière : aucun encart local ne survit à son ancrage.
    pub drop_orphans: bool,
}

/// Actions du réducteur complet (`codeReducer`).
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    /// Changement de session (même session : état gardé jusqu'au snapshot).
    Reset { session_id: Option<String>, cached: Option<Box<CodeState>> },
    /// État REST.
    Snapshot { snapshot: Box<SessionSnapshot>, options: SnapshotOptions },
    /// Lot d'événements SSE (ceux d'une autre session sont ignorés).
    Events(Vec<CodeEvent>),
    Event(Box<CodeEvent>),
    /// Message utilisateur optimiste.
    LocalUser(Box<Message>),
    /// Retrait (envoi échoué).
    LocalRemove(String),
    LocalNotice { id: String, level: NoticeLevel, text: String, markdown: bool, at: Option<i64>, keep: bool },
    /// 202 reçu avant `turn_start` : le tour est en cours.
    LocalTurn(String),
    /// Réponse envoyée (optimiste).
    LocalResolve(String),
    LocalSession(SessionPatch),
    /// Demande de relecture REST.
    Reload,
}

/// Tronque une sortie d'outil pour l'interface (début + fin conservés).
pub fn clip_output(value: &str, max: usize) -> String {
    if value.len() <= max {
        return value.to_owned();
    }
    let len = char_len(value);
    if len <= max {
        return value.to_owned();
    }
    let head = (max as f64 * 0.7).floor() as usize;
    let tail = max - head;
    format!("{}\n\n[… {} caractères masqués …]\n\n{}", take_chars(value, head), len - max, last_chars(value, tail))
}

fn clip_live(value: String) -> String {
    if value.len() <= LIVE_OUTPUT_MAX || char_len(&value) <= LIVE_OUTPUT_MAX {
        return value;
    }
    format!("…{}", last_chars(&value, LIVE_OUTPUT_MAX))
}

// --- Utilitaires sur les messages -----------------------------------------------

fn index_of(messages: &[Message], id: Option<&str>) -> Option<usize> {
    let id = id.filter(|s| !s.is_empty())?;
    messages.iter().rposition(|m| m.id == id)
}

fn last_assistant_id(messages: &[Message]) -> Option<String> {
    messages.iter().rev().find(|m| m.role == Role::Assistant).map(|m| m.id.clone())
}

fn last_stable_id(messages: &[Message]) -> Option<String> {
    messages.iter().rev().find(|m| !m.transient).map(|m| m.id.clone())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Upsert {
    Merge,
    /// Message assistant rouvert (rejeu du tour courant) : ses blocs sont reconstruits
    /// par les événements suivants, son erreur éventuelle sera ré-émise.
    ResetBlocks,
    Replace,
}

fn upsert_message(messages: &mut Vec<Message>, incoming: &JsonMap, mode: Upsert) {
    let id = incoming.get("id").and_then(Value::as_str).unwrap_or_default();
    match index_of(messages, Some(id)) {
        None => messages.push(Message::from_json(incoming)),
        Some(i) => {
            let m = &mut messages[i];
            match mode {
                Upsert::Replace => *m = Message::from_json(incoming),
                Upsert::ResetBlocks => {
                    m.merge_json(incoming);
                    m.blocks.clear();
                    m.error = None;
                }
                Upsert::Merge => m.merge_json(incoming),
            }
            m.transient = false;
            m.optimistic = false;
        }
    }
}

/// Garantit l'existence du message assistant `id` (événement reçu sans `turn_start`).
fn ensure_assistant(messages: &mut Vec<Message>, id: &str, at: Option<i64>) {
    if id.is_empty() || index_of(messages, Some(id)).is_some() {
        return;
    }
    messages.push(Message { id: id.to_owned(), role: Role::Assistant, kind: MessageKind::Turn, created_at: at, ..Default::default() });
}

fn child_path(children: &[ToolBlock], id: &str) -> Option<Vec<usize>> {
    for (i, t) in children.iter().enumerate() {
        if t.id == id {
            return Some(vec![i]);
        }
        if let Some(mut p) = child_path(&t.children, id) {
            p.insert(0, i);
            return Some(p);
        }
    }
    None
}

/// Chemin du bloc outil `id` (premier en profondeur, enfants compris).
fn tool_path(blocks: &[Block], id: &str) -> Option<Vec<usize>> {
    for (i, b) in blocks.iter().enumerate() {
        let Block::Tool(t) = b else { continue };
        if t.id == id {
            return Some(vec![i]);
        }
        if let Some(mut p) = child_path(&t.children, id) {
            p.insert(0, i);
            return Some(p);
        }
    }
    None
}

fn tool_at_mut<'a>(blocks: &'a mut [Block], path: &[usize]) -> Option<&'a mut ToolBlock> {
    let Block::Tool(cur) = blocks.get_mut(*path.first()?)? else { return None };
    let mut cur: &mut ToolBlock = cur;
    for &j in &path[1..] {
        cur = cur.children.get_mut(j)?;
    }
    Some(cur)
}

/// Cherche le bloc `block_id` dans le message préféré puis dans tous les autres (du
/// plus récent) : messages assistant, mais aussi message utilisateur d'une commande
/// « ! » (ses événements d'outil visent l'id du message utilisateur).
fn map_block_anywhere(messages: &mut [Message], preferred: Option<&str>, block_id: &str, f: impl FnOnce(&mut ToolBlock)) -> bool {
    let pi = index_of(messages, preferred);
    let order = pi.into_iter().chain((0..messages.len()).rev().filter(|i| Some(*i) != pi));
    for i in order {
        let m = &mut messages[i];
        if m.blocks.is_empty() {
            continue;
        }
        if let Some(path) = tool_path(&m.blocks, block_id) {
            if let Some(t) = tool_at_mut(&mut m.blocks, &path) {
                f(t);
                return true;
            }
        }
    }
    false
}

fn settle_tool(t: &mut ToolBlock, status: &ToolStatus) {
    if t.status.is_active() {
        t.status = status.clone();
        t.live_output = None;
    }
    for c in &mut t.children {
        settle_tool(c, status);
    }
}

fn settle_blocks(blocks: &mut [Block], status: &ToolStatus) {
    for b in blocks {
        if let Block::Tool(t) = b {
            settle_tool(t, status);
        }
    }
}

/// Encart transitoire ancré après le dernier message persistant.
fn notice_message(messages: &[Message], id: &str, level: NoticeLevel, text: &str, markdown: bool, at: Option<i64>) -> Message {
    Message {
        id: id.to_owned(),
        role: Role::System,
        kind: MessageKind::Notice,
        content: text.to_owned(),
        display: None,
        level,
        markdown,
        created_at: at,
        transient: true,
        anchor: last_stable_id(messages),
        ..Default::default()
    }
}

// Rejeu du tour courant après un chargement REST : un encart déjà persisté dans CE
// tour (après le dernier message utilisateur) ne doit pas apparaître deux fois.
fn has_persisted_notice_in_turn(messages: &[Message], text: &str) -> bool {
    for m in messages.iter().rev() {
        if m.role == Role::User && !m.transient {
            return false;
        }
        if !m.transient && m.is_notice() && m.content == text {
            return true;
        }
    }
    false
}

/// Position de fin de liste, avant les messages utilisateur optimistes encore en vol.
fn end_before_optimistic(list: &[Message]) -> usize {
    let mut end = list.len();
    while end > 0 && list[end - 1].transient && list[end - 1].role == Role::User {
        end -= 1;
    }
    end
}

/// Fusionne la liste persistante (REST) avec les messages transitoires locaux :
/// encarts non persistés (réinsérés après leur message d'ancrage, abandonnés si cet
/// ancrage a disparu — ex. retour en arrière — sauf les encarts `keep`, gardés en
/// fin de liste, sauf si `drop_orphans`) et message utilisateur optimiste encore en
/// vol (gardé en fin de liste).
pub fn merge_transient(server: Vec<Message>, prev: &[Message], drop_orphans: bool) -> Vec<Message> {
    let transients: Vec<&Message> = prev.iter().filter(|m| m.transient).collect();
    if transients.is_empty() {
        return server;
    }
    let ids: HashSet<&str> = server.iter().map(|m| m.id.as_str()).collect();
    let mut out = server.clone();
    for t in transients {
        if ids.contains(t.id.as_str()) {
            continue;
        }
        if t.role == Role::User {
            out.push(t.clone());
            continue;
        }
        if t.is_notice() && server.iter().any(|m| m.is_notice() && m.content == t.content) {
            continue;
        }
        let mut pos = 0;
        if let Some(anchor) = t.anchor.as_deref().filter(|a| !a.is_empty()) {
            match out.iter().position(|m| m.id == anchor) {
                Some(i) => pos = i + 1,
                None if t.keep && !drop_orphans => pos = end_before_optimistic(&out),
                None => continue,
            }
        }
        while pos < out.len() && out[pos].transient && out[pos].role != Role::User {
            pos += 1;
        }
        out.insert(pos, t.clone());
    }
    out
}

/// Encart d'une demande résolue d'office par le serveur (changement de mode en cours de tour).
fn auto_resolved_text(response: &JsonMap, mode: Option<PermissionMode>) -> String {
    let label = response.get("mode").and_then(Value::as_str).and_then(PermissionMode::parse).or(mode).map(PermissionMode::label);
    let verb = if response.get("decision").and_then(Value::as_str) == Some("deny") { "Refusé automatiquement" } else { "Autorisé automatiquement" };
    match label {
        Some(l) => format!("{verb} (mode {l})"),
        None => verb.to_owned(),
    }
}

/// Images d'un message utilisateur (avec leur fichier), pour le remettre dans la zone de saisie.
fn attachment_urls(message: Option<&Message>) -> Vec<Attachment> {
    message.map(|m| m.attachments.iter().filter(|a| a.is_image()).cloned().collect()).unwrap_or_default()
}

/// La liste des shells (bouton « Arrêter » des blocs Bash) suit l'état vivant des tâches
/// de genre commande ; les shells inconnus du registre restent tels quels.
fn sync_shells(shells: &mut Vec<ShellInfo>, tasks: &[BackgroundTask]) {
    for s in tasks.iter().filter_map(shell_of) {
        match shells.iter_mut().find(|x| x.id == s.id) {
            Some(x) => {
                x.status = s.status;
                x.exit_code = s.exit_code;
                x.finished_at = s.finished_at;
                if x.command.is_empty() {
                    x.command = s.command;
                }
                if x.started_at.is_none() {
                    x.started_at = s.started_at;
                }
            }
            None => shells.push(s),
        }
    }
}

fn push_notice(notices: &mut Vec<NoticeEntry>, entry: NoticeEntry) {
    notices.push(entry);
    if notices.len() > NOTICES_MAX {
        let cut = notices.len() - NOTICES_MAX;
        notices.drain(..cut);
    }
}

// --- Événements serveur ---------------------------------------------------------

impl CodeState {
    /// État vide d'une session (`createState`).
    pub fn new(session_id: Option<String>) -> Self {
        CodeState { session_id, ..Default::default() }
    }

    fn session_mut(&mut self) -> &mut SessionInfo {
        self.session.get_or_insert_with(SessionInfo::default)
    }

    /// Événement d'état déjà reflété par le dernier état REST (rejeu du tour courant).
    fn replayed(&self, ev: &CodeEvent) -> bool {
        matches!((ev.seq, self.snapshot_seq), (Some(s), Some(floor)) if s <= floor)
    }

    /// Applique UN événement serveur (§12).
    pub fn apply_event(&mut self, ev: &CodeEvent) {
        let at = ev.at();
        match &ev.kind {
            EventKind::TurnStart { turn_id, user_message, assistant_message_id } => {
                let user_id = user_message.as_ref().and_then(|u| str_nonempty(u, "id"));
                if let (Some(u), Some(_)) = (user_message, &user_id) {
                    upsert_message(&mut self.messages, u, Upsert::Replace);
                }
                if let Some(aid) = assistant_message_id {
                    let created = user_message.as_ref().and_then(|u| u.get("createdAt")).filter(|v| !v.is_null()).and_then(int).or(at);
                    let m = json!({"id": aid, "role": "assistant", "kind": "turn", "blocks": [], "createdAt": created});
                    upsert_message(&mut self.messages, m.as_object().unwrap(), Upsert::ResetBlocks);
                }
                self.running = true;
                self.pending = None;
                self.turn_id = turn_id.clone();
                if turn_id.is_some() {
                    self.last_turn_id = turn_id.clone();
                }
                self.turn_user_id = user_id;
                self.turn_assistant_id = assistant_message_id.clone();
                self.epoch += 1;
                self.last_turn = None;
            }

            EventKind::UserMessage { message } => {
                // Message poussé pendant le tour : bulle à sa place dans la transcription.
                // La suite du tour arrive dans un nouveau message assistant (`message_start`).
                let Some(msg) = message else { return };
                let Some(id) = str_nonempty(msg, "id") else { return };
                let mut m = json!({"role": "user", "kind": "prompt", "attachments": []}).as_object().unwrap().clone();
                m.extend(msg.clone());
                upsert_message(&mut self.messages, &m, Upsert::Replace);
                // Demande courante du tour : un résumé automatique se range avant elle.
                self.turn_user_id = Some(id);
                self.epoch += 1;
            }

            EventKind::MessageStart { message } => {
                let Some(msg) = message else { return };
                let Some(id) = str_nonempty(msg, "id") else { return };
                let mut m = json!({"role": "assistant", "kind": "turn", "blocks": []}).as_object().unwrap().clone();
                m.extend(msg.clone());
                upsert_message(&mut self.messages, &m, Upsert::ResetBlocks);
                self.turn_assistant_id = Some(id);
                self.epoch += 1;
            }

            EventKind::Token { message_id, text } => {
                if text.is_empty() {
                    return;
                }
                let Some(id) = message_id.clone().or_else(|| last_assistant_id(&self.messages)) else { return };
                ensure_assistant(&mut self.messages, &id, at);
                if let Some(i) = index_of(&self.messages, Some(&id)) {
                    let blocks = &mut self.messages[i].blocks;
                    match blocks.last_mut() {
                        Some(Block::Text(t)) => t.push_str(text),
                        _ => blocks.push(Block::Text(text.clone())),
                    }
                }
            }

            EventKind::ToolStart { message_id, block } => {
                let Some(block) = block else { return };
                let Some(block_id) = str_nonempty(block, "id") else { return };
                let msg_id = message_id.clone().or_else(|| last_assistant_id(&self.messages));
                let mut incoming = JsonMap::new();
                incoming.insert("type".into(), "tool".into());
                incoming.extend(block.clone());
                // Mise à jour d'un bloc existant (waiting → running…).
                if map_block_anywhere(&mut self.messages, msg_id.as_deref(), &block_id, |b| b.merge_json(&incoming)) {
                    return;
                }
                let Some(msg_id) = msg_id else { return };
                ensure_assistant(&mut self.messages, &msg_id, at);
                let new_block = ToolBlock::from_json(&incoming);
                // Appel d'un sous-agent : rangé sous le bloc Task parent.
                if let Some(parent) = str_nonempty(block, "parentId") {
                    let mut pending = Some(new_block.clone());
                    if map_block_anywhere(&mut self.messages, Some(&msg_id), &parent, |p| p.children.extend(pending.take())) {
                        return;
                    }
                }
                if let Some(i) = index_of(&self.messages, Some(&msg_id)) {
                    self.messages[i].blocks.push(Block::Tool(new_block));
                }
            }

            EventKind::ToolProgress { id, output, display } => {
                let Some(id) = id else { return };
                let output = output.as_deref().filter(|o| !o.is_empty());
                if output.is_none() && display.is_none() {
                    return;
                }
                map_block_anywhere(&mut self.messages, None, id, |b| {
                    if let Some(output) = output {
                        let mut live = b.live_output.take().unwrap_or_default();
                        live.push_str(output);
                        b.live_output = Some(clip_live(live));
                    }
                    // Affichage provisoire (remplacé par celui de la fin de l'appel).
                    if let Some(d) = display {
                        b.display = Some(d.clone());
                    }
                });
            }

            EventKind::ToolEnd { message_id, id, status, output, display, error, finished_at, name, label } => {
                let Some(id) = id else { return };
                let status = ToolStatus::parse(status.as_deref().unwrap_or("success"));
                let output = output.as_ref().map(|o| match o {
                    Value::String(s) => Some(clip_output(s, UI_OUTPUT_MAX)),
                    other => opt_text(Some(other)),
                });
                let display = display.as_ref().map(|d| opt_value(Some(d)));
                let error = error.as_ref().map(|e| opt_text(Some(e)));
                let finished = finished_at.as_ref().map(int);
                let settle = |b: &mut ToolBlock| {
                    b.status = status.clone();
                    if let Some(o) = &output {
                        b.output = o.clone();
                    }
                    if let Some(d) = &display {
                        b.display = d.clone();
                    }
                    if let Some(e) = &error {
                        b.error = e.clone();
                    }
                    if let Some(f) = finished {
                        b.finished_at = f;
                    }
                    b.live_output = None;
                };
                if map_block_anywhere(&mut self.messages, message_id.as_deref(), id, &settle) {
                    return;
                }
                // Fin d'un appel dont le début a été manqué : on l'ajoute tel quel.
                let Some(msg_id) = message_id else { return };
                ensure_assistant(&mut self.messages, msg_id, at);
                let mut b = ToolBlock {
                    id: id.clone(),
                    name: name.clone().unwrap_or_else(|| "Tool".into()),
                    label: label.clone().or_else(|| name.clone()).unwrap_or_else(|| "Outil".into()),
                    input: Value::Object(Default::default()),
                    ..Default::default()
                };
                settle(&mut b);
                if let Some(i) = index_of(&self.messages, Some(msg_id)) {
                    self.messages[i].blocks.push(Block::Tool(b));
                }
            }

            EventKind::Request(pending) => {
                // Une demande n'existe que pendant un tour (connexion reprise sans turn_start).
                if let Some(p) = pending {
                    self.pending = Some((**p).clone());
                    self.running = true;
                }
            }

            EventKind::RequestResolved { request_id, response } => {
                if self.pending.as_ref().is_some_and(|p| Some(&p.request_id) == request_id.as_ref()) {
                    self.pending = None;
                }
                let Some(r) = response.as_object() else { return };
                let decision = r.get("decision").and_then(Value::as_str);
                if r.get("auto") == Some(&Value::Bool(true)) && matches!(decision, Some("allow" | "deny")) {
                    // Résolue d'office (ex. passage en « Sans permissions » pendant la
                    // demande) : la carte disparaît, un encart dit pourquoi. Id stable :
                    // pas de doublon au rejeu.
                    let id = format!("auto-{}", request_id.as_deref().unwrap_or("undefined"));
                    if index_of(&self.messages, Some(&id)).is_none() {
                        let text = auto_resolved_text(r, self.session.as_ref().map(|s| s.mode));
                        push_notice(&mut self.notices, NoticeEntry { id: id.clone(), level: NoticeLevel::Info, text: text.clone(), markdown: false, created_at: at });
                        let notice = notice_message(&self.messages, &id, NoticeLevel::Info, &text, false, at);
                        self.messages.push(notice);
                    }
                }
            }

            EventKind::Todos(list) => self.todos = list.clone().unwrap_or_default(),

            EventKind::Mode(mode) => {
                if let Some(mode) = mode.as_deref().and_then(PermissionMode::parse) {
                    self.session_mut().mode = mode;
                }
            }

            EventKind::Cwd(cwd) => {
                if let Some(cwd) = cwd {
                    self.session_mut().cwd = cwd.clone();
                }
            }

            EventKind::Title(title) => {
                if let Some(title) = title {
                    self.session_mut().title = title.clone();
                }
            }

            EventKind::Usage { prompt_tokens, completion_tokens, total_tokens, context_length } => {
                let total = total_tokens.or_else(|| {
                    let sum = prompt_tokens.unwrap_or(0) + completion_tokens.unwrap_or(0);
                    (sum != 0).then_some(sum)
                });
                let usage = Usage { prompt_tokens: *prompt_tokens, completion_tokens: *completion_tokens, total_tokens: total };
                let token_count = usage.total_tokens.or(usage.prompt_tokens);
                self.usage = Some(usage);
                if let Some(c) = context_length.filter(|c| *c != 0) {
                    self.context_length = Some(c);
                }
                if let (Some(s), Some(tc)) = (self.session.as_mut(), token_count) {
                    s.token_count = tc;
                }
            }

            EventKind::Compact { message, auto } => {
                let Some(msg) = message else { return };
                let Some(id) = str_nonempty(msg, "id") else { return };
                let mut m = json!({"role": "system", "kind": "compact"}).as_object().unwrap().clone();
                m.extend(msg.clone());
                m.insert("auto".into(), Value::Bool(*auto));
                // Compaction automatique AVANT le tour (aucune sortie du modèle encore) :
                // le serveur la range avant la demande de l'utilisateur ; même ordre ici,
                // sinon le séparateur sauterait au-dessus de la demande au rechargement.
                let ui = index_of(&self.messages, self.turn_user_id.as_deref());
                let reply_empty = index_of(&self.messages, self.turn_assistant_id.as_deref()).is_none_or(|r| self.messages[r].blocks.is_empty());
                if let Some(ui) = ui {
                    if *auto && index_of(&self.messages, Some(&id)).is_none() && reply_empty {
                        self.messages.insert(ui, Message::from_json(&m));
                        return;
                    }
                }
                upsert_message(&mut self.messages, &m, Upsert::Merge);
            }

            EventKind::Notice { text, level, markdown } => {
                if text.is_empty() {
                    return;
                }
                let id = match (ev.seq, &ev.local_id) {
                    (Some(seq), _) => format!("notice-{seq}"),
                    (None, Some(local)) => local.clone(),
                    (None, None) => format!("notice-{}-{}", self.notices.len(), char_len(text)),
                };
                let level = level.as_deref().map(NoticeLevel::parse).unwrap_or_default();
                if index_of(&self.messages, Some(&id)).is_some() {
                    return;
                }
                push_notice(&mut self.notices, NoticeEntry { id: id.clone(), level, text: text.clone(), markdown: *markdown, created_at: at });
                if self.running && has_persisted_notice_in_turn(&self.messages, text) {
                    return;
                }
                let notice = notice_message(&self.messages, &id, level, text, *markdown, at);
                self.messages.push(notice);
            }

            EventKind::TurnEnd { status, error } => {
                let status = TurnStatus::parse(status.as_deref().unwrap_or("completed"));
                if status != TurnStatus::Completed {
                    // Les appels encore ouverts sont clos côté interface ; la relecture REST fera foi.
                    for m in &mut self.messages {
                        settle_blocks(&mut m.blocks, &ToolStatus::Cancelled);
                    }
                }
                if let (TurnStatus::Error, Some(error)) = (&status, error) {
                    if let Some(i) = index_of(&self.messages, self.turn_assistant_id.as_deref()) {
                        // Sur la réponse de CE tour (jamais sur celle d'un tour précédent).
                        self.messages[i].error = Some(error.clone());
                    } else {
                        // Tour sans message assistant (« ! », /compact…) : encart d'erreur, gardé à la relecture.
                        let key = self
                            .turn_id
                            .clone()
                            .or_else(|| self.turn_user_id.clone())
                            .or_else(|| ev.seq.filter(|s| *s != 0).map(|s| s.to_string()))
                            .unwrap_or_else(|| self.messages.len().to_string());
                        let id = format!("turn-error-{key}");
                        if index_of(&self.messages, Some(&id)).is_none() {
                            let text = format!("Le tour a échoué : {error}");
                            push_notice(&mut self.notices, NoticeEntry { id: id.clone(), level: NoticeLevel::Error, text: text.clone(), markdown: false, created_at: at });
                            let mut notice = notice_message(&self.messages, &id, NoticeLevel::Error, &text, false, at);
                            notice.keep = true;
                            self.messages.push(notice);
                        }
                    }
                }
                self.last_turn = Some(LastTurn {
                    status,
                    error: error.clone(),
                    turn_id: self.turn_id.take(),
                    user_message_id: self.turn_user_id.take(),
                    assistant_message_id: self.turn_assistant_id.take(),
                    noted: false,
                });
                self.running = false;
                self.pending = None;
                self.reload_nonce += 1;
            }

            EventKind::Idle => {
                // Connexion établie sans tour actif : si l'interface croyait un tour en
                // cours (fin manquée pendant une coupure), on relit l'état persistant.
                if !self.running && self.pending.is_none() {
                    return;
                }
                self.running = false;
                self.pending = None;
                self.turn_id = None;
                self.turn_user_id = None;
                self.turn_assistant_id = None;
                self.reload_nonce += 1;
            }

            // État de l'espace de travail : listes complètes, la plus récente l'emporte.
            EventKind::Tasks(list) => {
                if let (Some(list), false) = (list, self.replayed(ev)) {
                    sync_shells(&mut self.shells, list);
                    self.tasks = list.clone();
                }
            }

            EventKind::Worktree(w) => {
                if !self.replayed(ev) {
                    self.worktree = w.clone();
                }
            }

            EventKind::Crons(list) => {
                if let (Some(list), false) = (list, self.replayed(ev)) {
                    self.crons = list.clone();
                }
            }

            EventKind::Push { title, message } => {
                // Rejouée (déjà vue avant l'ouverture de la session) ou vide : ignorée.
                if self.replayed(ev) || (title.trim().is_empty() && message.trim().is_empty()) {
                    return;
                }
                let id = match (ev.seq, &ev.local_id) {
                    (Some(seq), _) => format!("push-{seq}"),
                    (None, Some(local)) => local.clone(),
                    (None, None) => format!("push-local-{}", self.push_total + 1),
                };
                if self.pushes.iter().any(|p| p.id == id) {
                    return;
                }
                self.pushes.push(PushNote { id, title: title.clone(), message: message.clone(), at });
                if self.pushes.len() > PUSHES_MAX {
                    let cut = self.pushes.len() - PUSHES_MAX;
                    self.pushes.drain(..cut);
                }
                self.push_total += 1;
            }

            // /clear : transcription, liste de tâches et usage vidés tout de suite ; l'état
            // persistant (titre, compteur de contexte…) est relu.
            EventKind::Cleared => {
                self.messages.clear();
                self.todos.clear();
                self.usage = None;
                self.pending = None;
                self.last_turn = None;
                self.notices.clear();
                self.reload_nonce += 1;
            }
            EventKind::Resync | EventKind::Other(_) => {}
        }
    }

    // --- État persistant (REST) -------------------------------------------------

    /// Applique la réponse de `GET /sessions/:id`.
    ///  - `epoch` : époque au moment de la requête ; si un tour/message a été ouvert
    ///    entre-temps, seules les métadonnées sont reprises (les événements font foi) ;
    ///  - `soft` : relecture en cours de route. Si un tour est en cours des deux côtés,
    ///    les messages locaux sont gardés : le serveur ne persiste le texte qu'aux
    ///    événements d'outil, sa version serait en retard sur le direct.
    ///
    /// Sans `soft` (chargement initial, resynchronisation) : remplacement complet, le
    /// rejeu du tour courant (since=0) reconstruit ensuite le message en cours.
    /// `drop_orphans` (après un retour en arrière) : aucun encart local ne survit à la
    /// disparition de son message d'ancrage.
    pub fn apply_snapshot(&mut self, snapshot: &SessionSnapshot, opts: SnapshotOptions) {
        let s = &snapshot.session;
        if s.id.is_empty() {
            return;
        }
        if self.session_id.as_deref().is_some_and(|id| id != s.id) {
            return;
        }
        let stale = opts.epoch.is_some_and(|e| e != self.epoch);
        let mut session = s.clone();
        if stale {
            if let Some(prev) = &self.session {
                // Valeurs vivantes (événements) prioritaires ; une session provisoire
                // (créée par un événement avant tout chargement) ne connaît que ses champs non vides.
                let placeholder = prev.id.is_empty();
                if !placeholder || prev.mode != PermissionMode::Default {
                    session.mode = prev.mode;
                }
                if !placeholder || !prev.title.is_empty() {
                    session.title = prev.title.clone();
                }
                if !placeholder || !prev.cwd.is_empty() {
                    session.cwd = prev.cwd.clone();
                }
                if !placeholder || prev.token_count != 0 {
                    session.token_count = prev.token_count;
                }
            }
        }
        self.session_id = Some(s.id.clone());
        self.session = Some(session);
        self.loaded = true;
        if let Some(c) = snapshot.context_length.filter(|c| *c != 0) {
            self.context_length = Some(c);
        }
        if let Some(shells) = &snapshot.shells {
            self.shells = shells.clone();
        }
        if let Some(seq) = snapshot.seq {
            self.snapshot_seq = Some(self.snapshot_seq.map_or(seq, |s| s.max(seq)));
        }
        // État de l'espace de travail : liste complète lue en même temps que `seq`.
        if let Some(tasks) = &snapshot.tasks {
            sync_shells(&mut self.shells, tasks);
            self.tasks = tasks.clone();
        }
        if let Some(w) = &snapshot.worktree {
            self.worktree = w.clone();
        }
        if let Some(crons) = &snapshot.crons {
            self.crons = crons.clone();
        }
        if stale {
            return;
        }
        if opts.soft && self.running && snapshot.busy {
            self.pending = snapshot.pending.clone();
            self.todos = s.todos.clone();
            return;
        }
        let server = snapshot.messages.clone();
        let mut messages = merge_transient(server, &self.messages, opts.drop_orphans);
        let mut last_turn = self.last_turn.clone();
        let mut restore = self.restore_draft.clone();
        // Tour en échec jamais enregistré (ex. erreur avant le premier appel au modèle) :
        // sans cela, la demande et son erreur disparaîtraient en silence à la relecture.
        if let Some(lt) = last_turn.as_mut().filter(|lt| lt.status == TurnStatus::Error && lt.error.as_deref().is_some_and(|e| !e.is_empty()) && !lt.noted && !snapshot.busy) {
            let ids: HashSet<&str> = snapshot.messages.iter().map(|m| m.id.as_str()).collect();
            let lost_user = lt.user_message_id.as_deref().is_some_and(|id| !id.is_empty() && !ids.contains(id));
            let lost_reply = lt.assistant_message_id.as_deref().is_some_and(|id| !id.is_empty() && !ids.contains(id));
            if lost_user || lost_reply {
                let key = lt.turn_id.clone().or_else(|| lt.user_message_id.clone()).or_else(|| lt.assistant_message_id.clone()).unwrap_or_default();
                let id = format!("turn-error-{key}");
                if !messages.iter().any(|m| m.id == id) {
                    let text = format!("Le tour a échoué : {}", lt.error.as_deref().unwrap_or_default());
                    let mut notice = notice_message(&messages, &id, NoticeLevel::Error, &text, false, None);
                    notice.keep = true;
                    let end = end_before_optimistic(&messages);
                    messages.insert(end, notice);
                }
                let lost = if lost_user { self.messages.iter().find(|m| Some(&m.id) == lt.user_message_id.as_ref()) } else { None };
                let text = lost.map(|m| m.shown_text().to_owned()).unwrap_or_default();
                let images = attachment_urls(lost);
                if !text.trim().is_empty() || !images.is_empty() {
                    restore = Some(RestoreDraft { id: restore.as_ref().map_or(0, |r| r.id) + 1, key: lt.user_message_id.clone(), text, images });
                }
            }
            lt.noted = true;
        }
        self.messages = messages;
        self.running = snapshot.busy;
        self.pending = snapshot.pending.clone();
        self.todos = s.todos.clone();
        if !snapshot.busy {
            self.turn_user_id = None;
            self.turn_assistant_id = None;
        }
        self.last_turn = last_turn;
        self.restore_draft = restore;
    }

    // --- Réducteur complet --------------------------------------------------------

    /// Applique une action (`codeReducer`).
    pub fn reduce(&mut self, action: Action) {
        match action {
            Action::Reset { session_id, cached } => {
                if self.session_id == session_id {
                    return;
                }
                *self = match cached {
                    Some(c) if c.session_id == session_id => *c,
                    _ => CodeState::new(session_id),
                };
            }
            Action::Snapshot { snapshot, options } => self.apply_snapshot(&snapshot, options),
            Action::Events(events) => {
                for ev in &events {
                    self.apply_scoped(ev);
                }
            }
            Action::Event(ev) => self.apply_scoped(&ev),
            Action::LocalUser(message) => {
                if message.id.is_empty() || index_of(&self.messages, Some(&message.id)).is_some() {
                    return;
                }
                let mut m = *message;
                m.transient = true;
                m.optimistic = true;
                self.messages.push(m);
            }
            Action::LocalRemove(id) => {
                if index_of(&self.messages, Some(&id)).is_some() {
                    self.messages.retain(|m| m.id != id);
                }
            }
            Action::LocalNotice { id, level, text, markdown, at, keep } => {
                if text.is_empty() {
                    return;
                }
                push_notice(&mut self.notices, NoticeEntry { id: id.clone(), level, text: text.clone(), markdown, created_at: at });
                let mut notice = notice_message(&self.messages, &id, level, &text, markdown, at);
                notice.keep = keep;
                self.messages.push(notice);
            }
            Action::LocalTurn(turn_id) => {
                // 202 reçu avant turn_start : le tour est en cours (évite un envoi immédiat
                // refusé en 409). Ignoré si ce tour a déjà été vu (turn_start arrivé avant).
                if turn_id.is_empty() || self.last_turn_id.as_deref() == Some(&turn_id) || self.turn_id.as_deref() == Some(&turn_id) {
                    return;
                }
                self.running = true;
                self.turn_id = Some(turn_id);
            }
            Action::LocalResolve(request_id) => {
                if self.pending.as_ref().is_some_and(|p| p.request_id == request_id) {
                    self.pending = None;
                }
            }
            Action::LocalSession(patch) => patch.apply(self.session_mut()),
            Action::Reload => self.reload_nonce += 1,
        }
    }

    fn apply_scoped(&mut self, ev: &CodeEvent) {
        if let (Some(a), Some(b)) = (&ev.session_id, &self.session_id) {
            if a != b {
                return;
            }
        }
        self.apply_event(ev);
    }
}

/// Reconstruit un état à partir d'une liste d'événements (rejeu).
pub fn rebuild_state<'a>(events: impl IntoIterator<Item = &'a CodeEvent>, initial: CodeState) -> CodeState {
    let mut state = initial;
    for ev in events {
        state.apply_event(ev);
    }
    state
}

#[cfg(test)]
#[path = "reducer_tests.rs"]
mod tests;
