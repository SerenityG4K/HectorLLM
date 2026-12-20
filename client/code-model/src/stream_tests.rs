//! Tests de l'abonnement SSE contre un faux serveur TCP scripté : reprise avec
//! `since`, dédoublonnage, remise à zéro, 404, délai de silence.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use super::*;
use crate::event::EventKind;

/// Réponse scriptée d'une connexion.
enum Reply {
    /// Flux SSE : trames puis fermeture (ou attente si `hold`).
    Sse { frames: Vec<String>, hold: bool },
    /// Statut d'erreur JSON.
    Status(u16),
    /// En-têtes puis silence.
    Silent,
}

fn frame(json: &str) -> String {
    format!("data: {json}\n\n")
}

/// Serveur qui sert les réponses dans l'ordre et note les chemins demandés.
fn serve(script: Vec<Reply>) -> (u16, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let paths = Arc::new(Mutex::new(Vec::new()));
    let seen = paths.clone();
    thread::spawn(move || {
        let mut held: Vec<TcpStream> = Vec::new();
        for reply in script {
            let Ok((mut s, _)) = listener.accept() else { return };
            let mut head = Vec::new();
            let mut buf = [0u8; 1];
            while !head.ends_with(b"\r\n\r\n") {
                if s.read(&mut buf).unwrap_or(0) == 0 {
                    break;
                }
                head.push(buf[0]);
            }
            let line = String::from_utf8_lossy(&head).lines().next().unwrap_or_default().to_owned();
            seen.lock().unwrap().push(line.split_whitespace().nth(1).unwrap_or_default().to_owned());
            match reply {
                Reply::Sse { frames, hold } => {
                    let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\nretry: 2000\n\n");
                    for f in frames {
                        let _ = s.write_all(f.as_bytes());
                        let _ = s.flush();
                        thread::sleep(Duration::from_millis(5));
                    }
                    if hold {
                        held.push(s);
                    }
                }
                Reply::Status(code) => {
                    let body = r#"{"error":"Session introuvable."}"#;
                    let _ = write!(s, "HTTP/1.1 {code} Erreur\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}", body.len());
                }
                Reply::Silent => {
                    let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n");
                    held.push(s);
                }
            }
        }
        thread::sleep(Duration::from_secs(30));
        drop(held);
    });
    (port, paths)
}

fn fast() -> SubscribeOptions {
    SubscribeOptions { retry_delays: vec![Duration::from_millis(10)], retry_max: Duration::from_millis(50), stall: Duration::from_millis(400) }
}

struct Run {
    msgs: Arc<Mutex<Vec<StreamMsg>>>,
    cancel: Cancel,
    handle: thread::JoinHandle<()>,
}

fn start(port: u16, since: u64, opts: SubscribeOptions) -> Run {
    let msgs = Arc::new(Mutex::new(Vec::new()));
    let cancel = Cancel::new();
    let (m, c) = (msgs.clone(), cancel.clone());
    let handle = thread::spawn(move || {
        let api = Api::local(port);
        run_subscription(&api, "s1", since, &c, &opts, None, &mut |msg| m.lock().unwrap().push(msg));
    });
    Run { msgs, cancel, handle }
}

fn wait_for(run: &Run, what: &str, ok: impl Fn(&[StreamMsg]) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !ok(&run.msgs.lock().unwrap()) {
        assert!(Instant::now() < deadline, "délai dépassé : {what} ; reçu {:?}", run.msgs.lock().unwrap());
        thread::sleep(Duration::from_millis(10));
    }
}

fn seqs(msgs: &[StreamMsg]) -> Vec<u64> {
    msgs.iter()
        .filter_map(|m| match m {
            StreamMsg::Event(e) => e.seq,
            _ => None,
        })
        .collect()
}

fn statuses(msgs: &[StreamMsg]) -> Vec<Connection> {
    msgs.iter()
        .filter_map(|m| match m {
            StreamMsg::Status(s) => Some(*s),
            _ => None,
        })
        .collect()
}

#[test]
fn resumes_with_since_and_skips_duplicates() {
    let (port, paths) = serve(vec![
        Reply::Sse { frames: vec![frame(r#"{"type":"token","seq":5,"sessionId":"s1","messageId":"a","text":"x"}"#), frame(r#"{"type":"token","seq":6,"sessionId":"s1","text":"y"}"#)], hold: false },
        Reply::Sse {
            frames: vec![
                frame(r#"{"type":"title","seq":7,"sessionId":"autre","title":"Z"}"#),
                "id: 8\nevent: title\ndata: {\"title\":\"T\"}\n\n".into(),
                frame(r#"{"type":"title","seq":8,"sessionId":"s1","title":"T"}"#),
                ": keep-alive\n\n".into(),
                "data: pas du json\n\n".into(),
            ],
            hold: true,
        },
    ]);
    let run = start(port, 0, fast());
    wait_for(&run, "seq 8", |m| seqs(m).contains(&8));
    run.cancel.cancel();
    run.handle.join().unwrap();
    let msgs = run.msgs.lock().unwrap();
    assert_eq!(seqs(&msgs), [5, 6, 8], "doublon et autre session ignorés");
    assert_eq!(paths.lock().unwrap()[..2], ["/api/code/sessions/s1/events?since=0".to_owned(), "/api/code/sessions/s1/events?since=6".to_owned()]);
    assert_eq!(statuses(&msgs)[..4], [Connection::Connecting, Connection::Open, Connection::Retrying, Connection::Retrying]);
    assert_eq!(statuses(&msgs)[4], Connection::Open);
    // Type et seq complétés depuis `event:` et `id:`.
    let last = msgs.iter().rev().find_map(|m| if let StreamMsg::Event(e) = m { Some(e.clone()) } else { None }).unwrap();
    assert_eq!(last.kind, EventKind::Title(Some("T".into())));
}

#[test]
fn counter_reset_requests_a_full_resync() {
    // since=100 : le serveur ne peut plus rejouer, il envoie `resync` { seq: since }.
    let (port, paths) = serve(vec![Reply::Sse { frames: vec![frame(r#"{"type":"resync","seq":100,"sessionId":"s1"}"#), frame(r#"{"type":"turn_start","seq":3,"sessionId":"s1"}"#)], hold: true }]);
    let run = start(port, 100, fast());
    run.handle.join().unwrap();
    let msgs = run.msgs.lock().unwrap();
    assert_eq!(msgs.last(), Some(&StreamMsg::Reset));
    assert_eq!(statuses(&msgs), [Connection::Connecting, Connection::Open, Connection::Closed]);
    assert!(seqs(&msgs).is_empty());
    assert_eq!(paths.lock().unwrap()[0], "/api/code/sessions/s1/events?since=100");
}

#[test]
fn idle_updates_the_cursor_without_reset() {
    let (port, paths) = serve(vec![
        Reply::Sse { frames: vec![frame(r#"{"type":"idle","seq":40,"sessionId":"s1"}"#)], hold: false },
        Reply::Sse { frames: vec![frame(r#"{"type":"idle","seq":40,"sessionId":"s1"}"#), frame(r#"{"type":"title","seq":41,"title":"x"}"#)], hold: true },
    ]);
    let run = start(port, 40, fast());
    wait_for(&run, "seq 41", |m| seqs(m).contains(&41));
    run.cancel.cancel();
    run.handle.join().unwrap();
    let msgs = run.msgs.lock().unwrap();
    assert_eq!(seqs(&msgs), [40, 40, 41], "idle est toujours transmis");
    assert!(!msgs.contains(&StreamMsg::Reset));
    assert_eq!(paths.lock().unwrap()[1], "/api/code/sessions/s1/events?since=40");
}

#[test]
fn missing_session_is_gone() {
    let (port, _) = serve(vec![Reply::Status(404)]);
    let run = start(port, 0, fast());
    run.handle.join().unwrap();
    let msgs = run.msgs.lock().unwrap();
    assert_eq!(*msgs, [StreamMsg::Status(Connection::Connecting), StreamMsg::Status(Connection::Closed), StreamMsg::Gone]);
}

#[test]
fn server_errors_and_silence_trigger_reconnection() {
    let (port, paths) = serve(vec![Reply::Status(500), Reply::Silent, Reply::Sse { frames: vec![frame(r#"{"type":"title","seq":2,"title":"ok"}"#)], hold: true }]);
    let started = Instant::now();
    let run = start(port, 0, fast());
    wait_for(&run, "seq 2", |m| seqs(m).contains(&2));
    assert!(started.elapsed() >= Duration::from_millis(400), "la connexion muette est abandonnée après le délai de silence");
    run.cancel.cancel();
    run.handle.join().unwrap();
    assert_eq!(paths.lock().unwrap().len(), 3);
}

#[test]
fn close_stops_a_waiting_subscription_quickly() {
    let (port, _) = serve(vec![Reply::Silent]);
    let sub = EventSubscription::spawn(Api::local(port), "s1".into(), 7, SubscribeOptions::default(), |_| {});
    assert_eq!(sub.last_seq(), 7);
    thread::sleep(Duration::from_millis(100));
    let t = Instant::now();
    sub.close();
    drop(sub);
    assert!(t.elapsed() < Duration::from_millis(50));
}

#[test]
fn retry_delays_follow_the_backoff() {
    let o = SubscribeOptions::default();
    let ms: Vec<u128> = (0..6).map(|a| o.retry_delay(a).as_millis()).collect();
    assert_eq!(ms, [500, 1000, 2000, 4000, 4000, 4000]);
    let mut f = SeqFilter::new("s", 0);
    let ev = |seq: u64| CodeEvent { seq: Some(seq), ..CodeEvent::local(EventKind::Other("x".into())) };
    assert_eq!(f.begin_connection(), 0);
    assert_eq!(f.check(&ev(3)), Verdict::Deliver);
    assert_eq!(f.check(&ev(3)), Verdict::Skip);
    assert_eq!(f.check(&CodeEvent::local(EventKind::Other("sans seq".into()))), Verdict::Deliver);
    assert_eq!(f.begin_connection(), 3);
    assert_eq!(f.check(&ev(2)), Verdict::Reset);
}
