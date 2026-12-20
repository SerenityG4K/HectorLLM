//! Outils shell (`ShellTools.jsx`) : Bash, PowerShell (sortie en direct pendant
//! l'exécution), TaskOutput (ex-BashOutput) et TaskStop (ex-KillShell), qui visent
//! aussi les tâches de fond qui ne sont pas des commandes (sous-agent, moniteur,
//! workflow). Aussi utilisés sans en-tête pour les
//! commandes « ! » de l'utilisateur, dont un code de sortie ≠ 0 donne le statut
//! « error » : la sortie reste alors affichée comme pour une réussite.
//!
//! Ajout du client natif : un shell lancé en arrière-plan et toujours actif
//! (`CodeState::shells`) peut être arrêté depuis son bloc (« Arrêter »).

use std::sync::LazyLock;

use egui::{Ui, vec2};
use hector_code_model::ToolBlock;
use hector_code_model::format::{
    clean_shell_output, first_line, is_true, normalize_terminal, parse_shell_poll, pick, plural, rel_path, shell_cwd_reset, split_lines, truncate,
};
use regex::Regex;
use serde_json::Value;

use super::*;
use crate::TranscriptAction;
use crate::common::*;
use crate::env::Env;
use crate::rich::{self, RichStyle, Seg};
use crate::style::*;
use crate::tool::{Arg, GENERIC, Renderer, Status};

pub(crate) fn renderer(name: &str) -> Option<&'static Renderer> {
    Some(match name {
        "Bash" | "PowerShell" => &SHELL,
        "BashOutput" | "TaskOutput" => &POLL,
        "KillShell" | "TaskStop" => &KILL,
        _ => return None,
    })
}

pub(crate) const SHELL: Renderer = Renderer {
    arg: Some(command_arg),
    mono: true,
    badge: Some(background_badge),
    title: Some(shell_title),
    tone_error: Some(shell_tone),
    result_on_error: Some(ran_to_completion),
    partial: Some(shell_partial),
    live: Some(shell_live),
    result: shell_result,
    ..GENERIC
};
const POLL: Renderer = Renderer {
    arg: Some(shell_id_arg),
    mono: true,
    title: Some(command_title),
    badge: Some(poll_badge),
    tone_error: Some(poll_tone),
    result: poll_result,
    ..GENERIC
};
const KILL: Renderer = Renderer { arg: Some(shell_id_arg), mono: true, title: Some(command_title), result: kill_result, ..GENERIC };

const ARG_MAX: usize = 160;

fn command_of(b: &ToolBlock) -> String {
    match dget(b, "command") {
        Some(v) => hector_code_model::format::as_text(v),
        None => pick_text(&b.input, &["command", "cmd", "script"]).unwrap_or_default(),
    }
}

/// Première ligne de la commande, « … » si elle continue (`commandArg`).
pub(crate) fn command_head(b: &ToolBlock) -> Option<String> {
    let cmd = command_of(b);
    let cmd = cmd.trim();
    if cmd.is_empty() {
        return None;
    }
    let lines = split_lines(cmd);
    let head = truncate(&first_line(cmd), ARG_MAX);
    Some(if lines.len() > 1 && !head.ends_with('…') { format!("{head} …") } else { head })
}

fn command_arg(b: &ToolBlock, _: &Env<'_>) -> Option<Arg> {
    command_head(b).map(Arg::Text)
}

fn background_badge(b: &ToolBlock, _: &Env<'_>) -> Option<String> {
    is_true(b.input.get("run_in_background")).then(|| "arrière-plan".into())
}

fn shell_title(b: &ToolBlock, _: &Env<'_>) -> Option<String> {
    let desc = b.display.as_ref().and_then(|d| pick_text(d, &["description"])).or_else(|| pick_text(&b.input, &["description"]));
    let cmd = command_of(b);
    Some(match desc {
        Some(d) => format!("{d}\n\n{cmd}"),
        None => cmd,
    })
}

/// Commande longue / multiligne : visible en entier sur demande (`FullCommand`).
fn full_command(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock) {
    let cmd = command_of(b);
    let cmd = cmd.trim().to_owned();
    let lines = split_lines(&cmd);
    if lines.len() <= 1 && cmd.chars().count() <= ARG_MAX {
        return;
    }
    let label = format!("Commande complète ({})", plural(lines.len() as i64, "ligne", "lignes"));
    result_details(ui, env, "full-command", Tone::Muted, &label, |ui, _| pre_box(ui, "full-command", &cmd, PreKind::Cmd));
}

fn shell_live(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock, _: Status<'_>) {
    let text = normalize_terminal(b.live_output.as_deref().unwrap_or_default());
    if text.trim().is_empty() {
        let t = if is_true(b.input.get("run_in_background")) { "Lancement en arrière-plan…" } else { "Exécution…" };
        result_line(ui, env, Tone::Muted, &[Seg::text(t)]);
        return;
    }
    result_block(ui, env, |ui, _| output_box(ui, "live", &text, OutputOpts::preview(8).tail().follow()));
}

static EXIT_CODE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?:^|\n)Exit code: (-?\d+)\s*(?:\n|$)").expect("regex"));
static TIMEOUT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"timed out after ([\d.]+)s").expect("regex"));
static BACKGROUND_ID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"running in background with ID: ([^\s.]+)").expect("regex"));
static STATUS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"status: (\w+)").expect("regex"));

/// Code de sortie et dépassement de délai (`display`, sinon sortie texte).
pub(crate) fn shell_outcome(b: &ToolBlock) -> (Option<i64>, bool) {
    let raw = out(b);
    let exit = match dget(b, "exitCode") {
        Some(v) => num(Some(v)),
        None => EXIT_CODE.captures(raw).and_then(|c| c[1].parse::<f64>().ok()),
    };
    let timed_out = match dget(b, "timedOut") {
        Some(v) => truthy(Some(v)),
        None => raw.contains("Command timed out after"),
    };
    (exit.map(int), timed_out)
}

fn shell_tone(b: &ToolBlock) -> bool {
    let (exit, timed_out) = shell_outcome(b);
    timed_out || exit.is_some_and(|c| c != 0)
}

/// La commande a bien tourné : un statut « error » vient du code de sortie.
fn ran_to_completion(b: &ToolBlock) -> bool {
    disp(b).is_some_and(|d| (d.contains_key("exitCode") || d.contains_key("timedOut")) && !truthy(d.get("background")))
}

/// Sortie texte d'un bloc shell, suffixes du moteur retirés.
fn shell_text(b: &ToolBlock) -> String {
    let source = dstr(b, "output").map(str::to_owned).unwrap_or_else(|| out(b).to_owned());
    normalize_terminal(&clean_shell_output(&source))
}

fn shell_partial(b: &ToolBlock) -> Option<String> {
    b.live_output.clone().filter(|l| !l.is_empty()).or_else(|| dstr(b, "output").map(|_| shell_text(b)))
}

/// Identifiant du shell lancé en arrière-plan.
pub(crate) fn background_id(b: &ToolBlock) -> Option<String> {
    dget(b, "background").filter(|v| truthy(Some(v))).map(hector_code_model::format::as_text).or_else(|| BACKGROUND_ID.captures(out(b)).map(|c| c[1].to_owned()))
}

/// « Arrêter » une tâche en arrière-plan encore active (commande, agent, moniteur, workflow).
/// L'espace de travail route l'action vers l'arrêt de tâche du serveur.
pub(crate) fn kill_button(ui: &mut Ui, env: &mut Env<'_>, shell_id: &str) {
    let shell = env.shells.iter().any(|s| s.id == shell_id && s.is_running());
    let task = env.tasks.iter().any(|t| t.id == shell_id && t.is_running());
    if !shell && !task {
        return;
    }
    let tip = if shell || shell_id.starts_with("shell_") { "Arrêter cette commande en arrière-plan" } else { "Arrêter cette tâche en arrière-plan" };
    let id = ui.make_persistent_id(("ct-kill", shell_id));
    if action_button(ui, id, "stop", Some("Arrêter"), tip, true, true).clicked() {
        env.actions.push(TranscriptAction::KillShell { shell_id: shell_id.to_owned() });
    }
}

/// Ligne de résultat suivie d'une action sur la même ligne.
pub(crate) fn line_with_kill(ui: &mut Ui, env: &mut Env<'_>, tone: Tone, segs: &[Seg], shell_id: Option<&str>) {
    let (hit, row) = indented(ui, COL, |ui| {
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 0.0);
            let (_, hit) = rich::show(ui, segs, RichStyle::new(RESULT, tone.color(), LINE));
            if let Some(id) = shell_id {
                ui.add_space(-6.0);
                ui.vertical(|ui| {
                    ui.add_space(-2.0);
                    kill_button(ui, env, id);
                });
            }
            hit
        })
        .inner
    });
    paint_elbow(ui.painter(), row.left_top() + vec2(0.0, 3.0));
    if let Some(l) = hit {
        env.emit(l);
    }
}

fn shell_result(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock, st: Status<'_>) {
    let raw = out(b).to_owned();
    if let Some(bg) = background_id(b) {
        if !st.headless {
            full_command(ui, env, b);
        }
        line_with_kill(ui, env, Tone::Muted, &[Seg::text("Lancée en arrière-plan · "), Seg::Code(bg.clone())], Some(&bg));
        return;
    }
    if !st.headless {
        full_command(ui, env, b);
    }
    let output = shell_text(b);
    let (exit, timed_out) = shell_outcome(b);
    let timeout = TIMEOUT.captures(&raw).map(|c| c[1].replace('.', ","));
    let failed = exit.is_some_and(|c| c != 0);
    let reset = shell_cwd_reset(&raw);
    result_block(ui, env, |ui, _| output_box(ui, "out", &output, OutputOpts::preview(5).danger(failed || timed_out)));
    if let (true, Some(code)) = (failed, exit) {
        let mut t = format!("Code de sortie {code}");
        if code == 127 {
            t.push_str(" (commande introuvable)");
        }
        result_line(ui, env, Tone::Danger, &[Seg::Text(t)]);
    }
    if timed_out {
        let t = format!("Délai dépassé{} : processus arrêté", timeout.map(|t| format!(" ({t} s)")).unwrap_or_default());
        result_line(ui, env, Tone::Danger, &[Seg::Text(t)]);
    }
    if truthy(dget(b, "interrupted")) && !timed_out {
        result_line(ui, env, Tone::Muted, &[Seg::text("Commande interrompue")]);
    }
    if let Some(r) = reset {
        let where_ = if rel_path(&r, env.root) == "." { "la racine du projet".to_owned() } else { r };
        result_line(ui, env, Tone::Warn, &[Seg::Text(format!("Dossier courant ramené à {where_}"))]);
    }
}

// --- BashOutput / KillShell ---------------------------------------------------

fn shell_id_of(b: &ToolBlock) -> Option<String> {
    dget(b, "id")
        .map(hector_code_model::format::as_text)
        .filter(|s| !s.is_empty())
        .or_else(|| pick_text(&b.input, &["task_id", "taskId", "bash_id", "shell_id", "id", "agent_id", "agentId", "name"]))
        .map(|s| s.trim().trim_matches(['"', '\'', '`']).to_owned())
        .filter(|s| !s.is_empty())
}

/// Genre d'une tâche de fond : `shell`, `agent`, `monitor` ou `workflow`
/// (`display.kind`, sinon le préfixe de l'identifiant).
pub(crate) fn task_kind(b: &ToolBlock) -> &'static str {
    let kind = dstr(b, "kind").map(str::to_owned).or_else(|| shell_id_of(b).and_then(|id| id.split('_').next().map(str::to_owned)));
    match kind.as_deref() {
        Some("agent") => "agent",
        Some("monitor") => "monitor",
        Some("workflow") => "workflow",
        _ => "shell",
    }
}

/// Nom d'un genre de tâche (masculin) : « shell », « sous-agent »…
pub(crate) fn kind_noun(kind: &str) -> &'static str {
    match kind {
        "agent" => "sous-agent",
        "monitor" => "moniteur",
        "workflow" => "workflow",
        _ => "shell",
    }
}

fn shell_id_arg(b: &ToolBlock, _: &Env<'_>) -> Option<Arg> {
    shell_id_of(b).map(Arg::Text)
}

fn command_title(b: &ToolBlock, _: &Env<'_>) -> Option<String> {
    dget(b, "command").map(hector_code_model::format::as_text).filter(|c| !c.is_empty())
}

/// Badge de TaskOutput : genre (hors commande), nom, filtre, attente de la fin.
pub(crate) fn poll_badge_text(b: &ToolBlock) -> Option<String> {
    let mut parts = Vec::new();
    let kind = task_kind(b);
    if kind != "shell" {
        parts.push(kind_noun(kind).to_owned());
    }
    if let Some(n) = dstr(b, "name").map(str::trim).filter(|n| !n.is_empty()) {
        parts.push(format!("« {} »", truncate(n, 40)));
    }
    if let Some(f) = b.input.get("filter").filter(|f| truthy(Some(f))) {
        parts.push(format!("filtre {}", truncate(&hector_code_model::format::as_text(f), 40)));
    }
    if is_true(pick(&b.input, &["block", "wait"])) {
        parts.push("attente de la fin".into());
    }
    (!parts.is_empty()).then(|| parts.join(" · "))
}

fn poll_badge(b: &ToolBlock, _: &Env<'_>) -> Option<String> {
    poll_badge_text(b)
}

/// État lu par BashOutput : (statut, code, sortie).
pub(crate) fn poll_of(b: &ToolBlock) -> (Option<String>, Option<i64>, String) {
    if let Some(status) = dstr(b, "status") {
        return (Some(status.to_owned()), finite(dget(b, "exitCode")).map(int), dstr(b, "output").unwrap_or_default().to_owned());
    }
    let p = parse_shell_poll(out(b));
    (p.status, p.exit_code, p.output)
}

fn poll_tone(b: &ToolBlock) -> bool {
    poll_of(b).1.is_some_and(|c| c != 0)
}

/// Libellé de l'état lu.
pub(crate) fn poll_label(status: Option<&str>, exit: Option<i64>) -> String {
    let mut label = match status {
        Some("running") => "Toujours en cours",
        Some("completed") => "Terminé",
        Some("killed") => "Arrêté",
        Some("failed") => "Échec",
        _ => "État lu",
    }
    .to_owned();
    if status != Some("running") {
        if let Some(c) = exit {
            label.push_str(&format!(" (code {c})"));
        }
    }
    label
}

fn poll_result(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock, _: Status<'_>) {
    let (status, exit, output) = poll_of(b);
    let label = poll_label(status.as_deref(), exit);
    let failed = exit.is_some_and(|c| c != 0) || status.as_deref() == Some("failed");
    let tone = if failed { Tone::Danger } else { Tone::Normal };
    let kind = task_kind(b);
    let id = shell_id_of(b);
    line_with_kill(ui, env, tone, &[Seg::Text(label)], id.as_deref());
    let output = hector_code_model::format::strip_saved_output_hint(&output);
    // Sous-agent terminé : sa sortie est son rapport (Markdown).
    if kind == "agent" && status.as_deref() != Some("running") && !output.trim().is_empty() {
        let report = super::agents::strip_agent_footer(&hector_code_model::format::split_reasoning(&output, false).answer);
        result_block(ui, env, |ui, env| boxed_markdown(ui, env, "poll-report", &report, 280.0));
        return;
    }
    let text = normalize_terminal(&output);
    let empty = if kind == "shell" { "(aucune nouvelle sortie)" } else { "(aucune sortie pour l’instant)" };
    result_block(ui, env, |ui, _| output_box(ui, "poll", &text, OutputOpts::preview(5).tail().empty(empty)));
}

/// Résultat de TaskStop (KillShell).
pub(crate) fn kill_summary(b: &ToolBlock) -> (Tone, String) {
    let output = out(b);
    let noun = kind_noun(task_kind(b));
    let not_running = dget(b, "killed").and_then(Value::as_bool) == Some(false) || output.contains("is not running");
    if !not_running {
        let mut cap = noun.to_owned();
        if let Some(c) = cap.get_mut(0..1) {
            c.make_ascii_uppercase();
        }
        return (Tone::Normal, format!("{cap} arrêté"));
    }
    let status = dstr(b, "status").map(str::to_owned).or_else(|| STATUS.captures(output).map(|c| c[1].to_owned()));
    let what = match status.as_deref() {
        Some("completed") => "déjà terminé",
        Some("killed") => "déjà arrêté",
        Some("failed") => "déjà en échec",
        _ => "inactif",
    };
    (Tone::Muted, format!("Rien à arrêter : {noun} {what}"))
}

fn kill_result(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock, _: Status<'_>) {
    let (tone, text) = kill_summary(b);
    result_line(ui, env, tone, &[Seg::Text(text)]);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn block(input: Value, display: Value, output: &str) -> ToolBlock {
        ToolBlock { input, display: (!display.is_null()).then_some(display), output: Some(output.into()), ..Default::default() }
    }

    #[test]
    fn command_heads() {
        let b = block(json!({"command":"npm test\nnpm run build"}), Value::Null, "");
        assert_eq!(command_head(&b).as_deref(), Some("npm test …"));
        let b = block(json!({"cmd":"ls"}), Value::Null, "");
        assert_eq!(command_head(&b).as_deref(), Some("ls"));
        assert_eq!(command_head(&block(json!({}), Value::Null, "")), None);
    }

    #[test]
    fn outcomes_from_display_or_text() {
        let b = block(json!({}), json!({"exitCode":2,"timedOut":false}), "");
        assert_eq!(shell_outcome(&b), (Some(2), false));
        assert!(shell_tone(&b) && ran_to_completion(&b));
        let b = block(json!({}), Value::Null, "boom\nExit code: 127\n");
        assert_eq!(shell_outcome(&b), (Some(127), false));
        assert!(!ran_to_completion(&b));
        let b = block(json!({}), Value::Null, "Command timed out after 2.5s and was killed.");
        assert_eq!(shell_outcome(&b), (None, true));
        let b = block(json!({"run_in_background":true}), json!({"background":"sh_3","exitCode":null}), "");
        assert_eq!(background_id(&b).as_deref(), Some("sh_3"));
        assert!(!ran_to_completion(&b));
        let b = block(json!({}), Value::Null, "Command running in background with ID: bash_7. Use BashOutput");
        assert_eq!(background_id(&b).as_deref(), Some("bash_7"));
    }

    #[test]
    fn polls_and_kills() {
        let b = block(json!({"bash_id":"b1"}), Value::Null, "<status>completed</status><exit_code>1</exit_code><output>err</output>");
        let (s, c, o) = poll_of(&b);
        assert_eq!(poll_label(s.as_deref(), c), "Terminé (code 1)");
        assert_eq!(o, "err");
        assert_eq!(poll_label(Some("running"), Some(0)), "Toujours en cours");
        let b = block(json!({}), json!({"killed":false,"status":"completed"}), "");
        assert_eq!(kill_summary(&b).1, "Rien à arrêter : shell déjà terminé");
        assert_eq!(kill_summary(&block(json!({}), json!({"killed":true}), "")).1, "Shell arrêté");
    }

    #[test]
    fn task_output_and_stop_for_any_task() {
        let b = block(json!({"task_id":"agent_2","block":true}), json!({"id":"agent_2","kind":"agent","name":"testeur","status":"completed","output":"Rapport"}), "");
        assert_eq!(task_kind(&b), "agent");
        assert_eq!(poll_badge_text(&b).as_deref(), Some("sous-agent · « testeur » · attente de la fin"));
        let b = block(json!({"task_id":"\"monitor_1\""}), Value::Null, "");
        assert_eq!(shell_id_of(&b).as_deref(), Some("monitor_1"));
        assert_eq!(task_kind(&b), "monitor");
        let b = block(json!({"task_id":"workflow_1"}), json!({"id":"workflow_1","kind":"workflow","status":"killed","killed":true}), "");
        assert_eq!(kill_summary(&b).1, "Workflow arrêté");
        let b = block(json!({"task_id":"agent_1"}), json!({"id":"agent_1","kind":"agent","status":"completed","killed":false}), "");
        assert_eq!(kill_summary(&b).1, "Rien à arrêter : sous-agent déjà terminé");
        let b = block(json!({"task_id":"shell_3","filter":"error"}), json!({"id":"shell_3","kind":"shell","status":"running"}), "");
        assert_eq!(poll_badge_text(&b).as_deref(), Some("filtre error"));
    }
}
