//! Tâches planifiées : lecture de `GET /api/schedules`, formulaire (validation et
//! corps envoyé à `POST` / `PATCH /api/schedules`), exécutions récentes
//! (`GET /api/schedules/runs`) et dates en français. Fonctions pures, testées.
//!
//! Le serveur fait foi : il calcule l'expression cron, la prochaine exécution et
//! la description de la fréquence (« tous les jours à 8 h »). Le client ne fait que
//! vérifier la forme des champs avant l'envoi et relit une expression cron pour
//! préremplir le formulaire de modification.

use hector_core::JsonExt;
use serde_json::{Map, Value, json};
use time::{Date, Month, OffsetDateTime, UtcOffset, Weekday};

pub const MAX_TITLE: usize = 80;
pub const MAX_PROMPT: usize = 8000;

/// Tâche planifiée telle que le serveur la décrit.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Schedule {
    pub id: String,
    pub title: String,
    pub prompt: String,
    pub cron: Option<String>,
    pub run_at: Option<i64>,
    pub enabled: bool,
    /// Destination : toujours la même conversation (`target = same`).
    pub same_conversation: bool,
    pub provider_id: Option<String>,
    pub model: Option<String>,
    pub next_run: Option<i64>,
    pub last_run: Option<i64>,
    pub last_status: Option<String>,
    pub last_error: Option<String>,
    pub last_conversation_id: Option<String>,
    pub run_count: i64,
    /// Fréquence décrite en français par le serveur.
    pub frequency: String,
}

fn opt(v: &Value, key: &str) -> Option<String> {
    v.opt_str(key).map(str::to_owned)
}

impl Schedule {
    pub fn from_value(v: &Value) -> Option<Schedule> {
        let id = v.opt_str("id")?.to_owned();
        Some(Schedule {
            id,
            title: v.str_of("title").to_owned(),
            prompt: v.str_of("prompt").to_owned(),
            cron: opt(v, "cron"),
            run_at: v.i64_of("runAt"),
            enabled: v.bool_of("enabled"),
            same_conversation: v.str_of("target") == "same",
            provider_id: opt(v, "providerId"),
            model: opt(v, "model"),
            next_run: v.i64_of("nextRun"),
            last_run: v.i64_of("lastRun"),
            last_status: opt(v, "lastStatus"),
            last_error: opt(v, "lastError"),
            last_conversation_id: opt(v, "lastConversationId"),
            run_count: v.i64_of("runCount").unwrap_or(0),
            frequency: v.str_of("frequency").to_owned(),
        })
    }

    /// Dernière exécution réussie (`Some(true)`), en échec (`Some(false)`) ou aucune.
    pub fn last_ok(&self) -> Option<bool> {
        self.last_run?;
        self.last_status.as_deref().map(|s| s == "completed")
    }
}

/// Liste `{ schedules: [...] }`.
pub fn parse_list(v: &Value) -> Vec<Schedule> {
    v.arr_of("schedules").iter().filter_map(Schedule::from_value).collect()
}

// --- Exécutions récentes (notifications) ---------------------------------------------

/// Exécution terminée (`GET /api/schedules/runs`).
#[derive(Clone, Debug, PartialEq)]
pub struct Run {
    pub id: i64,
    pub schedule_id: String,
    pub title: String,
    pub ok: bool,
    pub conversation_id: Option<String>,
    pub error: Option<String>,
}

/// `{ runs: [...], last }`.
pub fn parse_runs(v: &Value) -> (Vec<Run>, Option<i64>) {
    let runs = v
        .arr_of("runs")
        .iter()
        .filter_map(|r| {
            Some(Run {
                id: r.i64_of("id")?,
                schedule_id: r.str_of("scheduleId").to_owned(),
                title: r.str_of("title").to_owned(),
                ok: r.str_of("status") == "completed",
                conversation_id: opt(r, "conversationId"),
                error: opt(r, "error"),
            })
        })
        .collect();
    (runs, v.i64_of("last"))
}

/// Curseur des notifications : la première relève fixe le point de départ sans
/// rien signaler (les exécutions d'avant le lancement de l'interface sont connues).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Cursor {
    last: Option<i64>,
}

impl Cursor {
    /// Chemin de la prochaine relève.
    pub fn path(&self) -> String {
        format!("/api/schedules/runs?since={}", self.last.unwrap_or(0))
    }

    /// Avance le curseur ; renvoie les exécutions à signaler.
    pub fn advance(&mut self, runs: Vec<Run>, last: Option<i64>) -> Vec<Run> {
        let newest = runs.iter().map(|r| r.id).max();
        let server_last = last.or(newest).unwrap_or(0);
        match self.last {
            None => {
                self.last = Some(server_last);
                Vec::new()
            }
            Some(cur) => {
                // Serveur redémarré : son compteur repart de zéro.
                if server_last < cur {
                    self.last = Some(server_last);
                    return Vec::new();
                }
                self.last = Some(server_last.max(cur));
                let mut fresh: Vec<Run> = runs.into_iter().filter(|r| r.id > cur).collect();
                fresh.sort_by_key(|r| r.id);
                fresh
            }
        }
    }
}

// --- Formulaire -------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Frequency {
    Once,
    Hourly,
    Daily,
    Weekdays,
    Weekly,
    Monthly,
    Cron,
}

pub const FREQUENCIES: [(Frequency, &str); 7] = [
    (Frequency::Once, "Une fois"),
    (Frequency::Hourly, "Toutes les heures"),
    (Frequency::Daily, "Tous les jours"),
    (Frequency::Weekdays, "Jours ouvrés (lundi au vendredi)"),
    (Frequency::Weekly, "Chaque semaine"),
    (Frequency::Monthly, "Chaque mois"),
    (Frequency::Cron, "Expression cron"),
];

impl Frequency {
    /// Valeur de `frequency` attendue par le serveur.
    pub fn key(self) -> &'static str {
        match self {
            Frequency::Once => "once",
            Frequency::Hourly => "hourly",
            Frequency::Daily => "daily",
            Frequency::Weekdays => "weekdays",
            Frequency::Weekly => "weekly",
            Frequency::Monthly => "monthly",
            Frequency::Cron => "cron",
        }
    }
}

/// Jours de la semaine, lundi d'abord (noms acceptés par le serveur).
pub const WEEKDAYS: [&str; 7] = ["lundi", "mardi", "mercredi", "jeudi", "vendredi", "samedi", "dimanche"];

/// Champs du formulaire de création et de modification.
#[derive(Clone, Debug, PartialEq)]
pub struct Form {
    pub title: String,
    pub prompt: String,
    pub frequency: Frequency,
    /// Heure « HH:MM » (une fois, jours, semaine, mois).
    pub time: String,
    /// Minute de chaque heure (toutes les heures).
    pub minute: String,
    /// Jour de la semaine, 0 = lundi.
    pub weekday: usize,
    /// Jour du mois (1 à 31).
    pub day: String,
    /// Date « AAAA-MM-JJ » (une fois).
    pub date: String,
    pub cron: String,
    pub same_conversation: bool,
    /// Fournisseur choisi ; vide = modèle par défaut du chat.
    pub provider_id: String,
    pub model: String,
}

impl Form {
    /// Formulaire vierge : tous les jours à 8 h ; date proposée : demain.
    pub fn new(today: Date) -> Self {
        let tomorrow = today.next_day().unwrap_or(today);
        Form {
            title: String::new(),
            prompt: String::new(),
            frequency: Frequency::Daily,
            time: "08:00".into(),
            minute: "0".into(),
            weekday: today.weekday().number_days_from_monday() as usize,
            day: today.day().to_string(),
            date: fmt_date(tomorrow),
            cron: String::new(),
            same_conversation: false,
            provider_id: String::new(),
            model: String::new(),
        }
    }

    /// Formulaire prérempli depuis une tâche existante.
    pub fn from_schedule(s: &Schedule, today: Date, offset: UtcOffset) -> Self {
        let mut f = Form::new(today);
        f.title = s.title.clone();
        f.prompt = s.prompt.clone();
        f.same_conversation = s.same_conversation;
        f.provider_id = s.provider_id.clone().unwrap_or_default();
        f.model = if f.provider_id.is_empty() { String::new() } else { s.model.clone().unwrap_or_default() };
        if let Some(at) = s.run_at {
            let dt = local(at, offset);
            f.frequency = Frequency::Once;
            f.date = fmt_date(dt.date());
            f.time = fmt_hm(dt.hour(), dt.minute());
        } else if let Some(c) = &s.cron {
            read_cron(c, &mut f);
        }
        f
    }

    /// Champs de fréquence du corps (`frequency` et ce qui l'accompagne).
    pub fn frequency_fields(&self) -> Result<Map<String, Value>, String> {
        let mut m = Map::new();
        m.insert("frequency".into(), json!(self.frequency.key()));
        let time = |m: &mut Map<String, Value>| -> Result<(), String> {
            let (h, mi) = parse_time(&self.time)?;
            m.insert("time".into(), json!(fmt_hm(h, mi)));
            Ok(())
        };
        match self.frequency {
            Frequency::Once => {
                let d = parse_date(&self.date)?;
                m.insert("date".into(), json!(fmt_date(d)));
                time(&mut m)?;
            }
            Frequency::Hourly => {
                let n = int_in(&self.minute, 0, 59, "Minute invalide (0 à 59).")?;
                m.insert("minute".into(), json!(n));
            }
            Frequency::Daily | Frequency::Weekdays => time(&mut m)?,
            Frequency::Weekly => {
                m.insert("weekday".into(), json!(WEEKDAYS[self.weekday.min(6)]));
                time(&mut m)?;
            }
            Frequency::Monthly => {
                let n = int_in(&self.day, 1, 31, "Jour du mois invalide (1 à 31).")?;
                m.insert("day".into(), json!(n));
                time(&mut m)?;
            }
            Frequency::Cron => {
                let e = self.cron.split_whitespace().collect::<Vec<_>>().join(" ");
                if e.is_empty() {
                    return Err("Expression cron manquante (cinq champs : minute, heure, jour du mois, mois, jour de la semaine).".into());
                }
                m.insert("cron".into(), json!(e));
            }
        }
        Ok(m)
    }

    /// Titre, consigne, destination et modèle.
    fn common_fields(&self) -> Result<Map<String, Value>, String> {
        let title = self.title.trim();
        if title.is_empty() {
            return Err("Titre manquant.".into());
        }
        if title.chars().count() > MAX_TITLE {
            return Err(format!("Titre trop long ({MAX_TITLE} caractères au plus)."));
        }
        let prompt = self.prompt.trim();
        if prompt.is_empty() {
            return Err("Consigne manquante.".into());
        }
        if prompt.chars().count() > MAX_PROMPT {
            return Err("Consigne trop longue (8\u{202F}000 caractères au plus).".into());
        }
        let mut m = Map::new();
        m.insert("title".into(), json!(title));
        m.insert("prompt".into(), json!(prompt));
        m.insert("target".into(), json!(if self.same_conversation { "same" } else { "new" }));
        let provider = self.provider_id.trim();
        if provider.is_empty() {
            m.insert("providerId".into(), Value::Null);
            m.insert("model".into(), Value::Null);
        } else {
            let model = self.model.trim();
            if model.is_empty() {
                return Err("Choisissez un modèle pour ce fournisseur, ou revenez au modèle par défaut.".into());
            }
            m.insert("providerId".into(), json!(provider));
            m.insert("model".into(), json!(model));
        }
        Ok(m)
    }

    /// Corps de `POST /api/schedules`.
    pub fn create_body(&self) -> Result<Value, String> {
        let mut m = self.common_fields()?;
        m.extend(self.frequency_fields()?);
        m.insert("enabled".into(), json!(true));
        Ok(Value::Object(m))
    }

    /// Corps de `PATCH /api/schedules/:id`. La fréquence n'est renvoyée que si elle a
    /// changé : le serveur recalcule alors l'échéance et oublie la dernière exécution.
    pub fn update_body(&self, original: &Form) -> Result<Value, String> {
        let mut m = self.common_fields()?;
        let freq = self.frequency_fields()?;
        if original.frequency_fields().ok().as_ref() != Some(&freq) {
            m.extend(freq);
        }
        Ok(Value::Object(m))
    }
}

/// Relit une expression produite par le serveur (`normalizeFrequency`) ; toute autre
/// expression reste une « expression cron ».
fn read_cron(expr: &str, f: &mut Form) {
    let parts: Vec<&str> = expr.split_whitespace().collect();
    let num = |s: &str, max: u32| s.parse::<u32>().ok().filter(|n| *n <= max && s.len() <= 2);
    f.frequency = Frequency::Cron;
    f.cron = parts.join(" ");
    let [m, h, dom, mon, dow] = parts.as_slice() else { return };
    let Some(minute) = num(m, 59) else { return };
    if *h == "*" && *dom == "*" && *mon == "*" && *dow == "*" {
        f.frequency = Frequency::Hourly;
        f.minute = minute.to_string();
        return;
    }
    let Some(hour) = num(h, 23) else { return };
    if *mon != "*" {
        return;
    }
    let time = fmt_hm(hour as u8, minute as u8);
    match (*dom, *dow) {
        ("*", "*") => f.frequency = Frequency::Daily,
        ("*", "1-5") => f.frequency = Frequency::Weekdays,
        ("*", d) => match num(d, 7) {
            Some(n) => {
                f.frequency = Frequency::Weekly;
                f.weekday = ((n % 7) as usize + 6) % 7;
            }
            None => return,
        },
        (d, "*") => match num(d, 31).filter(|n| *n >= 1) {
            Some(n) => {
                f.frequency = Frequency::Monthly;
                f.day = n.to_string();
            }
            None => return,
        },
        _ => return,
    }
    f.time = time;
}

/// Heure saisie : « 8:30 », « 08:30 », « 8h30 », « 8 h », « 8 ».
pub fn parse_time(s: &str) -> Result<(u8, u8), String> {
    let err = || format!("Heure invalide « {} » (format HH:MM, par exemple 08:30).", s.trim());
    let t: String = s.chars().filter(|c| !c.is_whitespace()).collect::<String>().to_lowercase();
    if t.is_empty() {
        return Err("Heure manquante (format HH:MM, par exemple 08:30).".into());
    }
    let (h, m) = match t.find([':', 'h']) {
        Some(i) => (&t[..i], &t[i + 1..]),
        None => (t.as_str(), ""),
    };
    let ok = |x: &str, len: std::ops::RangeInclusive<usize>| len.contains(&x.len()) && x.chars().all(|c| c.is_ascii_digit());
    if !ok(h, 1..=2) || !(m.is_empty() || ok(m, 2..=2)) {
        return Err(err());
    }
    let h: u8 = h.parse().map_err(|_| err())?;
    let m: u8 = if m.is_empty() { 0 } else { m.parse().map_err(|_| err())? };
    if h > 23 || m > 59 {
        return Err(err());
    }
    Ok((h, m))
}

/// Date « AAAA-MM-JJ » (date réelle du calendrier).
pub fn parse_date(s: &str) -> Result<Date, String> {
    let t = s.trim();
    let err = || {
        if t.is_empty() { "Date manquante (format AAAA-MM-JJ).".to_owned() } else { format!("Date invalide « {t} » (format AAAA-MM-JJ).") }
    };
    let parts: Vec<&str> = t.split('-').collect();
    let [y, m, d] = parts.as_slice() else { return Err(err()) };
    if y.len() != 4 || m.len() != 2 || d.len() != 2 || !parts.iter().all(|p| p.chars().all(|c| c.is_ascii_digit())) {
        return Err(err());
    }
    let (y, m, d): (i32, u8, u8) = (y.parse().map_err(|_| err())?, m.parse().map_err(|_| err())?, d.parse().map_err(|_| err())?);
    let month = Month::try_from(m).map_err(|_| err())?;
    Date::from_calendar_date(y, month, d).map_err(|_| err())
}

fn int_in(s: &str, min: i64, max: i64, msg: &str) -> Result<i64, String> {
    s.trim().parse::<i64>().ok().filter(|n| (min..=max).contains(n)).ok_or_else(|| msg.to_owned())
}

pub fn fmt_hm(h: u8, m: u8) -> String {
    format!("{h:02}:{m:02}")
}

pub fn fmt_date(d: Date) -> String {
    format!("{:04}-{:02}-{:02}", d.year(), d.month() as u8, d.day())
}

// --- Dates en français ------------------------------------------------------------------

/// Décalage horaire local (UTC si inconnu).
pub fn local_offset() -> UtcOffset {
    UtcOffset::current_local_offset().unwrap_or(UtcOffset::UTC)
}

/// Instant `ms` (époque Unix) à l'heure locale.
pub fn local(ms: i64, offset: UtcOffset) -> OffsetDateTime {
    OffsetDateTime::from_unix_timestamp(ms.div_euclid(1000)).unwrap_or(OffsetDateTime::UNIX_EPOCH).to_offset(offset)
}

/// Date du jour à l'heure locale.
pub fn today(now_ms: i64, offset: UtcOffset) -> Date {
    local(now_ms, offset).date()
}

const MONTHS: [&str; 12] = ["janv.", "févr.", "mars", "avr.", "mai", "juin", "juil.", "août", "sept.", "oct.", "nov.", "déc."];

/// « aujourd’hui à 08:00 », « demain à 08:00 », « hier à 18:30 », « lundi à 09:00 »
/// (dans la semaine qui vient), « le 12 déc. à 09:30 », « le 1er janv. 2027 à 08:00 ».
pub fn when(ms: i64, now_ms: i64, offset: UtcOffset) -> String {
    let at = local(ms, offset);
    let now = local(now_ms, offset);
    let hm = fmt_hm(at.hour(), at.minute());
    let days = (at.date() - now.date()).whole_days();
    match days {
        0 => format!("aujourd’hui à {hm}"),
        1 => format!("demain à {hm}"),
        -1 => format!("hier à {hm}"),
        2..=6 => format!("{} à {hm}", weekday_name(at.weekday())),
        _ => {
            let day = if at.day() == 1 { "1er".to_owned() } else { at.day().to_string() };
            let month = MONTHS[(at.month() as usize).saturating_sub(1).min(11)];
            if at.year() == now.year() { format!("le {day} {month} à {hm}") } else { format!("le {day} {month} {} à {hm}", at.year()) }
        }
    }
}

fn weekday_name(d: Weekday) -> &'static str {
    WEEKDAYS[d.number_days_from_monday() as usize]
}

/// Première lettre en capitale (« Tous les jours à 8 h »).
pub fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

/// Ligne « prochaine exécution » d'une tâche.
pub fn next_line(s: &Schedule, now_ms: i64, offset: UtcOffset) -> String {
    if !s.enabled {
        return if s.run_at.is_some() && s.last_run.is_some() { "Exécutée, désactivée".into() } else { "En pause".into() };
    }
    match s.next_run {
        Some(t) => format!("Prochaine exécution {}", when(t, now_ms, offset)),
        None => "Aucune exécution prévue".into(),
    }
}

/// Ligne « dernier résultat » d'une tâche (sans le détail de l'erreur).
pub fn last_line(s: &Schedule, now_ms: i64, offset: UtcOffset) -> String {
    match (s.last_run, s.last_ok()) {
        (Some(t), Some(true)) => format!("Dernière exécution {} : réussie", when(t, now_ms, offset)),
        (Some(t), _) => format!("Dernière exécution {} : en échec", when(t, now_ms, offset)),
        (None, _) => "Jamais exécutée".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::macros::{date, datetime, offset};

    const PARIS: UtcOffset = offset!(+1);

    fn ms(dt: OffsetDateTime) -> i64 {
        (dt.unix_timestamp_nanos() / 1_000_000) as i64
    }

    fn form() -> Form {
        let mut f = Form::new(date!(2026 - 12 - 06));
        f.title = "Revue tech".into();
        f.prompt = "Résume l’actualité tech du jour.".into();
        f
    }

    #[test]
    fn reads_a_server_schedule() {
        let v = json!({"schedules": [{
            "id": "s1", "title": "Revue", "prompt": "Fais le point", "cron": "0 8 * * *", "runAt": null,
            "enabled": true, "target": "same", "conversationId": null, "providerId": null, "model": null,
            "nextRun": 1_800_000_000_000_i64, "lastRun": null, "lastStatus": null, "lastError": null,
            "lastConversationId": null, "runCount": 0, "frequency": "tous les jours à 8 h"
        }, {"title": "sans identifiant"}]});
        let list = parse_list(&v);
        assert_eq!(list.len(), 1);
        let s = &list[0];
        assert!(s.enabled && s.same_conversation);
        assert_eq!(s.cron.as_deref(), Some("0 8 * * *"));
        assert_eq!(s.next_run, Some(1_800_000_000_000));
        assert_eq!(s.last_ok(), None);
        assert_eq!(capitalize(&s.frequency), "Tous les jours à 8 h");
    }

    #[test]
    fn new_form_defaults() {
        let f = Form::new(date!(2026 - 12 - 06));
        assert_eq!(f.date, "2026-12-07", "demain");
        assert_eq!(f.weekday, 6, "dimanche 6 décembre 2026");
        assert_eq!(f.day, "6");
        assert_eq!(f.frequency, Frequency::Daily);
        let f = Form::new(date!(2026 - 12 - 31));
        assert_eq!(f.date, "2027-01-01");
    }

    #[test]
    fn create_body_per_frequency() {
        let mut f = form();
        let b = f.create_body().unwrap();
        assert_eq!(b, json!({"title": "Revue tech", "prompt": "Résume l’actualité tech du jour.", "target": "new", "providerId": null, "model": null, "frequency": "daily", "time": "08:00", "enabled": true}));
        f.frequency = Frequency::Once;
        f.time = "9h5".into();
        assert!(f.create_body().unwrap_err().contains("Heure invalide"));
        f.time = "9h05".into();
        let b = f.create_body().unwrap();
        assert_eq!((b["date"].as_str(), b["time"].as_str()), (Some("2026-12-07"), Some("09:05")));
        f.frequency = Frequency::Hourly;
        f.minute = "15".into();
        let b = f.create_body().unwrap();
        assert_eq!(b["minute"], json!(15));
        assert!(b.get("time").is_none());
        f.minute = "60".into();
        assert_eq!(f.create_body().unwrap_err(), "Minute invalide (0 à 59).");
        f.frequency = Frequency::Weekly;
        f.weekday = 0;
        f.time = "7:30".into();
        let b = f.create_body().unwrap();
        assert_eq!((b["weekday"].as_str(), b["time"].as_str()), (Some("lundi"), Some("07:30")));
        f.frequency = Frequency::Monthly;
        f.day = "32".into();
        assert_eq!(f.create_body().unwrap_err(), "Jour du mois invalide (1 à 31).");
        f.day = " 31 ".into();
        assert_eq!(f.create_body().unwrap()["day"], json!(31));
        f.frequency = Frequency::Cron;
        f.cron = "  */15  9-17 * * 1-5 ".into();
        assert_eq!(f.create_body().unwrap()["cron"], json!("*/15 9-17 * * 1-5"));
        f.cron = " ".into();
        assert!(f.create_body().unwrap_err().starts_with("Expression cron manquante"));
        f.frequency = Frequency::Weekdays;
        f.same_conversation = true;
        assert_eq!(f.create_body().unwrap()["target"], json!("same"));
    }

    #[test]
    fn validates_title_prompt_and_model() {
        let mut f = form();
        f.title = "  ".into();
        assert_eq!(f.create_body().unwrap_err(), "Titre manquant.");
        f.title = "é".repeat(81);
        assert_eq!(f.create_body().unwrap_err(), "Titre trop long (80 caractères au plus).");
        f.title = "é".repeat(80);
        assert!(f.create_body().is_ok());
        f.prompt = "\n".into();
        assert_eq!(f.create_body().unwrap_err(), "Consigne manquante.");
        f.prompt = "x".repeat(MAX_PROMPT + 1);
        assert!(f.create_body().unwrap_err().starts_with("Consigne trop longue"));
        f.prompt = "Fais-le".into();
        f.provider_id = "lmstudio".into();
        assert!(f.create_body().unwrap_err().starts_with("Choisissez un modèle"));
        f.model = "modele-test".into();
        let b = f.create_body().unwrap();
        assert_eq!((b["providerId"].as_str(), b["model"].as_str()), (Some("lmstudio"), Some("modele-test")));
    }

    #[test]
    fn times_and_dates() {
        assert_eq!(parse_time("8:00"), Ok((8, 0)));
        assert_eq!(parse_time(" 08 h 30 "), Ok((8, 30)));
        assert_eq!(parse_time("8h"), Ok((8, 0)));
        assert_eq!(parse_time("23"), Ok((23, 0)));
        assert!(parse_time("24:00").is_err());
        assert!(parse_time("8:7").is_err());
        assert!(parse_time("midi").is_err());
        assert_eq!(parse_time("").unwrap_err(), "Heure manquante (format HH:MM, par exemple 08:30).");
        assert_eq!(parse_date("2027-02-28"), Ok(date!(2027 - 02 - 28)));
        assert!(parse_date("2027-02-29").is_err(), "pas une année bissextile");
        assert!(parse_date("2027-2-28").is_err());
        assert!(parse_date("28/02/2027").is_err());
        assert_eq!(parse_date("").unwrap_err(), "Date manquante (format AAAA-MM-JJ).");
    }

    #[test]
    fn edit_form_reads_server_expressions() {
        let today = date!(2026 - 12 - 06);
        let sched = |cron: &str| Schedule { id: "s".into(), title: "T".into(), prompt: "P".into(), cron: Some(cron.into()), ..Default::default() };
        let f = Form::from_schedule(&sched("15 * * * *"), today, PARIS);
        assert_eq!((f.frequency, f.minute.as_str()), (Frequency::Hourly, "15"));
        let f = Form::from_schedule(&sched("30 7 * * *"), today, PARIS);
        assert_eq!((f.frequency, f.time.as_str()), (Frequency::Daily, "07:30"));
        let f = Form::from_schedule(&sched("0 9 * * 1-5"), today, PARIS);
        assert_eq!(f.frequency, Frequency::Weekdays);
        let f = Form::from_schedule(&sched("0 9 * * 0"), today, PARIS);
        assert_eq!((f.frequency, WEEKDAYS[f.weekday]), (Frequency::Weekly, "dimanche"));
        let f = Form::from_schedule(&sched("0 9 * * 3"), today, PARIS);
        assert_eq!(WEEKDAYS[f.weekday], "mercredi");
        let f = Form::from_schedule(&sched("0 8 31 * *"), today, PARIS);
        assert_eq!((f.frequency, f.day.as_str(), f.time.as_str()), (Frequency::Monthly, "31", "08:00"));
        for other in ["*/15 9-17 * * 1-5", "0 8 1 1 *", "0 8 * * 1,3", "@daily"] {
            let f = Form::from_schedule(&sched(other), today, PARIS);
            assert_eq!((f.frequency, f.cron.as_str()), (Frequency::Cron, other), "{other}");
        }
        let once = Schedule { run_at: Some(ms(datetime!(2027-01-01 08:00 +1))), cron: None, provider_id: Some("p".into()), model: Some("m".into()), ..sched("") };
        let f = Form::from_schedule(&once, today, PARIS);
        assert_eq!((f.frequency, f.date.as_str(), f.time.as_str()), (Frequency::Once, "2027-01-01", "08:00"));
        assert_eq!((f.provider_id.as_str(), f.model.as_str()), ("p", "m"));
    }

    #[test]
    fn update_sends_frequency_only_when_changed() {
        let original = form();
        let mut f = original.clone();
        f.title = "Revue tech du matin".into();
        let b = f.update_body(&original).unwrap();
        assert_eq!(b["title"], json!("Revue tech du matin"));
        assert!(b.get("frequency").is_none() && b.get("time").is_none(), "{b}");
        f.time = "8:00".into();
        assert!(f.update_body(&original).unwrap().get("frequency").is_none(), "même heure, autre écriture");
        f.time = "09:00".into();
        let b = f.update_body(&original).unwrap();
        assert_eq!((b["frequency"].as_str(), b["time"].as_str()), (Some("daily"), Some("09:00")));
        // Fréquence d'origine illisible (date passée…) : la nouvelle est envoyée.
        let mut broken = original.clone();
        broken.time = "??".into();
        assert!(f.update_body(&broken).unwrap().get("frequency").is_some());
    }

    #[test]
    fn french_dates() {
        let now = ms(datetime!(2026-12-06 10:00 +1));
        assert_eq!(when(ms(datetime!(2026-12-06 14:05 +1)), now, PARIS), "aujourd’hui à 14:05");
        assert_eq!(when(ms(datetime!(2026-12-07 08:00 +1)), now, PARIS), "demain à 08:00");
        assert_eq!(when(ms(datetime!(2026-12-05 18:30 +1)), now, PARIS), "hier à 18:30");
        assert_eq!(when(ms(datetime!(2026-12-09 09:00 +1)), now, PARIS), "mercredi à 09:00");
        assert_eq!(when(ms(datetime!(2026-12-24 09:30 +1)), now, PARIS), "le 24 déc. à 09:30");
        assert_eq!(when(ms(datetime!(2027-01-01 08:00 +1)), now, PARIS), "le 1er janv. 2027 à 08:00");
        assert_eq!(when(ms(datetime!(2026-11-20 08:00 +1)), now, PARIS), "le 20 nov. à 08:00");
        // Minuit passé en UTC mais pas à Paris : même jour local.
        assert_eq!(when(ms(datetime!(2026-12-06 23:30 UTC)), now, PARIS), "demain à 00:30");
        assert_eq!(today(now, PARIS) + time::Duration::days(1), date!(2026 - 12 - 07));
    }

    #[test]
    fn schedule_lines() {
        let now = ms(datetime!(2026-12-06 10:00 +1));
        let mut s = Schedule { id: "s".into(), enabled: true, next_run: Some(ms(datetime!(2026-12-07 08:00 +1))), ..Default::default() };
        assert_eq!(next_line(&s, now, PARIS), "Prochaine exécution demain à 08:00");
        assert_eq!(last_line(&s, now, PARIS), "Jamais exécutée");
        s.last_run = Some(ms(datetime!(2026-12-06 09:00 +1)));
        s.last_status = Some("completed".into());
        assert_eq!(last_line(&s, now, PARIS), "Dernière exécution aujourd’hui à 09:00 : réussie");
        s.last_status = Some("failed".into());
        assert_eq!(s.last_ok(), Some(false));
        assert!(last_line(&s, now, PARIS).ends_with("en échec"));
        s.enabled = false;
        assert_eq!(next_line(&s, now, PARIS), "En pause");
        s.run_at = Some(1);
        assert_eq!(next_line(&s, now, PARIS), "Exécutée, désactivée");
        s.enabled = true;
        s.next_run = None;
        assert_eq!(next_line(&s, now, PARIS), "Aucune exécution prévue");
    }

    #[test]
    fn notification_cursor() {
        let run = |id: i64| Run { id, schedule_id: "s".into(), title: "T".into(), ok: true, conversation_id: Some("c".into()), error: None };
        let mut c = Cursor::default();
        assert_eq!(c.path(), "/api/schedules/runs?since=0");
        // Première relève : point de départ, rien à signaler.
        assert!(c.advance(vec![run(1), run(2)], Some(2)).is_empty());
        assert_eq!(c.path(), "/api/schedules/runs?since=2");
        assert!(c.advance(vec![], Some(2)).is_empty());
        let fresh = c.advance(vec![run(4), run(3)], Some(4));
        assert_eq!(fresh.iter().map(|r| r.id).collect::<Vec<_>>(), [3, 4]);
        assert_eq!(c.path(), "/api/schedules/runs?since=4");
        // Serveur redémarré : le compteur repart, on s'y recale sans rien signaler.
        assert!(c.advance(vec![], Some(1)).is_empty());
        assert_eq!(c.path(), "/api/schedules/runs?since=1");
        let (runs, last) = parse_runs(&json!({"runs": [{"id": 7, "scheduleId": "s", "title": "Revue", "status": "failed", "conversationId": null, "error": "Aucun modèle", "at": 1}], "last": 7}));
        assert_eq!(last, Some(7));
        assert_eq!(runs[0], Run { id: 7, schedule_id: "s".into(), title: "Revue".into(), ok: false, conversation_id: None, error: Some("Aucun modèle".into()) });
    }
}
