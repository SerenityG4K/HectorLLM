//! Lecture tolérante du JSON du serveur, avec les mêmes règles que l'ancien client
//! JavaScript (chaîne vide = absente, `!!x`, `String(x)`…).

use serde_json::{Map, Number, Value};

pub type JsonMap = Map<String, Value>;

/// Valeur « vraie » au sens de JavaScript (`!!v`).
pub fn truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|f| f != 0.0 && !f.is_nan()),
        Some(Value::String(s)) => !s.is_empty(),
        Some(_) => true,
    }
}

/// Champ chaîne non vide (`obj.key` « vrai » et de type chaîne).
pub fn str_nonempty(m: &JsonMap, key: &str) -> Option<String> {
    m.get(key).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned)
}

/// Champ chaîne, même vide.
pub fn str_any(m: &JsonMap, key: &str) -> Option<String> {
    m.get(key).and_then(Value::as_str).map(str::to_owned)
}

/// Entier (les nombres décimaux sont tronqués, comme `Math.trunc`).
pub fn int(v: &Value) -> Option<i64> {
    match v {
        Value::Number(n) => n.as_i64().or_else(|| n.as_u64().map(|u| u as i64)).or_else(|| n.as_f64().filter(|f| f.is_finite()).map(|f| f as i64)),
        _ => None,
    }
}

pub fn int_field(m: &JsonMap, key: &str) -> Option<i64> {
    m.get(key).and_then(int)
}

/// Entier positif (numéros de séquence) : nombre ou chaîne de chiffres.
pub fn seq_of(v: &Value) -> Option<u64> {
    match v {
        Value::Number(n) => n.as_u64().or_else(|| n.as_f64().filter(|f| f.is_finite() && *f >= 0.0).map(|f| f as u64)),
        Value::String(s) if !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) => s.parse().ok(),
        _ => None,
    }
}

pub fn bool_field(m: &JsonMap, key: &str) -> bool {
    truthy(m.get(key))
}

/// Nombre au format de JavaScript (`String(1)` = « 1 », pas « 1.0 »).
pub fn js_number(n: &Number) -> String {
    if let Some(i) = n.as_i64() {
        return i.to_string();
    }
    if let Some(u) = n.as_u64() {
        return u.to_string();
    }
    match n.as_f64() {
        Some(f) if f.is_finite() && f.fract() == 0.0 && f.abs() < 1e21 => format!("{}", f as i128),
        Some(f) => format!("{f}"),
        None => n.to_string(),
    }
}

/// `String(v)` de JavaScript, sauf pour les objets (rendus en JSON, plus utile qu'« [object Object] »).
pub fn js_string(v: &Value) -> String {
    match v {
        Value::Null => "null".into(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => js_number(n),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// Texte d'un champ facultatif : chaîne telle quelle, null/absent → None, autre → [`js_string`].
pub fn opt_text(v: Option<&Value>) -> Option<String> {
    match v {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.clone()),
        Some(other) => Some(js_string(other)),
    }
}

/// Valeur facultative : null/absent → None.
pub fn opt_value(v: Option<&Value>) -> Option<Value> {
    match v {
        None | Some(Value::Null) => None,
        Some(other) => Some(other.clone()),
    }
}

/// Liste de chaînes (les autres éléments sont ignorés).
pub fn str_list(v: Option<&Value>) -> Vec<String> {
    v.and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default()
}

/// Nombre de caractères (les longueurs JavaScript comptent des unités UTF-16 ; les
/// caractères Unicode sont l'équivalent le plus proche et ne coupent jamais une lettre).
pub fn char_len(s: &str) -> usize {
    s.chars().count()
}

/// Les `n` premiers caractères.
pub fn take_chars(s: &str, n: usize) -> &str {
    match s.char_indices().nth(n) {
        Some((i, _)) => &s[..i],
        None => s,
    }
}

/// Les `n` derniers caractères.
pub fn last_chars(s: &str, n: usize) -> &str {
    if n == 0 {
        return "";
    }
    match s.char_indices().rev().nth(n - 1) {
        Some((i, _)) => &s[i..],
        None => s,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn js_like_reading() {
        assert!(!truthy(Some(&json!(""))));
        assert!(!truthy(Some(&json!(0))));
        assert!(truthy(Some(&json!({}))));
        assert_eq!(js_string(&json!(3.0)), "3");
        assert_eq!(js_string(&json!(1.5)), "1.5");
        assert_eq!(seq_of(&json!("42")), Some(42));
        assert_eq!(seq_of(&json!("4a")), None);
        assert_eq!(take_chars("héllo", 2), "hé");
        assert_eq!(last_chars("héllo", 4), "éllo");
        assert_eq!(last_chars("ab", 5), "ab");
    }
}
