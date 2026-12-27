//! Petite vue de la discussion pendant que le modèle pilote l'ordinateur (contrat
//! `docs/contrat-ordinateur.md`, §4) : le fil de la session qui pilote, en lecture seule, dans
//! la fenêtre réduite d'Hector. Elle a son propre abonnement : la session qui pilote n'est pas
//! forcément celle qui est ouverte dans le mode Code, dont le magasin ne tourne pas pendant la
//! pastille.

use egui::{Align2, FontId, Ui};
use hector_code_model::stream::run_subscription;
use hector_code_model::{Action, CodeApi, CodeEvent, CodeState, Connection, EventKind, SessionSnapshot, SnapshotOptions, StreamMsg, SubscribeOptions, agent_for};
use hector_code_transcript::{TranscriptAction, TranscriptCtx, TranscriptView, transcript_mini};
use hector_core::api::{Api, ApiError, Cancel};
use hector_core::theme::TEXT_DIM;
use hector_core::util::{now_ms, uid};
use hector_core::Inbox;

enum Msg {
    Loaded(Result<SessionSnapshot, ApiError>),
    /// Relecture après coup (contexte compacté…), à l'époque où elle a été demandée.
    Reloaded(u64, Result<SessionSnapshot, ApiError>),
    Stream(StreamMsg),
}

/// Fil d'une session, suivi en direct.
pub struct MiniSession {
    session: String,
    api: CodeApi,
    /// Messages avec leur génération : ceux d'un abonnement remplacé sont ignorés.
    inbox: Inbox<(u64, Msg)>,
    generation: u64,
    cancel: Cancel,
    state: CodeState,
    view: TranscriptView,
    loaded: bool,
    failed: bool,
    reloads: u64,
}

impl MiniSession {
    pub fn open(api: Api, ctx: &egui::Context, session: &str) -> Self {
        let mut m = MiniSession {
            session: session.to_owned(),
            api: CodeApi::new(api),
            inbox: Inbox::new(ctx),
            generation: 0,
            cancel: Cancel::new(),
            state: CodeState::new(Some(session.to_owned())),
            view: TranscriptView::default(),
            loaded: false,
            failed: false,
            reloads: 0,
        };
        m.subscribe();
        m
    }

    pub fn session(&self) -> &str {
        &self.session
    }

    /// État enregistré puis événements (comme `CodeStore::open_active`) : tour en cours, rejeu
    /// complet par-dessus l'état lu ; sinon reprise là où la lecture s'arrête.
    fn subscribe(&mut self) {
        self.cancel.cancel();
        self.cancel = Cancel::new();
        self.generation += 1;
        self.failed = false;
        let (generation, api, id, cancel) = (self.generation, self.api.clone(), self.session.clone(), self.cancel.clone());
        self.inbox.sender().spawn(move |out| {
            let result = api.get_session(&id);
            let since = match &result {
                Ok(s) if !s.busy => s.seq.unwrap_or(0),
                _ => 0,
            };
            let gone = matches!(&result, Err(e) if e.status == 404);
            if !out.send((generation, Msg::Loaded(result))) || gone || cancel.is_cancelled() {
                return;
            }
            run_subscription(api.api(), &id, since, &cancel, &SubscribeOptions::default(), None, &mut |msg| {
                out.send((generation, Msg::Stream(msg)));
            });
        });
    }

    /// À chaque image, avant le dessin.
    pub fn poll(&mut self) {
        let mut events: Vec<CodeEvent> = Vec::new();
        for (generation, msg) in self.inbox.drain() {
            if generation != self.generation {
                continue;
            }
            if let Msg::Stream(StreamMsg::Event(ev)) = msg {
                let mut ev = *ev;
                ev.session_id.get_or_insert_with(|| self.session.clone());
                ev.received_at = Some(now_ms());
                if matches!(ev.kind, EventKind::Notice { .. }) && ev.seq.is_none() {
                    ev.local_id = Some(format!("notice-{}", uid()));
                }
                events.push(ev);
                continue;
            }
            self.flush(&mut events);
            match msg {
                Msg::Loaded(Ok(snap)) => {
                    self.loaded = true;
                    self.state.reduce(Action::Snapshot { snapshot: Box::new(snap), options: SnapshotOptions::default() });
                }
                Msg::Loaded(Err(_)) => self.failed = true,
                Msg::Reloaded(epoch, Ok(snap)) => {
                    self.state.reduce(Action::Snapshot { snapshot: Box::new(snap), options: SnapshotOptions { epoch: Some(epoch), soft: true, ..Default::default() } });
                }
                Msg::Reloaded(_, Err(_)) => {}
                // Lecture manquée (serveur occupé) : recommencée dès que le flux répond.
                Msg::Stream(StreamMsg::Status(Connection::Open)) if self.failed => self.subscribe(),
                Msg::Stream(StreamMsg::Reset) => self.subscribe(),
                Msg::Stream(_) => {}
            }
        }
        self.flush(&mut events);
        if self.state.reload_nonce != self.reloads {
            self.reloads = self.state.reload_nonce;
            let (generation, epoch, api, id) = (self.generation, self.state.epoch, self.api.clone(), self.session.clone());
            self.inbox.sender().spawn(move |out| {
                out.send((generation, Msg::Reloaded(epoch, api.get_session(&id))));
            });
        }
    }

    fn flush(&mut self, events: &mut Vec<CodeEvent>) {
        if !events.is_empty() {
            self.state.reduce(Action::Events(std::mem::take(events)));
        }
    }

    /// Dessine le fil (toute la place donnée).
    pub fn ui(&mut self, ui: &mut Ui) {
        if !self.loaded && self.state.messages.is_empty() {
            let text = if self.failed { "Discussion illisible pour l’instant." } else { "Chargement de la discussion…" };
            ui.painter().text(ui.max_rect().center(), Align2::CENTER_CENTER, text, FontId::proportional(13.0), *TEXT_DIM);
            return;
        }
        let agent = agent_for(self.state.session.as_ref());
        let root = self.state.session.as_ref().map(|s| s.root.clone()).unwrap_or_default();
        let ctx = TranscriptCtx { state: &self.state, root: &root, agent: &agent };
        for action in transcript_mini(ui, &mut self.view, &ctx) {
            // Pas de panneau du navigateur ici : l'adresse s'ouvre dans celui du système.
            if let TranscriptAction::OpenUrl { url } = action {
                ui.ctx().open_url(egui::OpenUrl::new_tab(url));
            }
        }
    }
}

impl Drop for MiniSession {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}
