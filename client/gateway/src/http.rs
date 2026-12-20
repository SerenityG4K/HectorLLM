//! HTTP/1.1 minimal de la passerelle : lecture d'une requête entrante, écriture d'une
//! réponse, lecture d'une réponse du serveur (corps `Content-Length`, `chunked` ou jusqu'à la
//! fermeture). Toutes les connexions sont locales et fermées après chaque échange.

use std::io::{self, BufRead, BufReader, Read, Write};

/// Taille maximale d'un corps (une demande MCP avec images reste bien en deçà).
pub const MAX_BODY: usize = 64 * 1024 * 1024;
const MAX_LINE: usize = 64 * 1024;
const MAX_HEADERS: usize = 100;

/// Requête reçue.
#[derive(Debug, Default)]
pub struct HttpRequest {
    pub method: String,
    pub path: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl HttpRequest {
    pub fn header(&self, name: &str) -> Option<&str> {
        find(&self.headers, name)
    }
}

/// En-tête par nom (insensible à la casse).
pub fn find<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
}

fn invalid(msg: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.into())
}

/// Ligne terminée par CRLF (ou LF), sans son terminateur. Erreur à la fin du flux.
pub fn read_line<R: BufRead>(r: &mut R) -> io::Result<String> {
    let mut buf = Vec::new();
    let n = r.by_ref().take(MAX_LINE as u64).read_until(b'\n', &mut buf)?;
    if n == 0 {
        return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "connexion fermée"));
    }
    if !buf.ends_with(b"\n") && n >= MAX_LINE {
        return Err(invalid("ligne d'en-tête trop longue"));
    }
    while matches!(buf.last(), Some(b'\n' | b'\r')) {
        buf.pop();
    }
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

/// En-têtes jusqu'à la ligne vide.
pub fn read_headers<R: BufRead>(r: &mut R) -> io::Result<Vec<(String, String)>> {
    let mut headers = Vec::new();
    loop {
        let line = read_line(r)?;
        if line.is_empty() {
            return Ok(headers);
        }
        if headers.len() >= MAX_HEADERS {
            return Err(invalid("trop d'en-têtes"));
        }
        if let Some((k, v)) = line.split_once(':') {
            headers.push((k.trim().to_owned(), v.trim().to_owned()));
        }
    }
}

/// Corps selon `Transfer-Encoding: chunked` ou `Content-Length` (vide sinon).
pub fn read_body<R: BufRead>(r: &mut R, headers: &[(String, String)]) -> io::Result<Vec<u8>> {
    if find(headers, "transfer-encoding").is_some_and(|v| v.to_ascii_lowercase().contains("chunked")) {
        return read_chunked(r, MAX_BODY);
    }
    let len = match find(headers, "content-length") {
        Some(v) => v.trim().parse::<usize>().map_err(|_| invalid("Content-Length invalide"))?,
        None => 0,
    };
    if len > MAX_BODY {
        return Err(invalid("corps trop volumineux"));
    }
    let mut body = vec![0u8; len];
    r.read_exact(&mut body)?;
    Ok(body)
}

/// Corps `chunked` décodé (au plus `max` octets).
pub fn read_chunked<R: BufRead>(r: &mut R, max: usize) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let line = read_line(r)?;
        let size = usize::from_str_radix(line.split(';').next().unwrap_or("").trim(), 16).map_err(|_| invalid(format!("bloc chunked invalide : {line:?}")))?;
        if size == 0 {
            // En-têtes de fin éventuels jusqu'à la ligne vide.
            while !read_line(r).unwrap_or_default().is_empty() {}
            return Ok(out);
        }
        if out.len() + size > max {
            return Err(invalid("corps trop volumineux"));
        }
        let start = out.len();
        out.resize(start + size, 0);
        r.read_exact(&mut out[start..])?;
        let _ = read_line(r);
    }
}

/// Requête entrante complète. `on_continue` répond à `Expect: 100-continue`.
pub fn read_request<R: BufRead, W: Write>(r: &mut R, w: &mut W) -> io::Result<HttpRequest> {
    let line = read_line(r)?;
    let mut parts = line.split_whitespace();
    let method = parts.next().unwrap_or_default().to_ascii_uppercase();
    let target = parts.next().unwrap_or_default().to_owned();
    let proto = parts.next().unwrap_or_default();
    if method.is_empty() || target.is_empty() || !proto.starts_with("HTTP/1.") {
        return Err(invalid(format!("requête HTTP invalide : {line:?}")));
    }
    let headers = read_headers(r)?;
    if find(&headers, "expect").is_some_and(|v| v.eq_ignore_ascii_case("100-continue")) {
        w.write_all(b"HTTP/1.1 100 Continue\r\n\r\n")?;
        w.flush()?;
    }
    let body = read_body(r, &headers)?;
    // Chemin sans la chaîne de requête.
    let path = target.split('?').next().unwrap_or("").to_owned();
    Ok(HttpRequest { method, path, headers, body })
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        202 => "Accepted",
        204 => "No Content",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        406 => "Not Acceptable",
        413 => "Payload Too Large",
        500 => "Internal Server Error",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        _ => "",
    }
}

/// Réponse complète (corps de longueur connue), connexion fermée ensuite.
pub fn respond<W: Write>(w: &mut W, status: u16, headers: &[(&str, String)], body: &[u8]) -> io::Result<()> {
    let mut head = format!("HTTP/1.1 {status} {}\r\n", reason(status));
    for (k, v) in headers {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    head.push_str(&format!("Content-Length: {}\r\nConnection: close\r\n\r\n", body.len()));
    w.write_all(head.as_bytes())?;
    w.write_all(body)?;
    w.flush()
}

/// Réponse JSON.
pub fn respond_json<W: Write>(w: &mut W, status: u16, extra: &[(&str, String)], value: &serde_json::Value) -> io::Result<()> {
    let body = serde_json::to_vec(value).unwrap_or_default();
    let mut headers = vec![("Content-Type", "application/json".to_owned())];
    headers.extend(extra.iter().map(|(k, v)| (*k, v.clone())));
    respond(w, status, &headers, &body)
}

/// Erreur JSON-RPC (identifiant de la requête, ou null).
pub fn jsonrpc_error(id: serde_json::Value, code: i64, message: &str) -> serde_json::Value {
    serde_json::json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

/// Réponse d'un serveur : statut, en-têtes et lecteur de corps.
pub struct UpstreamResponse<R: Read> {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: BodyReader<R>,
}

/// Corps d'une réponse, décodé.
pub enum BodyReader<R: Read> {
    Fixed { reader: BufReader<R>, remaining: u64 },
    Chunked { reader: BufReader<R>, remaining: u64, done: bool },
    UntilClose { reader: BufReader<R> },
}

impl<R: Read> Read for BodyReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            BodyReader::Fixed { reader, remaining } => {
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
            BodyReader::Chunked { reader, remaining, done } => {
                if *done || buf.is_empty() {
                    return Ok(0);
                }
                if *remaining == 0 {
                    let line = read_line(reader)?;
                    let size = u64::from_str_radix(line.split(';').next().unwrap_or("").trim(), 16).map_err(|_| invalid(format!("bloc chunked invalide : {line:?}")))?;
                    if size == 0 {
                        while !read_line(reader).unwrap_or_default().is_empty() {}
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
                    let _ = read_line(reader);
                }
                Ok(n)
            }
            BodyReader::UntilClose { reader } => reader.read(buf),
        }
    }
}

/// Lit la ligne d'état et les en-têtes d'une réponse.
pub fn read_response<R: Read>(stream: R, method: &str) -> io::Result<UpstreamResponse<R>> {
    let mut reader = BufReader::with_capacity(16 * 1024, stream);
    let line = read_line(&mut reader)?;
    let mut parts = line.split_whitespace();
    let proto = parts.next().unwrap_or_default();
    let status = parts.next().and_then(|c| c.parse::<u16>().ok()).filter(|_| proto.starts_with("HTTP/")).ok_or_else(|| invalid(format!("réponse HTTP invalide : {line:?}")))?;
    let headers = read_headers(&mut reader)?;
    let chunked = find(&headers, "transfer-encoding").is_some_and(|v| v.to_ascii_lowercase().contains("chunked"));
    let length = find(&headers, "content-length").and_then(|v| v.trim().parse::<u64>().ok());
    let no_body = method == "HEAD" || status == 204 || status == 304 || (100..200).contains(&status);
    let body = if no_body {
        BodyReader::Fixed { reader, remaining: 0 }
    } else if chunked {
        BodyReader::Chunked { reader, remaining: 0, done: false }
    } else if let Some(n) = length {
        BodyReader::Fixed { reader, remaining: n }
    } else {
        BodyReader::UntilClose { reader }
    };
    Ok(UpstreamResponse { status, headers, body })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn parses_request_with_length_and_query() {
        let raw = b"POST /mcp?x=1 HTTP/1.1\r\nHost: 127.0.0.1:3002\r\nContent-Length: 7\r\n\r\n{\"a\":1}";
        let mut out = Vec::new();
        let r = read_request(&mut Cursor::new(&raw[..]), &mut out).unwrap();
        assert_eq!((r.method.as_str(), r.path.as_str()), ("POST", "/mcp"));
        assert_eq!(r.header("HOST"), Some("127.0.0.1:3002"));
        assert_eq!(r.body, b"{\"a\":1}");
        assert!(out.is_empty());
    }

    #[test]
    fn parses_chunked_request_and_answers_expect() {
        let raw = b"POST /mcp HTTP/1.1\r\nTransfer-Encoding: chunked\r\nExpect: 100-continue\r\n\r\n3\r\n{\"a\r\n4\r\n\":1}\r\n0\r\n\r\n";
        let mut out = Vec::new();
        let r = read_request(&mut Cursor::new(&raw[..]), &mut out).unwrap();
        assert_eq!(r.body, b"{\"a\":1}");
        assert_eq!(out, b"HTTP/1.1 100 Continue\r\n\r\n");
    }

    #[test]
    fn rejects_oversized_and_garbage() {
        let raw = format!("POST /mcp HTTP/1.1\r\nContent-Length: {}\r\n\r\n", MAX_BODY + 1);
        assert!(read_request(&mut Cursor::new(raw.as_bytes()), &mut Vec::new()).is_err());
        assert!(read_request(&mut Cursor::new(&b"hello\r\n\r\n"[..]), &mut Vec::new()).is_err());
    }

    #[test]
    fn reads_chunked_response() {
        let raw = b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\n\r\n2\r\n{}\r\n0\r\n\r\n";
        let mut r = read_response(Cursor::new(&raw[..]), "POST").unwrap();
        assert_eq!(r.status, 200);
        assert_eq!(find(&r.headers, "content-type"), Some("application/json"));
        let mut body = Vec::new();
        r.body.read_to_end(&mut body).unwrap();
        assert_eq!(body, b"{}");
    }
}
