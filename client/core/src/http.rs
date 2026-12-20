//! Client HTTP/1.1 minimal pour le serveur local (127.0.0.1 uniquement).
//!
//! Pourquoi pas une bibliothèque : un flux SSE doit pouvoir être coupé *tout de
//! suite* depuis le fil d'interface (bouton « Arrêter »), même quand le modèle ne
//! produit encore rien. La socket est lue par tranches de [`POLL`] : entre deux
//! attentes, on vérifie le jeton [`Cancel`] ; s'il est levé, la connexion est
//! fermée, ce qui signale au serveur l'abandon du tour. (Sous Windows, fermer une
//! socket depuis un autre fil ne débloque pas une lecture en cours.) Le serveur
//! est local et parle un HTTP simple (corps `Content-Length` ou `chunked`).

use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
/// Intervalle de vérification de l'annulation pendant une lecture.
const POLL: Duration = Duration::from_millis(100);
const MAX_HEADER_LINE: usize = 64 * 1024;

/// Jeton d'annulation partagé entre le fil d'interface et un fil de travail.
#[derive(Clone, Default)]
pub struct Cancel {
    inner: Arc<CancelInner>,
}

#[derive(Default)]
struct CancelInner {
    cancelled: AtomicBool,
}

impl Cancel {
    pub fn new() -> Self {
        Self::default()
    }

    /// Annule : la requête en cours (ou la prochaine) échoue en moins de [`POLL`].
    pub fn cancel(&self) {
        self.inner.cancelled.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.inner.cancelled.load(Ordering::SeqCst)
    }
}

fn cancelled_error() -> io::Error {
    io::Error::new(io::ErrorKind::ConnectionAborted, "annulé")
}

/// Socket lue par tranches courtes : vérifie l'annulation et le délai de silence.
struct Conn {
    stream: TcpStream,
    cancel: Option<Cancel>,
    idle_timeout: Option<Duration>,
}

impl Read for Conn {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let start = Instant::now();
        loop {
            if self.cancel.as_ref().is_some_and(Cancel::is_cancelled) {
                return Err(cancelled_error());
            }
            match self.stream.read(buf) {
                Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => {
                    if self.idle_timeout.is_some_and(|t| start.elapsed() >= t) {
                        return Err(io::Error::new(io::ErrorKind::TimedOut, "aucune donnée reçue dans le délai"));
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                other => return other,
            }
        }
    }
}

/// Requête à envoyer.
pub struct Request<'a> {
    pub method: &'a str,
    pub path: &'a str,
    pub body: Option<&'a [u8]>,
    pub accept: &'a str,
    /// Délai maximal sans aucun octet reçu (`None` : illimité).
    pub idle_timeout: Option<Duration>,
    pub cancel: Option<&'a Cancel>,
}

/// Réponse : statut et corps lisible au fil de l'eau.
pub struct Response {
    pub status: u16,
    body: Body,
}

impl Response {
    /// Lit tout le corps (réponses REST).
    pub fn read_all(mut self) -> io::Result<Vec<u8>> {
        let mut out = Vec::new();
        self.body.read_to_end(&mut out)?;
        Ok(out)
    }
}

impl Read for Response {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.body.read(buf)
    }
}

/// Envoie la requête (corps JSON) et lit l'en-tête de la réponse.
pub fn send(addr: SocketAddr, req: &Request<'_>) -> io::Result<Response> {
    send_typed(addr, req, "application/json")
}

/// Envoie la requête avec le type de contenu donné pour son corps (octets d'un fichier joint…).
pub fn send_typed(addr: SocketAddr, req: &Request<'_>, content_type: &str) -> io::Result<Response> {
    if req.cancel.is_some_and(Cancel::is_cancelled) {
        return Err(cancelled_error());
    }
    let stream = TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT)?;
    stream.set_nodelay(true)?;
    stream.set_read_timeout(Some(POLL))?;
    stream.set_write_timeout(Some(Duration::from_secs(30)))?;

    let mut head = format!(
        "{} {} HTTP/1.1\r\nHost: {}\r\nAccept: {}\r\nConnection: close\r\nUser-Agent: HectorLLM\r\n",
        req.method, req.path, addr, req.accept
    );
    if let Some(body) = req.body {
        head.push_str(&format!("Content-Type: {content_type}\r\n"));
        head.push_str(&format!("Content-Length: {}\r\n", body.len()));
    } else if matches!(req.method, "POST" | "PUT" | "PATCH") {
        head.push_str("Content-Length: 0\r\n");
    }
    head.push_str("\r\n");

    let mut writer = &stream;
    writer.write_all(head.as_bytes())?;
    if let Some(body) = req.body {
        writer.write_all(body)?;
    }
    writer.flush()?;

    let conn = Conn { stream, cancel: req.cancel.cloned(), idle_timeout: req.idle_timeout };
    let mut reader = BufReader::with_capacity(16 * 1024, conn);
    let status_line = read_line(&mut reader)?;
    let status = parse_status(&status_line)?;
    let mut headers = Vec::new();
    loop {
        let line = read_line(&mut reader)?;
        if line.is_empty() {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            headers.push((k.trim().to_owned(), v.trim().to_owned()));
        }
    }

    let find = |name: &str| headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.clone());
    let chunked = find("transfer-encoding").is_some_and(|v| v.to_ascii_lowercase().contains("chunked"));
    let length = find("content-length").and_then(|v| v.parse::<u64>().ok());
    let no_body = req.method == "HEAD" || status == 204 || status == 304 || (100..200).contains(&status);
    let body = if no_body {
        Body::Fixed { reader, remaining: 0 }
    } else if chunked {
        Body::Chunked { reader, remaining: 0, done: false }
    } else if let Some(n) = length {
        Body::Fixed { reader, remaining: n }
    } else {
        Body::UntilClose { reader }
    };
    Ok(Response { status, body })
}

fn read_line(reader: &mut BufReader<Conn>) -> io::Result<String> {
    let mut buf = Vec::new();
    let n = reader.by_ref().take(MAX_HEADER_LINE as u64).read_until(b'\n', &mut buf)?;
    if n == 0 {
        return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "connexion fermée"));
    }
    while matches!(buf.last(), Some(b'\n' | b'\r')) {
        buf.pop();
    }
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

fn parse_status(line: &str) -> io::Result<u16> {
    let mut parts = line.split_whitespace();
    let proto = parts.next().unwrap_or_default();
    let code = parts.next().and_then(|c| c.parse::<u16>().ok());
    match code {
        Some(c) if proto.starts_with("HTTP/") => Ok(c),
        _ => Err(io::Error::new(io::ErrorKind::InvalidData, format!("réponse HTTP invalide : {line:?}"))),
    }
}

enum Body {
    Fixed { reader: BufReader<Conn>, remaining: u64 },
    Chunked { reader: BufReader<Conn>, remaining: u64, done: bool },
    UntilClose { reader: BufReader<Conn> },
}

impl Read for Body {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Body::Fixed { reader, remaining } => {
                if *remaining == 0 || buf.is_empty() {
                    return Ok(0);
                }
                let max = (*remaining).min(buf.len() as u64) as usize;
                let n = reader.read(&mut buf[..max])?;
                if n == 0 {
                    return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "corps tronqué"));
                }
                *remaining -= n as u64;
                Ok(n)
            }
            Body::Chunked { reader, remaining, done } => {
                if *done || buf.is_empty() {
                    return Ok(0);
                }
                if *remaining == 0 {
                    let line = read_line(reader)?;
                    let size_text = line.split(';').next().unwrap_or("").trim();
                    let size = u64::from_str_radix(size_text, 16)
                        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, format!("bloc chunked invalide : {line:?}")))?;
                    if size == 0 {
                        // Fin : en-têtes de fin éventuels jusqu'à la ligne vide.
                        loop {
                            match read_line(reader) {
                                Ok(l) if !l.is_empty() => continue,
                                _ => break,
                            }
                        }
                        *done = true;
                        return Ok(0);
                    }
                    *remaining = size;
                }
                let max = (*remaining).min(buf.len() as u64) as usize;
                let n = reader.read(&mut buf[..max])?;
                if n == 0 {
                    return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "flux interrompu"));
                }
                *remaining -= n as u64;
                if *remaining == 0 {
                    // CRLF qui termine le bloc.
                    let _ = read_line(reader);
                }
                Ok(n)
            }
            Body::UntilClose { reader } => reader.read(buf),
        }
    }
}

/// Encode une composante d'URL comme `encodeURIComponent`.
pub fn enc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::thread;

    fn serve_once(reply: &'static [u8]) -> SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut buf = [0u8; 4096];
            let _ = s.read(&mut buf);
            s.write_all(reply).unwrap();
        });
        addr
    }

    fn get(addr: SocketAddr) -> Response {
        send(addr, &Request { method: "GET", path: "/", body: None, accept: "*/*", idle_timeout: Some(Duration::from_secs(5)), cancel: None })
            .unwrap()
    }

    #[test]
    fn reads_content_length_body() {
        let addr = serve_once(b"HTTP/1.1 200 OK\r\nContent-Length: 11\r\n\r\n{\"ok\":true}");
        let r = get(addr);
        assert_eq!(r.status, 200);
        assert_eq!(r.read_all().unwrap(), b"{\"ok\":true}");
    }

    #[test]
    fn reads_chunked_body_across_chunks() {
        let addr = serve_once(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4\r\n\xc3\xa9t\xc3\r\n3\r\n\xa9 !\r\n0\r\n\r\n");
        let r = get(addr);
        assert_eq!(String::from_utf8(r.read_all().unwrap()).unwrap(), "été !");
    }

    #[test]
    fn no_body_for_204() {
        let addr = serve_once(b"HTTP/1.1 204 No Content\r\n\r\n");
        let r = get(addr);
        assert_eq!(r.status, 204);
        assert!(r.read_all().unwrap().is_empty());
    }

    #[test]
    fn cancel_unblocks_a_silent_stream() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut buf = [0u8; 4096];
            let _ = s.read(&mut buf);
            s.write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n").unwrap();
            thread::sleep(Duration::from_secs(10));
        });
        let cancel = Cancel::new();
        let mut r = send(addr, &Request { method: "GET", path: "/", body: None, accept: "*/*", idle_timeout: None, cancel: Some(&cancel) })
            .unwrap();
        let c2 = cancel.clone();
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(100));
            c2.cancel();
        });
        let start = std::time::Instant::now();
        let mut buf = [0u8; 16];
        let _ = r.read(&mut buf);
        assert!(start.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn encodes_like_encode_uri_component() {
        assert_eq!(enc("a b/é?&"), "a%20b%2F%C3%A9%3F%26");
        assert_eq!(enc("C:\\x"), "C%3A%5Cx");
    }
}
