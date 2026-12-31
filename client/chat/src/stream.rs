//! Flux de réponse `POST /api/chat` (SSE), comme `streamChat` de `lib/api.js` :
//! événements `attachments` (fichiers joints rangés dans la discussion), `summary` (début de la
//! discussion résumé avant la réponse), `token`, `tool`, `title`, `done`, `error`. L'arrêt ferme la
//! connexion (jeton [`Cancel`]), ce que le serveur interprète comme une annulation
//! (il garde le contenu partiel).

use hector_core::api::{Api, Cancel, Flow, StreamOptions};
use hector_core::sse::SseEvent;
use hector_core::{JsonExt, Outbox};
use serde_json::Value;

use crate::model::{Attachment, Summary};

/// Événement d'un flux de chat.
#[derive(Clone, Debug, PartialEq)]
pub enum StreamEvent {
    /// Pièces jointes du message de l'utilisateur telles que le serveur les a enregistrées
    /// (fichiers rangés dans la discussion, pages d'un PDF scanné).
    Attachments { message_id: String, attachments: Vec<Attachment> },
    Summary(SummaryState),
    Token(String),
    Tool(Value),
    Title(String),
    Done { token_count: Option<i64>, closed_at: Option<i64> },
    Error(String),
    /// La connexion s'est terminée (normalement ou non).
    Closed,
}

/// Où en est le résumé du début de la discussion.
#[derive(Clone, Debug, PartialEq)]
pub enum SummaryState {
    Running,
    /// Résumé fait, et jetons de la discussion telle que le modèle la reçoit maintenant.
    Done { summary: Summary, after: Option<i64> },
    /// Sans gravité : la réponse se fait sans.
    Failed,
}

/// Traduit un événement SSE ; `None` pour un événement inconnu ou illisible.
pub fn decode(ev: &SseEvent) -> Option<StreamEvent> {
    let parse = || hector_core::api::parse_json(ev.data.as_bytes()).ok();
    match ev.event.as_str() {
        "attachments" => parse().and_then(|v| {
            let message_id = v.opt_str("messageId")?.to_owned();
            let attachments = serde_json::from_value(v.get("attachments")?.clone()).ok()?;
            Some(StreamEvent::Attachments { message_id, attachments })
        }),
        "summary" => parse().and_then(|v| {
            Some(StreamEvent::Summary(match v.str_of("state") {
                "running" => SummaryState::Running,
                "done" => SummaryState::Done { summary: Summary::from_value(&v)?, after: v.i64_of("after").filter(|n| *n > 0) },
                "failed" => SummaryState::Failed,
                _ => return None,
            }))
        }),
        "token" => parse().and_then(|v| v.get("token").and_then(Value::as_str).map(|t| StreamEvent::Token(t.to_owned()))),
        "tool" => parse().filter(Value::is_object).map(StreamEvent::Tool),
        "title" => parse().and_then(|v| v.opt_str("title").map(|t| StreamEvent::Title(t.to_owned()))),
        "done" => {
            let v = parse().unwrap_or(Value::Null);
            Some(StreamEvent::Done { token_count: v.i64_of("tokenCount"), closed_at: v.i64_of("closedAt").filter(|t| *t > 0) })
        }
        "error" => {
            let msg = parse().and_then(|v| v.opt_str("message").map(str::to_owned)).unwrap_or_else(|| "Erreur inconnue".to_owned());
            Some(StreamEvent::Error(msg))
        }
        _ => None,
    }
}

/// Lance le flux sur un fil de travail ; chaque événement part dans `out`
/// (emballé par `wrap`). Un arrêt volontaire (`cancel`) ne produit rien de plus.
pub fn spawn<M: Send + 'static>(api: &Api, body: Value, cancel: Cancel, out: &Outbox<M>, wrap: impl Fn(StreamEvent) -> M + Send + 'static) {
    let api = api.clone();
    out.spawn(move |out| {
        let opts = StreamOptions { cancel: Some(cancel.clone()), idle_timeout: None };
        let result = api.stream("POST", "/api/chat", Some(&body), &opts, |ev| {
            if let Some(e) = decode(&ev) {
                if !out.send(wrap(e)) {
                    return Flow::Stop;
                }
            }
            if cancel.is_cancelled() { Flow::Stop } else { Flow::Continue }
        });
        if cancel.is_cancelled() {
            return;
        }
        match result {
            Ok(_) => {
                out.send(wrap(StreamEvent::Closed));
            }
            Err(e) => {
                out.send(wrap(StreamEvent::Error(e.message)));
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(event: &str, data: &str) -> SseEvent {
        SseEvent { event: event.into(), data: data.into(), id: None }
    }

    #[test]
    fn decodes_saved_attachments() {
        let data = r#"{"messageId":"u1","attachments":[{"name":"r.pdf","type":"application/pdf","kind":"file","path":"uploads/r.pdf","size":2048,"format":"pdf","label":"PDF","pages":3}]}"#;
        let Some(StreamEvent::Attachments { message_id, attachments }) = decode(&ev("attachments", data)) else { panic!("événement attendu") };
        assert_eq!(message_id, "u1");
        assert_eq!(attachments[0].path, "uploads/r.pdf");
        assert_eq!(attachments[0].pages, Some(3));
        assert!(attachments[0].is_file());
        assert_eq!(decode(&ev("attachments", r#"{"attachments":[]}"#)), None, "sans message visé");
    }

    #[test]
    fn decodes_the_summary() {
        let state = |data: &str| match decode(&ev("summary", data)) {
            Some(StreamEvent::Summary(s)) => Some(s),
            _ => None,
        };
        assert_eq!(state(r#"{"state":"running"}"#), Some(SummaryState::Running));
        let summary = Summary { through: "m9".into(), messages: 9, text: String::new() };
        assert_eq!(state(r#"{"state":"done","throughMessageId":"m9","messages":9,"before":30000,"after":4200}"#), Some(SummaryState::Done { summary, after: Some(4200) }));
        assert_eq!(state(r#"{"state":"failed","message":"Modèle occupé"}"#), Some(SummaryState::Failed));
        assert_eq!(state(r#"{"state":"done"}"#), None, "sans message visé");
    }

    #[test]
    fn decodes_every_event() {
        assert_eq!(decode(&ev("token", r#"{"token":"Bon"}"#)), Some(StreamEvent::Token("Bon".into())));
        assert_eq!(decode(&ev("title", r#"{"title":"Voyage"}"#)), Some(StreamEvent::Title("Voyage".into())));
        assert_eq!(decode(&ev("title", r#"{"title":""}"#)), None);
        assert_eq!(decode(&ev("done", r#"{"tokenCount":160,"closedAt":null}"#)), Some(StreamEvent::Done { token_count: Some(160), closed_at: None }));
        assert_eq!(decode(&ev("done", "")), Some(StreamEvent::Done { token_count: None, closed_at: None }));
        assert_eq!(decode(&ev("error", r#"{"message":"Modèle absent"}"#)), Some(StreamEvent::Error("Modèle absent".into())));
        assert_eq!(decode(&ev("error", "illisible")), Some(StreamEvent::Error("Erreur inconnue".into())));
        let tool = decode(&ev("tool", r#"{"id":"t1","status":"running"}"#));
        assert!(matches!(tool, Some(StreamEvent::Tool(v)) if v["id"] == "t1"));
        assert_eq!(decode(&ev("token", "{fragment")), None);
        assert_eq!(decode(&ev("ping", "{}")), None);
    }
}
