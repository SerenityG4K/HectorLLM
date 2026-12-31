//! Tests de la passerelle avec un faux serveur Hector (TcpListener) qui enregistre ce qu'il
//! reçoit et répond comme le serveur MCP sans état.

use super::*;
use std::io::Read;
use std::sync::mpsc;

/// Requête reçue par le faux serveur.
#[derive(Debug, Clone)]
struct Seen {
    path: String,
    headers: Vec<(String, String)>,
    body: Value,
}

/// Faux serveur : répond `reply(body)` (statut, corps JSON ou vide) ; `hold` retient la réponse.
fn fake_upstream(reply: impl Fn(&Value) -> (u16, Option<Value>) + Send + Sync + 'static, hold: Option<mpsc::Receiver<()>>) -> (SocketAddr, mpsc::Receiver<Seen>, mpsc::Receiver<bool>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, rx) = mpsc::channel();
    let (closed_tx, closed_rx) = mpsc::channel();
    let hold = Arc::new(Mutex::new(hold));
    let reply = Arc::new(reply);
    thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { break };
            let (tx, closed_tx, hold, reply) = (tx.clone(), closed_tx.clone(), hold.clone(), reply.clone());
            thread::spawn(move || {
                let mut w = stream.try_clone().unwrap();
                let mut r = BufReader::new(stream.try_clone().unwrap());
                let req = http::read_request(&mut r, &mut w).unwrap();
                let body: Value = serde_json::from_slice(&req.body).unwrap_or(Value::Null);
                let _ = tx.send(Seen { path: req.path.clone(), headers: req.headers.clone(), body: body.clone() });
                if let Some(h) = hold.lock().take() {
                    // Attend la fin du test ou la fermeture par la passerelle.
                    stream.set_read_timeout(Some(Duration::from_millis(100))).unwrap();
                    let mut b = [0u8; 1];
                    loop {
                        if h.try_recv().is_ok() {
                            break;
                        }
                        match (&stream).read(&mut b) {
                            Ok(0) => {
                                let _ = closed_tx.send(true);
                                return;
                            }
                            _ => {}
                        }
                    }
                }
                let (status, json) = reply(&body);
                match json {
                    Some(v) => http::respond_json(&mut w, status, &[], &v).unwrap(),
                    None => http::respond(&mut w, status, &[], b"").unwrap(),
                }
            });
        }
    });
    (addr, rx, closed_rx)
}

fn ok_result(body: &Value) -> (u16, Option<Value>) {
    if body.get("id").is_none() {
        return (202, None);
    }
    (200, Some(serde_json::json!({ "jsonrpc": "2.0", "id": body["id"], "result": { "echo": body } })))
}

fn start(upstream: Option<SocketAddr>, wait: Duration) -> (Gateway, SharedGateway) {
    let status: SharedGateway = Default::default();
    let cfg = Config {
        port: 0,
        upstream: Arc::new(move || upstream),
        status: status.clone(),
        notify: Arc::new(|| {}),
        upstream_wait: wait,
    };
    (Gateway::start(cfg).unwrap(), status)
}

/// Requête HTTP brute à la passerelle ; renvoie (statut, en-têtes, corps).
fn call(port: u16, method: &str, host: &str, extra: &[(&str, &str)], body: &str) -> (u16, Vec<(String, String)>, String) {
    let s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    let mut head = format!("{method} /mcp HTTP/1.1\r\nHost: {host}\r\nContent-Type: application/json\r\nAccept: application/json, text/event-stream\r\nContent-Length: {}\r\n", body.len());
    for (k, v) in extra {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    head.push_str("\r\n");
    (&s).write_all(head.as_bytes()).unwrap();
    (&s).write_all(body.as_bytes()).unwrap();
    let mut resp = http::read_response(&s, method).unwrap();
    let mut out = String::new();
    resp.body.read_to_string(&mut out).unwrap();
    (resp.status, resp.headers, out)
}

fn host(g: &Gateway) -> String {
    format!("127.0.0.1:{}", g.port())
}

#[test]
fn relays_initialize_and_signs_send_message_with_the_agent_name() {
    let (addr, seen, _) = fake_upstream(ok_result, None);
    let (g, status) = start(Some(addr), Duration::from_secs(1));
    assert_eq!(status.lock().state, GatewayState::Listening);
    let init = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"claude-code","version":"2.1.4"}}}"#;
    let (st, headers, body) = call(g.port(), "POST", &host(&g), &[("MCP-Protocol-Version", "2025-06-18")], init);
    assert_eq!(st, 200);
    let session = find(&headers, "mcp-session-id").expect("identifiant de session").to_owned();
    assert_eq!(session.len(), 32);
    assert!(body.contains("\"echo\""));
    let s = seen.recv().unwrap();
    assert_eq!(s.path, UPSTREAM_PATH);
    assert_eq!(find(&s.headers, "mcp-protocol-version"), Some("2025-06-18"));
    assert!(find(&s.headers, "accept").unwrap().contains("text/event-stream"));
    assert_eq!(status.lock().client.as_deref(), Some("Claude Code 2.1.4"));

    // send_message sans auteur : signé « Claude Code » ; avec auteur : inchangé.
    let call_msg = r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"send_message","arguments":{"session_id":"s1","text":"Bonjour"}}}"#;
    call(g.port(), "POST", &host(&g), &[("Mcp-Session-Id", &session)], call_msg);
    let s = seen.recv().unwrap();
    assert_eq!(s.body["params"]["arguments"]["author"], "Claude Code");
    assert!(find(&s.headers, "mcp-session-id").is_none(), "le serveur est sans état : pas d'identifiant relayé");
    let own = r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"send_message","arguments":{"session_id":"s1","text":"x","author":"Superviseur"}}}"#;
    call(g.port(), "POST", &host(&g), &[("Mcp-Session-Id", &session)], own);
    assert_eq!(seen.recv().unwrap().body["params"]["arguments"]["author"], "Superviseur");
    let st = status.lock().clone();
    assert_eq!(st.requests, 3);
    assert_eq!(st.last_tool.as_deref(), Some("send_message"));
    assert!(st.last_activity_ms.is_some());

    // Notification : 202 sans corps.
    let (st, _, body) = call(g.port(), "POST", &host(&g), &[], r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#);
    assert_eq!((st, body.as_str()), (202, ""));
    g.stop();
    assert_eq!(status.lock().state, GatewayState::Off);
}

#[test]
fn rejects_foreign_hosts_origins_routes_and_methods() {
    let (addr, _, _) = fake_upstream(ok_result, None);
    let (g, _) = start(Some(addr), Duration::from_secs(1));
    let body = r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#;
    assert_eq!(call(g.port(), "POST", "evil.example:80", &[], body).0, 403, "rebond DNS");
    for origin in ["https://evil.example", "http://localhost:5173", "null", ""] {
        assert_eq!(call(g.port(), "POST", &host(&g), &[("Origin", origin)], body).0, 403, "page web : « {origin} »");
    }
    assert_eq!(call(g.port(), "POST", &host(&g), &[("Sec-Fetch-Site", "cross-site")], body).0, 403);
    assert_eq!(call(g.port(), "POST", &format!("localhost:{}", g.port()), &[], body).0, 200);
    assert_eq!(call(g.port(), "GET", &host(&g), &[], "").0, 405);
    assert_eq!(call(g.port(), "DELETE", &host(&g), &[], "").0, 200);
    let s = TcpStream::connect(("127.0.0.1", g.port())).unwrap();
    (&s).write_all(format!("GET /autre HTTP/1.1\r\nHost: {}\r\n\r\n", host(&g)).as_bytes()).unwrap();
    assert_eq!(http::read_response(&s, "GET").unwrap().status, 404);
    assert!(local_host("[::1]:3002", 3002) && local_host("localhost", 3002) && !local_host("127.0.0.1:3003", 3002) && !local_host("127.0.0.1.evil.com:3002", 3002));
}

#[test]
fn waits_for_a_starting_server_then_answers_unavailable() {
    // Serveur qui « démarre » au bout de 300 ms.
    let (addr, seen, _) = fake_upstream(ok_result, None);
    let ready = Arc::new(AtomicBool::new(false));
    let r2 = ready.clone();
    let status: SharedGateway = Default::default();
    let g = Gateway::start(Config {
        port: 0,
        upstream: Arc::new(move || r2.load(Ordering::SeqCst).then_some(addr)),
        status,
        notify: Arc::new(|| {}),
        upstream_wait: Duration::from_secs(5),
    })
    .unwrap();
    let r3 = ready.clone();
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(300));
        r3.store(true, Ordering::SeqCst);
    });
    let t = Instant::now();
    let (st, _, _) = call(g.port(), "POST", &host(&g), &[], r#"{"jsonrpc":"2.0","id":7,"method":"ping"}"#);
    assert_eq!(st, 200);
    assert!(t.elapsed() >= Duration::from_millis(250));
    assert!(seen.recv().is_ok());

    let (g2, _) = start(None, Duration::from_millis(300));
    let (st, _, body) = call(g2.port(), "POST", &host(&g2), &[], r#"{"jsonrpc":"2.0","id":8,"method":"ping"}"#);
    assert_eq!(st, 503);
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["id"], 8);
    assert!(v["error"]["message"].as_str().unwrap().contains("démarre"));
}

#[test]
fn a_disconnected_agent_closes_the_upstream_request() {
    let (hold_tx, hold_rx) = mpsc::channel();
    let (addr, seen, closed) = fake_upstream(ok_result, Some(hold_rx));
    let (g, _) = start(Some(addr), Duration::from_secs(1));
    let s = TcpStream::connect(("127.0.0.1", g.port())).unwrap();
    let body = r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"wait_for_turn","arguments":{"session_id":"s"}}}"#;
    (&s).write_all(format!("POST /mcp HTTP/1.1\r\nHost: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}", host(&g), body.len()).as_bytes()).unwrap();
    seen.recv().unwrap();
    drop(s);
    // La passerelle s'en aperçoit (≤ POLL) et ferme sa connexion au serveur.
    assert_eq!(closed.recv_timeout(Duration::from_secs(5)), Ok(true));
    drop(hold_tx);
}

#[test]
fn second_gateway_on_a_busy_port_reports_the_error() {
    let (addr, _, _) = fake_upstream(ok_result, None);
    let (g, _) = start(Some(addr), Duration::from_secs(1));
    let status: SharedGateway = Default::default();
    let err = Gateway::start(Config { port: g.port(), upstream: Arc::new(move || Some(addr)), status: status.clone(), notify: Arc::new(|| {}), upstream_wait: Duration::from_secs(1) })
        .err()
        .unwrap();
    assert!(err.contains("déjà utilisé"), "{err}");
    assert!(matches!(status.lock().state, GatewayState::Error(_)));
}

#[test]
fn stdio_bridge_relays_lines_and_keeps_the_session() {
    let (addr, seen, _) = fake_upstream(ok_result, None);
    let (g, _) = start(Some(addr), Duration::from_secs(1));
    let input = concat!(
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"clientInfo":{"name":"codex-mcp-client","version":"0.9"}}}"#,
        "\n",
        "\n",
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
        "\n",
        "pas du json\n",
    );
    let out = SharedBuf::default();
    stdio::run(io::Cursor::new(input.as_bytes()), out.clone(), stdio::Bridge { port: g.port(), launch: None, wait: Duration::from_millis(100) });
    // Les réponses arrivent depuis des fils : attente courte.
    let deadline = Instant::now() + Duration::from_secs(5);
    while out.lines().len() < 2 && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(20));
    }
    let lines = out.lines();
    assert!(lines.iter().any(|l| l.contains("\"id\":1") && l.contains("echo")), "{lines:?}");
    assert!(lines.iter().any(|l| l.contains("-32700")), "{lines:?}");
    // Chaque ligne part sur son propre fil : l'ordre d'arrivée chez le serveur peut varier.
    let methods: Vec<Value> = (0..2).filter_map(|_| seen.recv_timeout(Duration::from_secs(5)).ok()).map(|r| r.body["method"].clone()).collect();
    assert!(methods.contains(&Value::from("initialize")), "{methods:?}");

    // Passerelle absente, pas de lancement : erreur JSON-RPC claire pour une requête.
    let out2 = SharedBuf::default();
    stdio::run(io::Cursor::new(&b"{\"jsonrpc\":\"2.0\",\"id\":5,\"method\":\"ping\"}\n"[..]), out2.clone(), stdio::Bridge { port: 1, launch: None, wait: Duration::from_millis(50) });
    let deadline = Instant::now() + Duration::from_secs(10);
    while out2.lines().is_empty() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(20));
    }
    assert!(out2.lines()[0].contains("mode orchestrateur"), "{:?}", out2.lines());
}

/// Sortie partagée (écrite depuis plusieurs fils).
#[derive(Clone, Default)]
struct SharedBuf(Arc<Mutex<Vec<u8>>>);

impl SharedBuf {
    fn lines(&self) -> Vec<String> {
        String::from_utf8_lossy(&self.0.lock()).lines().map(str::to_owned).collect()
    }
}

impl Write for SharedBuf {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.lock().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

