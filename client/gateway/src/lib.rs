//! Passerelle MCP de l'orchestrateur d'Hector Code.
//!
//! Les agents extérieurs (Claude Code, Codex…) se branchent au **client** :
//! `http://127.0.0.1:<port>/mcp` (transport « Streamable HTTP »), ou en stdio avec
//! `HectorLLM.exe --mcp-stdio` (module [`stdio`]). Le client relaie chaque requête au serveur
//! (`/api/code/orchestrator/mcp`, serveur MCP sans état) et passe d'abord par lui :
//! - il accepte les requêtes dès son ouverture et attend que le serveur soit prêt ;
//! - il connaît l'agent connecté (`clientInfo` d'`initialize`) : l'interface l'affiche et ses
//!   messages sont signés de son nom (`author` de `send_message`, s'il n'en donne pas) ;
//! - il garde la même adresse si le serveur est un jour séparé du client.
//!
//! Sécurité : écoute sur 127.0.0.1 seulement ; en-tête `Host` local exigé (rebond DNS) ;
//! requêtes d'une page web (en-tête `Origin` non local) refusées.

pub mod http;
pub mod stdio;

use std::collections::HashMap;
use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::io::{self, BufReader, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use hector_core::gateway::{GatewayState, SharedGateway, friendly_client};
use parking_lot::Mutex;
use serde_json::Value;

use crate::http::{BodyReader, HttpRequest, find, jsonrpc_error, read_request, read_response, respond, respond_json};

/// Route MCP du serveur.
pub const UPSTREAM_PATH: &str = "/api/code/orchestrator/mcp";
/// Route MCP de la passerelle.
pub const MCP_PATH: &str = "/mcp";
/// Attente maximale d'un tour (`send_message` attend jusqu'à 30 min côté serveur).
const MAX_UPSTREAM_WAIT: Duration = Duration::from_secs(40 * 60);
/// Intervalle de vérification (arrêt, agent déconnecté) pendant l'attente du serveur.
const POLL: Duration = Duration::from_millis(500);

/// Adresse du serveur (None tant qu'il démarre).
pub type UpstreamFn = Arc<dyn Fn() -> Option<SocketAddr> + Send + Sync>;
/// Appelé quand l'état change (réveil de l'interface).
pub type NotifyFn = Arc<dyn Fn() + Send + Sync>;

/// Paramètres de démarrage.
pub struct Config {
    pub port: u16,
    pub upstream: UpstreamFn,
    pub status: SharedGateway,
    pub notify: NotifyFn,
    /// Attente du serveur au démarrage avant de répondre « indisponible ».
    pub upstream_wait: Duration,
}

/// Passerelle en écoute ; s'arrête avec [`Gateway::stop`] (ou à sa destruction).
pub struct Gateway {
    port: u16,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    status: SharedGateway,
    notify: NotifyFn,
}

impl Gateway {
    /// Ouvre le port et commence à relayer. Erreur (message en français) si le port est pris.
    pub fn start(cfg: Config) -> Result<Gateway, String> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, cfg.port)).map_err(|e| {
            let msg = if e.kind() == io::ErrorKind::AddrInUse {
                format!("Le port {} est déjà utilisé : choisissez-en un autre.", cfg.port)
            } else {
                format!("Impossible d'écouter sur le port {} : {e}", cfg.port)
            };
            set(&cfg.status, &cfg.notify, |s| {
                s.state = GatewayState::Error(msg.clone());
                s.port = cfg.port;
            });
            msg
        })?;
        let port = listener.local_addr().map(|a| a.port()).unwrap_or(cfg.port);
        listener.set_nonblocking(true).map_err(|e| e.to_string())?;
        set(&cfg.status, &cfg.notify, |s| {
            s.state = GatewayState::Listening;
            s.port = port;
        });
        let stop = Arc::new(AtomicBool::new(false));
        let shared = Arc::new(Shared {
            port,
            upstream: cfg.upstream,
            status: cfg.status.clone(),
            notify: cfg.notify.clone(),
            stop: stop.clone(),
            upstream_wait: cfg.upstream_wait,
            sessions: Mutex::new(HashMap::new()),
            seq: AtomicU64::new(0),
        });
        let thread = thread::Builder::new()
            .name("hector-mcp-gateway".into())
            .spawn(move || accept_loop(listener, shared))
            .map_err(|e| e.to_string())?;
        Ok(Gateway { port, stop, thread: Some(thread), status: cfg.status, notify: cfg.notify })
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    /// Ferme le port (les échanges en cours se terminent seuls).
    pub fn stop(mut self) {
        self.shutdown();
    }

    fn shutdown(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        set(&self.status, &self.notify, |s| s.state = GatewayState::Off);
    }
}

impl Drop for Gateway {
    fn drop(&mut self) {
        if self.thread.is_some() {
            self.shutdown();
        }
    }
}

/// Met à jour l'état partagé puis réveille l'interface.
fn set(status: &SharedGateway, notify: &NotifyFn, f: impl FnOnce(&mut hector_core::gateway::GatewayStatus)) {
    f(&mut status.lock());
    notify();
}

struct Shared {
    port: u16,
    upstream: UpstreamFn,
    status: SharedGateway,
    notify: NotifyFn,
    stop: Arc<AtomicBool>,
    upstream_wait: Duration,
    /// Session MCP (identifiant donné à `initialize`) → nom de l'agent.
    sessions: Mutex<HashMap<String, String>>,
    seq: AtomicU64,
}

fn accept_loop(listener: TcpListener, shared: Arc<Shared>) {
    while !shared.stop.load(Ordering::SeqCst) {
        match listener.accept() {
            Ok((stream, peer)) => {
                if !peer.ip().is_loopback() {
                    continue;
                }
                let shared = shared.clone();
                let _ = thread::Builder::new().name("hector-mcp-request".into()).spawn(move || {
                    if let Err(e) = handle(stream, &shared) {
                        if !matches!(e.kind(), io::ErrorKind::UnexpectedEof | io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted | io::ErrorKind::BrokenPipe) {
                            eprintln!("[passerelle MCP] {e}");
                        }
                    }
                });
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => thread::sleep(Duration::from_millis(50)),
            Err(_) => thread::sleep(Duration::from_millis(200)),
        }
    }
}

fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or_default()
}

/// Identifiant de session MCP (non prévisible, propre à ce processus).
fn new_session_id(shared: &Shared) -> String {
    let mut h = RandomState::new().build_hasher();
    h.write_u64(shared.seq.fetch_add(1, Ordering::SeqCst));
    h.write_u128(SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or_default());
    let a = h.finish();
    let mut h2 = RandomState::new().build_hasher();
    h2.write_u64(a);
    format!("{a:016x}{:016x}", h2.finish())
}

/// Hôte local (`127.0.0.1`, `localhost`, `[::1]`) au port de la passerelle.
fn local_host(host: &str, port: u16) -> bool {
    let h = host.trim().to_ascii_lowercase();
    // « [::1]:3002 », « 127.0.0.1:3002 », « localhost » (port facultatif).
    let (name, rest) = match h.strip_prefix('[') {
        Some(v6) => match v6.split_once(']') {
            Some((addr, tail)) => (format!("[{addr}]"), tail.to_owned()),
            None => return false,
        },
        None => match h.split_once(':') {
            Some((n, p)) => (n.to_owned(), format!(":{p}")),
            None => (h.clone(), String::new()),
        },
    };
    let port_ok = match rest.strip_prefix(':') {
        Some(p) => p.parse::<u16>().is_ok_and(|p| p == port),
        None => rest.is_empty(),
    };
    port_ok && matches!(name.as_str(), "127.0.0.1" | "localhost" | "[::1]")
}

/// Origine absente, « null » ou locale.
fn local_origin(origin: Option<&str>) -> bool {
    let Some(o) = origin.map(str::trim) else { return true };
    if o.is_empty() || o == "null" {
        return true;
    }
    let rest = o.split_once("://").map_or(o, |(_, r)| r);
    let host = rest.split('/').next().unwrap_or("");
    let name = if host.starts_with('[') { host.split(']').next().map(|h| format!("{h}]")).unwrap_or_default() } else { host.split(':').next().unwrap_or("").to_owned() };
    matches!(name.to_ascii_lowercase().as_str(), "127.0.0.1" | "localhost" | "[::1]")
}

fn handle(stream: TcpStream, shared: &Shared) -> io::Result<()> {
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(Duration::from_secs(30)))?;
    stream.set_write_timeout(Some(Duration::from_secs(30)))?;
    let mut writer = stream.try_clone()?;
    let mut reader = BufReader::new(stream.try_clone()?);
    let req = match read_request(&mut reader, &mut writer) {
        Ok(r) => r,
        Err(e) if e.kind() == io::ErrorKind::InvalidData => {
            return respond_json(&mut writer, 400, &[], &jsonrpc_error(Value::Null, -32700, &format!("Requête HTTP invalide : {e}")));
        }
        Err(e) => return Err(e),
    };
    if !req.header("host").is_some_and(|h| local_host(h, shared.port)) {
        return respond_json(&mut writer, 403, &[], &jsonrpc_error(Value::Null, -32000, "Hôte non autorisé : utilisez http://127.0.0.1."));
    }
    if !local_origin(req.header("origin")) {
        return respond_json(&mut writer, 403, &[], &jsonrpc_error(Value::Null, -32000, "Origine non autorisée."));
    }
    let path = req.path.trim_end_matches('/');
    if path.is_empty() && req.method == "GET" {
        return respond_json(&mut writer, 200, &[], &serde_json::json!({ "name": "hector", "description": "Passerelle MCP de l'orchestrateur d'Hector Code (HectorLLM)", "mcp": MCP_PATH }));
    }
    if path != MCP_PATH {
        return respond_json(&mut writer, 404, &[], &jsonrpc_error(Value::Null, -32000, &format!("Route inconnue : utilisez {MCP_PATH}.")));
    }
    match req.method.as_str() {
        "POST" => relay(req, &stream, &mut writer, shared),
        // Fin de session MCP : rien à libérer côté serveur (sans état).
        "DELETE" => {
            if let Some(id) = req.header("mcp-session-id") {
                shared.sessions.lock().remove(id);
            }
            respond(&mut writer, 200, &[], b"")
        }
        // Pas de flux SSE ouvert par le serveur : le client MCP s'en passe (spécification).
        "GET" => respond_json(&mut writer, 405, &[("Allow", "POST, DELETE".into())], &jsonrpc_error(Value::Null, -32000, "Méthode non autorisée : pas de flux SSE, utilisez POST.")),
        _ => respond_json(&mut writer, 405, &[("Allow", "POST, DELETE".into())], &jsonrpc_error(Value::Null, -32000, "Méthode non autorisée.")),
    }
}

/// Nom de l'agent (sans version) d'après `clientInfo`.
fn client_name(info: &Value) -> (String, String) {
    let name = info.get("name").and_then(Value::as_str).unwrap_or_default();
    let version = info.get("version").and_then(Value::as_str).unwrap_or_default();
    let friendly = friendly_client(name);
    let shown = if version.is_empty() { friendly.clone() } else { format!("{friendly} {version}") };
    (friendly, shown)
}

/// Observe une requête JSON-RPC (agent, outil) et complète l'auteur de `send_message`.
/// Renvoie le corps à relayer (modifié ou non) et vrai si c'est un `initialize`.
fn inspect(body: &[u8], session: Option<&str>, shared: &Shared) -> (Vec<u8>, bool, Option<String>) {
    let Ok(mut msg) = serde_json::from_slice::<Value>(body) else { return (body.to_vec(), false, None) };
    let Some(obj) = msg.as_object_mut() else { return (body.to_vec(), false, None) };
    let method = obj.get("method").and_then(Value::as_str).unwrap_or_default().to_owned();
    if method == "initialize" {
        let info = obj.get("params").and_then(|p| p.get("clientInfo")).cloned().unwrap_or(Value::Null);
        let (author, shown) = client_name(&info);
        set(&shared.status, &shared.notify, |s| s.client = Some(shown));
        return (body.to_vec(), true, Some(author));
    }
    if method != "tools/call" {
        return (body.to_vec(), false, None);
    }
    let tool = obj.get("params").and_then(|p| p.get("name")).and_then(Value::as_str).unwrap_or_default().to_owned();
    set(&shared.status, &shared.notify, |s| s.last_tool = Some(tool.clone()));
    if tool != "send_message" {
        return (body.to_vec(), false, None);
    }
    let author = session.and_then(|id| shared.sessions.lock().get(id).cloned()).or_else(|| {
        shared.status.lock().client.as_deref().map(|c| friendly_client(c.split(' ').next().unwrap_or(c)))
    });
    let Some(author) = author else { return (body.to_vec(), false, None) };
    let Some(args) = obj.get_mut("params").and_then(|p| p.get_mut("arguments")).and_then(Value::as_object_mut) else {
        return (body.to_vec(), false, None);
    };
    let missing = args.get("author").and_then(Value::as_str).is_none_or(|a| a.trim().is_empty());
    if !missing {
        return (body.to_vec(), false, None);
    }
    args.insert("author".into(), Value::String(author));
    (serde_json::to_vec(&msg).unwrap_or_else(|_| body.to_vec()), false, None)
}

/// Identifiant JSON-RPC d'un corps (pour une erreur), null sinon.
fn request_id(body: &[u8]) -> Value {
    serde_json::from_slice::<Value>(body).ok().and_then(|v| v.get("id").cloned()).unwrap_or(Value::Null)
}

/// L'agent est-il encore connecté ? (lecture non bloquante : 0 octet = fermé)
fn peer_alive(stream: &TcpStream) -> bool {
    if stream.set_nonblocking(true).is_err() {
        return false;
    }
    let mut b = [0u8; 1];
    let alive = match stream.peek(&mut b) {
        Ok(0) => false,
        Ok(_) => true,
        Err(e) => e.kind() == io::ErrorKind::WouldBlock,
    };
    let _ = stream.set_nonblocking(false);
    alive
}

/// Socket du serveur lue par tranches : abandon si la passerelle s'arrête, si l'agent se
/// déconnecte (fermer la connexion interrompt l'attente côté serveur) ou après le délai maximal.
struct Watched<'a> {
    stream: TcpStream,
    peer: &'a TcpStream,
    stop: &'a AtomicBool,
    started: Instant,
}

impl Read for Watched<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            match self.stream.read(buf) {
                Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => {
                    if self.stop.load(Ordering::SeqCst) {
                        return Err(io::Error::new(io::ErrorKind::ConnectionAborted, "passerelle arrêtée"));
                    }
                    if !peer_alive(self.peer) {
                        return Err(io::Error::new(io::ErrorKind::ConnectionAborted, "agent déconnecté"));
                    }
                    if self.started.elapsed() > MAX_UPSTREAM_WAIT {
                        return Err(io::Error::new(io::ErrorKind::TimedOut, "aucune réponse du serveur dans le délai"));
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                other => return other,
            }
        }
    }
}

/// Attend l'adresse du serveur (il peut encore démarrer).
fn wait_upstream(shared: &Shared) -> Option<SocketAddr> {
    let start = Instant::now();
    loop {
        if let Some(addr) = (shared.upstream)() {
            return Some(addr);
        }
        if start.elapsed() >= shared.upstream_wait || shared.stop.load(Ordering::SeqCst) {
            return None;
        }
        thread::sleep(Duration::from_millis(200));
    }
}

fn relay(req: HttpRequest, peer: &TcpStream, writer: &mut TcpStream, shared: &Shared) -> io::Result<()> {
    let session = req.header("mcp-session-id").map(str::to_owned);
    let (body, is_init, author) = inspect(&req.body, session.as_deref(), shared);
    set(&shared.status, &shared.notify, |s| {
        s.requests += 1;
        s.last_activity_ms = Some(now_ms());
    });
    let Some(addr) = wait_upstream(shared) else {
        return respond_json(writer, 503, &[], &jsonrpc_error(request_id(&req.body), -32000, "HectorLLM démarre encore (serveur local indisponible) : réessayez dans quelques secondes."));
    };
    // En-têtes du serveur MCP : Accept doit couvrir JSON et SSE (Streamable HTTP).
    let accept = req.header("accept").filter(|a| a.contains("application/json") && a.contains("text/event-stream")).unwrap_or("application/json, text/event-stream");
    let mut head = format!(
        "POST {UPSTREAM_PATH} HTTP/1.1\r\nHost: {addr}\r\nAccept: {accept}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\nUser-Agent: HectorLLM-gateway\r\n",
        body.len()
    );
    if let Some(v) = req.header("mcp-protocol-version") {
        head.push_str(&format!("MCP-Protocol-Version: {v}\r\n"));
    }
    head.push_str("\r\n");
    let upstream = match TcpStream::connect_timeout(&addr, Duration::from_secs(3)) {
        Ok(s) => s,
        Err(e) => return respond_json(writer, 502, &[], &jsonrpc_error(request_id(&req.body), -32000, &format!("Serveur local injoignable : {e}"))),
    };
    upstream.set_nodelay(true)?;
    upstream.set_write_timeout(Some(Duration::from_secs(30)))?;
    upstream.set_read_timeout(Some(POLL))?;
    {
        let mut w = &upstream;
        w.write_all(head.as_bytes())?;
        w.write_all(&body)?;
        w.flush()?;
    }
    // Lecture longue : plus de délai côté agent pendant l'attente d'un tour.
    let _ = writer.set_write_timeout(Some(Duration::from_secs(60)));
    let watched = Watched { stream: upstream, peer, stop: &shared.stop, started: Instant::now() };
    let mut resp = match read_response(watched, "POST") {
        Ok(r) => r,
        Err(e) if e.kind() == io::ErrorKind::ConnectionAborted => return Ok(()),
        Err(e) => return respond_json(writer, 502, &[], &jsonrpc_error(request_id(&req.body), -32000, &format!("Réponse du serveur local illisible : {e}"))),
    };
    let content_type = find(&resp.headers, "content-type").unwrap_or("application/json").to_owned();
    let mut extra: Vec<(&str, String)> = vec![("Content-Type", content_type.clone())];
    if is_init && resp.status == 200 {
        let id = new_session_id(shared);
        if let Some(a) = author {
            let mut sessions = shared.sessions.lock();
            if sessions.len() >= 64 {
                sessions.clear();
            }
            sessions.insert(id.clone(), a);
        }
        extra.push(("Mcp-Session-Id", id));
    }
    if content_type.to_ascii_lowercase().starts_with("text/event-stream") {
        // Flux SSE : relayé au fil de l'eau, fermeture = fin.
        let mut head = format!("HTTP/1.1 {} OK\r\n", resp.status);
        for (k, v) in &extra {
            head.push_str(&format!("{k}: {v}\r\n"));
        }
        head.push_str("Cache-Control: no-cache\r\nConnection: close\r\n\r\n");
        writer.write_all(head.as_bytes())?;
        let mut buf = [0u8; 16 * 1024];
        loop {
            match resp.body.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    writer.write_all(&buf[..n])?;
                    writer.flush()?;
                }
                Err(_) => break,
            }
        }
        return Ok(());
    }
    let mut out = Vec::new();
    match read_body_all(&mut resp.body, &mut out) {
        Ok(()) => respond(writer, resp.status, &extra, &out),
        Err(e) if e.kind() == io::ErrorKind::ConnectionAborted => Ok(()),
        Err(e) => respond_json(writer, 502, &[], &jsonrpc_error(request_id(&req.body), -32000, &format!("Réponse du serveur local interrompue : {e}"))),
    }
}

fn read_body_all<R: Read>(body: &mut BodyReader<R>, out: &mut Vec<u8>) -> io::Result<()> {
    body.read_to_end(out).map(|_| ())
}

#[cfg(test)]
mod tests;
