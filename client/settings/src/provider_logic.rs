//! Logique du formulaire et du panneau des fournisseurs, reprise de
//! `ProvidersPanel.jsx` : fonctions pures (testées), sans dessin ni réseau.

use std::collections::HashMap;

use hector_core::JsonExt;
use hector_core::providers::{self, KeyNeed};
use serde_json::{Map, Value, json};

/// Libellés des niveaux d'effort (Anthropic) et d'effort de raisonnement (OpenAI).
pub const LEVELS: &[(&str, &str)] = &[
    ("none", "Aucun"),
    ("minimal", "Minimal"),
    ("low", "Faible"),
    ("medium", "Moyen"),
    ("high", "Élevé"),
    ("xhigh", "Très élevé"),
    ("max", "Maximal"),
];
pub const ANTHROPIC_EFFORTS: &[&str] = &["low", "medium", "high", "xhigh", "max"];
pub const OPENAI_EFFORTS: &[&str] = &["none", "minimal", "low", "medium", "high", "xhigh"];
/// Options gérées par le formulaire ; les autres clés éventuelles sont renvoyées telles quelles.
const MANAGED_OPTIONS: &[&str] = &["effort", "reasoningEffort", "maxTokens", "thinking"];

pub fn level_label(v: &str) -> &str {
    LEVELS.iter().find(|(k, _)| *k == v).map(|(_, l)| *l).unwrap_or(v)
}

/// Options d'une liste d'efforts : « Automatique », puis chaque niveau, plus la valeur
/// enregistrée si elle n'est pas connue (comme le `<select>` d'origine).
pub fn effort_options(levels: &[&str], current: &str) -> Vec<(String, String)> {
    let mut out = vec![(String::new(), "Automatique".to_owned())];
    out.extend(levels.iter().map(|v| ((*v).to_owned(), format!("{} ({v})", level_label(v)))));
    if !current.is_empty() && !levels.contains(&current) {
        out.push((current.to_owned(), current.to_owned()));
    }
    out
}

/// Préréglage d'un formulaire : type connu, ou repli pour un type inconnu du client.
#[derive(Clone, Debug, PartialEq)]
pub struct FormPreset {
    pub kind: String,
    pub title: String,
    pub default_label: String,
    pub base_url: String,
    pub cloud: bool,
    pub key: KeyNeed,
    pub key_url: String,
    pub key_site: String,
    pub key_placeholder: String,
    pub env: String,
    pub desc: String,
}

impl FormPreset {
    pub fn of(kind: &str) -> Self {
        match providers::preset_for(kind) {
            Some(p) => FormPreset {
                kind: p.kind.to_owned(),
                title: p.title.to_owned(),
                default_label: p.default_label.to_owned(),
                base_url: p.base_url.to_owned(),
                cloud: p.cloud,
                key: p.key,
                key_url: p.key_url.to_owned(),
                key_site: p.key_site.to_owned(),
                key_placeholder: p.key_placeholder.to_owned(),
                env: p.env.to_owned(),
                desc: p.desc.to_owned(),
            },
            None => FormPreset {
                kind: kind.to_owned(),
                title: kind.to_owned(),
                default_label: kind.to_owned(),
                base_url: String::new(),
                cloud: false,
                key: KeyNeed::Optional,
                key_url: String::new(),
                key_site: String::new(),
                key_placeholder: String::new(),
                env: String::new(),
                desc: String::new(),
            },
        }
    }
}

/// Modèle proposé par un fournisseur.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelInfo {
    pub id: String,
    pub label: String,
}

/// Liste de modèles du serveur (tableau, ou enveloppe `{ models }`), normalisée.
pub fn normalize_models(v: &Value) -> Vec<ModelInfo> {
    let list = match v {
        Value::Array(a) => a.as_slice(),
        Value::Object(_) => v.arr_of("models"),
        _ => &[],
    };
    list.iter()
        .filter_map(|m| match m {
            Value::String(s) if !s.is_empty() => Some(ModelInfo { id: s.clone(), label: s.clone() }),
            Value::Object(_) => {
                let id = match m.get("id") {
                    Some(Value::String(s)) => s.clone(),
                    Some(Value::Number(n)) => n.to_string(),
                    _ => String::new(),
                };
                if id.is_empty() {
                    return None;
                }
                let label = m.opt_str("label").or_else(|| m.opt_str("name")).unwrap_or(&id).to_owned();
                Some(ModelInfo { id, label })
            }
            _ => None,
        })
        .collect()
}

/// Nom libre dérivé de `base` (« LM Studio », puis « LM Studio 2 »…), insensible à la casse.
pub fn unique_label(base: &str, taken: &[String]) -> String {
    if base.is_empty() {
        return String::new();
    }
    let used: Vec<String> = taken.iter().map(|l| l.trim().to_lowercase()).collect();
    if !used.contains(&base.to_lowercase()) {
        return base.to_owned();
    }
    (2..).map(|i| format!("{base} {i}")).find(|c| !used.contains(&c.to_lowercase())).unwrap_or_default()
}

/// URL saisie, sans espaces ni barres obliques finales.
pub fn clean_url(s: &str) -> String {
    s.trim().trim_end_matches('/').to_owned()
}

/// Erreur d'URL de base (même messages que l'interface d'origine).
pub fn url_error(url: &str) -> Option<&'static str> {
    if url.is_empty() {
        return Some("Renseignez l’URL de base du serveur.");
    }
    let lower = url.to_ascii_lowercase();
    let rest = lower.strip_prefix("http://").or_else(|| lower.strip_prefix("https://"));
    match rest {
        Some(r) if !providers::host_of(url).is_empty() && !r.starts_with('/') && !url.contains(char::is_whitespace) => None,
        _ => Some("L’URL doit commencer par http:// ou https://."),
    }
}

/// « Jetons de sortie max » : vide, ou entier strictement positif.
pub fn max_tokens_error(s: &str) -> Option<&'static str> {
    let s = s.trim();
    if s.is_empty() || (s.bytes().all(|b| b.is_ascii_digit()) && s.parse::<u64>().is_ok_and(|n| n > 0)) {
        None
    } else {
        Some("« Jetons de sortie max » attend un nombre entier positif (ou rien).")
    }
}

/// Champs du formulaire, tels que saisis.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FormFields {
    pub label: String,
    pub base_url: String,
    pub api_key: String,
    pub clear_key: bool,
    pub effort: String,
    pub reasoning_effort: String,
    pub max_tokens: String,
    pub thinking: bool,
}

/// Connexion à tester (`POST /api/providers/test`) : sans clé ressaisie, le serveur
/// reprend celle de l'instance enregistrée (jamais renvoyée au client).
pub fn connection_payload(kind: &str, url: &str, f: &FormFields, current: Option<&Value>) -> Value {
    let mut p = json!({ "type": kind, "baseUrl": url });
    let key = f.api_key.trim();
    if !key.is_empty() {
        p["apiKey"] = json!(key);
    } else if let Some(id) = current.and_then(|c| c.opt_str("id")).filter(|_| !f.clear_key) {
        p["id"] = json!(id);
    }
    p
}

/// Options envoyées complètes : celles non gérées ici sont conservées.
pub fn build_options(kind: &str, current: Option<&Value>, f: &FormFields) -> Value {
    let mut options = Map::new();
    if let Some(Value::Object(o)) = current.and_then(|c| c.get("options")) {
        for (k, v) in o {
            if !MANAGED_OPTIONS.contains(&k.as_str()) {
                options.insert(k.clone(), v.clone());
            }
        }
    }
    if kind == "anthropic" {
        if !f.effort.is_empty() {
            options.insert("effort".into(), json!(f.effort));
        }
        if f.thinking {
            options.insert("thinking".into(), json!(true));
        }
    }
    if kind == "openai" && !f.reasoning_effort.is_empty() {
        options.insert("reasoningEffort".into(), json!(f.reasoning_effort));
    }
    if let Ok(n) = f.max_tokens.trim().parse::<u64>() {
        options.insert("maxTokens".into(), json!(n));
    }
    Value::Object(options)
}

/// Nom enregistré : saisi, sinon service connu, nom par défaut du type, hôte, titre.
pub fn saved_label(preset: &FormPreset, label: &str, url: &str) -> String {
    let l = label.trim();
    if !l.is_empty() {
        return l.to_owned();
    }
    if let Some(k) = providers::known_host_label(url) {
        return k.to_owned();
    }
    if !preset.default_label.is_empty() {
        return preset.default_label.clone();
    }
    let host = providers::host_of(url);
    if !host.is_empty() { host } else { preset.title.clone() }
}

/// Corps de création (`POST`) ou de modification (`PATCH`) d'un fournisseur.
/// Clé : vide = conservée ; `null` = effacée (seulement si une clé existait).
pub fn save_payload(preset: &FormPreset, current: Option<&Value>, f: &FormFields) -> Value {
    let url = clean_url(&f.base_url);
    let mut p = json!({
        "label": saved_label(preset, &f.label, &url),
        "baseUrl": url,
        "options": build_options(&preset.kind, current, f),
    });
    let key = f.api_key.trim();
    if !key.is_empty() {
        p["apiKey"] = json!(key);
    } else if f.clear_key && current.is_some_and(|c| c.bool_of("hasApiKey")) {
        p["apiKey"] = Value::Null;
    }
    if current.and_then(|c| c.opt_str("id")).is_none() {
        p["type"] = json!(preset.kind);
    }
    p
}

/// Erreur de validation avant l'enregistrement.
pub fn save_error(f: &FormFields) -> Option<&'static str> {
    url_error(&clean_url(&f.base_url)).or_else(|| max_tokens_error(&f.max_tokens))
}

/// Réponse d'enregistrement : instance seule ou enveloppe `{ provider }`.
pub fn unwrap_provider(v: Value) -> Value {
    match v {
        Value::Object(mut m) if m.get("provider").is_some_and(Value::is_object) => m.remove("provider").unwrap_or_default(),
        other => other,
    }
}

/// Liste des fournisseurs : tableau, ou enveloppe `{ providers }`.
pub fn provider_list(v: Value) -> Vec<Value> {
    match v {
        Value::Array(a) => a,
        Value::Object(mut m) => match m.remove("providers") {
            Some(Value::Array(a)) => a,
            _ => Vec::new(),
        },
        _ => Vec::new(),
    }
}

/// Réglages avancés dépliés d'office s'ils contiennent déjà une valeur personnalisée.
pub fn advanced_open_initially(preset: &FormPreset, current: Option<&Value>) -> bool {
    let Some(c) = current else { return false };
    let o = c.get("options");
    let max = o.and_then(|o| o.get("maxTokens")).is_some_and(|v| !v.is_null() && v.as_u64() != Some(0));
    let thinking = o.and_then(|o| o.get("thinking")) == Some(&Value::Bool(true));
    let url = c.str_of("baseUrl");
    max || thinking || (preset.cloud && !url.is_empty() && url.trim_end_matches('/') != preset.base_url)
}

pub fn enabled(p: &Value) -> bool {
    p.get("enabled") != Some(&Value::Bool(false))
}

pub fn id_of(p: &Value) -> &str {
    p.str_of("id")
}

/// Nom affiché d'une instance (libellé, sinon identifiant).
pub fn name_of(p: &Value) -> String {
    let l = p.str_of("label");
    if l.is_empty() { p.str_of("id").to_owned() } else { l.to_owned() }
}

// --- Sélecteur du modèle actif -----------------------------------------------------

/// État du chargement des modèles d'un fournisseur.
#[derive(Clone, Debug, PartialEq)]
pub enum ModelsStatus {
    Loading,
    Ok,
    Error(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct ModelsState {
    pub status: ModelsStatus,
    pub models: Vec<ModelInfo>,
}

/// Choix du sélecteur (désactivé : ligne d'information).
#[derive(Clone, Debug, PartialEq)]
pub struct Choice {
    pub value: Option<(String, String)>,
    pub label: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Group {
    pub label: String,
    pub items: Vec<Choice>,
}

fn group_for(p: &Value, suffix: &str, models_by: &HashMap<String, ModelsState>, active: Option<(&str, &str)>) -> Group {
    let id = id_of(p);
    let loading = ModelsState { status: ModelsStatus::Loading, models: Vec::new() };
    let st = models_by.get(id).unwrap_or(&loading);
    let cloud = if providers::is_cloud(p) { " · cloud" } else { "" };
    let mut items: Vec<Choice> =
        st.models.iter().map(|m| Choice { value: Some((id.to_owned(), m.id.clone())), label: m.label.clone() }).collect();
    if let Some((pid, model)) = active {
        if pid == id && !st.models.iter().any(|m| m.id == model) {
            let tail = if st.status == ModelsStatus::Loading { "" } else { " (indisponible)" };
            items.push(Choice { value: Some((pid.to_owned(), model.to_owned())), label: format!("{model}{tail}") });
        }
    }
    match &st.status {
        ModelsStatus::Loading if st.models.is_empty() => items.push(Choice { value: None, label: "Chargement…".into() }),
        ModelsStatus::Error(_) => items.push(Choice { value: None, label: "Injoignable".into() }),
        ModelsStatus::Ok if st.models.is_empty() => items.push(Choice { value: None, label: "Aucun modèle".into() }),
        _ => {}
    }
    Group { label: format!("{}{cloud}{suffix}", name_of(p)), items }
}

/// Groupes du sélecteur : un par fournisseur activé, plus celui du modèle actif s'il
/// est désactivé (signalé).
pub fn model_groups(providers: &[Value], models_by: &HashMap<String, ModelsState>, active: Option<(&str, &str)>) -> Vec<Group> {
    let mut groups: Vec<Group> = providers.iter().filter(|p| enabled(p)).map(|p| group_for(p, "", models_by, active)).collect();
    if let Some((pid, _)) = active {
        if let Some(p) = providers.iter().find(|p| id_of(p) == pid && !enabled(p)) {
            groups.push(group_for(p, " (désactivé)", models_by, active));
        }
    }
    groups
}

/// Texte affiché par le sélecteur fermé.
pub fn select_text(providers: &[Value], groups: &[Group], active: Option<(&str, &str)>) -> String {
    match active {
        None => {
            if providers.iter().any(enabled) { "Choisir un modèle…".into() } else { "Aucun fournisseur activé".into() }
        }
        Some((pid, model)) => {
            if !providers.iter().any(|p| id_of(p) == pid) {
                return format!("{model} (fournisseur « {pid} » introuvable)");
            }
            groups
                .iter()
                .flat_map(|g| g.items.iter())
                .find(|c| c.value.as_ref().is_some_and(|(p, m)| p == pid && m == model))
                .map(|c| c.label.clone())
                .unwrap_or_else(|| model.to_owned())
        }
    }
}

/// Après la suppression du fournisseur du brouillon : le choix du serveur s'il désigne
/// un fournisseur activé, sinon le premier fournisseur activé (modèle à choisir).
pub fn selection_after_delete(list: &[Value], fresh: Option<&Value>) -> (Option<String>, Option<String>) {
    let fresh_pid = fresh.and_then(|f| f.opt_str("activeProviderId"));
    let pick = list.iter().find(|x| Some(id_of(x)) == fresh_pid && enabled(x));
    let fallback = pick.or_else(|| list.iter().find(|x| enabled(x)));
    let model = if pick.is_some() { fresh.and_then(|f| f.opt_str("activeModel")).map(str::to_owned) } else { None };
    (fallback.map(|p| id_of(p).to_owned()), model)
}

/// Résultat d'un test de connexion.
#[derive(Clone, Debug, PartialEq)]
pub enum TestState {
    Idle,
    Testing,
    Ok(Vec<ModelInfo>),
    Error(String),
}

/// Interprète la réponse de `POST /api/providers/test`.
pub fn test_outcome(res: Result<Value, hector_core::ApiError>) -> TestState {
    match res {
        Ok(v @ Value::Array(_)) => TestState::Ok(normalize_models(&v)),
        Ok(v) if v.bool_of("ok") => TestState::Ok(normalize_models(v.get("models").unwrap_or(&Value::Null))),
        Ok(v) => TestState::Error(v.opt_str("error").unwrap_or("Connexion impossible.").to_owned()),
        Err(e) => {
            // Le serveur répond { ok: false, error } avec un statut 400 : on garde son message.
            let msg = e.data.as_ref().and_then(|d| d.opt_str("error")).map(str::to_owned).unwrap_or(e.message);
            TestState::Error(msg)
        }
    }
}

/// « 2 modèles trouvés ».
pub fn models_found(n: usize) -> String {
    if n > 1 { format!("{n} modèles trouvés") } else { format!("{n} modèle trouvé") }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fields() -> FormFields {
        FormFields { base_url: "http://127.0.0.1:1234/v1/".into(), ..Default::default() }
    }

    #[test]
    fn models_are_normalized() {
        let v = json!([{"id": "a", "label": "Modèle A"}, {"id": "b", "name": "B"}, "c", {"label": "sans id"}, ""]);
        let m = normalize_models(&v);
        assert_eq!(m.iter().map(|x| (x.id.as_str(), x.label.as_str())).collect::<Vec<_>>(), [("a", "Modèle A"), ("b", "B"), ("c", "c")]);
        assert_eq!(normalize_models(&json!({"models": ["x"]})).len(), 1);
        assert!(normalize_models(&json!(null)).is_empty());
    }

    #[test]
    fn labels_are_made_unique() {
        let taken = vec!["LM Studio".to_owned(), "lm studio 2".to_owned()];
        assert_eq!(unique_label("LM Studio", &taken), "LM Studio 3");
        assert_eq!(unique_label("Ollama", &taken), "Ollama");
        assert_eq!(unique_label("", &taken), "");
    }

    #[test]
    fn url_and_tokens_are_validated() {
        assert_eq!(url_error(""), Some("Renseignez l’URL de base du serveur."));
        assert!(url_error("ftp://x").is_some());
        assert!(url_error("127.0.0.1:1234").is_some());
        assert!(url_error("http://").is_some());
        assert_eq!(url_error("http://127.0.0.1:1234/v1"), None);
        assert_eq!(url_error("HTTPS://api.openai.com/v1"), None);
        assert_eq!(clean_url("  http://a/v1// "), "http://a/v1");
        assert_eq!(max_tokens_error(""), None);
        assert_eq!(max_tokens_error(" 4096 "), None);
        assert!(max_tokens_error("0").is_some());
        assert!(max_tokens_error("-3").is_some());
        assert!(max_tokens_error("12k").is_some());
    }

    #[test]
    fn key_is_kept_cleared_or_replaced() {
        let preset = FormPreset::of("openai");
        let current = json!({"id": "openai", "type": "openai", "hasApiKey": true, "options": {"custom": 1, "maxTokens": 9}});
        // Champ vide : clé conservée (pas de champ apiKey).
        let p = save_payload(&preset, Some(&current), &fields());
        assert!(p.get("apiKey").is_none());
        assert!(p.get("type").is_none(), "modification : le type ne change pas");
        assert_eq!(p["options"], json!({"custom": 1}), "options non gérées conservées, maxTokens retiré");
        // Effacement demandé.
        let p = save_payload(&preset, Some(&current), &FormFields { clear_key: true, ..fields() });
        assert_eq!(p["apiKey"], Value::Null);
        // Nouvelle clé.
        let p = save_payload(&preset, Some(&current), &FormFields { api_key: " sk-123 ".into(), clear_key: true, ..fields() });
        assert_eq!(p["apiKey"], json!("sk-123"));
        // Création : type envoyé, nom par défaut du préréglage.
        let p = save_payload(&preset, None, &FormFields { reasoning_effort: "high".into(), max_tokens: "2048".into(), ..fields() });
        assert_eq!(p["type"], json!("openai"));
        assert_eq!(p["label"], json!("OpenAI"));
        assert_eq!(p["baseUrl"], json!("http://127.0.0.1:1234/v1"));
        assert_eq!(p["options"], json!({"reasoningEffort": "high", "maxTokens": 2048}));
    }

    #[test]
    fn compatible_label_falls_back_to_host() {
        let preset = FormPreset::of("openai-compatible");
        assert_eq!(saved_label(&preset, "", "https://openrouter.ai/api/v1"), "OpenRouter");
        assert_eq!(saved_label(&preset, "", "https://llm.example.com/v1"), "llm.example.com");
        assert_eq!(saved_label(&preset, "  Mon serveur ", "https://x.y"), "Mon serveur");
        let anthropic = FormPreset::of("anthropic");
        let o = build_options("anthropic", None, &FormFields { effort: "max".into(), thinking: true, ..Default::default() });
        assert_eq!(o, json!({"effort": "max", "thinking": true}));
        assert!(anthropic.cloud);
        let unknown = FormPreset::of("mystere");
        assert_eq!(unknown.title, "mystere");
        assert_eq!(unknown.key, KeyNeed::Optional);
    }

    #[test]
    fn test_payload_reuses_stored_key() {
        let current = json!({"id": "groq", "hasApiKey": true});
        let p = connection_payload("openai-compatible", "https://api.groq.com/openai/v1", &FormFields::default(), Some(&current));
        assert_eq!(p, json!({"type": "openai-compatible", "baseUrl": "https://api.groq.com/openai/v1", "id": "groq"}));
        let p = connection_payload("openai-compatible", "u", &FormFields { clear_key: true, ..Default::default() }, Some(&current));
        assert!(p.get("id").is_none());
        let p = connection_payload("openai", "u", &FormFields { api_key: "k".into(), ..Default::default() }, Some(&current));
        assert_eq!(p["apiKey"], json!("k"));
        assert!(p.get("id").is_none());
    }

    #[test]
    fn test_outcome_reads_server_answers() {
        assert_eq!(test_outcome(Ok(json!({"ok": true, "models": [{"id": "m"}]}))), TestState::Ok(vec![ModelInfo { id: "m".into(), label: "m".into() }]));
        assert_eq!(test_outcome(Ok(json!({"ok": false, "error": "Refusé"}))), TestState::Error("Refusé".into()));
        assert_eq!(test_outcome(Ok(json!({}))), TestState::Error("Connexion impossible.".into()));
        let e = hector_core::ApiError { status: 400, message: "HTTP 400".into(), data: Some(json!({"ok": false, "error": "Type inconnu"})) };
        assert_eq!(test_outcome(Err(e)), TestState::Error("Type inconnu".into()));
        assert_eq!(models_found(1), "1 modèle trouvé");
        assert_eq!(models_found(3), "3 modèles trouvés");
    }

    #[test]
    fn model_selector_groups() {
        let list = vec![
            json!({"id": "lmstudio", "type": "lmstudio", "label": "LM Studio", "baseUrl": "http://127.0.0.1:1234/v1"}),
            json!({"id": "openai", "type": "openai", "label": "OpenAI"}),
            json!({"id": "ollama", "type": "ollama", "label": "Ollama", "enabled": false}),
        ];
        let mut by = HashMap::new();
        by.insert("lmstudio".to_owned(), ModelsState { status: ModelsStatus::Ok, models: vec![ModelInfo { id: "a".into(), label: "A".into() }] });
        by.insert("openai".to_owned(), ModelsState { status: ModelsStatus::Error("401".into()), models: vec![] });
        let g = model_groups(&list, &by, Some(("lmstudio", "a")));
        assert_eq!(g.len(), 2);
        assert_eq!(g[0].label, "LM Studio");
        assert_eq!(g[1].label, "OpenAI · cloud");
        assert_eq!(g[1].items, vec![Choice { value: None, label: "Injoignable".into() }]);
        assert_eq!(select_text(&list, &g, Some(("lmstudio", "a"))), "A");
        // Modèle actif absent de la liste ; fournisseur désactivé signalé.
        let g = model_groups(&list, &by, Some(("ollama", "llama3")));
        assert_eq!(g.len(), 3);
        assert_eq!(g[2].label, "Ollama (désactivé)");
        assert_eq!(g[2].items[0].label, "llama3");
        assert_eq!(g[2].items[1].label, "Chargement…");
        let g = model_groups(&list, &by, Some(("lmstudio", "b")));
        assert_eq!(select_text(&list, &g, Some(("lmstudio", "b"))), "b (indisponible)");
        assert_eq!(select_text(&list, &g, Some(("disparu", "m"))), "m (fournisseur « disparu » introuvable)");
        assert_eq!(select_text(&list, &g, None), "Choisir un modèle…");
        assert_eq!(select_text(&[], &[], None), "Aucun fournisseur activé");
    }

    #[test]
    fn deleting_the_active_provider_picks_another() {
        let list = vec![json!({"id": "a", "enabled": false}), json!({"id": "b"}), json!({"id": "c"})];
        assert_eq!(selection_after_delete(&list, Some(&json!({"activeProviderId": "c", "activeModel": "m"}))), (Some("c".into()), Some("m".into())));
        assert_eq!(selection_after_delete(&list, Some(&json!({"activeProviderId": "a", "activeModel": "m"}))), (Some("b".into()), None));
        assert_eq!(selection_after_delete(&list, None), (Some("b".into()), None));
        assert_eq!(selection_after_delete(&[], None), (None, None));
    }

    #[test]
    fn advanced_section_and_efforts() {
        let anthropic = FormPreset::of("anthropic");
        assert!(!advanced_open_initially(&anthropic, None));
        assert!(advanced_open_initially(&anthropic, Some(&json!({"baseUrl": "https://proxy.example.com"}))));
        assert!(!advanced_open_initially(&anthropic, Some(&json!({"baseUrl": "https://api.anthropic.com/"}))));
        assert!(advanced_open_initially(&FormPreset::of("lmstudio"), Some(&json!({"options": {"maxTokens": 100}}))));
        let o = effort_options(ANTHROPIC_EFFORTS, "ultra");
        assert_eq!(o.first().unwrap().1, "Automatique");
        assert_eq!(o[1].1, "Faible (low)");
        assert_eq!(o.last().unwrap().0, "ultra");
        assert_eq!(unwrap_provider(json!({"provider": {"id": "x"}})), json!({"id": "x"}));
        assert_eq!(provider_list(json!({"providers": [1]})).len(), 1);
    }
}
