//! Planification et surveillance : CronCreate / CronDelete / CronList (tâches
//! planifiées : fréquence en clair, prochaine exécution), ScheduleWakeup (réveil de la
//! session), Monitor (surveillance d'une commande ou d'une adresse en arrière-plan) et
//! PushNotification (notification du bureau).

use egui::Ui;
use hector_code_model::ToolBlock;
use hector_code_model::format::{as_text, first_line, pick, plural, safe_url, truncate};
use hector_core::theme::*;
use serde_json::{Map, Value};

use super::*;
use crate::common::*;
use crate::env::Env;
use crate::rich::{self, RichStyle, Seg};
use crate::style::*;
use crate::tool::{Arg, GENERIC, Renderer, Status};

pub(crate) fn renderer(name: &str) -> Option<&'static Renderer> {
    Some(match name {
        "CronCreate" => &CRON_CREATE,
        "CronDelete" => &CRON_DELETE,
        "CronList" => &CRON_LIST,
        "ScheduleWakeup" => &WAKEUP,
        "Monitor" => &MONITOR,
        "PushNotification" => &PUSH,
        _ => return None,
    })
}

const CRON_CREATE: Renderer = Renderer { arg: Some(cron_arg), badge: Some(cron_badge), title: Some(prompt_title), result: cron_create_result, ..GENERIC };
const CRON_DELETE: Renderer = Renderer { arg: Some(cron_id_arg), mono: true, result: cron_delete_result, ..GENERIC };
const CRON_LIST: Renderer = Renderer { arg: None, result: cron_list_result, ..GENERIC };
const WAKEUP: Renderer = Renderer { arg: Some(wakeup_arg), title: Some(prompt_title), result: wakeup_result, ..GENERIC };
const MONITOR: Renderer = Renderer { arg: Some(monitor_arg), badge: Some(monitor_badge), title: Some(monitor_title), live: Some(monitor_live), result: monitor_result, ..GENERIC };
const PUSH: Renderer = Renderer { arg: Some(push_arg), title: Some(push_title), result: push_result, ..GENERIC };

fn prompt_title(b: &ToolBlock, _: &Env<'_>) -> Option<String> {
    dstr(b, "prompt").map(str::to_owned).or_else(|| pick_text(&b.input, &["prompt", "message", "task"])).filter(|p| !p.trim().is_empty())
}

/// Consigne planifiée, sur une ligne.
fn prompt_line(prompt: &str) -> String {
    format!("« {} »", truncate(first_line(prompt).trim(), 160))
}

// --- Cron ---------------------------------------------------------------------

/// Tâche planifiée (`display` de CronCreate, élément de `jobs`).
#[derive(Clone, Debug, PartialEq, Default)]
pub(crate) struct CronJob {
    pub id: String,
    pub cron: String,
    /// Fréquence en français (« toutes les 5 minutes »).
    pub schedule: String,
    pub prompt: String,
    pub recurring: bool,
    pub next_run: Option<i64>,
    pub expires_at: Option<i64>,
    pub last_fired_at: Option<i64>,
    /// Créée par /loop.
    pub is_loop: bool,
}

pub(crate) fn job_from(o: &Map<String, Value>) -> CronJob {
    let s = |k: &str| o.get(k).map(as_text).unwrap_or_default();
    CronJob {
        id: s("id"),
        cron: s("cron"),
        schedule: s("schedule"),
        prompt: s("prompt"),
        // Récurrente sauf mention contraire (comme CronCreate).
        recurring: o.get("recurring").and_then(Value::as_bool) != Some(false),
        next_run: finite(o.get("nextRun")).map(|n| n as i64),
        expires_at: finite(o.get("expiresAt")).filter(|n| *n > 0.0).map(|n| n as i64),
        last_fired_at: finite(o.get("lastFiredAt")).filter(|n| *n > 0.0).map(|n| n as i64),
        is_loop: truthy(o.get("loop")),
    }
}

/// Précisions d'une tâche planifiée : une seule fois, boucle, prochaine et dernière
/// exécutions, expiration.
pub(crate) fn job_details(j: &CronJob, now_ms: i64) -> Vec<String> {
    let mut out = Vec::new();
    if !j.recurring {
        out.push("une seule fois".to_owned());
    }
    if j.is_loop {
        out.push("boucle".to_owned());
    }
    if let Some(n) = next_run_text(j.next_run, now_ms) {
        out.push(n);
    }
    if let Some(t) = j.last_fired_at {
        out.push(format!("dernière exécution {}", hector_core::util::relative_time(t)));
    }
    if let Some(t) = j.expires_at {
        out.push(format!("{} {}", if t > now_ms { "expire" } else { "expirée" }, when_text(t, now_ms)));
    }
    out
}

/// Tâche créée : `display`, sinon l'entrée.
fn created_job(b: &ToolBlock) -> CronJob {
    match super::disp(b) {
        Some(d) => job_from(d),
        None => b.input.as_object().map(job_from).unwrap_or_default(),
    }
}

/// Fréquence montrée : en clair, sinon l'expression cron.
pub(crate) fn job_when(j: &CronJob) -> String {
    if !j.schedule.trim().is_empty() {
        j.schedule.trim().to_owned()
    } else if !j.cron.trim().is_empty() {
        format!("cron {}", j.cron.trim())
    } else {
        String::new()
    }
}

fn cron_arg(b: &ToolBlock, _: &Env<'_>) -> Option<Arg> {
    let w = job_when(&created_job(b));
    (!w.is_empty()).then(|| Arg::Text(truncate(&w, 100)))
}

fn cron_badge(b: &ToolBlock, _: &Env<'_>) -> Option<String> {
    let j = created_job(b);
    if j.id.is_empty() && b.input.get("recurring").is_none() {
        return None;
    }
    Some(if j.recurring { "récurrente".into() } else { "une seule fois".into() })
}

/// « prochaine exécution dans 4 min ».
pub(crate) fn next_run_text(next: Option<i64>, now_ms: i64) -> Option<String> {
    next.filter(|n| *n > 0).map(|n| format!("prochaine exécution {}", when_text(n, now_ms)))
}

fn cron_create_result(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock, _: Status<'_>) {
    let j = created_job(b);
    let mut segs = vec![Seg::text("Tâche planifiée")];
    if !j.id.is_empty() {
        segs.push(Seg::text(" "));
        segs.push(Seg::Code(j.id.clone()));
    }
    let details: Vec<String> = job_details(&j, env.now_ms).into_iter().filter(|d| d != "une seule fois").collect();
    if !details.is_empty() {
        segs.push(Seg::Text(format!(" · {}", details.join(" · "))));
    }
    result_line(ui, env, Tone::Normal, &segs);
    if !j.prompt.trim().is_empty() {
        result_line(ui, env, Tone::Muted, &[Seg::Text(prompt_line(&j.prompt))]);
    }
}

fn cron_id_arg(b: &ToolBlock, _: &Env<'_>) -> Option<Arg> {
    dstr(b, "id").map(str::to_owned).or_else(|| pick_text(&b.input, &["id", "job_id", "jobId", "task_id"])).filter(|s| !s.is_empty()).map(Arg::Text)
}

fn cron_delete_result(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock, _: Status<'_>) {
    match dget(b, "deleted").and_then(Value::as_bool) {
        Some(false) => result_line(ui, env, Tone::Muted, &[Seg::text("Aucune tâche planifiée avec cet identifiant")]),
        _ => result_line(ui, env, Tone::Normal, &[Seg::text("Tâche planifiée supprimée")]),
    }
}

pub(crate) fn jobs_of(b: &ToolBlock) -> Option<Vec<CronJob>> {
    dget(b, "jobs").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_object).map(job_from).collect())
}

fn cron_list_result(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock, st: Status<'_>) {
    let Some(jobs) = jobs_of(b) else { return (GENERIC.result)(ui, env, b, st) };
    if jobs.is_empty() {
        return result_line(ui, env, Tone::Muted, &[Seg::text("Aucune tâche planifiée")]);
    }
    let label = plural(jobs.len() as i64, "tâche planifiée", "tâches planifiées");
    result_details(ui, env, "jobs", Tone::Normal, &label, |ui, env| {
        stack(ui, 6.0, |ui| {
            for j in &jobs {
                let mut segs = Vec::new();
                if !j.id.is_empty() {
                    segs.push(Seg::Code(j.id.clone()));
                    segs.push(Seg::text(" "));
                }
                segs.push(Seg::Text(job_when(j)));
                let details = job_details(j, env.now_ms);
                if !details.is_empty() {
                    segs.push(Seg::Colored(format!(" · {}", details.join(" · ")), *TEXT_DIM));
                }
                stack(ui, 0.0, |ui| {
                    rich::show(ui, &segs, RichStyle::new(RESULT, TEXT, LINE));
                    if !j.prompt.trim().is_empty() {
                        rich::show(ui, &[Seg::Text(prompt_line(&j.prompt))], RichStyle::new(RESULT, TEXT_DIM, LINE));
                    }
                });
            }
        });
    });
}

// --- ScheduleWakeup -------------------------------------------------------------

fn delay_secs(b: &ToolBlock) -> Option<f64> {
    num(dget(b, "delaySeconds")).or_else(|| num(pick(&b.input, &["delaySeconds", "delay_seconds", "delay", "seconds"])))
}

fn wakeup_arg(b: &ToolBlock, _: &Env<'_>) -> Option<Arg> {
    if truthy(dget(b, "stopped")) {
        return Some(Arg::Text("arrêt".into()));
    }
    let d = format_delay(delay_secs(b)?);
    (!d.is_empty()).then(|| Arg::Text(format!("dans {d}")))
}

fn wakeup_result(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock, _: Status<'_>) {
    if truthy(dget(b, "stopped")) {
        return result_line(ui, env, Tone::Muted, &[Seg::text("Boucle arrêtée : aucun réveil programmé")]);
    }
    let at = finite(dget(b, "wakeAt")).map(|n| n as i64);
    let when = match (at, delay_secs(b)) {
        (Some(t), _) => when_text(t, env.now_ms),
        (None, Some(d)) => format!("dans {}", format_delay(d)),
        (None, None) => String::new(),
    };
    let mut text = if when.is_empty() { "Réveil programmé".to_owned() } else { format!("Réveil prévu {when}") };
    if let Some(r) = dstr(b, "reason").or_else(|| pick_str(&b.input, &["reason"])).map(str::trim).filter(|r| !r.is_empty()) {
        text.push_str(&format!(" · {}", truncate(&first_line(r), 160)));
    }
    result_line(ui, env, Tone::Normal, &[Seg::Text(text)]);
}

// --- Monitor --------------------------------------------------------------------

fn monitor_command(b: &ToolBlock) -> Option<String> {
    dstr(b, "command").map(str::to_owned).or_else(|| pick_text(&b.input, &["command", "cmd"])).filter(|c| !c.trim().is_empty())
}

fn monitor_url(b: &ToolBlock) -> Option<String> {
    dstr(b, "url").map(str::to_owned).or_else(|| pick_text(&b.input, &["url"])).filter(|c| !c.trim().is_empty())
}

fn monitor_arg(b: &ToolBlock, _: &Env<'_>) -> Option<Arg> {
    let d = dstr(b, "description").map(str::to_owned).or_else(|| pick_text(&b.input, &["description"])).filter(|d| !d.trim().is_empty());
    d.or_else(|| monitor_command(b).map(|c| first_line(&c))).or_else(|| monitor_url(b)).map(|t| Arg::Text(truncate(t.trim(), 100)))
}

fn monitor_badge(b: &ToolBlock, _: &Env<'_>) -> Option<String> {
    let shell = dstr(b, "shell").map(str::to_owned).or_else(|| pick_text(&b.input, &["shell"]));
    (shell.as_deref() == Some("powershell")).then(|| "PowerShell".into())
}

fn monitor_title(b: &ToolBlock, _: &Env<'_>) -> Option<String> {
    monitor_command(b).or_else(|| monitor_url(b))
}

fn monitor_live(ui: &mut Ui, env: &mut Env<'_>, _: &ToolBlock, _: Status<'_>) {
    result_line(ui, env, Tone::Muted, &[Seg::text("Démarrage de la surveillance…")]);
}

/// Échéance d'un moniteur (« s’arrête après 10 min »).
pub(crate) fn monitor_limit(timeout_ms: Option<f64>) -> String {
    match timeout_ms.filter(|t| *t > 0.0) {
        Some(t) => format!("s’arrête après {}", format_delay(t / 1000.0)),
        None => "sans limite de durée".into(),
    }
}

fn monitor_result(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock, _: Status<'_>) {
    let mut segs = vec![Seg::text("Surveillance en arrière-plan")];
    if let Some(id) = dstr(b, "taskId").filter(|i| !i.is_empty()) {
        segs.push(Seg::text(" · "));
        segs.push(Seg::Code(id.to_owned()));
    }
    segs.push(Seg::text(" · chaque événement arrivera par notification"));
    let task = dstr(b, "taskId").filter(|i| !i.is_empty()).map(str::to_owned);
    super::shell::line_with_kill(ui, env, Tone::Normal, &segs, task.as_deref());
    let mut what = Vec::new();
    if let Some(c) = monitor_command(b) {
        let head = truncate(first_line(&c).trim(), 120);
        what.push(Seg::Code(if hector_code_model::format::split_lines(c.trim()).len() > 1 { format!("{head} …") } else { head }));
    } else if let Some(u) = monitor_url(b) {
        what.push(match safe_url(&u) {
            Some(href) => Seg::Url { text: truncate(&u, 120), href },
            None => Seg::Text(truncate(&u, 120)),
        });
    }
    let timeout = num(dget(b, "timeoutMs")).or_else(|| num(pick(&b.input, &["timeout", "timeout_ms", "timeoutMs"])));
    if !what.is_empty() {
        what.push(Seg::text(" · "));
    }
    what.push(Seg::Text(monitor_limit(timeout)));
    result_line(ui, env, Tone::Muted, &what);
}

// --- PushNotification -----------------------------------------------------------

fn push_title_text(b: &ToolBlock) -> Option<String> {
    dstr(b, "title").map(str::to_owned).or_else(|| pick_text(&b.input, &["title"])).filter(|t| !t.trim().is_empty())
}

fn push_message(b: &ToolBlock) -> Option<String> {
    dstr(b, "message").map(str::to_owned).or_else(|| pick_text(&b.input, &["message", "body", "text"])).filter(|t| !t.trim().is_empty())
}

fn push_arg(b: &ToolBlock, _: &Env<'_>) -> Option<Arg> {
    push_title_text(b).or_else(|| push_message(b)).map(|t| Arg::Text(truncate(first_line(&t).trim(), 100)))
}

fn push_title(b: &ToolBlock, _: &Env<'_>) -> Option<String> {
    push_message(b)
}

fn push_result(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock, _: Status<'_>) {
    if dget(b, "delivered").and_then(Value::as_bool) == Some(false) {
        // Refusée par le serveur : une notification identique est partie il y a moins de 2 minutes.
        return result_line(ui, env, Tone::Muted, &[Seg::text("Notification déjà envoyée (identique, il y a moins de 2 minutes)")]);
    }
    let mut segs = vec![Seg::text("Notification envoyée")];
    if let Some(m) = push_message(b) {
        segs.push(Seg::Text(format!(" : « {} »", truncate(first_line(&m).trim(), 200))));
    }
    result_line(ui, env, Tone::Normal, &segs);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn block(input: Value, display: Value) -> ToolBlock {
        ToolBlock { input, display: (!display.is_null()).then_some(display), ..Default::default() }
    }

    #[test]
    fn cron_jobs() {
        let b = block(json!({"cron":"*/5 * * * *","prompt":"vérifie le déploiement"}), json!({"id":"cron_1","cron":"*/5 * * * *","schedule":"toutes les 5 minutes","prompt":"vérifie le déploiement","recurring":true,"nextRun":1_000_000}));
        let j = created_job(&b);
        assert_eq!(job_when(&j), "toutes les 5 minutes");
        assert_eq!(cron_badge(&b, &crate::env::test_env()).as_deref(), Some("récurrente"));
        assert_eq!(next_run_text(j.next_run, 1_000_000 - 4 * 60_000).as_deref(), Some("prochaine exécution dans 4 min"));
        // Sans display : l'expression cron de l'entrée.
        let b = block(json!({"cron":"0 9 * * 1","prompt":"x","recurring":false}), Value::Null);
        let j = created_job(&b);
        assert_eq!(job_when(&j), "cron 0 9 * * 1");
        assert!(!j.recurring);
        let b = block(json!({}), json!({"jobs":[{"id":"cron_1","schedule":"chaque jour à 9 h","prompt":"p","recurring":true,"nextRun":null,"createdAt":1}]}));
        assert_eq!(jobs_of(&b).unwrap()[0].next_run, None);
        let j = &jobs_of(&b).unwrap()[0];
        assert!(job_details(j, 0).is_empty());
        let b = block(json!({}), json!({"jobs":[{"id":"cron_2","cron":"*/10 * * * *","prompt":"p","recurring":false,"nextRun":600_000,"expiresAt":0,"loop":true}]}));
        let j = &jobs_of(&b).unwrap()[0];
        assert_eq!(job_details(j, 0), vec!["une seule fois".to_owned(), "boucle".to_owned(), "prochaine exécution dans 10 min".to_owned()]);
    }

    #[test]
    fn monitor_limits() {
        assert_eq!(monitor_limit(Some(600_000.0)), "s’arrête après 10 min");
        assert_eq!(monitor_limit(Some(0.0)), "sans limite de durée");
        assert_eq!(monitor_limit(None), "sans limite de durée");
    }
}
