//! Cœur logique du chat (équivalent de `useChat.js` et `useProjects.js`) :
//! discussions, cache des messages par discussion, projets, orchestration du flux.
//!
//! Le serveur fait foi ; ce magasin en garde un miroir pour une interface
//! réactive. Chaque appel réseau part sur un fil de travail et revient sous forme
//! de [`Msg`], appliqué par [`ChatStore::apply`] sur le fil d'interface (ce qui
//! rend toute la logique testable sans réseau).

use std::collections::{HashMap, HashSet};

use hector_core::api::{Api, ApiError, Cancel, enc};
use hector_core::reasoning::{Pick, Setting};
use hector_core::util::{now_ms, uid};
use hector_core::{Inbox, JsonExt};
use serde_json::{Value, json};

use crate::model::{Attachment, Conversation, FullConversation, Message, Project, Role, Summary, derive_title, parse_conversations, parse_projects, sort_conversations};
use crate::stream::{self, StreamEvent, SummaryState};

/// Titre provisoire d'une discussion d'après son premier message : son texte, sinon le nom du
/// premier fichier joint, sinon « Image » (le serveur le remplace ensuite).
pub fn provisional_title(text: &str, attachments: &[Attachment]) -> String {
    let t = derive_title(text);
    if !t.is_empty() {
        return t;
    }
    attachments.iter().find(|a| a.is_file()).map(|a| derive_title(&a.name)).unwrap_or_else(|| "Image".into())
}

/// Message d'erreur quand la connexion tombe avant `done`.
pub const INTERRUPTED: &str = "La connexion a été interrompue avant la fin de la réponse.";

/// Envoi mis en attente de la création de sa discussion.
#[derive(Clone, Debug, PartialEq)]
pub struct Outgoing {
    pub text: String,
    pub attachments: Vec<Attachment>,
    /// Mentions « @ » (corps préparés par `hector_core::mentions::prepare`).
    pub mentions: Vec<Value>,
    pub provider: String,
    pub model: String,
}

/// Message mis en file : sa discussion écrit déjà une réponse.
#[derive(Clone, Debug, PartialEq)]
pub struct Queued {
    pub id: String,
    pub out: Outgoing,
}

/// Résultat d'un travail de fond, appliqué sur le fil d'interface.
#[derive(Debug)]
pub enum Msg {
    Conversations(Result<Vec<Conversation>, String>),
    Loaded { id: String, result: Result<FullConversation, String> },
    Created { result: Result<Conversation, String>, then: Option<Outgoing> },
    Deleted { id: String, result: Result<(), String> },
    Forked(Result<FullConversation, String>),
    MessageDeleted { conv: String, msg: String, result: Result<(), String> },
    /// Résumé relu seul : les messages affichés restent ceux du magasin.
    SummaryRead { id: String, result: Result<Option<Summary>, String> },
    /// Raisonnement d'une discussion enregistré (ou refusé : valeur précédente rétablie).
    ReasoningSaved { id: String, pick: Pick, prev: Option<String>, result: Result<(), String> },
    Failed(String),
    Stream { seq: u64, conv: String, msg: String, ev: StreamEvent },
    Projects(Result<Vec<Project>, String>),
    ProjectCreated(Option<Project>),
    ProjectSaved { id: String, project: Option<Project> },
    ProjectDeleted { id: String, ok: bool },
}

/// Flux en cours (un au plus par discussion).
struct Live {
    seq: u64,
    conv: String,
    msg: String,
    cancel: Cancel,
    /// Le serveur résume le début de la discussion avant de répondre.
    summarizing: bool,
    /// Ce tour récrit un message résumé : le résumé est à relire à la fin.
    reread_summary: bool,
}

pub struct ChatStore {
    api: Api,
    inbox: Inbox<Msg>,
    pub conversations: Vec<Conversation>,
    pub active_id: Option<String>,
    pub messages: HashMap<String, Vec<Message>>,
    pub error: Option<String>,
    pub projects: Vec<Project>,
    /// La liste initiale des discussions est arrivée.
    pub ready: bool,
    pub projects_ready: bool,
    /// Projet créé à l'instant, à ouvrir dans l'éditeur.
    pub edit_project: Option<Project>,
    /// Raisonnement des discussions créées : dernier choix de l'utilisateur (préférence,
    /// tenue à jour par la vue).
    pub new_reasoning: Setting,
    /// Fournisseur et modèle actifs (tenus à jour par la vue) : un message en file part avec
    /// eux, même s'il a été écrit avant le changement de modèle.
    pub active_model: Option<(String, String)>,
    /// Début résumé des longues discussions.
    summaries: HashMap<String, Summary>,
    reading_summary: HashSet<String>,
    /// Flux en cours, toutes discussions confondues : elles répondent en parallèle.
    live: Vec<Live>,
    /// Messages en attente de la fin du tour de leur discussion.
    queue: HashMap<String, Vec<Queued>>,
    seq: u64,
    loading: HashSet<String>,
}

fn err(e: ApiError) -> String {
    e.message
}

/// Rassemble des messages abandonnés en un seul, dans l'ordre (retour à la saisie).
pub fn join(mut list: Vec<Outgoing>) -> Outgoing {
    let text = list.iter().map(|o| o.text.as_str()).filter(|t| !t.trim().is_empty()).collect::<Vec<_>>().join("\n\n");
    let mut first = list.first().cloned().unwrap_or_else(|| Outgoing { text: String::new(), attachments: Vec::new(), mentions: Vec::new(), provider: String::new(), model: String::new() });
    first.text = text;
    first.attachments = list.iter_mut().flat_map(|o| std::mem::take(&mut o.attachments)).collect();
    first.mentions = list.iter_mut().flat_map(|o| std::mem::take(&mut o.mentions)).collect();
    first
}

impl ChatStore {
    /// Magasin vide (aucun appel réseau : voir [`ChatStore::start`]).
    pub fn new(api: Api, ctx: &egui::Context) -> Self {
        ChatStore {
            api,
            inbox: Inbox::new(ctx),
            conversations: Vec::new(),
            active_id: None,
            messages: HashMap::new(),
            error: None,
            projects: Vec::new(),
            ready: false,
            projects_ready: false,
            edit_project: None,
            new_reasoning: Setting::default(),
            active_model: None,
            summaries: HashMap::new(),
            reading_summary: HashSet::new(),
            live: Vec::new(),
            queue: HashMap::new(),
            seq: 0,
            loading: HashSet::new(),
        }
    }

    /// Chargement initial : discussions et projets.
    pub fn start(&mut self) {
        self.run(|api| Msg::Conversations(api.get("/api/conversations").map(|v| parse_conversations(&v)).map_err(err)));
        self.run(|api| Msg::Projects(api.get("/api/projects").map(|v| parse_projects(&v)).map_err(err)));
    }

    pub fn api(&self) -> &Api {
        &self.api
    }

    fn run(&self, f: impl FnOnce(&Api) -> Msg + Send + 'static) {
        let api = self.api.clone();
        self.inbox.sender().spawn(move |out| {
            out.send(f(&api));
        });
    }

    /// Applique les résultats arrivés depuis la dernière image.
    pub fn drain(&mut self) -> bool {
        let msgs = self.inbox.drain();
        let any = !msgs.is_empty();
        for m in msgs {
            self.apply(m);
        }
        any
    }

    // --- Lecture ---------------------------------------------------------------

    /// Cette discussion écrit-elle une réponse ?
    pub fn is_streaming(&self, conv: &str) -> bool {
        self.live.iter().any(|l| l.conv == conv)
    }

    /// Une réponse s'écrit-elle quelque part ? (mémoire automatique)
    pub fn any_streaming(&self) -> bool {
        !self.live.is_empty()
    }

    /// La discussion ouverte écrit-elle une réponse ?
    pub fn active_streaming(&self) -> bool {
        self.active_id.as_deref().is_some_and(|id| self.is_streaming(id))
    }

    /// Discussions qui écrivent en ce moment (pastille de la barre latérale).
    pub fn streaming_ids(&self) -> HashSet<&str> {
        self.live.iter().map(|l| l.conv.as_str()).collect()
    }

    /// Messages en attente d'une discussion, dans l'ordre d'arrivée.
    pub fn queued(&self, conv: &str) -> &[Queued] {
        self.queue.get(conv).map(Vec::as_slice).unwrap_or_default()
    }

    pub fn active(&self) -> Option<&Conversation> {
        let id = self.active_id.as_deref()?;
        self.conversations.iter().find(|c| c.id == id)
    }

    pub fn active_messages(&self) -> &[Message] {
        self.active_id.as_deref().and_then(|id| self.messages.get(id)).map(Vec::as_slice).unwrap_or(&[])
    }

    /// Ce message est-il parmi ceux déjà lus de la discussion ?
    pub fn has_message(&self, conv: &str, msg: &str) -> bool {
        self.messages.get(conv).is_some_and(|list| list.iter().any(|m| m.id == msg))
    }

    /// Résumé du début d'une discussion.
    pub fn summary(&self, conv: &str) -> Option<&Summary> {
        self.summaries.get(conv)
    }

    /// Le texte du résumé est-il en cours de lecture ?
    pub fn reading_summary(&self, conv: &str) -> bool {
        self.reading_summary.contains(conv)
    }

    /// Le serveur résume-t-il le début de cette discussion ?
    pub fn is_summarizing(&self, conv: &str) -> bool {
        self.live.iter().any(|l| l.conv == conv && l.summarizing)
    }

    pub fn conversation(&self, id: &str) -> Option<&Conversation> {
        self.conversations.iter().find(|c| c.id == id)
    }

    // --- Aides ----------------------------------------------------------------------

    fn conv_mut(&mut self, id: &str) -> Option<&mut Conversation> {
        self.conversations.iter_mut().find(|c| c.id == id)
    }

    fn patch_msg(&mut self, conv: &str, msg: &str, f: impl FnOnce(&mut Message)) {
        if let Some(m) = self.messages.get_mut(conv).and_then(|list| list.iter_mut().find(|m| m.id == msg)) {
            f(m);
        }
    }

    /// Remonte une discussion en tête (épinglées d'abord, puis récentes).
    fn bump(&mut self, conv: &str) {
        if let Some(c) = self.conv_mut(conv) {
            c.updated_at = now_ms();
        }
        sort_conversations(&mut self.conversations);
    }

    fn load(&mut self, id: &str) {
        if !self.loading.insert(id.to_owned()) {
            return;
        }
        let id = id.to_owned();
        self.run(move |api| Msg::Loaded { result: read_conversation(api, &id), id });
    }

    /// Relit le résumé d'une discussion (son texte, ou ce qu'il en reste après un changement).
    pub fn read_summary(&mut self, id: &str) {
        if !self.reading_summary.insert(id.to_owned()) {
            return;
        }
        let id = id.to_owned();
        self.run(move |api| Msg::SummaryRead { result: read_conversation(api, &id).map(|c| c.summary), id });
    }

    fn set_summary(&mut self, conv: &str, summary: Option<Summary>) {
        match summary {
            Some(s) => self.summaries.insert(conv.to_owned(), s),
            None => self.summaries.remove(conv),
        };
    }

    /// Le résumé couvre-t-il ce message ?
    fn is_summarized(&self, conv: &str, msg: &str) -> bool {
        let (Some(s), Some(list)) = (self.summaries.get(conv), self.messages.get(conv)) else { return false };
        let rank = |id: &str| list.iter().position(|m| m.id == id);
        rank(msg).zip(rank(&s.through)).is_some_and(|(m, last)| m <= last)
    }

    // --- Discussions ------------------------------------------------------------

    pub fn select(&mut self, id: &str) {
        self.active_id = Some(id.to_owned());
        self.error = None;
        if !self.messages.contains_key(id) {
            self.load(id);
        }
    }

    /// Corps de `POST /api/conversations` : le raisonnement de départ est le dernier choix
    /// de l'utilisateur.
    fn creation(&self, mut body: Value) -> Value {
        if let Some(m) = body.as_object_mut() {
            self.new_reasoning.insert_into(m);
        }
        body
    }

    /// Nouvelle discussion libre (`None`) ou dans un projet.
    pub fn create(&mut self, project_id: Option<String>) {
        let body = self.creation(json!({ "id": uid(), "projectId": project_id }));
        self.run(move |api| {
            let result = api.post("/api/conversations", &body).map_err(err).and_then(parse_created);
            Msg::Created { result, then: None }
        });
    }

    /// Niveau ou conservation du raisonnement d'une discussion (optimiste ; valeur
    /// précédente rétablie si le serveur refuse).
    pub fn set_reasoning(&mut self, id: &str, pick: &Pick) {
        let Some(c) = self.conv_mut(id) else { return };
        let slot = match pick {
            Pick::Level(_) => &mut c.reasoning,
            Pick::Preserve(_) => &mut c.preserve_thinking,
        };
        let prev = slot.replace(pick.field().1.to_owned());
        let (id, pick, body) = (id.to_owned(), pick.clone(), pick.patch_body());
        self.run(move |api| {
            let result = api.patch(&format!("/api/conversations/{}", enc(&id)), &body).map(|_| ()).map_err(err);
            Msg::ReasoningSaved { id, pick, prev, result }
        });
    }

    pub fn toggle_pin(&mut self, id: &str) {
        let Some(c) = self.conv_mut(id) else { return };
        c.pinned = !c.pinned;
        let pinned = c.pinned;
        sort_conversations(&mut self.conversations);
        let id = id.to_owned();
        self.run(move |api| match api.patch(&format!("/api/conversations/{}", enc(&id)), &json!({ "pinned": pinned })) {
            Ok(_) => Msg::Failed(String::new()),
            Err(e) => Msg::Failed(e.message),
        });
    }

    pub fn rename(&mut self, id: &str, title: &str) {
        let Some(c) = self.conv_mut(id) else { return };
        c.title = title.to_owned();
        let (id, title) = (id.to_owned(), title.to_owned());
        self.run(move |api| match api.patch(&format!("/api/conversations/{}", enc(&id)), &json!({ "title": title })) {
            Ok(_) => Msg::Failed(String::new()),
            Err(e) => Msg::Failed(e.message),
        });
    }

    pub fn delete(&mut self, id: &str) {
        let id = id.to_owned();
        self.run(move |api| {
            let result = api.delete(&format!("/api/conversations/{}", enc(&id))).map(|_| ()).map_err(err);
            Msg::Deleted { id, result }
        });
    }

    /// Retire les discussions d'un projet supprimé (cascade côté serveur).
    pub fn drop_project_conversations(&mut self, project_id: &str) {
        let removed: HashSet<String> = self.conversations.iter().filter(|c| c.project() == Some(project_id)).map(|c| c.id.clone()).collect();
        if removed.is_empty() {
            return;
        }
        self.conversations.retain(|c| !removed.contains(&c.id));
        for id in &removed {
            self.messages.remove(id);
            self.summaries.remove(id);
            self.stop_conversation(id);
            self.queue.remove(id);
        }
        if self.active_id.as_ref().is_some_and(|a| removed.contains(a)) {
            self.select_first();
        }
    }

    fn select_first(&mut self) {
        let next = self.conversations.first().map(|c| c.id.clone());
        self.active_id = next.clone();
        if let Some(n) = next {
            if !self.messages.contains_key(&n) {
                self.load(&n);
            }
        }
    }

    /// Relit les messages d'une discussion (recherche approfondie terminée…),
    /// sauf si une réponse s'y écrit en ce moment.
    pub fn refresh(&mut self, id: &str) {
        if self.is_streaming(id) {
            return;
        }
        self.load(id);
    }

    /// Relit la liste des discussions (une tâche planifiée vient d'en créer une).
    pub fn reload_conversations(&mut self) {
        self.run(|api| Msg::Conversations(api.get("/api/conversations").map(|v| parse_conversations(&v)).map_err(err)));
    }

    /// Ouvre une discussion écrite ailleurs (tâche planifiée) : liste et messages relus.
    pub fn open(&mut self, id: &str) {
        self.reload_conversations();
        self.select(id);
        self.refresh(id);
    }

    /// Une discussion a changé ailleurs : relue si elle est ouverte, oubliée du cache
    /// sinon (relue à sa prochaine ouverture).
    pub fn invalidate(&mut self, id: &str) {
        if self.active_id.as_deref() == Some(id) {
            self.refresh(id);
        } else if !self.is_streaming(id) && !self.loading.contains(id) {
            self.messages.remove(id);
        }
    }

    // --- Messages et flux ---------------------------------------------------------

    /// Envoie un message (crée d'abord une discussion libre si aucune n'est ouverte), avec
    /// ses mentions « @ » (captures des fenêtres déjà dans `attachments`). Si la discussion
    /// écrit déjà une réponse, le message est mis en file et part à la fin du tour ; les
    /// autres discussions, elles, répondent en parallèle.
    ///
    /// Renvoie vrai si le message a été pris (envoyé ou mis en file).
    pub fn send(&mut self, text: &str, attachments: Vec<Attachment>, mentions: Vec<Value>, provider: Option<&str>, model: Option<&str>) -> bool {
        let trimmed = text.trim();
        if trimmed.is_empty() && attachments.is_empty() {
            return false;
        }
        let (Some(provider), Some(model)) = (provider, model) else {
            self.error = Some("Sélectionnez un fournisseur et un modèle avant d’envoyer.".into());
            return false;
        };
        self.error = None;
        let out = Outgoing { text: trimmed.to_owned(), attachments, mentions, provider: provider.to_owned(), model: model.to_owned() };
        match self.active_id.clone() {
            Some(conv) => {
                if self.conversation(&conv).is_some_and(Conversation::is_closed) {
                    return false;
                }
                self.send_or_queue(&conv, out);
            }
            None => {
                let body = self.creation(json!({ "id": uid(), "providerId": out.provider, "model": out.model }));
                self.run(move |api| {
                    let result = api.post("/api/conversations", &body).map_err(err).and_then(parse_created);
                    Msg::Created { result, then: Some(out) }
                });
            }
        }
        true
    }

    /// Part tout de suite, ou prend la file si cette discussion écrit déjà.
    fn send_or_queue(&mut self, conv: &str, out: Outgoing) {
        if self.is_streaming(conv) {
            self.queue.entry(conv.to_owned()).or_default().push(Queued { id: uid(), out });
        } else {
            self.send_into(conv, out, false);
        }
    }

    /// Retire un message de la file (il est perdu : l'appelant le rend à la saisie s'il veut).
    pub fn remove_queued(&mut self, conv: &str, id: &str) -> Option<Outgoing> {
        let list = self.queue.get_mut(conv)?;
        let i = list.iter().position(|q| q.id == id)?;
        let out = list.remove(i).out;
        if list.is_empty() {
            self.queue.remove(conv);
        }
        Some(out)
    }

    /// Envoie tout de suite un message en attente : la réponse en cours est coupée, comme avec
    /// « Stop », et le modèle voit ce qu'il en avait écrit. Le reste de la file attend la fin
    /// de la nouvelle réponse.
    pub fn push_queued(&mut self, conv: &str, id: &str) {
        let Some(out) = self.remove_queued(conv, id) else { return };
        if self.conversation(conv).is_some_and(Conversation::is_closed) {
            return;
        }
        self.error = None;
        self.stop_conversation(conv);
        self.send_into(conv, self.with_active_model(out), true);
    }

    /// Fin du dernier tour d'une discussion : le premier message en attente part.
    fn flush_queue(&mut self, conv: &str) {
        if self.is_streaming(conv) {
            return;
        }
        let Some(list) = self.queue.get_mut(conv) else { return };
        if list.is_empty() {
            self.queue.remove(conv);
            return;
        }
        let out = list.remove(0).out;
        if list.is_empty() {
            self.queue.remove(conv);
        }
        self.send_into(conv, self.with_active_model(out), false);
    }

    /// Message en file, qui part maintenant : c'est le modèle actif qui répond.
    fn with_active_model(&self, mut out: Outgoing) -> Outgoing {
        if let Some((provider, model)) = self.active_model.clone() {
            (out.provider, out.model) = (provider, model);
        }
        out
    }

    /// `interrupt` : le serveur coupe la réponse en cours de la discussion et attend qu'elle
    /// soit enregistrée avant de prendre ce message.
    fn send_into(&mut self, conv: &str, out: Outgoing, interrupt: bool) {
        let is_first = self.messages.get(conv).is_none_or(Vec::is_empty);
        let user_id = uid();
        let assistant_id = uid();
        let now = now_ms();
        let user = Message {
            id: user_id.clone(),
            role: Role::User,
            content: out.text.clone(),
            attachments: out.attachments.clone(),
            created_at: now,
            ..Default::default()
        };
        let assistant = Message { id: assistant_id.clone(), role: Role::Assistant, pending: true, created_at: now + 1, ..Default::default() };
        let list = self.messages.entry(conv.to_owned()).or_default();
        list.push(user);
        list.push(assistant);
        if let Some(c) = self.conv_mut(conv) {
            c.provider_id = Some(out.provider.clone());
            c.model = Some(out.model.clone());
            if is_first {
                c.title = provisional_title(&out.text, &out.attachments);
            }
            c.updated_at = now_ms();
        }
        sort_conversations(&mut self.conversations);
        let mut body = json!({
            "conversationId": conv,
            "userMessageId": user_id,
            "assistantMessageId": assistant_id,
            "providerId": out.provider,
            "model": out.model,
            "userContent": out.text,
            "attachments": out.attachments,
        });
        if !out.mentions.is_empty() {
            body["mentions"] = Value::Array(out.mentions);
        }
        if interrupt {
            body["interrupt"] = json!(true);
        }
        self.stream_into(conv, &assistant_id, body);
    }

    fn stream_into(&mut self, conv: &str, msg: &str, body: Value) {
        self.seq += 1;
        let seq = self.seq;
        let cancel = Cancel::new();
        self.live.push(Live { seq, conv: conv.to_owned(), msg: msg.to_owned(), cancel: cancel.clone(), summarizing: false, reread_summary: false });
        let (c, m) = (conv.to_owned(), msg.to_owned());
        stream::spawn(&self.api, body, cancel, &self.inbox.sender(), move |ev| Msg::Stream { seq, conv: c.clone(), msg: m.clone(), ev });
    }

    /// Arrête les réponses en cours de la discussion ouverte (le serveur garde le contenu
    /// partiel). Sa file est abandonnée et rendue à l'appelant, qui la remet dans la saisie :
    /// « Stop » n'envoie pas le message suivant.
    pub fn stop(&mut self) -> Vec<Outgoing> {
        let Some(conv) = self.active_id.clone() else { return Vec::new() };
        self.stop_conversation(&conv);
        self.queue.remove(&conv).map(|q| q.into_iter().map(|i| i.out).collect()).unwrap_or_default()
    }

    /// Coupe les flux d'une discussion, sans toucher à sa file.
    fn stop_conversation(&mut self, conv: &str) {
        let stopped: Vec<Live> = {
            let mut keep = Vec::new();
            let mut stopped = Vec::new();
            for l in self.live.drain(..) {
                if l.conv == conv { stopped.push(l) } else { keep.push(l) }
            }
            self.live = keep;
            stopped
        };
        if stopped.is_empty() {
            return;
        }
        // Discussion supprimée : plus rien à relire.
        if stopped.iter().any(|l| l.reread_summary) && self.messages.contains_key(conv) {
            self.read_summary(conv);
        }
        for l in &stopped {
            l.cancel.cancel();
            let msg = l.msg.clone();
            self.patch_msg(conv, &msg, |m| m.pending = false);
        }
        self.bump(conv);
    }

    /// Régénère une réponse en place (contexte antérieur seulement).
    pub fn regenerate(&mut self, msg: &str, provider: Option<&str>, model: Option<&str>) {
        let Some(conv) = self.active_id.clone() else { return };
        if self.is_streaming(&conv) {
            return;
        }
        let (Some(provider), Some(model)) = (provider, model) else {
            self.error = Some("Sélectionnez un fournisseur et un modèle avant de régénérer.".into());
            return;
        };
        self.error = None;
        let summarized = self.is_summarized(&conv, msg);
        self.patch_msg(&conv, msg, |m| {
            m.content.clear();
            m.tool_events.clear();
            m.pending = true;
            m.error = None;
        });
        let body = json!({
            "conversationId": conv,
            "providerId": provider,
            "model": model,
            "mode": "regenerate",
            "regenerateMessageId": msg,
        });
        self.stream_into(&conv, msg, body);
        if summarized {
            self.forget_summary(&conv);
        }
    }

    /// Le résumé couvre un texte que ce tour remplace : il ne vaut plus. Le serveur peut en
    /// garder un plus ancien, relu une fois la réponse finie.
    fn forget_summary(&mut self, conv: &str) {
        self.summaries.remove(conv);
        for l in self.live.iter_mut().filter(|l| l.conv == conv) {
            l.reread_summary = true;
        }
    }

    /// Modifie un message de l'utilisateur, coupe la suite et relance la réponse.
    pub fn edit(&mut self, msg: &str, content: &str, provider: Option<&str>, model: Option<&str>) {
        let Some(conv) = self.active_id.clone() else { return };
        if self.is_streaming(&conv) {
            return;
        }
        let (Some(provider), Some(model)) = (provider, model) else {
            self.error = Some("Sélectionnez un fournisseur et un modèle avant de modifier.".into());
            return;
        };
        self.error = None;
        let assistant_id = uid();
        let summarized = self.is_summarized(&conv, msg);
        let Some(list) = self.messages.get_mut(&conv) else { return };
        let Some(idx) = list.iter().position(|m| m.id == msg) else { return };
        list.truncate(idx + 1);
        list[idx].content = content.to_owned();
        list[idx].created_at = now_ms();
        list.push(Message { id: assistant_id.clone(), role: Role::Assistant, pending: true, created_at: now_ms(), ..Default::default() });
        let body = json!({
            "conversationId": conv,
            "providerId": provider,
            "model": model,
            "mode": "resubmit",
            "editMessageId": msg,
            "editContent": content,
            "assistantMessageId": assistant_id,
        });
        self.stream_into(&conv, &assistant_id, body);
        if summarized {
            self.forget_summary(&conv);
        }
    }

    pub fn delete_message(&mut self, msg: &str) {
        let Some(conv) = self.active_id.clone() else { return };
        let msg = msg.to_owned();
        self.run(move |api| {
            let result = api.delete(&format!("/api/conversations/{}/messages/{}", enc(&conv), enc(&msg))).map(|_| ()).map_err(err);
            Msg::MessageDeleted { conv, msg, result }
        });
    }

    /// Nouvelle discussion avec l'historique jusqu'à ce message inclus.
    pub fn fork(&mut self, msg: &str) {
        let Some(conv) = self.active_id.clone() else { return };
        let (new_id, msg) = (uid(), msg.to_owned());
        self.run(move |api| {
            let result = api
                .post(&format!("/api/conversations/{}/fork", enc(&conv)), &json!({ "newId": new_id, "throughMessageId": msg }))
                .map_err(err)
                .and_then(|v| FullConversation::from_value(&v).ok_or_else(|| "Réponse du serveur illisible.".to_owned()));
            Msg::Forked(result)
        });
    }

    // --- Projets ------------------------------------------------------------------

    pub fn create_project(&mut self) {
        let id = uid();
        self.run(move |api| {
            let p = api.post("/api/projects", &json!({ "id": id, "name": "Nouveau projet", "context": "" })).ok().and_then(|v| serde_json::from_value::<Project>(v).ok()).filter(|p| !p.id.is_empty());
            Msg::ProjectCreated(p)
        });
    }

    pub fn update_project(&mut self, id: &str, name: &str, context: &str) {
        if let Some(p) = self.projects.iter_mut().find(|p| p.id == id) {
            p.name = name.to_owned();
            p.context = context.to_owned();
        }
        let (id, body) = (id.to_owned(), json!({ "name": name, "context": context }));
        self.run(move |api| {
            let project = api.patch(&format!("/api/projects/{}", enc(&id)), &body).ok().and_then(|v| serde_json::from_value::<Project>(v).ok()).filter(|p| !p.id.is_empty());
            Msg::ProjectSaved { id, project }
        });
    }

    pub fn delete_project(&mut self, id: &str) {
        let id = id.to_owned();
        self.run(move |api| {
            let ok = api.delete(&format!("/api/projects/{}", enc(&id))).is_ok();
            Msg::ProjectDeleted { id, ok }
        });
    }

    pub fn project(&self, id: &str) -> Option<&Project> {
        self.projects.iter().find(|p| p.id == id)
    }

    // --- Réducteur ----------------------------------------------------------------

    pub fn apply(&mut self, msg: Msg) {
        match msg {
            Msg::Conversations(Ok(list)) => {
                self.conversations = list;
                sort_conversations(&mut self.conversations);
                self.ready = true;
                if self.active_id.is_none() {
                    self.select_first();
                }
            }
            Msg::Conversations(Err(e)) => {
                self.ready = true;
                self.error = Some(e);
            }
            Msg::Loaded { id, result } => {
                self.loading.remove(&id);
                match result {
                    Ok(full) => {
                        // Une réponse en cours d'écriture fait foi sur ce qui vient du serveur.
                        if !self.is_streaming(&id) {
                            self.messages.insert(id.clone(), full.messages);
                            self.set_summary(&id, full.summary);
                        }
                        if let Some(c) = self.conv_mut(&id) {
                            c.closed_at = full.meta.closed_at;
                            c.updated_at = full.meta.updated_at;
                            c.token_count = full.meta.token_count;
                        }
                    }
                    Err(e) => self.error = Some(e),
                }
            }
            Msg::Created { result, then } => match result {
                Ok(conv) => {
                    let id = conv.id.clone();
                    self.conversations.retain(|c| c.id != id);
                    self.conversations.insert(0, conv);
                    sort_conversations(&mut self.conversations);
                    self.messages.insert(id.clone(), Vec::new());
                    self.active_id = Some(id.clone());
                    self.error = None;
                    // Discussion toute neuve : rien n'y écrit, le message part.
                    if let Some(out) = then {
                        self.send_into(&id, out, false);
                    }
                }
                Err(e) => self.error = Some(e),
            },
            Msg::Deleted { id, result } => match result {
                Ok(()) => {
                    self.stop_conversation(&id);
                    self.queue.remove(&id);
                    self.conversations.retain(|c| c.id != id);
                    self.messages.remove(&id);
                    self.summaries.remove(&id);
                    if self.active_id.as_deref() == Some(id.as_str()) {
                        self.select_first();
                    }
                }
                Err(e) => self.error = Some(e),
            },
            Msg::Forked(result) => match result {
                Ok(full) => {
                    let id = full.meta.id.clone();
                    self.conversations.retain(|c| c.id != id);
                    self.conversations.insert(0, full.meta);
                    sort_conversations(&mut self.conversations);
                    self.messages.insert(id.clone(), full.messages);
                    self.set_summary(&id, full.summary);
                    self.active_id = Some(id);
                    self.error = None;
                }
                Err(e) => self.error = Some(e),
            },
            Msg::MessageDeleted { conv, msg, result } => match result {
                Ok(()) => {
                    // Message résumé : le serveur dit ce que devient le résumé.
                    if self.is_summarized(&conv, &msg) {
                        self.read_summary(&conv);
                    }
                    if let Some(list) = self.messages.get_mut(&conv) {
                        list.retain(|m| m.id != msg);
                    }
                }
                Err(e) => self.error = Some(e),
            },
            // Lecture oubliée : un résumé plus récent est arrivé entre-temps.
            Msg::SummaryRead { id, result } if self.reading_summary.remove(&id) => match result {
                Ok(summary) => self.set_summary(&id, summary),
                Err(e) => self.error = Some(e),
            },
            Msg::SummaryRead { .. } => {}
            Msg::ReasoningSaved { id, pick, prev, result } => {
                if let Err(e) = result {
                    // Rétabli, sauf si un autre choix est intervenu entre-temps.
                    if let Some(c) = self.conv_mut(&id) {
                        let slot = match &pick {
                            Pick::Level(_) => &mut c.reasoning,
                            Pick::Preserve(_) => &mut c.preserve_thinking,
                        };
                        if slot.as_deref() == Some(pick.field().1) {
                            *slot = prev;
                        }
                    }
                    self.error = Some(e);
                }
            }
            Msg::Failed(e) => {
                if !e.is_empty() {
                    self.error = Some(e);
                }
            }
            Msg::Stream { seq, conv, msg, ev } => self.on_stream(seq, &conv, &msg, ev),
            Msg::Projects(result) => {
                self.projects_ready = true;
                if let Ok(list) = result {
                    self.projects = list;
                }
            }
            Msg::ProjectCreated(Some(p)) => {
                self.projects.push(p.clone());
                self.edit_project = Some(p);
            }
            Msg::ProjectCreated(None) => {}
            Msg::ProjectSaved { id, project: Some(saved) } => {
                if let Some(p) = self.projects.iter_mut().find(|p| p.id == id) {
                    *p = saved;
                }
            }
            Msg::ProjectSaved { project: None, .. } => {}
            Msg::ProjectDeleted { id, ok } => {
                if ok {
                    self.projects.retain(|p| p.id != id);
                    self.drop_project_conversations(&id);
                }
            }
        }
    }

    fn on_stream(&mut self, seq: u64, conv: &str, msg: &str, ev: StreamEvent) {
        let current = self.live.iter().any(|l| l.seq == seq);
        match ev {
            StreamEvent::Summary(state) if current => {
                if let Some(l) = self.live.iter_mut().find(|l| l.seq == seq) {
                    l.summarizing = state == SummaryState::Running;
                }
                if let SummaryState::Done { summary, after } = state {
                    if let Some(l) = self.live.iter_mut().find(|l| l.seq == seq) {
                        l.reread_summary = false;
                    }
                    self.set_summary(conv, Some(summary));
                    self.reading_summary.remove(conv);
                    if let Some(c) = self.conv_mut(conv).filter(|_| after.is_some()) {
                        c.token_count = after;
                    }
                }
            }
            // Fichiers rangés dans la discussion : la bulle peut les proposer au téléchargement.
            StreamEvent::Attachments { message_id, attachments } => self.patch_msg(conv, &message_id, |m| m.attachments = attachments),
            StreamEvent::Token(t) if current => self.patch_msg(conv, msg, |m| m.content.push_str(&t)),
            StreamEvent::Tool(event) if current => self.patch_msg(conv, msg, |m| {
                let id = event.str_of("id").to_owned();
                match m.tool_events.iter_mut().find(|e| e.str_of("id") == id) {
                    Some(slot) => *slot = event,
                    None => m.tool_events.push(event),
                }
            }),
            // Le titre arrive avant la réponse, ou après `done` en secours : on l'applique toujours.
            StreamEvent::Title(t) => {
                if let Some(c) = self.conv_mut(conv) {
                    c.title = t;
                }
            }
            StreamEvent::Done { token_count, closed_at } if current => {
                self.end_live(seq);
                self.patch_msg(conv, msg, |m| m.pending = false);
                self.bump(conv);
                if let Some(c) = self.conv_mut(conv) {
                    if closed_at.is_some() {
                        c.closed_at = closed_at;
                    }
                    if token_count.is_some() {
                        c.token_count = token_count;
                    }
                }
                // Tour fini : le message suivant de la file part.
                self.flush_queue(conv);
            }
            StreamEvent::Error(e) if current => self.fail_stream(seq, conv, msg, e),
            StreamEvent::Closed if current => self.fail_stream(seq, conv, msg, INTERRUPTED.to_owned()),
            _ => {}
        }
    }

    fn end_live(&mut self, seq: u64) {
        let Some(i) = self.live.iter().position(|l| l.seq == seq) else { return };
        let ended = self.live.remove(i);
        if ended.reread_summary {
            self.read_summary(&ended.conv);
        }
    }

    /// Tour en échec : la file reste en place (une panne de réseau ferait échouer les
    /// suivants à la chaîne) ; l'utilisateur la vide ou la pousse lui-même.
    fn fail_stream(&mut self, seq: u64, conv: &str, msg: &str, e: String) {
        self.end_live(seq);
        self.patch_msg(conv, msg, |m| {
            m.pending = false;
            m.error = Some(e.clone());
        });
        self.error = Some(e);
    }

    /// Ouvre un flux fictif (tests du réducteur).
    #[cfg(test)]
    fn fake_live(&mut self, conv: &str, msg: &str) -> u64 {
        self.seq += 1;
        self.live.push(Live { seq: self.seq, conv: conv.into(), msg: msg.into(), cancel: Cancel::new(), summarizing: false, reread_summary: false });
        self.seq
    }
}

fn read_conversation(api: &Api, id: &str) -> Result<FullConversation, String> {
    let v = api.get(&format!("/api/conversations/{}", enc(id))).map_err(err)?;
    FullConversation::from_value(&v).ok_or_else(|| "Réponse du serveur illisible.".to_owned())
}

fn parse_created(v: Value) -> Result<Conversation, String> {
    serde_json::from_value::<Conversation>(v).ok().filter(|c| !c.id.is_empty()).ok_or_else(|| "Réponse du serveur illisible.".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provisional_title_comes_from_text_then_first_file() {
        let file = Attachment { name: "Bilan 2026.xlsx".into(), kind: "file".into(), upload: "u".into(), ..Default::default() };
        let img = Attachment::image("a.jpg", "data:image/jpeg;base64,AA==");
        assert_eq!(provisional_title("  Résume  ce fichier ", std::slice::from_ref(&file)), "Résume ce fichier");
        assert_eq!(provisional_title("", &[img.clone(), file]), "Bilan 2026.xlsx");
        assert_eq!(provisional_title("", &[img]), "Image");
    }

    fn store() -> ChatStore {
        // Port fermé : les rares appels lancés échouent sans effet sur les tests.
        ChatStore::new(Api::local(9), &egui::Context::default())
    }

    fn conv(id: &str, project: Option<&str>, updated: i64) -> Conversation {
        Conversation { id: id.into(), title: id.into(), project_id: project.map(str::to_owned), updated_at: updated, ..Default::default() }
    }

    fn msg(id: &str, role: Role, content: &str) -> Message {
        Message { id: id.into(), role, content: content.into(), ..Default::default() }
    }

    fn seeded() -> ChatStore {
        let mut s = store();
        s.apply(Msg::Conversations(Ok(vec![conv("a", None, 1), conv("b", Some("p"), 2)])));
        s.messages.insert("b".into(), vec![msg("u1", Role::User, "Salut"), Message { pending: true, ..msg("r1", Role::Assistant, "") }]);
        s.messages.insert("a".into(), Vec::new());
        s
    }

    #[test]
    fn first_conversation_becomes_active() {
        let s = seeded();
        assert!(s.ready);
        assert_eq!(s.active_id.as_deref(), Some("b"), "la plus récente");
    }

    #[test]
    fn stream_tokens_tools_then_done() {
        let mut s = seeded();
        let seq = s.fake_live("b", "r1");
        assert!(s.is_streaming("b"));
        let ev = |ev| Msg::Stream { seq, conv: "b".into(), msg: "r1".into(), ev };
        s.apply(ev(StreamEvent::Token("Bon".into())));
        s.apply(ev(StreamEvent::Token("jour".into())));
        s.apply(ev(StreamEvent::Tool(json!({"id": "t1", "status": "running"}))));
        s.apply(ev(StreamEvent::Tool(json!({"id": "t1", "status": "success"}))));
        s.apply(ev(StreamEvent::Tool(json!({"id": "t2", "status": "running"}))));
        let r = &s.messages["b"][1];
        assert_eq!(r.content, "Bonjour");
        assert_eq!(r.tool_events.len(), 2);
        assert_eq!(r.tool_events[0]["status"], "success");
        assert!(r.pending);
        s.apply(ev(StreamEvent::Done { token_count: Some(160), closed_at: None }));
        assert!(!s.is_streaming("b"));
        assert!(!s.messages["b"][1].pending);
        assert_eq!(s.conversation("b").unwrap().token_count, Some(160));
        // Un titre de secours suit `done` et s'applique encore ; la fin de connexion n'est plus une erreur.
        s.apply(ev(StreamEvent::Title("Salutations".into())));
        s.apply(ev(StreamEvent::Closed));
        assert_eq!(s.conversation("b").unwrap().title, "Salutations");
        assert!(s.error.is_none());
    }

    #[test]
    fn closing_without_done_is_an_error() {
        let mut s = seeded();
        let seq = s.fake_live("b", "r1");
        s.apply(Msg::Stream { seq, conv: "b".into(), msg: "r1".into(), ev: StreamEvent::Closed });
        assert!(!s.is_streaming("b"));
        assert_eq!(s.error.as_deref(), Some(INTERRUPTED));
        assert_eq!(s.messages["b"][1].error.as_deref(), Some(INTERRUPTED));
        assert!(!s.messages["b"][1].pending);
    }

    #[test]
    fn server_error_marks_the_message() {
        let mut s = seeded();
        let seq = s.fake_live("b", "r1");
        s.apply(Msg::Stream { seq, conv: "b".into(), msg: "r1".into(), ev: StreamEvent::Error("Modèle introuvable".into()) });
        assert_eq!(s.error.as_deref(), Some("Modèle introuvable"));
        assert_eq!(s.messages["b"][1].error.as_deref(), Some("Modèle introuvable"));
    }

    #[test]
    fn stop_ignores_late_events() {
        let mut s = seeded();
        let seq = s.fake_live("b", "r1");
        s.apply(Msg::Stream { seq, conv: "b".into(), msg: "r1".into(), ev: StreamEvent::Token("Par".into()) });
        s.stop();
        assert!(!s.is_streaming("b"));
        assert!(!s.messages["b"][1].pending);
        // Événements tardifs du fil de travail : sans effet.
        s.apply(Msg::Stream { seq, conv: "b".into(), msg: "r1".into(), ev: StreamEvent::Token("tiel".into()) });
        s.apply(Msg::Stream { seq, conv: "b".into(), msg: "r1".into(), ev: StreamEvent::Closed });
        assert_eq!(s.messages["b"][1].content, "Par");
        assert!(s.error.is_none());
    }

    #[test]
    fn send_requires_a_model_and_a_text() {
        let mut s = seeded();
        assert!(!s.send("   ", Vec::new(), Vec::new(), Some("lm"), Some("m")));
        assert!(!s.any_streaming());
        assert!(!s.send("Bonjour", Vec::new(), Vec::new(), None, Some("m")));
        assert_eq!(s.error.as_deref(), Some("Sélectionnez un fournisseur et un modèle avant d’envoyer."));
    }

    #[test]
    fn first_send_names_the_conversation_and_adds_two_messages() {
        let mut s = seeded();
        s.select("a");
        s.send("  Une   question\nsur Rust ", Vec::new(), Vec::new(), Some("lm"), Some("m"));
        assert!(s.is_streaming("a"));
        let list = &s.messages["a"];
        assert_eq!(list.len(), 2);
        assert!(list[0].is_user() && list[0].content == "Une   question\nsur Rust");
        assert!(list[1].pending && list[1].content.is_empty());
        let c = s.conversation("a").unwrap();
        assert_eq!(c.title, "Une question sur Rust");
        assert_eq!(c.model.as_deref(), Some("m"));
        assert_eq!(s.conversations[0].id, "a", "remontée en tête");
        s.stop();
    }

    #[test]
    fn closed_conversation_refuses_new_messages() {
        let mut s = seeded();
        s.conv_mut("b").unwrap().closed_at = Some(5);
        assert!(!s.send("Encore ?", Vec::new(), Vec::new(), Some("lm"), Some("m")));
        assert!(!s.any_streaming());
        assert_eq!(s.messages["b"].len(), 2);
    }

    #[test]
    fn edit_truncates_and_regenerate_resets() {
        let mut s = store();
        s.apply(Msg::Conversations(Ok(vec![conv("c", None, 1)])));
        s.messages.insert("c".into(), vec![msg("u1", Role::User, "Un"), msg("r1", Role::Assistant, "Réponse un"), msg("u2", Role::User, "Deux"), msg("r2", Role::Assistant, "Réponse deux")]);
        s.regenerate("r2", Some("lm"), Some("m"));
        assert!(s.is_streaming("c"));
        let r2 = &s.messages["c"][3];
        assert!(r2.pending && r2.content.is_empty());
        s.stop();
        s.edit("u1", "Un corrigé", Some("lm"), Some("m"));
        let list = &s.messages["c"];
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].content, "Un corrigé");
        assert!(list[1].pending && list[1].id != "r1");
        s.stop();
    }

    #[test]
    fn a_second_message_waits_in_the_queue_then_goes_at_the_end_of_the_turn() {
        let mut s = seeded();
        s.select("a");
        assert!(s.send("Premier", Vec::new(), Vec::new(), Some("lm"), Some("m")));
        assert!(s.is_streaming("a"));
        let first = s.messages["a"][1].id.clone();
        // La discussion écrit déjà : le suivant prend la file, sans toucher au fil.
        assert!(s.send("Deuxième", Vec::new(), Vec::new(), Some("lm"), Some("m")));
        assert_eq!(s.queued("a").len(), 1);
        assert_eq!(s.queued("a")[0].out.text, "Deuxième");
        assert_eq!(s.messages["a"].len(), 2, "le message en file n'est pas encore dans le fil");
        // Fin du tour : il part tout seul.
        let seq = s.live.iter().find(|l| l.conv == "a").unwrap().seq;
        s.apply(Msg::Stream { seq, conv: "a".into(), msg: first, ev: StreamEvent::Done { token_count: None, closed_at: None } });
        assert!(s.queued("a").is_empty());
        assert!(s.is_streaming("a"), "le message en file a ouvert son tour");
        assert_eq!(s.messages["a"].len(), 4);
        assert_eq!(s.messages["a"][2].content, "Deuxième");
        s.stop();
    }

    #[test]
    fn a_queued_message_goes_to_the_model_chosen_meanwhile() {
        let mut s = seeded();
        s.select("a");
        s.active_model = Some(("lm".into(), "ancien".into()));
        s.send("Premier", Vec::new(), Vec::new(), Some("lm"), Some("ancien"));
        s.send("En file", Vec::new(), Vec::new(), Some("lm"), Some("ancien"));
        // Modèle changé pendant la réponse : elle continue, la suivante est du nouveau.
        s.active_model = Some(("ol".into(), "nouveau".into()));
        let (seq, msg) = (s.live[0].seq, s.live[0].msg.clone());
        assert_eq!(s.conversation("a").unwrap().model.as_deref(), Some("ancien"));
        s.apply(Msg::Stream { seq, conv: "a".into(), msg, ev: StreamEvent::Done { token_count: None, closed_at: None } });
        let c = s.conversation("a").unwrap();
        assert_eq!((c.provider_id.as_deref(), c.model.as_deref()), (Some("ol"), Some("nouveau")));
        s.stop();
    }

    #[test]
    fn a_summary_is_followed_from_the_stream() {
        let mut s = seeded();
        let seq = s.fake_live("b", "r1");
        let ev = |ev| Msg::Stream { seq, conv: "b".into(), msg: "r1".into(), ev };
        s.apply(ev(StreamEvent::Summary(SummaryState::Running)));
        assert!(s.is_summarizing("b") && !s.is_summarizing("a"));
        let summary = Summary { through: "u1".into(), messages: 1, text: String::new() };
        s.apply(ev(StreamEvent::Summary(SummaryState::Done { summary: summary.clone(), after: Some(900) })));
        assert!(!s.is_summarizing("b"));
        assert_eq!(s.summary("b"), Some(&summary));
        assert_eq!(s.conversation("b").unwrap().token_count, Some(900), "le compteur suit");
        // Texte lu au dépliage, réponse en cours comprise : elle n'est pas remplacée.
        s.apply(ev(StreamEvent::Token("Bon".into())));
        let read = |text: &str| Msg::SummaryRead { id: "b".into(), result: Ok(Some(Summary { text: text.into(), ..summary.clone() })) };
        s.apply(read("Lecture dépassée."));
        assert_eq!(s.summary("b").unwrap().text, "", "personne ne l'attend plus");
        s.read_summary("b");
        s.apply(read("Début."));
        assert_eq!(s.summary("b").unwrap().text, "Début.");
        assert_eq!(s.messages["b"][1].content, "Bon");
        // Échec du résumé suivant : l'ancien reste, rien ne s'affiche.
        s.apply(ev(StreamEvent::Summary(SummaryState::Running)));
        s.apply(ev(StreamEvent::Summary(SummaryState::Failed)));
        assert!(!s.is_summarizing("b") && s.summary("b").is_some() && s.error.is_none());
        s.stop();
    }

    #[test]
    fn editing_a_summarized_message_drops_the_summary() {
        let mut s = store();
        s.apply(Msg::Conversations(Ok(vec![conv("c", None, 1)])));
        s.messages.insert("c".into(), ["u1", "r1", "u2", "r2", "u3", "r3"].iter().enumerate().map(|(i, id)| msg(id, if i % 2 == 0 { Role::User } else { Role::Assistant }, id)).collect());
        s.set_summary("c", Some(Summary { through: "r1".into(), messages: 2, text: "Début.".into() }));
        s.edit("u3", "Trois corrigé", Some("lm"), Some("m"));
        assert!(s.summary("c").is_some(), "message après le résumé");
        s.stop();
        s.edit("u1", "Un corrigé", Some("lm"), Some("m"));
        assert!(s.summary("c").is_none());
        // Le serveur en garde peut-être un plus ancien : relu à la fin du tour, ou à son arrêt.
        let (seq, msg) = (s.live[0].seq, s.live[0].msg.clone());
        s.apply(Msg::Stream { seq, conv: "c".into(), msg, ev: StreamEvent::Done { token_count: None, closed_at: None } });
        assert!(s.reading_summary("c"));
        let older = Summary { through: "u1".into(), messages: 1, text: "Plus ancien.".into() };
        s.apply(Msg::SummaryRead { id: "c".into(), result: Ok(Some(older)) });
        let reply = s.messages["c"][1].id.clone();
        s.regenerate(&reply, Some("lm"), Some("m"));
        assert!(s.summary("c").is_some(), "réponse après le résumé");
        s.stop();
        assert!(!s.reading_summary("c"));
        s.edit("u1", "Un encore", Some("lm"), Some("m"));
        s.stop();
        assert!(s.summary("c").is_none() && s.reading_summary("c"));
    }

    #[test]
    fn two_conversations_answer_at_the_same_time() {
        let mut s = seeded();
        s.select("a");
        s.send("Côté a", Vec::new(), Vec::new(), Some("lm"), Some("m"));
        s.select("b");
        // « b » n'écrit pas : son message part tout de suite, « a » continue.
        s.send("Côté b", Vec::new(), Vec::new(), Some("lm"), Some("m"));
        assert!(s.is_streaming("a") && s.is_streaming("b"));
        assert!(s.queued("a").is_empty() && s.queued("b").is_empty());
        assert_eq!(s.streaming_ids().len(), 2);
        // « Stop » ne coupe que la discussion ouverte.
        s.stop();
        assert!(s.is_streaming("a") && !s.is_streaming("b"));
        s.select("a");
        s.stop();
        assert!(!s.any_streaming());
    }

    #[test]
    fn pushing_a_queued_message_cuts_the_reply() {
        let mut s = seeded();
        s.select("a");
        s.send("Premier", Vec::new(), Vec::new(), Some("lm"), Some("m"));
        s.send("Ensuite", Vec::new(), Vec::new(), Some("lm"), Some("m"));
        s.send("Pressé", Vec::new(), Vec::new(), Some("lm"), Some("m"));
        let (first, reply) = (s.live[0].cancel.clone(), s.live[0].msg.clone());
        let id = s.queued("a")[1].id.clone();
        s.push_queued("a", &id);
        assert!(first.is_cancelled(), "la réponse en cours est coupée");
        assert_eq!(s.live.iter().filter(|l| l.conv == "a").count(), 1, "un seul flux par discussion");
        assert_ne!(s.live[0].msg, reply);
        assert_eq!(s.queued("a").iter().map(|q| q.out.text.as_str()).collect::<Vec<_>>(), ["Ensuite"], "le reste de la file attend");
        let shown: Vec<_> = s.messages["a"].iter().map(|m| (m.content.as_str(), m.pending)).collect();
        assert_eq!(shown, [("Premier", false), ("", false), ("Pressé", false), ("", true)]);
        s.stop();
    }

    #[test]
    fn removing_a_queued_message_gives_it_back() {
        let mut s = seeded();
        s.select("a");
        s.send("Premier", Vec::new(), Vec::new(), Some("lm"), Some("m"));
        s.send("À reprendre", Vec::new(), Vec::new(), Some("lm"), Some("m"));
        let id = s.queued("a")[0].id.clone();
        assert_eq!(s.remove_queued("a", &id).map(|o| o.text).as_deref(), Some("À reprendre"));
        assert!(s.queued("a").is_empty());
        assert!(s.remove_queued("a", &id).is_none(), "déjà retiré");
        s.stop();
    }

    #[test]
    fn stopping_hands_the_queue_back() {
        let mut s = seeded();
        s.select("a");
        s.send("Premier", Vec::new(), Vec::new(), Some("lm"), Some("m"));
        s.send("Deux", Vec::new(), Vec::new(), Some("lm"), Some("m"));
        s.send("Trois", Vec::new(), Vec::new(), Some("lm"), Some("m"));
        let dropped = s.stop();
        assert_eq!(dropped.len(), 2);
        assert!(s.queued("a").is_empty());
        assert_eq!(join(dropped).text, "Deux\n\nTrois", "dans l'ordre, prêt à revenir dans la saisie");
    }

    #[test]
    fn a_failed_turn_keeps_the_queue() {
        let mut s = seeded();
        s.select("a");
        s.send("Premier", Vec::new(), Vec::new(), Some("lm"), Some("m"));
        s.send("Ensuite", Vec::new(), Vec::new(), Some("lm"), Some("m"));
        let (seq, msg) = {
            let l = s.live.iter().find(|l| l.conv == "a").unwrap();
            (l.seq, l.msg.clone())
        };
        s.apply(Msg::Stream { seq, conv: "a".into(), msg, ev: StreamEvent::Error("Modèle introuvable".into()) });
        assert!(!s.is_streaming("a"));
        // Une panne ferait échouer le suivant à la chaîne : il attend l'utilisateur.
        assert_eq!(s.queued("a").len(), 1);
        assert_eq!(s.error.as_deref(), Some("Modèle introuvable"));
    }

    #[test]
    fn deleting_a_conversation_drops_its_queue() {
        let mut s = seeded();
        s.select("a");
        s.send("Premier", Vec::new(), Vec::new(), Some("lm"), Some("m"));
        s.send("En file", Vec::new(), Vec::new(), Some("lm"), Some("m"));
        s.apply(Msg::Deleted { id: "a".into(), result: Ok(()) });
        assert!(s.queued("a").is_empty());
        assert!(!s.any_streaming());
    }

    #[test]
    fn delete_and_fork_update_the_mirror() {
        let mut s = seeded();
        s.apply(Msg::Deleted { id: "b".into(), result: Ok(()) });
        assert!(s.conversation("b").is_none());
        assert_eq!(s.active_id.as_deref(), Some("a"));
        s.apply(Msg::Forked(Ok(FullConversation { meta: conv("f", None, 99), messages: vec![msg("f_m0", Role::User, "Salut")], summary: None })));
        assert_eq!(s.active_id.as_deref(), Some("f"));
        assert_eq!(s.conversations[0].id, "f");
        assert_eq!(s.active_messages().len(), 1);
        s.apply(Msg::MessageDeleted { conv: "f".into(), msg: "f_m0".into(), result: Ok(()) });
        assert!(s.active_messages().is_empty());
        s.apply(Msg::Deleted { id: "a".into(), result: Err("Refusé".into()) });
        assert_eq!(s.error.as_deref(), Some("Refusé"));
    }

    #[test]
    fn pin_and_rename_are_optimistic() {
        let mut s = seeded();
        s.toggle_pin("a");
        assert!(s.conversation("a").unwrap().pinned);
        assert_eq!(s.conversations[0].id, "a");
        s.rename("a", "Renommée");
        assert_eq!(s.conversation("a").unwrap().title, "Renommée");
    }

    #[test]
    fn deleting_a_project_drops_its_conversations() {
        let mut s = seeded();
        s.apply(Msg::Projects(Ok(vec![Project { id: "p".into(), name: "P".into(), context: String::new() }])));
        s.apply(Msg::ProjectDeleted { id: "p".into(), ok: true });
        assert!(s.projects.is_empty());
        assert!(s.conversation("b").is_none());
        assert_eq!(s.active_id.as_deref(), Some("a"));
    }

    #[test]
    fn new_conversations_take_the_last_choice() {
        let mut s = store();
        let body = s.creation(json!({ "id": "x", "projectId": null }));
        assert_eq!(body, json!({ "id": "x", "projectId": null, "reasoning": "default", "preserveThinking": "turn" }), "rien de choisi : défauts");
        s.new_reasoning = Setting { level: "high".into(), preserve: "session".into() };
        let body = s.creation(json!({ "id": "y", "providerId": "lm", "model": "m" }));
        assert_eq!(body, json!({ "id": "y", "providerId": "lm", "model": "m", "reasoning": "high", "preserveThinking": "session" }));
    }

    #[test]
    fn reasoning_is_optimistic_and_restored_on_refusal() {
        let mut s = seeded();
        s.set_reasoning("a", &Pick::Level("high".into()));
        assert_eq!(s.conversation("a").unwrap().reasoning_setting().level, "high");
        s.set_reasoning("inconnue", &Pick::Level("high".into()));
        // Refus du serveur : valeur précédente rétablie, erreur affichée.
        s.apply(Msg::ReasoningSaved { id: "a".into(), pick: Pick::Level("high".into()), prev: None, result: Err("Niveau de raisonnement inconnu".into()) });
        assert_eq!(s.conversation("a").unwrap().reasoning, None);
        assert_eq!(s.error.as_deref(), Some("Niveau de raisonnement inconnu"));
        // Un choix plus récent n'est pas écrasé par le refus d'un ancien.
        s.set_reasoning("a", &Pick::Preserve("off".into()));
        s.apply(Msg::ReasoningSaved { id: "a".into(), pick: Pick::Preserve("session".into()), prev: None, result: Err("x".into()) });
        assert_eq!(s.conversation("a").unwrap().preserve_thinking.as_deref(), Some("off"));
    }

    #[test]
    fn created_project_opens_the_editor() {
        let mut s = store();
        s.apply(Msg::ProjectCreated(Some(Project { id: "n".into(), name: "Nouveau projet".into(), context: String::new() })));
        assert_eq!(s.projects.len(), 1);
        assert_eq!(s.edit_project.as_ref().map(|p| p.id.as_str()), Some("n"));
    }
}
