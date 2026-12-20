//! Questions à côté d'une session (« /btw », comme Claude Code) : une question sur la session,
//! posée même pendant un tour, sans l'interrompre et sans rien ajouter à sa conversation.
//! Le serveur fait foi (`server/utils/code/btw.js`) : il garde les 20 derniers échanges et
//! répond en flux (`POST /api/code/sessions/:id/btw`) ; ce module tient, par session, la
//! liste lue, la question en cours et son texte, et la dernière question en échec.

use std::collections::HashMap;
use std::time::Duration;

use hector_core::api::{Api, Cancel, Flow, StreamOptions, enc};
use hector_core::Inbox;
use serde_json::{Value, json};

/// Échanges gardés par session (comme le serveur).
pub const KEEP: usize = 20;

/// Silence maximal du flux (le serveur envoie un battement toutes les 15 s).
const IDLE: Duration = Duration::from_secs(120);

/// Un échange enregistré : question et réponse brute (raisonnement `<think>` compris).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Exchange {
    pub id: String,
    pub question: String,
    pub answer: String,
    pub created_at: i64,
}

impl Exchange {
    pub fn from_value(v: &Value) -> Option<Exchange> {
        Some(Exchange {
            id: v.get("id")?.as_str()?.to_owned(),
            question: v.get("question")?.as_str()?.to_owned(),
            answer: v.get("answer").and_then(Value::as_str).unwrap_or_default().to_owned(),
            created_at: v.get("createdAt").and_then(Value::as_i64).unwrap_or_default(),
        })
    }
}

/// Question en cours.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Live {
    pub seq: u64,
    pub question: String,
    /// Texte reçu jusqu'ici (raisonnement compris).
    pub text: String,
    /// Le serveur a accepté la question (le modèle lit la session).
    pub started: bool,
    /// Un tour de la session était en cours quand la question est partie.
    pub busy: bool,
    /// Ce que le serveur a dû retirer faute de place : `exchanges` (anciens échanges à
    /// côté) ou `conversation` (le modèle ne voit que la fin de la conversation).
    pub trimmed: Option<String>,
}

/// Questions à côté d'une session.
#[derive(Default)]
pub struct Thread {
    pub exchanges: Vec<Exchange>,
    pub loaded: bool,
    pub loading: bool,
    pub live: Option<Live>,
    /// Dernière question sans réponse : (question, raison).
    pub failed: Option<(String, String)>,
    /// Erreur de lecture ou d'effacement de la liste.
    pub error: Option<String>,
    cancel: Option<Cancel>,
}

impl Thread {
    pub fn running(&self) -> bool {
        self.live.is_some()
    }
}

enum Msg {
    Loaded(String, Result<Vec<Exchange>, String>),
    Start { session: String, seq: u64, busy: bool, trimmed: Option<String> },
    Token { session: String, seq: u64, text: String },
    Done { session: String, seq: u64, exchange: Exchange },
    Failed { session: String, seq: u64, message: String },
    Cleared(String, Result<(), String>),
}

/// Questions à côté de toutes les sessions ouvertes depuis le lancement.
pub struct SideQuestions {
    api: Api,
    inbox: Inbox<Msg>,
    threads: HashMap<String, Thread>,
    seq: u64,
}

fn path(session: &str) -> String {
    format!("/api/code/sessions/{}/btw", enc(session))
}

impl SideQuestions {
    pub fn new(api: Api, ctx: &egui::Context) -> Self {
        SideQuestions { api, inbox: Inbox::new(ctx), threads: HashMap::new(), seq: 0 }
    }

    pub fn thread(&self, session: &str) -> Option<&Thread> {
        self.threads.get(session)
    }

    /// Une question est-elle en cours dans cette session ?
    pub fn running(&self, session: &str) -> bool {
        self.threads.get(session).is_some_and(Thread::running)
    }

    /// Lit les échanges de la session (une fois ; `force` : relire).
    pub fn load(&mut self, session: &str, force: bool) {
        let t = self.threads.entry(session.to_owned()).or_default();
        if t.loading || (t.loaded && !force) {
            return;
        }
        t.loading = true;
        let (api, s) = (self.api.clone(), session.to_owned());
        self.inbox.sender().spawn(move |out| {
            let r = api.get(&path(&s)).map_err(|e| e.message).map(|v| {
                v.get("exchanges").and_then(Value::as_array).map(|a| a.iter().filter_map(Exchange::from_value).collect()).unwrap_or_default()
            });
            out.send(Msg::Loaded(s, r));
        });
    }

    /// Pose une question ; Err si une autre est déjà en cours dans la session.
    pub fn ask(&mut self, session: &str, question: &str) -> Result<(), String> {
        let question = question.trim().to_owned();
        if question.is_empty() {
            return Err("Écrivez votre question.".into());
        }
        self.load(session, false);
        self.seq += 1;
        let seq = self.seq;
        let t = self.threads.entry(session.to_owned()).or_default();
        if t.running() {
            return Err("Une question à côté est déjà en cours : attendez sa réponse ou arrêtez-la.".into());
        }
        let cancel = Cancel::new();
        t.cancel = Some(cancel.clone());
        t.failed = None;
        t.live = Some(Live { seq, question: question.clone(), ..Default::default() });
        let (api, s) = (self.api.clone(), session.to_owned());
        self.inbox.sender().spawn(move |out| {
            let opts = StreamOptions { cancel: Some(cancel.clone()), idle_timeout: Some(IDLE) };
            let mut ended = false;
            let r = api.stream("POST", &path(&s), Some(&json!({ "question": question })), &opts, |ev| {
                let v = ev.json();
                let session = s.clone();
                match v.get("type").and_then(Value::as_str) {
                    Some("start") => {
                        let busy = v.get("busy").and_then(Value::as_bool).unwrap_or(false);
                        let trimmed = v.get("trimmed").and_then(Value::as_str).map(str::to_owned);
                        out.send(Msg::Start { session, seq, busy, trimmed });
                    }
                    Some("token") => {
                        if let Some(text) = v.get("text").and_then(Value::as_str) {
                            out.send(Msg::Token { session, seq, text: text.to_owned() });
                        }
                    }
                    Some("done") => {
                        ended = true;
                        match v.get("exchange").and_then(Exchange::from_value) {
                            Some(exchange) => out.send(Msg::Done { session, seq, exchange }),
                            None => out.send(Msg::Failed { session, seq, message: "Réponse illisible.".into() }),
                        };
                        return Flow::Stop;
                    }
                    Some("error") => {
                        ended = true;
                        let message = v.get("message").and_then(Value::as_str).unwrap_or("La question a échoué.").to_owned();
                        out.send(Msg::Failed { session, seq, message });
                        return Flow::Stop;
                    }
                    _ => {}
                }
                Flow::Continue
            });
            if !ended {
                let message = match r {
                    _ if cancel.is_cancelled() => "Question arrêtée.".to_owned(),
                    Err(e) => e.message,
                    Ok(_) => "Le flux s’est interrompu avant la réponse.".to_owned(),
                };
                out.send(Msg::Failed { session: s, seq, message });
            }
        });
        Ok(())
    }

    /// Repose la dernière question sans réponse.
    pub fn retry(&mut self, session: &str) -> Result<(), String> {
        let Some((q, _)) = self.threads.get(session).and_then(|t| t.failed.clone()) else { return Ok(()) };
        self.ask(session, &q)
    }

    /// Oublie la dernière question sans réponse.
    pub fn dismiss_failed(&mut self, session: &str) {
        if let Some(t) = self.threads.get_mut(session) {
            t.failed = None;
        }
    }

    /// Arrête la question en cours (le serveur s'arrête quand le flux se ferme).
    pub fn stop(&mut self, session: &str) {
        if let Some(c) = self.threads.get(session).and_then(|t| t.cancel.as_ref()) {
            c.cancel();
        }
    }

    /// Efface les échanges de la session (et arrête la question en cours).
    pub fn clear(&mut self, session: &str) {
        self.stop(session);
        let t = self.threads.entry(session.to_owned()).or_default();
        t.exchanges.clear();
        t.failed = None;
        t.live = None;
        t.cancel = None;
        let (api, s) = (self.api.clone(), session.to_owned());
        self.inbox.sender().spawn(move |out| {
            out.send(Msg::Cleared(s.clone(), api.delete(&path(&s)).map(|_| ()).map_err(|e| e.message)));
        });
    }

    /// Session vidée (/clear) ou supprimée : son fil est oublié.
    pub fn forget(&mut self, session: &str) {
        self.stop(session);
        self.threads.remove(session);
    }

    /// Applique les messages arrivés ; vrai si quelque chose a changé.
    pub fn poll(&mut self) -> bool {
        let msgs = self.inbox.drain();
        let any = !msgs.is_empty();
        for m in msgs {
            self.apply(m);
        }
        any
    }

    fn live_mut(&mut self, session: &str, seq: u64) -> Option<&mut Live> {
        self.threads.get_mut(session)?.live.as_mut().filter(|l| l.seq == seq)
    }

    fn apply(&mut self, m: Msg) {
        match m {
            Msg::Loaded(s, r) => {
                let t = self.threads.entry(s).or_default();
                t.loading = false;
                match r {
                    Ok(list) => {
                        t.loaded = true;
                        t.error = None;
                        t.exchanges = list;
                    }
                    Err(e) => t.error = Some(e),
                }
            }
            Msg::Start { session, seq, busy, trimmed } => {
                if let Some(l) = self.live_mut(&session, seq) {
                    l.started = true;
                    l.busy = busy;
                    l.trimmed = trimmed;
                }
            }
            Msg::Token { session, seq, text } => {
                if let Some(l) = self.live_mut(&session, seq) {
                    l.started = true;
                    l.text.push_str(&text);
                }
            }
            Msg::Done { session, seq, exchange } => {
                let Some(t) = self.threads.get_mut(&session) else { return };
                if t.live.as_ref().is_none_or(|l| l.seq != seq) {
                    return;
                }
                t.live = None;
                t.cancel = None;
                t.exchanges.retain(|e| e.id != exchange.id);
                t.exchanges.push(exchange);
                let extra = t.exchanges.len().saturating_sub(KEEP);
                t.exchanges.drain(..extra);
            }
            Msg::Failed { session, seq, message } => {
                let Some(t) = self.threads.get_mut(&session) else { return };
                let Some(l) = t.live.take_if(|l| l.seq == seq) else { return };
                t.cancel = None;
                t.failed = Some((l.question, message));
            }
            Msg::Cleared(s, r) => {
                if let (Some(t), Err(e)) = (self.threads.get_mut(&s), r) {
                    t.error = Some(e);
                    t.loaded = false;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn side() -> SideQuestions {
        SideQuestions::new(Api::local(9), &egui::Context::default())
    }

    fn live(s: &mut SideQuestions, session: &str, seq: u64, question: &str) {
        let t = s.threads.entry(session.into()).or_default();
        t.loaded = true;
        t.live = Some(Live { seq, question: question.into(), ..Default::default() });
    }

    #[test]
    fn a_streamed_answer_becomes_an_exchange() {
        let mut s = side();
        live(&mut s, "s1", 3, "Pourquoi ?");
        s.apply(Msg::Start { session: "s1".into(), seq: 3, busy: true, trimmed: None });
        s.apply(Msg::Token { session: "s1".into(), seq: 3, text: "<think>hm</think>Parce ".into() });
        s.apply(Msg::Token { session: "s1".into(), seq: 3, text: "que.".into() });
        let l = s.thread("s1").unwrap().live.clone().unwrap();
        assert!(l.started && l.busy);
        assert_eq!(l.text, "<think>hm</think>Parce que.");
        // Un message d'une question plus ancienne (arrêtée) ne touche pas la question en cours.
        s.apply(Msg::Token { session: "s1".into(), seq: 2, text: "vieux".into() });
        assert_eq!(s.thread("s1").unwrap().live.as_ref().unwrap().text, "<think>hm</think>Parce que.");
        s.apply(Msg::Done { session: "s1".into(), seq: 3, exchange: Exchange { id: "e1".into(), question: "Pourquoi ?".into(), answer: "Parce que.".into(), created_at: 1 } });
        let t = s.thread("s1").unwrap();
        assert!(!t.running());
        assert_eq!(t.exchanges.len(), 1);
        assert_eq!(t.exchanges[0].answer, "Parce que.");
    }

    #[test]
    fn a_failure_keeps_the_question_for_a_retry_and_the_list_keeps_the_last_twenty() {
        let mut s = side();
        live(&mut s, "s1", 1, "Q ?");
        s.apply(Msg::Failed { session: "s1".into(), seq: 1, message: "Question arrêtée.".into() });
        let t = s.thread("s1").unwrap();
        assert!(!t.running());
        assert_eq!(t.failed, Some(("Q ?".to_owned(), "Question arrêtée.".to_owned())));
        s.dismiss_failed("s1");
        assert!(s.thread("s1").unwrap().failed.is_none());
        for i in 0..25 {
            live(&mut s, "s1", 10 + i, "q");
            s.apply(Msg::Done { session: "s1".into(), seq: 10 + i, exchange: Exchange { id: format!("e{i}"), question: format!("q{i}"), answer: "a".into(), created_at: i as i64 } });
        }
        let t = s.thread("s1").unwrap();
        assert_eq!(t.exchanges.len(), KEEP);
        assert_eq!(t.exchanges[0].question, "q5");
        assert_eq!(t.exchanges.last().unwrap().question, "q24");
    }

    #[test]
    fn exchanges_are_read_from_the_server_shape() {
        let e = Exchange::from_value(&json!({ "id": "e1", "question": "Q", "answer": "R", "createdAt": 5 })).unwrap();
        assert_eq!(e, Exchange { id: "e1".into(), question: "Q".into(), answer: "R".into(), created_at: 5 });
        assert!(Exchange::from_value(&json!({ "question": "Q" })).is_none());
        let mut s = side();
        s.apply(Msg::Loaded("s2".into(), Ok(vec![e])));
        assert!(s.thread("s2").unwrap().loaded);
        assert!(s.ask("s2", "   ").is_err());
    }
}
