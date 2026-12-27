//! API du serveur local HectorLLM (REST JSON + flux SSE).
//!
//! Tous les appels sont *bloquants* : ils s'exécutent sur des fils de travail
//! (voir [`crate::task`]), jamais sur le fil d'interface.

use std::io::Read;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use serde::de::DeserializeOwned;
use serde_json::Value;

pub use crate::http::{Cancel, enc};
use crate::http::{self, Request};
use crate::sse::{SseEvent, SseParser};

/// Message affiché quand le serveur ne répond pas.
pub const UNREACHABLE: &str = "Le serveur local d’HectorLLM ne répond pas.";

/// Délai d'une requête REST ordinaire (tests de fournisseurs, listes de modèles…).
const REST_TIMEOUT: Duration = Duration::from_secs(180);

/// Erreur d'API : statut HTTP (0 = réseau), message lisible, corps JSON éventuel.
#[derive(Clone, Debug, PartialEq)]
pub struct ApiError {
    pub status: u16,
    pub message: String,
    pub data: Option<Value>,
}

impl ApiError {
    pub fn network(detail: impl std::fmt::Display) -> Self {
        let _ = detail.to_string();
        ApiError { status: 0, message: UNREACHABLE.to_owned(), data: None }
    }

    pub fn cancelled() -> Self {
        ApiError { status: 0, message: "Annulé.".to_owned(), data: None }
    }

    pub fn is_network(&self) -> bool {
        self.status == 0
    }
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ApiError {}

pub type ApiResult<T> = Result<T, ApiError>;

/// Suite à donner à un flux après un événement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flow {
    Continue,
    Stop,
}

/// Options d'un flux SSE.
#[derive(Clone, Default)]
pub struct StreamOptions {
    pub cancel: Option<Cancel>,
    /// Silence maximal avant d'abandonner (les flux Hector Code ont un keep-alive).
    pub idle_timeout: Option<Duration>,
}

/// Fin d'un flux : terminé normalement, ou arrêté par le rappel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StreamEnd {
    Closed,
    Stopped,
}

/// Client de l'API. Peu coûteux à cloner.
#[derive(Clone)]
pub struct Api {
    inner: Arc<Inner>,
}

struct Inner {
    addr: SocketAddr,
}

impl Api {
    /// Serveur local sur `127.0.0.1:port`.
    pub fn local(port: u16) -> Self {
        Api { inner: Arc::new(Inner { addr: SocketAddr::from((Ipv4Addr::LOCALHOST, port)) }) }
    }

    pub fn port(&self) -> u16 {
        self.inner.addr.port()
    }

    /// Adresse du serveur (relais de la passerelle MCP).
    pub fn addr(&self) -> SocketAddr {
        self.inner.addr
    }

    /// Origine `http://127.0.0.1:port` (liens vers des fichiers servis par le serveur).
    pub fn origin(&self) -> String {
        format!("http://{}", self.inner.addr)
    }

    /// URL absolue d'un chemin du serveur (`/api/...`).
    pub fn url(&self, path: &str) -> String {
        format!("{}{}", self.origin(), path)
    }

    /// Requête JSON. Corps vide ou 204 : `Value::Null`.
    pub fn request(&self, method: &str, path: &str, body: Option<&Value>) -> ApiResult<Value> {
        let bytes = body.map(|b| serde_json::to_vec(b).unwrap_or_default());
        let req = Request {
            method,
            path,
            body: bytes.as_deref(),
            accept: "application/json",
            idle_timeout: Some(REST_TIMEOUT),
            cancel: None,
        };
        let resp = http::send(self.inner.addr, &req).map_err(ApiError::network)?;
        let status = resp.status;
        let raw = resp.read_all().map_err(ApiError::network)?;
        decode_json(status, &raw)
    }

    pub fn get(&self, path: &str) -> ApiResult<Value> {
        self.request("GET", path, None)
    }

    pub fn post(&self, path: &str, body: &Value) -> ApiResult<Value> {
        self.request("POST", path, Some(body))
    }

    pub fn patch(&self, path: &str, body: &Value) -> ApiResult<Value> {
        self.request("PATCH", path, Some(body))
    }

    pub fn put(&self, path: &str, body: &Value) -> ApiResult<Value> {
        self.request("PUT", path, Some(body))
    }

    pub fn delete(&self, path: &str) -> ApiResult<Value> {
        self.request("DELETE", path, None)
    }

    /// Envoie des octets bruts (`POST`, type de contenu donné) ; réponse JSON. Délai d'inactivité
    /// propre : l'extraction d'un gros document par le serveur peut prendre du temps.
    pub fn post_bytes(&self, path: &str, content_type: &str, bytes: &[u8], idle: Duration) -> ApiResult<Value> {
        let req = Request { method: "POST", path, body: Some(bytes), accept: "application/json", idle_timeout: Some(idle), cancel: None };
        let resp = http::send_typed(self.inner.addr, &req, content_type).map_err(ApiError::network)?;
        let status = resp.status;
        let raw = resp.read_all().map_err(ApiError::network)?;
        decode_json(status, &raw)
    }

    /// Corps brut d'une réponse (fichiers et images servis par le serveur local).
    pub fn get_bytes(&self, path: &str) -> ApiResult<Vec<u8>> {
        self.get_bytes_max(path, u64::MAX)
    }

    /// Comme [`Api::get_bytes`], arrêté dès que le corps dépasse `max` octets : la taille
    /// annoncée peut manquer ou être fausse.
    pub fn get_bytes_max(&self, path: &str, max: u64) -> ApiResult<Vec<u8>> {
        let req = Request { method: "GET", path, body: None, accept: "*/*", idle_timeout: Some(REST_TIMEOUT), cancel: None };
        let resp = http::send(self.inner.addr, &req).map_err(ApiError::network)?;
        let status = resp.status;
        let mut raw = Vec::new();
        resp.take(max.saturating_add(1)).read_to_end(&mut raw).map_err(ApiError::network)?;
        if raw.len() as u64 > max {
            return Err(ApiError { status, message: "Ce fichier est trop volumineux pour être ouvert ici.".into(), data: None });
        }
        if (200..300).contains(&status) {
            Ok(raw)
        } else {
            Err(decode_json(status, &raw).err().unwrap_or_else(|| http_error(status, None)))
        }
    }

    /// Requête typée.
    pub fn get_as<T: DeserializeOwned>(&self, path: &str) -> ApiResult<T> {
        let v = self.get(path)?;
        from_value(v)
    }

    /// Le serveur répond-il à `/api/health` ?
    pub fn health(&self) -> bool {
        let req = Request {
            method: "GET",
            path: "/api/health",
            body: None,
            accept: "application/json",
            idle_timeout: Some(Duration::from_secs(2)),
            cancel: None,
        };
        match http::send(self.inner.addr, &req) {
            Ok(r) if r.status == 200 => r.read_all().is_ok_and(|b| {
                serde_json::from_slice::<Value>(&b).is_ok_and(|v| v.get("ok") == Some(&Value::Bool(true)))
            }),
            _ => false,
        }
    }

    /// Ouvre un flux SSE et appelle `on_event` pour chaque événement.
    ///
    /// Un statut d'erreur renvoie l'erreur JSON du serveur sans lire de flux.
    pub fn stream(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
        opts: &StreamOptions,
        on_event: impl FnMut(SseEvent) -> Flow,
    ) -> ApiResult<StreamEnd> {
        self.stream_with_open(method, path, body, opts, || {}, on_event)
    }

    /// Comme [`Api::stream`], avec `on_open` appelé dès que le serveur a accepté le
    /// flux (statut 2xx), avant le premier événement : un abonnement longue durée
    /// peut ainsi se dire « ouvert » même si rien n'arrive encore.
    pub fn stream_with_open(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
        opts: &StreamOptions,
        on_open: impl FnOnce(),
        mut on_event: impl FnMut(SseEvent) -> Flow,
    ) -> ApiResult<StreamEnd> {
        let bytes = body.map(|b| serde_json::to_vec(b).unwrap_or_default());
        let req = Request {
            method,
            path,
            body: bytes.as_deref(),
            accept: "text/event-stream",
            idle_timeout: opts.idle_timeout,
            cancel: opts.cancel.as_ref(),
        };
        let cancelled = || opts.cancel.as_ref().is_some_and(Cancel::is_cancelled);
        let mut resp = match http::send(self.inner.addr, &req) {
            Ok(r) => r,
            Err(_) if cancelled() => return Err(ApiError::cancelled()),
            Err(e) => return Err(ApiError::network(e)),
        };
        if !(200..300).contains(&resp.status) {
            let status = resp.status;
            let raw = resp.read_all().unwrap_or_default();
            return Err(decode_json(status, &raw).err().unwrap_or_else(|| http_error(status, None)));
        }
        on_open();
        let mut parser = SseParser::new();
        let mut buf = vec![0u8; 16 * 1024];
        loop {
            if cancelled() {
                return Err(ApiError::cancelled());
            }
            let n = match resp.read(&mut buf) {
                Ok(0) => return Ok(StreamEnd::Closed),
                Ok(n) => n,
                Err(_) if cancelled() => return Err(ApiError::cancelled()),
                Err(e) => {
                    return Err(ApiError {
                        status: 0,
                        message: format!("La connexion a été interrompue ({e})."),
                        data: None,
                    });
                }
            };
            for ev in parser.push(&buf[..n]) {
                if on_event(ev) == Flow::Stop {
                    return Ok(StreamEnd::Stopped);
                }
            }
        }
    }
}

/// Convertit une valeur JSON en type Rust, avec un message d'erreur lisible.
pub fn from_value<T: DeserializeOwned>(v: Value) -> ApiResult<T> {
    serde_json::from_value(v).map_err(|e| ApiError {
        status: 0,
        message: format!("Réponse du serveur illisible ({e})."),
        data: None,
    })
}

fn http_error(status: u16, data: Option<Value>) -> ApiError {
    let message = data
        .as_ref()
        .and_then(|d| d.get("error"))
        .and_then(|e| match e {
            Value::String(s) => Some(s.clone()),
            Value::Null => None,
            other => Some(other.to_string()),
        })
        .unwrap_or_else(|| format!("HTTP {status}"));
    ApiError { status, message, data }
}

fn decode_json(status: u16, raw: &[u8]) -> ApiResult<Value> {
    let parsed = if raw.iter().all(u8::is_ascii_whitespace) {
        Ok(Value::Null)
    } else {
        parse_json(raw)
    };
    if (200..300).contains(&status) {
        parsed.map_err(|_| ApiError { status, message: "Réponse du serveur illisible.".into(), data: None })
    } else {
        Err(http_error(status, parsed.ok()))
    }
}

/// JSON venu du serveur. JavaScript accepte un demi-caractère (un émoji coupé en deux par un
/// outil ou un modèle), pas `serde_json` : il devient « � », au lieu de rendre toute la réponse
/// illisible.
pub fn parse_json(raw: &[u8]) -> serde_json::Result<Value> {
    serde_json::from_slice(raw).or_else(|e| if raw.windows(3).any(|w| w.eq_ignore_ascii_case(b"\\ud")) { serde_json::from_slice(&mend_surrogates(raw)) } else { Err(e) })
}

/// Remplace les demi-caractères échappés (`\ud83d` sans sa moitié) par `\ufffd`.
fn mend_surrogates(raw: &[u8]) -> Vec<u8> {
    let unit = |at: usize| -> Option<u16> {
        let s = raw.get(at..at + 6).filter(|s| s.starts_with(b"\\u"))?;
        u16::from_str_radix(std::str::from_utf8(&s[2..]).ok()?, 16).ok()
    };
    let mut out = Vec::with_capacity(raw.len());
    let mut i = 0;
    while i < raw.len() {
        let take = match unit(i) {
            Some(0xD800..=0xDBFF) if matches!(unit(i + 6), Some(0xDC00..=0xDFFF)) => 12,
            Some(0xD800..=0xDFFF) => {
                out.extend_from_slice(b"\\ufffd");
                i += 6;
                continue;
            }
            _ if raw[i] == b'\\' => 2,
            _ => 1,
        };
        let end = (i + take).min(raw.len());
        out.extend_from_slice(&raw[i..end]);
        i = end;
    }
    out
}

/// Raccourcis de lecture dans une valeur JSON.
pub trait JsonExt {
    fn str_of(&self, key: &str) -> &str;
    fn opt_str(&self, key: &str) -> Option<&str>;
    fn bool_of(&self, key: &str) -> bool;
    fn f64_of(&self, key: &str) -> Option<f64>;
    fn i64_of(&self, key: &str) -> Option<i64>;
    fn arr_of(&self, key: &str) -> &[Value];
}

impl JsonExt for Value {
    fn str_of(&self, key: &str) -> &str {
        self.get(key).and_then(Value::as_str).unwrap_or("")
    }
    fn opt_str(&self, key: &str) -> Option<&str> {
        self.get(key).and_then(Value::as_str).filter(|s| !s.is_empty())
    }
    fn bool_of(&self, key: &str) -> bool {
        self.get(key).and_then(Value::as_bool).unwrap_or(false)
    }
    fn f64_of(&self, key: &str) -> Option<f64> {
        self.get(key).and_then(Value::as_f64)
    }
    fn i64_of(&self, key: &str) -> Option<i64> {
        self.get(key).and_then(|v| v.as_i64().or_else(|| v.as_f64().map(|f| f as i64)))
    }
    fn arr_of(&self, key: &str) -> &[Value] {
        self.get(key).and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[])
    }
}

/// Fusion profonde d'un correctif JSON (objets fusionnés, le reste remplacé).
pub fn merge(target: &mut Value, patch: &Value) {
    match (target, patch) {
        (Value::Object(t), Value::Object(p)) => {
            for (k, v) in p {
                match t.get_mut(k) {
                    Some(existing) if existing.is_object() && v.is_object() => merge(existing, v),
                    _ => {
                        t.insert(k.clone(), v.clone());
                    }
                }
            }
        }
        (t, p) => *t = p.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn error_message_comes_from_json_body() {
        let e = decode_json(400, br#"{"error":"Nom requis."}"#).unwrap_err();
        assert_eq!(e.status, 400);
        assert_eq!(e.message, "Nom requis.");
        // Émoji coupé en deux : la réponse reste lisible.
        let v = decode_json(200, br#"{"a":"x\ud83d","b":"\ud83d\ude00 \\ud83d","c":"\uDE00\ud83d\ud83d\ude00"}"#).unwrap();
        assert_eq!((v.str_of("a"), v.str_of("b"), v.str_of("c")), ("x\u{fffd}", "\u{1f600} \\ud83d", "\u{fffd}\u{fffd}\u{1f600}"));
        assert!(parse_json(br#"{"a":"\ud83d"#).is_err());
        let e = decode_json(502, b"<html>").unwrap_err();
        assert_eq!(e.message, "HTTP 502");
        assert_eq!(decode_json(204, b"").unwrap(), Value::Null);
    }

    #[test]
    fn merge_is_deep() {
        let mut a = json!({"a": {"x": 1, "y": 2}, "b": [1]});
        merge(&mut a, &json!({"a": {"y": 3}, "b": [2]}));
        assert_eq!(a, json!({"a": {"x": 1, "y": 3}, "b": [2]}));
    }
}
