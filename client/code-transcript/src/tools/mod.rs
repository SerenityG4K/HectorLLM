//! Rendus par famille d'outils (`blocks/{File,Search,Shell,Web,Meta}Tools.jsx`, puis les
//! outils ajoutés depuis : sous-agents, tâches, planification, worktrees et LSP, remises
//! à l'utilisateur, MCP, navigateur intégré et serveurs de dev, terminal intégré,
//! contrôle de l'ordinateur, sessions passées) et
//! petites lectures tolérantes du JSON des outils (sémantique JavaScript : `Number()`,
//! `typeof`, valeurs « vraies »).

pub(crate) mod agents;
pub(crate) mod browser;
pub(crate) mod computer;
pub(crate) mod files;
pub(crate) mod mcp;
pub(crate) mod meta;
pub(crate) mod report;
pub(crate) mod schedule;
pub(crate) mod search;
pub(crate) mod sessions;
pub(crate) mod shell;
pub(crate) mod tasks;
pub(crate) mod terminal;
pub(crate) mod web;
pub(crate) mod workspace;

use hector_code_model::ToolBlock;
use hector_code_model::format::{as_text, pick};
use serde_json::{Map, Value};

/// `block.display` s'il s'agit d'un objet.
pub(crate) fn disp(b: &ToolBlock) -> Option<&Map<String, Value>> {
    b.display.as_ref().and_then(Value::as_object)
}

/// Champ non nul de `display`.
pub(crate) fn dget<'a>(b: &'a ToolBlock, key: &str) -> Option<&'a Value> {
    disp(b).and_then(|d| d.get(key)).filter(|v| !v.is_null())
}

/// Champ texte de `display`.
pub(crate) fn dstr<'a>(b: &'a ToolBlock, key: &str) -> Option<&'a str> {
    dget(b, key).and_then(Value::as_str)
}

/// Sortie texte du bloc (`String(block.output || '')`).
pub(crate) fn out(b: &ToolBlock) -> &str {
    b.output.as_deref().unwrap_or_default()
}

/// `Number(v)` fini : null, '' et booléens → None (`num` de FileTools).
pub(crate) fn num(v: Option<&Value>) -> Option<f64> {
    match v? {
        Value::Number(n) => n.as_f64().filter(|f| f.is_finite()),
        Value::String(s) => {
            let t = s.trim();
            if t.is_empty() {
                return None;
            }
            t.parse::<f64>().ok().filter(|f| f.is_finite())
        }
        _ => None,
    }
}

/// `typeof v === 'number' && Number.isFinite(v)`.
pub(crate) fn finite(v: Option<&Value>) -> Option<f64> {
    v.and_then(Value::as_f64).filter(|f| f.is_finite())
}

/// Valeur « vraie » au sens JavaScript.
pub(crate) fn truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|f| f != 0.0 && !f.is_nan()),
        Some(Value::String(s)) => !s.is_empty(),
        Some(_) => true,
    }
}

/// Premier argument présent parmi `keys`, en texte.
pub(crate) fn pick_text(input: &Value, keys: &[&str]) -> Option<String> {
    pick(input, keys).map(as_text)
}

/// Premier argument présent parmi `keys` s'il est une chaîne.
pub(crate) fn pick_str<'a>(input: &'a Value, keys: &[&str]) -> Option<&'a str> {
    pick(input, keys).and_then(Value::as_str)
}

/// Liste de chaînes non vides (`stringList`) ; None si ce n'est pas une liste.
pub(crate) fn string_list(v: Option<&Value>) -> Option<Vec<String>> {
    v.and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned).collect())
}

/// Entier affichable d'un nombre JavaScript.
pub(crate) fn int(f: f64) -> i64 {
    f as i64
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn js_number_semantics() {
        assert_eq!(num(Some(&json!(3))), Some(3.0));
        assert_eq!(num(Some(&json!("12"))), Some(12.0));
        assert_eq!(num(Some(&json!(""))), None);
        assert_eq!(num(Some(&json!(true))), None);
        assert_eq!(num(Some(&Value::Null)), None);
        assert_eq!(finite(Some(&json!("3"))), None, "typeof number seulement");
        assert!(truthy(Some(&json!([]))), "un tableau vide est vrai en JS");
        assert!(!truthy(Some(&json!(0))));
        assert_eq!(string_list(Some(&json!(["a", "", 3, "b"]))), Some(vec!["a".to_owned(), "b".to_owned()]));
    }
}
