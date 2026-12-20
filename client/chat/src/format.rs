//! Horodatage des messages (`formatMessageTime` et `fullDateTime` de `Message.jsx`).

use time::{OffsetDateTime, UtcOffset};

const MONTHS_SHORT: [&str; 12] = ["janv.", "févr.", "mars", "avr.", "mai", "juin", "juil.", "août", "sept.", "oct.", "nov.", "déc."];
const MONTHS_LONG: [&str; 12] = ["janvier", "février", "mars", "avril", "mai", "juin", "juillet", "août", "septembre", "octobre", "novembre", "décembre"];

fn local(ms: i64, offset: UtcOffset) -> Option<OffsetDateTime> {
    OffsetDateTime::from_unix_timestamp(ms.div_euclid(1000)).ok().map(|d| d.to_offset(offset))
}

fn offset() -> UtcOffset {
    UtcOffset::current_local_offset().unwrap_or(UtcOffset::UTC)
}

/// Sous un message : l'heure si envoyé aujourd'hui, sinon la date seule (avec
/// l'année si ce n'est pas l'année en cours).
pub fn message_time(ms: i64) -> String {
    message_time_at(ms, hector_core::util::now_ms(), offset())
}

pub fn message_time_at(ms: i64, now_ms: i64, offset: UtcOffset) -> String {
    if ms <= 0 {
        return String::new();
    }
    let (Some(d), Some(now)) = (local(ms, offset), local(now_ms, offset)) else { return String::new() };
    if d.date() == now.date() {
        return format!("{:02}:{:02}", d.hour(), d.minute());
    }
    let month = MONTHS_SHORT[d.month() as usize - 1];
    if d.year() == now.year() { format!("{} {month}", d.day()) } else { format!("{} {month} {}", d.day(), d.year()) }
}

/// Infobulle : date et heure complètes (« 5 décembre 2026 à 14:05 »).
pub fn full_date_time(ms: i64) -> String {
    full_date_time_at(ms, offset())
}

pub fn full_date_time_at(ms: i64, offset: UtcOffset) -> String {
    if ms <= 0 {
        return String::new();
    }
    let Some(d) = local(ms, offset) else { return String::new() };
    format!("{} {} {} à {:02}:{:02}", d.day(), MONTHS_LONG[d.month() as usize - 1], d.year(), d.hour(), d.minute())
}

#[cfg(test)]
mod tests {
    use super::*;

    // 5 décembre 2026, 14:05:00 UTC.
    const T: i64 = 1_796_479_500_000;

    #[test]
    fn today_shows_the_time_otherwise_the_date() {
        let utc = UtcOffset::UTC;
        assert_eq!(message_time_at(T, T + 3_600_000, utc), "14:05");
        assert_eq!(message_time_at(T, T + 2 * 86_400_000, utc), "5 déc.");
        assert_eq!(message_time_at(T, T + 400 * 86_400_000, utc), "5 déc. 2026");
        assert_eq!(message_time_at(0, T, utc), "");
    }

    #[test]
    fn full_date_in_french() {
        assert_eq!(full_date_time_at(T, UtcOffset::UTC), "5 décembre 2026 à 14:05");
        let paris = UtcOffset::from_hms(1, 0, 0).unwrap();
        assert_eq!(full_date_time_at(T, paris), "5 décembre 2026 à 15:05");
    }
}
