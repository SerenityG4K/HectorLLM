//! Petits utilitaires : identifiants, dates et nombres au format français.

use std::hash::{BuildHasher, Hasher};
use std::time::{SystemTime, UNIX_EPOCH};

/// Millisecondes depuis l'époque Unix.
pub fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

fn base36(mut n: u64) -> String {
    const DIGITS: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    if n == 0 {
        return "0".into();
    }
    let mut out = Vec::new();
    while n > 0 {
        out.push(DIGITS[(n % 36) as usize]);
        n /= 36;
    }
    out.reverse();
    String::from_utf8(out).unwrap_or_default()
}

fn random_u64() -> u64 {
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u128(SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0));
    h.finish()
}

/// Identifiant court et unique (même forme que l'ancienne interface :
/// horodatage en base 36 suivi de 6 caractères aléatoires).
pub fn uid() -> String {
    let rand = base36(random_u64());
    let tail: String = rand.chars().rev().take(6).collect();
    format!("{}{}", base36(now_ms() as u64), tail)
}

/// Entier avec espaces fines insécables entre les milliers (« 12 345 »).
pub fn format_int(n: i64) -> String {
    let s = n.unsigned_abs().to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push('\u{202F}');
        }
        out.push(c);
    }
    if n < 0 { format!("-{out}") } else { out }
}

/// Nombre décimal à la française (virgule), `digits` chiffres après la virgule.
pub fn format_dec(x: f64, digits: usize) -> String {
    format!("{x:.digits$}").replace('.', ",")
}

/// Nombre de jetons abrégé (« 1,2 k », « 32 k »).
pub fn format_tokens(n: i64) -> String {
    let a = n.abs() as f64;
    if a >= 1_000_000.0 {
        format!("{} M", format_dec(n as f64 / 1_000_000.0, 1).trim_end_matches(",0"))
    } else if a >= 10_000.0 {
        format!("{} k", (n as f64 / 1000.0).round() as i64)
    } else if a >= 1000.0 {
        format!("{} k", format_dec(n as f64 / 1000.0, 1).trim_end_matches(",0"))
    } else {
        n.to_string()
    }
}

/// Taille en octets lisible (« 12,4 Ko »).
pub fn format_bytes(n: u64) -> String {
    const UNITS: [&str; 5] = ["o", "Ko", "Mo", "Go", "To"];
    let mut x = n as f64;
    let mut u = 0;
    while x >= 1024.0 && u < UNITS.len() - 1 {
        x /= 1024.0;
        u += 1;
    }
    if u == 0 { format!("{n} o") } else { format!("{} {}", format_dec(x, 1).trim_end_matches(",0"), UNITS[u]) }
}

/// Durée en secondes (« 6,3 s », « 2 min 05 s »).
pub fn format_duration(secs: f64) -> String {
    if secs < 60.0 {
        format!("{} s", format_dec(secs, 1))
    } else {
        let total = secs.round() as i64;
        let (h, m, s) = (total / 3600, (total % 3600) / 60, total % 60);
        if h > 0 { format!("{h} h {m:02} min") } else { format!("{m} min {s:02} s") }
    }
}

/// Date relative (« à l'instant », « il y a 5 min », « hier », « 3 mars »).
pub fn relative_time(ms: i64) -> String {
    let now = now_ms();
    let diff = (now - ms).max(0) / 1000;
    if diff < 45 {
        return "à l’instant".into();
    }
    if diff < 3600 {
        return format!("il y a {} min", (diff / 60).max(1));
    }
    if diff < 86_400 {
        return format!("il y a {} h", diff / 3600);
    }
    if diff < 2 * 86_400 {
        return "hier".into();
    }
    if diff < 7 * 86_400 {
        return format!("il y a {} jours", diff / 86_400);
    }
    short_date(ms)
}

const MONTHS: [&str; 12] = ["janv.", "févr.", "mars", "avr.", "mai", "juin", "juil.", "août", "sept.", "oct.", "nov.", "déc."];

/// Date courte (« 3 mars 2026 » ; l'année est omise si c'est l'année en cours).
pub fn short_date(ms: i64) -> String {
    let Ok(dt) = time::OffsetDateTime::from_unix_timestamp(ms / 1000) else { return String::new() };
    let offset = time::UtcOffset::current_local_offset().unwrap_or(time::UtcOffset::UTC);
    let dt = dt.to_offset(offset);
    let now = time::OffsetDateTime::now_utc().to_offset(offset);
    let month = MONTHS[(dt.month() as usize).saturating_sub(1).min(11)];
    if dt.year() == now.year() { format!("{} {}", dt.day(), month) } else { format!("{} {} {}", dt.day(), month, dt.year()) }
}

/// Heure locale « 14:05 ».
pub fn clock(ms: i64) -> String {
    let Ok(dt) = time::OffsetDateTime::from_unix_timestamp(ms / 1000) else { return String::new() };
    let offset = time::UtcOffset::current_local_offset().unwrap_or(time::UtcOffset::UTC);
    let dt = dt.to_offset(offset);
    format!("{:02}:{:02}", dt.hour(), dt.minute())
}

/// Mois local (1 à 12) d'un instant.
pub fn local_month(ms: i64) -> u8 {
    let offset = time::UtcOffset::current_local_offset().unwrap_or(time::UtcOffset::UTC);
    time::OffsetDateTime::from_unix_timestamp(ms / 1000).map_or(1, |dt| dt.to_offset(offset).month() as u8)
}

/// Coupe `text` à `max` caractères avec une ellipse.
pub fn ellipsize(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
    out = out.trim_end().to_owned();
    out.push('…');
    out
}

/// Pluriel français simple (« 1 fichier », « 3 fichiers »).
pub fn plural(n: i64, one: &str, many: &str) -> String {
    format!("{} {}", format_int(n), if n.abs() <= 1 { one } else { many })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_like_french() {
        assert_eq!(format_int(1234567), "1\u{202F}234\u{202F}567");
        assert_eq!(format_dec(6.25, 1), "6,2");
        assert_eq!(format_tokens(1234), "1,2 k");
        assert_eq!(format_tokens(32768), "33 k");
        assert_eq!(format_bytes(2048), "2 Ko");
        assert_eq!(format_duration(6.3), "6,3 s");
        assert_eq!(format_duration(125.0), "2 min 05 s");
        assert_eq!(ellipsize("abcdef", 4), "abc…");
        assert_eq!(plural(1, "fichier", "fichiers"), "1 fichier");
        assert_eq!(plural(3, "fichier", "fichiers"), "3 fichiers");
    }

    #[test]
    fn uids_are_unique_and_short() {
        let a = uid();
        let b = uid();
        assert_ne!(a, b);
        assert!(a.len() >= 10 && a.chars().all(|c| c.is_ascii_alphanumeric()));
    }
}
