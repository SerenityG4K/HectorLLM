//! Pont stdio : `HectorLLM.exe --mcp-stdio`, pour les agents qui ne parlent MCP qu'en stdio.
//!
//! Chaque ligne JSON-RPC lue sur l'entrée standard est envoyée à la passerelle HTTP du client
//! (`http://127.0.0.1:<port>/mcp`) ; chaque réponse est écrite sur la sortie standard, une par
//! ligne. Les requêtes sont traitées en parallèle (un `send_message` qui attend un tour ne
//! bloque pas un `ping`). Si HectorLLM n'est pas ouvert, le pont le lance une fois et attend
//! que la passerelle réponde. Les messages de diagnostic vont sur l'erreur standard.

use std::io::{self, BufRead, BufReader, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use serde_json::Value;

use crate::http::{find, jsonrpc_error, read_response};

/// Comment joindre la passerelle et que faire si elle ne répond pas.
pub struct Bridge {
    pub port: u16,
    /// Lance HectorLLM (une fois) si la passerelle est injoignable ; None = ne rien lancer.
    pub launch: Option<Box<dyn Fn() -> io::Result<()> + Send + Sync>>,
    /// Attente de la passerelle après un lancement.
    pub wait: Duration,
}

struct State {
    bridge: Bridge,
    session: Mutex<Option<String>>,
    launched: AtomicBool,
}

const UNAVAILABLE: &str = "HectorLLM n'est pas joignable : ouvrez HectorLLM et activez le mode orchestrateur (Réglages › Hector Code › Mode orchestrateur).";

/// Lit l'entrée jusqu'à sa fin ; renvoie quand l'entrée est close.
pub fn run<R: BufRead, W: Write + Send + 'static>(input: R, output: W, bridge: Bridge) {
    let out = Arc::new(Mutex::new(output));
    let state = Arc::new(State { bridge, session: Mutex::new(None), launched: AtomicBool::new(false) });
    let mut workers = Vec::new();
    for line in input.lines() {
        let Ok(line) = line else { break };
        let line = line.trim().to_owned();
        if line.is_empty() {
            continue;
        }
        let (out, state) = (out.clone(), state.clone());
        workers.push(thread::spawn(move || handle_line(&line, &out, &state)));
        workers.retain(|w| !w.is_finished());
    }
    // Entrée close : l'agent est parti, les réponses en cours n'ont plus de destinataire.
}

fn write_message<W: Write>(out: &Mutex<W>, msg: &Value) {
    let text = serde_json::to_string(msg).unwrap_or_default();
    let mut w = out.lock();
    let _ = writeln!(w, "{text}");
    let _ = w.flush();
}

fn handle_line<W: Write>(line: &str, out: &Mutex<W>, state: &State) {
    let parsed: Option<Value> = serde_json::from_str(line).ok();
    let id = parsed.as_ref().and_then(|v| v.get("id").cloned());
    let is_init = parsed.as_ref().and_then(|v| v.get("method")).and_then(Value::as_str) == Some("initialize");
    let Some(_) = parsed else {
        write_message(out, &jsonrpc_error(Value::Null, -32700, "JSON invalide."));
        return;
    };
    match post(line, state, is_init) {
        Ok(messages) => {
            for m in messages {
                write_message(out, &m);
            }
        }
        Err(msg) => {
            // Une notification (sans id) n'attend pas de réponse.
            if let Some(id) = id {
                write_message(out, &jsonrpc_error(id, -32000, &msg));
            } else {
                eprintln!("[hector mcp] {msg}");
            }
        }
    }
}

/// Envoie un message à la passerelle ; renvoie les messages JSON-RPC reçus en retour.
fn post(line: &str, state: &State, is_init: bool) -> Result<Vec<Value>, String> {
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, state.bridge.port));
    let stream = connect(addr, state)?;
    stream.set_write_timeout(Some(Duration::from_secs(30))).ok();
    let session = state.session.lock().clone();
    let mut head = format!(
        "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nAccept: application/json, text/event-stream\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
        state.bridge.port,
        line.len()
    );
    if let Some(s) = session {
        head.push_str(&format!("Mcp-Session-Id: {s}\r\n"));
    }
    head.push_str("\r\n");
    let mut w = &stream;
    w.write_all(head.as_bytes()).and_then(|_| w.write_all(line.as_bytes())).and_then(|_| w.flush()).map_err(|e| format!("Envoi à HectorLLM impossible : {e}"))?;
    // Un tour peut durer longtemps : pas de délai de lecture.
    let mut resp = read_response(&stream, "POST").map_err(|e| format!("Réponse de HectorLLM illisible : {e}"))?;
    if is_init {
        if let Some(id) = find(&resp.headers, "mcp-session-id") {
            *state.session.lock() = Some(id.to_owned());
        }
    }
    let event_stream = find(&resp.headers, "content-type").is_some_and(|c| c.to_ascii_lowercase().starts_with("text/event-stream"));
    if event_stream {
        let mut messages = Vec::new();
        for l in BufReader::new(&mut resp.body).lines() {
            let Ok(l) = l else { break };
            if let Some(data) = l.strip_prefix("data:") {
                if let Ok(v) = serde_json::from_str::<Value>(data.trim()) {
                    messages.push(v);
                }
            }
        }
        return Ok(messages);
    }
    let mut body = Vec::new();
    io::Read::read_to_end(&mut resp.body, &mut body).map_err(|e| format!("Réponse de HectorLLM interrompue : {e}"))?;
    if body.iter().all(u8::is_ascii_whitespace) {
        // 202 (notification acceptée) : rien à renvoyer.
        if (200..300).contains(&resp.status) {
            return Ok(Vec::new());
        }
        return Err(format!("HectorLLM a répondu {} sans contenu.", resp.status));
    }
    match serde_json::from_slice::<Value>(&body) {
        Ok(Value::Array(list)) => Ok(list),
        Ok(v) if v.get("jsonrpc").is_some() => Ok(vec![v]),
        Ok(v) => Err(v.get("error").and_then(Value::as_str).map(str::to_owned).unwrap_or_else(|| format!("Réponse inattendue de HectorLLM ({})", resp.status))),
        Err(_) => Err(format!("Réponse non JSON de HectorLLM ({}).", resp.status)),
    }
}

/// Connexion à la passerelle ; lance HectorLLM une fois si elle ne répond pas.
fn connect(addr: SocketAddr, state: &State) -> Result<TcpStream, String> {
    if let Ok(s) = TcpStream::connect_timeout(&addr, Duration::from_secs(2)) {
        return Ok(s);
    }
    let Some(launch) = state.bridge.launch.as_ref() else { return Err(UNAVAILABLE.into()) };
    if !state.launched.swap(true, Ordering::SeqCst) {
        eprintln!("[hector mcp] HectorLLM n'est pas ouvert : lancement…");
        if let Err(e) = launch() {
            return Err(format!("Impossible de lancer HectorLLM : {e}"));
        }
    }
    let start = Instant::now();
    while start.elapsed() < state.bridge.wait {
        thread::sleep(Duration::from_millis(500));
        if let Ok(s) = TcpStream::connect_timeout(&addr, Duration::from_secs(2)) {
            return Ok(s);
        }
    }
    Err(UNAVAILABLE.into())
}
