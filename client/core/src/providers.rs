//! Fournisseurs de modèles : préréglages et aides communes (reprises de
//! `ProvidersPanel.jsx`), utilisées par les réglages, l'en-tête du chat et Hector Code.
//! Les clés API ne reviennent jamais du serveur : une instance porte seulement
//! `hasApiKey` et `apiKeyHint` (« …abcd »).

use serde_json::Value;

use crate::api::JsonExt;

/// Exigence de clé API d'un type de fournisseur.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyNeed {
    Required,
    Optional,
    /// Masquée derrière « Options avancées » (LM Studio).
    Advanced,
    None,
}

/// Préréglage d'un type de fournisseur.
#[derive(Clone, Debug)]
pub struct Preset {
    pub kind: &'static str,
    pub title: &'static str,
    pub name: &'static str,
    pub vendor: &'static str,
    pub default_label: &'static str,
    pub base_url: &'static str,
    pub cloud: bool,
    pub key: KeyNeed,
    pub key_url: &'static str,
    pub key_site: &'static str,
    pub key_placeholder: &'static str,
    pub env: &'static str,
    pub desc: &'static str,
}

pub const PRESETS: &[Preset] = &[
    Preset {
        kind: "anthropic",
        title: "Anthropic · Claude (API)",
        name: "Claude",
        vendor: "Anthropic",
        default_label: "Anthropic",
        base_url: "https://api.anthropic.com",
        cloud: true,
        key: KeyNeed::Required,
        key_url: "https://platform.claude.com/settings/keys",
        key_site: "la Console Anthropic",
        key_placeholder: "sk-ant-…",
        env: "ANTHROPIC_API_KEY",
        desc: "Clé API de la Console Anthropic",
    },
    Preset {
        kind: "openai",
        title: "OpenAI · GPT (API)",
        name: "GPT",
        vendor: "OpenAI",
        default_label: "OpenAI",
        base_url: "https://api.openai.com/v1",
        cloud: true,
        key: KeyNeed::Required,
        key_url: "https://platform.openai.com/api-keys",
        key_site: "platform.openai.com",
        key_placeholder: "sk-…",
        env: "OPENAI_API_KEY",
        desc: "Clé API de la plateforme OpenAI",
    },
    Preset {
        kind: "gemini",
        title: "Google · Gemini (API)",
        name: "Gemini",
        vendor: "Google",
        default_label: "Gemini",
        base_url: "https://generativelanguage.googleapis.com",
        cloud: true,
        key: KeyNeed::Required,
        key_url: "https://aistudio.google.com/apikey",
        key_site: "Google AI Studio",
        key_placeholder: "AIza…",
        env: "GEMINI_API_KEY (ou GOOGLE_API_KEY)",
        desc: "Clé API de Google AI Studio",
    },
    Preset {
        kind: "openai-compatible",
        title: "Compatible OpenAI",
        name: "Compatible OpenAI",
        vendor: "",
        default_label: "",
        base_url: "",
        cloud: false,
        key: KeyNeed::Optional,
        key_url: "",
        key_site: "",
        key_placeholder: "",
        env: "",
        desc: "OpenRouter, Groq, Mistral, DeepSeek, vLLM…",
    },
    Preset {
        kind: "lmstudio",
        title: "LM Studio",
        name: "LM Studio",
        vendor: "",
        default_label: "LM Studio",
        base_url: "http://127.0.0.1:1234/v1",
        cloud: false,
        key: KeyNeed::Advanced,
        key_url: "",
        key_site: "",
        key_placeholder: "",
        env: "",
        desc: "Serveur local",
    },
    Preset {
        kind: "llamacpp",
        title: "llama.cpp",
        name: "llama.cpp",
        vendor: "",
        default_label: "llama.cpp",
        base_url: "http://127.0.0.1:8080/v1",
        cloud: false,
        key: KeyNeed::Advanced,
        key_url: "",
        key_site: "",
        key_placeholder: "",
        env: "",
        desc: "llama-server, un modèle ou routeur",
    },
    Preset {
        kind: "ollama",
        title: "Ollama",
        name: "Ollama",
        vendor: "",
        default_label: "Ollama",
        base_url: "http://127.0.0.1:11434",
        cloud: false,
        key: KeyNeed::None,
        key_url: "",
        key_site: "",
        key_placeholder: "",
        env: "",
        desc: "Serveur local",
    },
];

/// Services compatibles OpenAI proposés en un clic (nom, URL de base).
pub const COMPATIBLE_EXAMPLES: &[(&str, &str)] = &[
    ("OpenRouter", "https://openrouter.ai/api/v1"),
    ("Groq", "https://api.groq.com/openai/v1"),
    ("Mistral", "https://api.mistral.ai/v1"),
    ("DeepSeek", "https://api.deepseek.com/v1"),
];

const KNOWN_HOSTS: &[(&str, &str)] = &[
    ("openrouter.ai", "OpenRouter"),
    ("groq.com", "Groq"),
    ("mistral.ai", "Mistral"),
    ("deepseek.com", "DeepSeek"),
    ("together.xyz", "Together AI"),
    ("x.ai", "xAI"),
];

const CLOUD_TYPES: &[&str] = &["anthropic", "openai", "gemini"];

pub fn preset_for(kind: &str) -> Option<&'static Preset> {
    PRESETS.iter().find(|p| p.kind == kind)
}

/// Nom lisible d'un type de fournisseur (« Anthropic · Claude », « LM Studio »).
pub fn type_name(kind: &str) -> String {
    match preset_for(kind) {
        Some(p) if p.cloud => format!("{} · {}", p.vendor, p.name),
        Some(p) => p.name.to_owned(),
        None => kind.to_owned(),
    }
}

/// Hôte d'une URL, en minuscules, sans crochets IPv6 (vide si illisible).
pub fn host_of(url: &str) -> String {
    let url = url.trim();
    let Some(rest) = url.split_once("://").map(|(_, r)| r) else { return String::new() };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let authority = authority.rsplit_once('@').map(|(_, h)| h).unwrap_or(authority);
    let host = if let Some(inner) = authority.strip_prefix('[') {
        inner.split(']').next().unwrap_or("")
    } else {
        authority.split(':').next().unwrap_or("")
    };
    host.to_ascii_lowercase()
}

/// Nom d'un service connu d'après l'hôte de son URL (« OpenRouter », « Groq »…).
pub fn known_host_label(url: &str) -> Option<&'static str> {
    let host = host_of(url);
    KNOWN_HOSTS.iter().find(|(h, _)| host == *h || host.ends_with(&format!(".{h}"))).map(|(_, l)| *l)
}

/// Adresse de la machine ou du réseau local (boucle locale, plages privées, nom court, .local…).
pub fn is_local_url(url: &str) -> bool {
    let host = host_of(url);
    if host.is_empty() {
        return false;
    }
    if host == "localhost" || host.ends_with(".localhost") || host == "::1" || host == "0.0.0.0" {
        return true;
    }
    let octets: Vec<u8> = host.split('.').filter_map(|p| p.parse().ok()).collect();
    if octets.len() == 4 && host.split('.').count() == 4 {
        let (a, b) = (octets[0], octets[1]);
        if a == 127 || a == 10 || (a == 192 && b == 168) || (a == 169 && b == 254) || (a == 172 && (16..=31).contains(&b)) {
            return true;
        }
    }
    if host.contains(':') {
        let h = host.as_str();
        if h.starts_with("fe80:") || (h.len() > 4 && (h.starts_with("fc") || h.starts_with("fd")) && h.as_bytes()[4] == b':') {
            return true;
        }
    }
    for suffix in [".local", ".lan", ".internal", ".home.arpa"] {
        if host.ends_with(suffix) {
            return true;
        }
    }
    !host.contains('.') && !host.contains(':')
}

/// Vrai si les messages quittent le réseau local (types cloud, ou serveur distant).
pub fn is_cloud(p: &Value) -> bool {
    if let Some(b) = p.get("cloud").and_then(Value::as_bool) {
        return b;
    }
    if let Some(b) = p.get("local").and_then(Value::as_bool) {
        return !b;
    }
    let kind = p.str_of("type");
    if CLOUD_TYPES.contains(&kind) {
        return true;
    }
    let url = p.str_of("baseUrl");
    !host_of(url).is_empty() && !is_local_url(url)
}

/// Destinataire des messages, pour l'avertissement cloud (« … vers Anthropic »).
pub fn vendor(p: &Value) -> String {
    if let Some(pr) = preset_for(p.str_of("type")).filter(|pr| !pr.vendor.is_empty()) {
        return pr.vendor.to_owned();
    }
    let url = p.str_of("baseUrl");
    if let Some(l) = known_host_label(url) {
        return l.to_owned();
    }
    let host = host_of(url);
    if !host.is_empty() {
        return host;
    }
    let label = p.str_of("label").trim();
    if !label.is_empty() { label.to_owned() } else { "ce fournisseur".into() }
}

/// Indice de clé affichable (« …abcd »).
pub fn key_hint(p: &Value) -> String {
    let hint = p.str_of("apiKeyHint").trim();
    let hint = hint.strip_prefix("...").map(|h| format!("…{h}")).unwrap_or_else(|| hint.to_owned());
    if !hint.is_empty() && !hint.starts_with('…') { format!("…{hint}") } else { hint }
}

/// Nom affiché d'un fournisseur (son libellé, sinon le nom de son type).
pub fn label(p: &Value) -> String {
    let l = p.str_of("label").trim();
    if l.is_empty() { type_name(p.str_of("type")) } else { l.to_owned() }
}

/// Icône d'un fournisseur : nuage (cloud) ou serveur (local).
pub fn glyph(p: &Value) -> &'static str {
    if is_cloud(p) { "cloud" } else { "server" }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn local_and_cloud_detection() {
        for local in ["http://127.0.0.1:1234/v1", "http://localhost:11434", "http://192.168.1.4:8080", "http://[::1]:3000", "http://gpu-box:8000", "http://nas.local/v1", "http://172.20.0.2"] {
            assert!(is_local_url(local), "{local}");
        }
        for remote in ["https://api.openai.com/v1", "https://openrouter.ai/api/v1", "http://172.40.0.2"] {
            assert!(!is_local_url(remote), "{remote}");
        }
        assert!(is_cloud(&json!({"type": "anthropic"})));
        assert!(!is_cloud(&json!({"type": "lmstudio", "baseUrl": "http://127.0.0.1:1234/v1"})));
        assert!(is_cloud(&json!({"type": "openai-compatible", "baseUrl": "https://api.groq.com/openai/v1"})));
    }

    #[test]
    fn vendor_and_names() {
        assert_eq!(vendor(&json!({"type": "openai"})), "OpenAI");
        assert_eq!(vendor(&json!({"type": "openai-compatible", "baseUrl": "https://api.groq.com/openai/v1"})), "Groq");
        assert_eq!(vendor(&json!({"type": "openai-compatible", "baseUrl": "https://llm.example.com/v1"})), "llm.example.com");
        assert_eq!(type_name("gemini"), "Google · Gemini");
        assert_eq!(type_name("ollama"), "Ollama");
        assert_eq!(type_name("llamacpp"), "llama.cpp");
        assert!(!is_cloud(&json!({"type": "llamacpp", "baseUrl": "http://127.0.0.1:8081/v1"})));
        assert_eq!(preset_for("llamacpp").map(|p| p.base_url), Some("http://127.0.0.1:8080/v1"));
        assert_eq!(key_hint(&json!({"apiKeyHint": "abcd"})), "…abcd");
        assert_eq!(host_of("http://user:pw@[::1]:80/x"), "::1");
    }
}
