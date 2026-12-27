//! Découpage d'un flux Server-Sent Events (même logique que `parseSseChunk` /
//! `decodeSseEvent` de l'ancien client). On travaille sur des octets : une coupure
//! réseau peut tomber au milieu d'un caractère UTF-8.

use serde_json::Value;

/// Événement brut : nom (`message` par défaut), données, identifiant.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SseEvent {
    pub event: String,
    pub data: String,
    pub id: Option<String>,
}

impl SseEvent {
    /// Données JSON de l'événement (objet vide si illisible).
    pub fn json(&self) -> Value {
        crate::api::parse_json(self.data.as_bytes()).unwrap_or(Value::Object(Default::default()))
    }

    /// Objet `{ type, seq?, … }` des flux Hector Code (None si illisible).
    pub fn decode_typed(&self) -> Option<Value> {
        let mut obj = match crate::api::parse_json(self.data.as_bytes()) {
            Ok(Value::Object(m)) => m,
            _ => return None,
        };
        let has_type = obj.get("type").and_then(Value::as_str).is_some_and(|t| !t.is_empty());
        if !has_type && !self.event.is_empty() && self.event != "message" {
            obj.insert("type".into(), Value::String(self.event.clone()));
        }
        let numeric = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
        match obj.get("seq") {
            None | Some(Value::Null) => {
                if let Some(id) = self.id.as_deref().filter(|id| numeric(id)) {
                    if let Ok(n) = id.parse::<u64>() {
                        obj.insert("seq".into(), Value::from(n));
                    }
                }
            }
            Some(Value::String(s)) if numeric(s) => {
                if let Ok(n) = s.parse::<u64>() {
                    obj.insert("seq".into(), Value::from(n));
                }
            }
            _ => {}
        }
        let ok = obj.get("type").and_then(Value::as_str).is_some_and(|t| !t.is_empty());
        ok.then_some(Value::Object(obj))
    }
}

/// Tampon d'un flux SSE : on y pousse des octets, il rend les événements complets.
#[derive(Default)]
pub struct SseParser {
    buf: Vec<u8>,
}

impl SseParser {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, bytes: &[u8]) -> Vec<SseEvent> {
        // Normalise les fins de ligne \r\n et \r en \n.
        // Un \r reste en attente : s'il est suivi de \n, les deux ne font qu'une fin de ligne.
        for &b in bytes {
            if self.buf.last() == Some(&b'\r') {
                *self.buf.last_mut().unwrap() = b'\n';
                if b == b'\n' {
                    continue;
                }
            }
            self.buf.push(b);
        }
        let mut events = Vec::new();
        loop {
            let Some(pos) = find_double_newline(&self.buf) else { break };
            let raw: Vec<u8> = self.buf.drain(..pos + 2).collect();
            let text = String::from_utf8_lossy(&raw[..pos]);
            if let Some(ev) = parse_block(&text) {
                events.push(ev);
            }
        }
        events
    }
}

fn find_double_newline(buf: &[u8]) -> Option<usize> {
    // Un \r final peut encore devenir \r\n : on ne le compte pas comme fin de ligne.
    buf.windows(2).position(|w| w == b"\n\n")
}

fn parse_block(raw: &str) -> Option<SseEvent> {
    let mut event = String::from("message");
    let mut id = None;
    let mut data: Vec<&str> = Vec::new();
    for line in raw.split('\n') {
        if line.is_empty() || line.starts_with(':') {
            continue; // commentaire (keep-alive)
        }
        let (field, value) = match line.find(':') {
            Some(i) => {
                let v = &line[i + 1..];
                (&line[..i], v.strip_prefix(' ').unwrap_or(v))
            }
            None => (line, ""),
        };
        match field {
            "event" => event = value.to_owned(),
            "data" => data.push(value),
            "id" => id = Some(value.to_owned()),
            _ => {}
        }
    }
    if data.is_empty() {
        return None;
    }
    Some(SseEvent { event, data: data.join("\n"), id })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_events_across_pushes_and_utf8_boundaries() {
        let mut p = SseParser::new();
        let all = "event: token\ndata: {\"token\":\"é\"}\n\n: keep-alive\n\nevent: done\ndata: {}\n\n".as_bytes();
        let mut got = Vec::new();
        for chunk in all.chunks(3) {
            got.extend(p.push(chunk));
        }
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].event, "token");
        assert_eq!(got[0].json()["token"], "é");
        assert_eq!(got[1].event, "done");
    }

    #[test]
    fn handles_crlf_and_multiline_data() {
        let mut p = SseParser::new();
        let got = p.push(b"id: 7\r\ndata: a\r\ndata: b\r\n\r\n");
        assert_eq!(got, vec![SseEvent { event: "message".into(), data: "a\nb".into(), id: Some("7".into()) }]);
    }

    #[test]
    fn decode_typed_fills_type_and_seq() {
        let ev = SseEvent { event: "token".into(), data: "{\"text\":\"x\"}".into(), id: Some("12".into()) };
        let v = ev.decode_typed().unwrap();
        assert_eq!(v["type"], "token");
        assert_eq!(v["seq"], 12);
        let bad = SseEvent { event: "message".into(), data: "[1]".into(), id: None };
        assert!(bad.decode_typed().is_none());
        let s = SseEvent { event: "message".into(), data: "{\"type\":\"a\",\"seq\":\"5\"}".into(), id: None };
        assert_eq!(s.decode_typed().unwrap()["seq"], 5);
    }
}
