//! Brouillon de la fenêtre des réglages (`SettingsModal.jsx`) : modèle actif,
//! confidentialité, instructions personnalisées, outils, paramètres d'inférence et
//! Hector Code, envoyés ensemble par « Enregistrer ». Fonctions pures, testées.

use std::collections::BTreeSet;

use hector_core::JsonExt;
use serde_json::{Value, json};

use crate::code_logic::{CodeDraft, code_draft_from};
use crate::instructions_tab::{self, Instruction};

/// Objet `defaults` complété par `over` (les clés de `over` l'emportent).
pub fn with_defaults(defaults: Value, over: Option<&Value>) -> Value {
    let mut out = defaults.as_object().cloned().unwrap_or_default();
    if let Some(Value::Object(o)) = over {
        for (k, v) in o {
            out.insert(k.clone(), v.clone());
        }
    }
    Value::Object(out)
}

/// Lecture d'un booléen (défaut si absent ou d'un autre type).
pub fn flag(v: &Value, key: &str, default: bool) -> bool {
    v.get(key).and_then(Value::as_bool).unwrap_or(default)
}

pub fn set(v: &mut Value, key: &str, value: Value) {
    if let Value::Object(m) = v {
        m.insert(key.to_owned(), value);
    }
}

/// Brouillon complet de la fenêtre.
#[derive(Clone, Debug, PartialEq)]
pub struct Draft {
    pub active_provider_id: Option<String>,
    pub active_model: Option<String>,
    pub privacy: Value,
    pub tools: Value,
    pub generation: Value,
    pub generation_dirty: bool,
    pub code: CodeDraft,
    pub code_dirty: bool,
    /// Champs de `code` modifiés ici (les autres sont relus du serveur avant l'envoi).
    pub code_touched: BTreeSet<&'static str>,
    /// Instructions personnalisées (`customInstructions`), envoyées complètes si modifiées.
    pub instructions: Vec<Instruction>,
    pub instructions_dirty: bool,
}

impl Draft {
    pub fn from_settings(s: &Value) -> Self {
        Draft {
            active_provider_id: s.opt_str("activeProviderId").map(str::to_owned),
            active_model: s.opt_str("activeModel").map(str::to_owned),
            privacy: with_defaults(
                json!({
                    "searchConversations": true,
                    "autoMemory": false,
                    "autoMemoryMode": "idle",
                    "autoMemoryIdleSeconds": 120,
                    "autoMemoryEveryMessages": 20,
                }),
                s.get("privacy"),
            ),
            tools: with_defaults(json!({ "enabled": false, "webFetch": false, "webSearch": false, "searxngUrl": "" }), s.get("tools")),
            generation: with_defaults(json!({ "managedBy": "server" }), s.get("generation")),
            generation_dirty: false,
            code: code_draft_from(s.get("code")),
            code_dirty: false,
            code_touched: BTreeSet::new(),
            instructions: instructions_tab::from_settings(s.get("customInstructions")),
            instructions_dirty: false,
        }
    }

    /// Note une modification de l'onglet Hector Code (`fields` : clés de `code` touchées).
    pub fn touch_code(&mut self, fields: &[&'static str]) {
        self.code_dirty = true;
        self.code_touched.extend(fields.iter().copied());
    }

    /// Correctif envoyé par « Enregistrer ». Les fournisseurs n'y figurent pas :
    /// `/api/providers` les a déjà enregistrés (renvoyer une copie pourrait
    /// ressusciter un fournisseur supprimé).
    pub fn patch(&self, code: Option<Value>) -> Value {
        let mut p = json!({
            "activeProviderId": self.active_provider_id,
            "activeModel": self.active_model,
            "privacy": self.privacy,
            "tools": self.tools,
        });
        if let Some(c) = code {
            p["code"] = c;
        }
        if self.generation_dirty {
            p["generation"] = self.generation.clone();
        }
        if self.instructions_dirty {
            p["customInstructions"] = instructions_tab::to_value(&self.instructions);
        }
        p
    }

    /// Champs de `code` à reprendre du serveur (non modifiés ici).
    pub fn untouched_server_fields(&self) -> Vec<&'static str> {
        ["projectRules", "recentDirs"].into_iter().filter(|k| !self.code_touched.contains(k)).collect()
    }

    /// Le serveur suit-il la température de l'application (`generation.managedBy = app`) ?
    pub fn inference_by_app(&self) -> bool {
        self.generation.str_of("managedBy") == "app"
    }
}

/// Reprend dans `code` les valeurs courantes du serveur pour `fields`.
pub fn refresh_code_fields(code: &mut Value, fresh: Option<&Value>, fields: &[&str]) {
    let Some(fresh_code) = fresh.and_then(|f| f.get("code")).and_then(Value::as_object) else { return };
    for key in fields {
        if let Some(v) = fresh_code.get(*key) {
            set(code, key, v.clone());
        }
    }
}

// --- Moteurs de recherche ----------------------------------------------------------

/// Moteur de recherche décrit par le serveur (`/api/settings/search-providers`).
#[derive(Clone, Debug, PartialEq, Default)]
pub struct SearchProvider {
    pub id: String,
    pub label: String,
    pub hint: String,
    pub needs: Vec<String>,
    pub url_label: String,
    pub url_placeholder: String,
    pub key_label: String,
    pub engine_id_label: String,
}

pub fn search_catalogue(v: &Value) -> Vec<SearchProvider> {
    v.arr_of("providers")
        .iter()
        .filter(|p| !p.str_of("id").is_empty())
        .map(|p| SearchProvider {
            id: p.str_of("id").to_owned(),
            label: p.str_of("label").to_owned(),
            hint: p.str_of("hint").to_owned(),
            needs: p.arr_of("needs").iter().filter_map(|n| n.as_str().map(str::to_owned)).collect(),
            url_label: p.str_of("urlLabel").to_owned(),
            url_placeholder: p.str_of("urlPlaceholder").to_owned(),
            key_label: p.str_of("keyLabel").to_owned(),
            engine_id_label: p.str_of("engineIdLabel").to_owned(),
        })
        .collect()
}

/// Moteur choisi. Une installation antérieure au choix n'a pas de `searchProvider` :
/// une URL SearXNG renseignée voulait alors dire « cherche par SearXNG ».
pub fn search_provider_id(tools: &Value) -> String {
    match tools.opt_str("searchProvider") {
        Some(p) => p.to_owned(),
        None if !tools.str_of("searxngUrl").trim().is_empty() => "searxng".into(),
        None => "builtin".into(),
    }
}

/// Le moteur choisi attend-il encore un champ ?
pub fn search_incomplete(tools: &Value, catalogue: &[SearchProvider]) -> bool {
    let id = search_provider_id(tools);
    let Some(p) = catalogue.iter().find(|p| p.id == id) else { return false };
    p.needs.iter().any(|need| {
        let key = match need.as_str() {
            "url" => "searxngUrl",
            "key" => "searchApiKey",
            "engineId" => "searchEngineId",
            _ => return false,
        };
        tools.str_of(key).trim().is_empty()
    })
}

// --- Paramètres d'inférence --------------------------------------------------------

/// Paramètre d'inférence (`InferenceSettings.jsx`).
pub struct Param {
    pub key: &'static str,
    pub label: &'static str,
    pub desc: &'static str,
    pub min: f64,
    pub max: f64,
    pub integer: bool,
}

pub const PARAMS: &[Param] = &[
    Param { key: "temperature", label: "Température", desc: "Créativité des réponses (0 = déterministe).", min: 0.0, max: 2.0, integer: false },
    Param { key: "topP", label: "Top P", desc: "Échantillonnage par masse de probabilité (0 à 1).", min: 0.0, max: 1.0, integer: false },
    Param { key: "topK", label: "Top K", desc: "Nombre de jetons candidats (entier).", min: 1.0, max: 1000.0, integer: true },
    Param { key: "minP", label: "Min P", desc: "Probabilité minimale relative (0 à 1).", min: 0.0, max: 1.0, integer: false },
    Param { key: "repeatPenalty", label: "Pénalité de répétition", desc: "Au-dessus de 1, décourage les répétitions.", min: 0.5, max: 2.0, integer: false },
    Param { key: "maxTokens", label: "Longueur maximale de réponse", desc: "En jetons (vide = limite du modèle).", min: 1.0, max: 1_000_000.0, integer: true },
];

/// Saisie d'un paramètre : `Ok(None)` = vide (non envoyé), `Ok(Some)` = valeur valide.
pub fn parse_param(text: &str, p: &Param) -> Result<Option<f64>, ()> {
    let raw = text.trim().replacen(',', ".", 1);
    if raw.is_empty() {
        return Ok(None);
    }
    let lower = raw.to_ascii_lowercase();
    if lower.contains("inf") || lower.contains("nan") {
        return Err(());
    }
    let n: f64 = raw.parse().map_err(|_| ())?;
    let ok = n.is_finite() && n >= p.min && n <= p.max && (!p.integer || n.fract() == 0.0);
    if ok { Ok(Some(n)) } else { Err(()) }
}

/// Valeur JSON d'un paramètre (entier sans décimale).
pub fn param_value(n: Option<f64>, p: &Param) -> Value {
    match n {
        None => Value::Null,
        Some(n) if p.integer => json!(n as i64),
        Some(n) => json!(n),
    }
}

/// Champ « secondes d'inactivité » / « nombre de messages » : borne basse, comme le
/// `Math.max(min, Number(v) || 0)` d'origine. `None` si la saisie n'est pas un nombre.
pub fn clamp_count(text: &str, min: i64) -> Option<i64> {
    let t = text.trim();
    if t.is_empty() {
        return Some(min);
    }
    t.replacen(',', ".", 1).parse::<f64>().ok().filter(|f| f.is_finite()).map(|f| (f as i64).max(min))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn draft_takes_server_values_over_defaults() {
        let s = json!({
            "activeProviderId": "lmstudio", "activeModel": "modele-test",
            "privacy": {"searchConversations": false, "generateMemory": true},
            "tools": {"enabled": true, "files": true},
            "generation": {"managedBy": "app", "temperature": 0.7},
            "code": {"defaultMode": "plan"}
        });
        let d = Draft::from_settings(&s);
        assert_eq!(d.active_provider_id.as_deref(), Some("lmstudio"));
        assert!(!flag(&d.privacy, "searchConversations", true));
        assert!(!flag(&d.privacy, "autoMemory", true));
        assert_eq!(d.privacy["autoMemoryIdleSeconds"], json!(120));
        assert!(flag(&d.tools, "files", false));
        assert!(!flag(&d.tools, "webSearch", true));
        assert!(d.inference_by_app());
        assert_eq!(d.code.default_mode, "plan");
        let empty = Draft::from_settings(&json!({"activeModel": null}));
        assert_eq!(empty.active_model, None);
        assert_eq!(empty.generation["managedBy"], json!("server"));
    }

    #[test]
    fn patch_sends_only_what_changed() {
        let mut d = Draft::from_settings(&json!({"activeProviderId": "a", "activeModel": "m"}));
        let p = d.patch(None);
        assert_eq!(p["activeProviderId"], json!("a"));
        assert!(p.get("code").is_none() && p.get("generation").is_none() && p.get("providers").is_none());
        set(&mut d.privacy, "autoMemory", json!(true));
        d.generation_dirty = true;
        d.active_model = None;
        let p = d.patch(Some(json!({"defaultMode": "plan"})));
        assert_eq!(p["privacy"]["autoMemory"], json!(true));
        assert_eq!(p["activeModel"], Value::Null);
        assert_eq!(p["generation"]["managedBy"], json!("server"));
        assert_eq!(p["code"]["defaultMode"], json!("plan"));
        assert!(p.get("customInstructions").is_none());
    }

    #[test]
    fn instructions_are_sent_whole_once_touched() {
        let mut d = Draft::from_settings(&json!({"customInstructions": [
            {"id": "a", "title": "Ton", "text": "Sois bref.", "enabled": true, "scope": "all"},
            {"id": "b", "title": "Code", "text": "Rust idiomatique.", "enabled": true, "scope": "code"}
        ]}));
        assert_eq!(d.instructions.len(), 2);
        assert!(d.patch(None).get("customInstructions").is_none(), "inchangées : rien n'est envoyé");
        d.instructions.swap(0, 1);
        d.instructions[1].enabled = false;
        d.instructions_dirty = true;
        let p = d.patch(None);
        let list = p["customInstructions"].as_array().expect("liste complète");
        assert_eq!(list.len(), 2);
        assert_eq!((list[0]["id"].as_str(), list[1]["enabled"].as_bool()), (Some("b"), Some(false)));
        // Tout supprimer envoie une liste vide (et non rien).
        d.instructions.clear();
        assert_eq!(d.patch(None)["customInstructions"], json!([]));
    }

    #[test]
    fn untouched_code_fields_come_from_server() {
        let mut d = Draft::from_settings(&json!({}));
        assert_eq!(d.untouched_server_fields(), ["projectRules", "recentDirs"]);
        d.touch_code(&["recentDirs"]);
        assert!(d.code_dirty);
        assert_eq!(d.untouched_server_fields(), ["projectRules"]);
        let mut code = json!({"projectRules": {}, "recentDirs": []});
        refresh_code_fields(&mut code, Some(&json!({"code": {"projectRules": {"C:/x": {"allow": ["Edit"]}}}})), &["projectRules"]);
        assert_eq!(code["projectRules"]["C:/x"]["allow"][0], json!("Edit"));
    }

    #[test]
    fn search_provider_resolution() {
        let cat = search_catalogue(&json!({"providers": [
            {"id": "builtin", "label": "Moteurs intégrés", "needs": []},
            {"id": "searxng", "label": "Instance SearXNG", "needs": ["url"], "urlLabel": "Adresse"},
            {"id": "google", "label": "Google", "needs": ["key", "engineId"]}
        ]}));
        assert_eq!(cat.len(), 3);
        assert_eq!(search_provider_id(&json!({})), "builtin");
        assert_eq!(search_provider_id(&json!({"searxngUrl": "http://x"})), "searxng");
        assert_eq!(search_provider_id(&json!({"searchProvider": "google"})), "google");
        assert!(!search_incomplete(&json!({}), &cat));
        assert!(search_incomplete(&json!({"searchProvider": "searxng"}), &cat));
        assert!(search_incomplete(&json!({"searchProvider": "google", "searchApiKey": "k"}), &cat));
        assert!(!search_incomplete(&json!({"searchProvider": "google", "searchApiKey": "k", "searchEngineId": "cx"}), &cat));
    }

    #[test]
    fn inference_params_are_validated() {
        let t = &PARAMS[0];
        let k = &PARAMS[2];
        assert_eq!(parse_param("", t), Ok(None));
        assert_eq!(parse_param("0,7", t), Ok(Some(0.7)));
        assert_eq!(parse_param("2.5", t), Err(()));
        assert_eq!(parse_param("abc", t), Err(()));
        assert_eq!(parse_param("NaN", t), Err(()));
        assert_eq!(parse_param("40", k), Ok(Some(40.0)));
        assert_eq!(parse_param("40.5", k), Err(()));
        assert_eq!(param_value(Some(40.0), k), json!(40));
        assert_eq!(param_value(Some(0.7), t), json!(0.7));
        assert_eq!(param_value(None, t), Value::Null);
        assert_eq!(clamp_count("10", 30), Some(30));
        assert_eq!(clamp_count("90", 30), Some(90));
        assert_eq!(clamp_count("", 1), Some(1));
        assert_eq!(clamp_count("x", 1), None);
    }
}
