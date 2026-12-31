//! Données du chat telles que le serveur les renvoie (`/api/conversations`,
//! `/api/projects`), plus les aides pures de `useChat.js` (tri, titre provisoire).

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

/// Métadonnées d'une discussion (sans ses messages).
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Conversation {
    #[serde(deserialize_with = "null_default")]
    pub id: String,
    pub project_id: Option<String>,
    #[serde(deserialize_with = "null_default")]
    pub title: String,
    pub provider_id: Option<String>,
    pub model: Option<String>,
    /// Niveau de raisonnement (`default`… `max` ; None : serveur sans ce champ).
    pub reasoning: Option<String>,
    /// Conservation du raisonnement (`turn`, `session`, `off`).
    pub preserve_thinking: Option<String>,
    pub token_count: Option<i64>,
    #[serde(deserialize_with = "null_default")]
    pub pinned: bool,
    pub closed_at: Option<i64>,
    #[serde(deserialize_with = "null_default")]
    pub created_at: i64,
    #[serde(deserialize_with = "null_default")]
    pub updated_at: i64,
}

/// `null` (ou absent) devient la valeur par défaut.
fn null_default<'de, D, T>(d: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(d)?.unwrap_or_default())
}

impl Conversation {
    pub fn is_closed(&self) -> bool {
        self.closed_at.is_some_and(|t| t > 0)
    }

    /// Projet de rattachement (`None` : discussion libre).
    pub fn project(&self) -> Option<&str> {
        self.project_id.as_deref().filter(|p| !p.is_empty())
    }

    /// Raisonnement de la discussion (champs absents : « Par défaut », « Tour en cours »).
    pub fn reasoning_setting(&self) -> hector_core::reasoning::Setting {
        hector_core::reasoning::Setting::of(self.reasoning.as_deref(), self.preserve_thinking.as_deref())
    }
}

/// Pièce jointe d'un message : image redimensionnée (data URL, pour les modèles de vision) ou
/// fichier. Un fichier part d'abord seul vers le serveur (`POST /api/chat/uploads`, qui en
/// extrait le texte) ; le message ne porte ensuite que son identifiant d'attente (`upload`).
/// Une fois le message enregistré, le fichier est rangé dans la discussion (`path`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Attachment {
    #[serde(deserialize_with = "null_default")]
    pub name: String,
    #[serde(rename = "type", deserialize_with = "null_default")]
    pub mime: String,
    #[serde(rename = "dataUrl", deserialize_with = "null_default", skip_serializing_if = "String::is_empty")]
    pub data_url: String,
    /// « file » pour un fichier (vide : image).
    #[serde(deserialize_with = "null_default", skip_serializing_if = "String::is_empty")]
    pub kind: String,
    /// Identifiant du fichier en attente sur le serveur (avant l'envoi du message).
    #[serde(deserialize_with = "null_default", skip_serializing_if = "String::is_empty")]
    pub upload: String,
    /// Chemin du fichier dans la discussion (« uploads/rapport.pdf »), une fois enregistré.
    #[serde(deserialize_with = "null_default", skip_serializing_if = "String::is_empty")]
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
    /// Format reconnu par le serveur (`pdf`, `docx`, `code`, `binary`…) et son libellé.
    #[serde(deserialize_with = "null_default", skip_serializing_if = "String::is_empty")]
    pub format: String,
    #[serde(deserialize_with = "null_default", skip_serializing_if = "String::is_empty")]
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pages: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sheets: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub slides: Option<u64>,
    /// Contenu illisible (audio, vidéo, format inconnu) : seul le nom part au modèle.
    #[serde(deserialize_with = "null_default", skip_serializing_if = "std::ops::Not::not")]
    pub unreadable: bool,
}

impl Attachment {
    /// Image jointe (data URL) prête à partir.
    pub fn image(name: impl Into<String>, data_url: impl Into<String>) -> Self {
        Attachment { name: name.into(), mime: "image/jpeg".into(), data_url: data_url.into(), ..Default::default() }
    }

    /// Fichier (et non image) : en attente sur le serveur ou rangé dans la discussion.
    pub fn is_file(&self) -> bool {
        self.data_url.is_empty() && (self.kind == "file" || !self.upload.is_empty() || !self.path.is_empty())
    }

    /// Pièce jointe d'un fichier mis en attente (réponse de `POST /api/chat/uploads`).
    pub fn from_upload(v: &Value) -> Option<Self> {
        let id = v.get("id")?.as_str()?.to_owned();
        let mut a: Attachment = serde_json::from_value(v.clone()).ok()?;
        a.upload = id;
        a.kind = "file".into();
        a.unreadable = v.get("kind").and_then(Value::as_str) == Some("binary");
        Some(a)
    }

    /// Ce que dit la puce du fichier : « PDF · 12 pages · 1,2 Mo ».
    pub fn summary(&self) -> String {
        let mut parts = Vec::new();
        if !self.label.is_empty() {
            parts.push(self.label.clone());
        }
        let plural = |n: u64, one: &str, many: &str| format!("{n} {}", if n > 1 { many } else { one });
        if let Some(n) = self.pages.filter(|n| *n > 0) {
            parts.push(plural(n, "page", "pages"));
        } else if let Some(n) = self.slides.filter(|n| *n > 0) {
            parts.push(plural(n, "diapositive", "diapositives"));
        } else if let Some(n) = self.sheets.filter(|n| *n > 0) {
            parts.push(plural(n, "feuille", "feuilles"));
        }
        if let Some(size) = self.size {
            parts.push(human_size(size));
        }
        parts.join(" · ")
    }
}

/// Taille lisible : « 812 o », « 14 Ko », « 1,2 Mo ».
pub fn human_size(n: u64) -> String {
    const K: f64 = 1024.0;
    let f = n as f64;
    if f < K {
        format!("{n} o")
    } else if f < K * K {
        format!("{} Ko", (f / K).round() as u64)
    } else if f < K * K * K {
        format!("{:.1} Mo", f / K / K).replace('.', ",")
    } else {
        format!("{:.1} Go", f / K / K / K).replace('.', ",")
    }
}

/// Auteur d'un message.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Role {
    User,
    #[default]
    Assistant,
}

/// Message d'une discussion.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Message {
    pub id: String,
    pub role: Role,
    pub content: String,
    pub error: Option<String>,
    pub attachments: Vec<Attachment>,
    /// Événements d'outils (`{ id, name, label, status, arguments, result, … }`).
    pub tool_events: Vec<Value>,
    pub created_at: i64,
    /// Réponse en cours de génération (état local, jamais envoyé par le serveur).
    pub pending: bool,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct RawMessage {
    #[serde(deserialize_with = "null_default")]
    id: String,
    #[serde(deserialize_with = "null_default")]
    role: String,
    content: Option<String>,
    error: Option<String>,
    attachments: Option<Vec<Attachment>>,
    tool_events: Option<Vec<Value>>,
    created_at: Option<i64>,
}

impl Message {
    pub fn from_value(v: &Value) -> Option<Message> {
        let raw: RawMessage = serde_json::from_value(v.clone()).ok()?;
        if raw.id.is_empty() {
            return None;
        }
        Some(Message {
            id: raw.id,
            role: if raw.role == "user" { Role::User } else { Role::Assistant },
            content: raw.content.unwrap_or_default(),
            error: raw.error.filter(|e| !e.is_empty()),
            attachments: raw.attachments.unwrap_or_default(),
            tool_events: raw.tool_events.unwrap_or_default(),
            created_at: raw.created_at.unwrap_or(0),
            pending: false,
        })
    }

    pub fn is_user(&self) -> bool {
        self.role == Role::User
    }
}

/// Résumé du début d'une longue discussion, fait par le serveur : le modèle le reçoit à la
/// place des messages jusqu'à `through`, que la discussion garde.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Summary {
    /// Dernier message résumé.
    pub through: String,
    pub messages: i64,
    /// Vide tant qu'il n'a pas été lu : l'événement du flux ne le donne pas.
    pub text: String,
}

impl Summary {
    pub fn from_value(v: &Value) -> Option<Summary> {
        let through = v.get("throughMessageId")?.as_str().filter(|s| !s.is_empty())?.to_owned();
        Some(Summary { through, messages: v.get("messages").and_then(Value::as_i64).unwrap_or(0), text: v.get("text").and_then(Value::as_str).unwrap_or_default().trim().to_owned() })
    }
}

/// Discussion complète (`GET /api/conversations/:id`, réponse d'un fork).
#[derive(Clone, Debug, Default)]
pub struct FullConversation {
    pub meta: Conversation,
    pub messages: Vec<Message>,
    pub summary: Option<Summary>,
}

impl FullConversation {
    pub fn from_value(v: &Value) -> Option<FullConversation> {
        let meta: Conversation = serde_json::from_value(v.clone()).ok()?;
        if meta.id.is_empty() {
            return None;
        }
        let messages = v.get("messages").and_then(Value::as_array).map(|a| a.iter().filter_map(Message::from_value).collect()).unwrap_or_default();
        Some(FullConversation { meta, messages, summary: v.get("summary").and_then(Summary::from_value) })
    }
}

/// Liste des discussions.
pub fn parse_conversations(v: &Value) -> Vec<Conversation> {
    v.as_array().map(|a| a.iter().filter_map(|c| serde_json::from_value::<Conversation>(c.clone()).ok()).filter(|c| !c.id.is_empty()).collect()).unwrap_or_default()
}

/// Projet : dossier de discussions partageant un contexte.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Project {
    #[serde(deserialize_with = "null_default")]
    pub id: String,
    #[serde(deserialize_with = "null_default")]
    pub name: String,
    #[serde(deserialize_with = "null_default")]
    pub context: String,
}

pub fn parse_projects(v: &Value) -> Vec<Project> {
    v.as_array().map(|a| a.iter().filter_map(|p| serde_json::from_value::<Project>(p.clone()).ok()).filter(|p| !p.id.is_empty()).collect()).unwrap_or_default()
}

/// Tri commun : épinglées d'abord, puis les plus récentes (miroir du serveur).
pub fn sort_conversations(list: &mut [Conversation]) {
    list.sort_by(|a, b| b.pinned.cmp(&a.pinned).then(b.updated_at.cmp(&a.updated_at)));
}

/// Titre provisoire tiré du premier message (48 caractères au plus).
pub fn derive_title(text: &str) -> String {
    let t = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if t.chars().count() > 48 {
        let mut s: String = t.chars().take(48).collect();
        s.push('…');
        s
    } else {
        t
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn attachments_send_only_what_the_server_needs() {
        // Image : nom, type, data URL (rien de plus, comme avant).
        let img = Attachment::image("a.jpg", "data:image/jpeg;base64,AA==");
        assert_eq!(serde_json::to_value(&img).unwrap(), json!({"name": "a.jpg", "type": "image/jpeg", "dataUrl": "data:image/jpeg;base64,AA=="}));
        // Fichier en attente : réponse de l'envoi → identifiant d'attente, sans data URL.
        let up = json!({"id": "1b4e28ba-2fa1-11d2-883f-0016d3cca427", "name": "r.docx", "size": 21725, "type": "application/msword", "format": "docx", "label": "Word", "kind": "document", "pages": 2, "chars": 900});
        let a = Attachment::from_upload(&up).unwrap();
        assert!(a.is_file());
        assert!(!a.unreadable);
        let sent = serde_json::to_value(&a).unwrap();
        assert_eq!(sent["upload"], json!("1b4e28ba-2fa1-11d2-883f-0016d3cca427"));
        assert!(sent.get("dataUrl").is_none());
        assert_eq!(a.summary(), "Word · 2 pages · 21 Ko");
        let audio = Attachment::from_upload(&json!({"id": "x", "name": "a.mp3", "kind": "binary", "label": "Audio", "size": 3_500_000})).unwrap();
        assert!(audio.unreadable);
        assert_eq!(audio.summary(), "Audio · 3,3 Mo");
        // Fichier enregistré (relu du serveur, champs nuls tolérés).
        let saved: Attachment = serde_json::from_value(json!({"name": "t.xlsx", "type": null, "kind": "file", "path": "uploads/t.xlsx", "sheets": 3, "label": "Excel"})).unwrap();
        assert!(saved.is_file());
        assert_eq!(saved.summary(), "Excel · 3 feuilles");
        assert_eq!(human_size(812), "812 o");
    }

    #[test]
    fn parses_server_shapes() {
        let list = parse_conversations(&json!([
            {"id": "a", "projectId": null, "title": "A", "providerId": "lm", "model": "m", "reasoning": "high", "preserveThinking": "off", "tokenCount": 12, "pinned": true, "closedAt": null, "createdAt": 1, "updatedAt": 5},
            {"id": "b", "projectId": "p", "title": "B", "pinned": false, "closedAt": 99, "createdAt": 2, "updatedAt": 3},
            {"title": "sans identifiant"}
        ]));
        assert_eq!(list.len(), 2);
        assert!(list[0].pinned && list[0].project().is_none() && !list[0].is_closed());
        assert_eq!(list[1].project(), Some("p"));
        assert_eq!(list[0].reasoning_setting(), hector_core::reasoning::Setting { level: "high".into(), preserve: "off".into() });
        assert_eq!(list[1].reasoning_setting(), hector_core::reasoning::Setting::default(), "champs absents");
        assert!(list[1].is_closed());

        let full = FullConversation::from_value(&json!({
            "id": "a", "title": "A", "createdAt": 1, "updatedAt": 2,
            "messages": [
                {"id": "m1", "role": "user", "content": "Salut", "attachments": [{"name": "x.png", "type": "image/jpeg", "dataUrl": "data:image/jpeg;base64,AA=="}], "toolEvents": [], "createdAt": 10},
                {"id": "m2", "role": "assistant", "content": "Bonjour", "error": "boum", "toolEvents": [{"id": "t", "status": "success"}], "createdAt": 11}
            ]
        }))
        .unwrap();
        assert_eq!(full.messages.len(), 2);
        assert!(full.messages[0].is_user());
        assert_eq!(full.messages[0].attachments[0].mime, "image/jpeg");
        assert_eq!(full.messages[1].error.as_deref(), Some("boum"));
        assert_eq!(full.messages[1].tool_events.len(), 1);
        assert_eq!(full.summary, None, "champ absent : pas de résumé");
    }

    #[test]
    fn a_conversation_may_carry_its_summary() {
        let of = |summary: Value| FullConversation::from_value(&json!({"id": "a", "messages": [], "summary": summary})).unwrap().summary;
        let s = of(json!({"throughMessageId": "m4", "text": " Début. ", "messages": 4, "createdAt": 9}));
        assert_eq!(s, Some(Summary { through: "m4".into(), messages: 4, text: "Début.".into() }));
        assert_eq!(of(Value::Null), None);
        assert_eq!(of(json!({"text": "sans message"})), None);
    }

    #[test]
    fn pinned_first_then_recent() {
        let c = |id: &str, pinned: bool, updated: i64| Conversation { id: id.into(), pinned, updated_at: updated, ..Default::default() };
        let mut list = vec![c("old", false, 1), c("pin-old", true, 2), c("new", false, 9), c("pin-new", true, 5)];
        sort_conversations(&mut list);
        let ids: Vec<&str> = list.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, ["pin-new", "pin-old", "new", "old"]);
    }

    #[test]
    fn provisional_title() {
        assert_eq!(derive_title("  Bonjour\n  le   monde "), "Bonjour le monde");
        let long = "é".repeat(60);
        let t = derive_title(&long);
        assert_eq!(t.chars().count(), 49);
        assert!(t.ends_with('…'));
    }
}
