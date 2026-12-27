//! Sous-agents et travaux délégués : Agent (ex-Task : sous-agent au premier plan avec
//! ses appels imbriqués et son rapport, ou lancé en arrière-plan), SendMessage (reprise
//! d'un sous-agent), ListAgents, Workflow (phases d'un travail en arrière-plan) et REPL
//! (Code Mode, en-tête « Code(…) » : script JavaScript dont les appels d'outils
//! s'imbriquent comme ceux d'un sous-agent).

use std::sync::LazyLock;

use egui::{FontId, Stroke, Ui, vec2};
use hector_code_model::format::{as_text, first_line, format_duration, is_true, pick, plural, split_lines, split_reasoning, truncate};
use hector_code_model::{ToolBlock, ToolStatus};
use hector_core::theme::*;
use regex::Regex;
use serde_json::Value;

use super::*;
use crate::common::*;
use crate::env::Env;
use crate::rich::{self, RichStyle, Seg};
use crate::style::*;
use crate::tool::{Arg, GENERIC, Renderer, Status, tool_block};

pub(crate) fn renderer(name: &str) -> Option<&'static Renderer> {
    Some(match name {
        "Agent" | "Task" => &AGENT,
        "SendMessage" => &SEND,
        "ListAgents" => &LIST,
        "Workflow" => &WORKFLOW,
        "REPL" => &REPL,
        _ => return None,
    })
}

const AGENT: Renderer = Renderer { arg: Some(agent_arg), title: Some(agent_title), badge: Some(agent_badge), body: Some(agent_body), result: agent_body, ..GENERIC };
const SEND: Renderer = Renderer { arg: Some(send_arg), title: Some(send_title), body: Some(send_body), result: send_body, ..GENERIC };
const LIST: Renderer = Renderer { arg: None, result: list_result, ..GENERIC };
const WORKFLOW: Renderer = Renderer { arg: Some(workflow_arg), title: Some(workflow_title), badge: Some(workflow_badge), live: Some(workflow_live), result: workflow_result, ..GENERIC };
const REPL: Renderer = Renderer { name: Some(repl_name), arg: Some(repl_arg), title: Some(repl_title), body: Some(repl_body), result: repl_body, ..GENERIC };

/// Appels imbriqués visibles d'emblée pendant l'exécution (les précédents sont repliés).
const RECENT_CHILDREN: usize = 4;

// --- Briques communes ---------------------------------------------------------

/// Durée d'un appel terminé.
fn duration(b: &ToolBlock) -> String {
    match (b.started_at, b.finished_at) {
        (Some(a), Some(z)) if z >= a => format_duration((z - a) as f64),
        _ => String::new(),
    }
}

/// Appels imbriqués (`.ct-children`) : filet à gauche.
pub(crate) fn children_box(ui: &mut Ui, env: &mut Env<'_>, children: &[ToolBlock], live: bool) {
    let (_, row) = indented(ui, 17.0, |ui| {
        stack(ui, 6.0, |ui| {
            for c in children {
                tool_block(ui, env, c, live, false, true);
            }
        });
    });
    ui.painter().vline(row.left() + 4.5, row.y_range(), Stroke::new(1.0, BORDER));
    ui.add_space(2.0);
}

/// Appels imbriqués d'un bloc en cours : les plus récents, les précédents repliés,
/// `empty` tant qu'il n'y en a aucun.
pub(crate) fn live_children(ui: &mut Ui, env: &mut Env<'_>, children: &[ToolBlock], empty: &str) {
    let recent_from = children.len().saturating_sub(RECENT_CHILDREN);
    let (older, recent) = children.split_at(recent_from);
    let (_, row) = indented(ui, 17.0, |ui| {
        stack(ui, 6.0, |ui| {
            if !older.is_empty() {
                let label = format!("+{}", plural(older.len() as i64, "appel précédent", "appels précédents"));
                result_details(ui, env, "older", Tone::Muted, &label, |ui, env| {
                    stack(ui, 6.0, |ui| {
                        for c in older {
                            tool_block(ui, env, c, true, false, true);
                        }
                    });
                });
            }
            for c in recent {
                tool_block(ui, env, c, true, false, true);
            }
            if children.is_empty() {
                result_line(ui, env, Tone::Muted, &[Seg::text(empty)]);
            }
        });
    });
    ui.painter().vline(row.left() + 4.5, row.y_range(), Stroke::new(1.0, BORDER));
}

/// Résumé d'un travail délégué terminé (« Terminé · 5 appels d’outils · 12 s »).
pub(crate) fn task_summary(b: &ToolBlock, status: &ToolStatus) -> String {
    let count = b.children.len().max(finite(dget(b, "toolCalls")).map_or(0, |n| n as usize));
    // Aucun appel connu (ancienne session, reprise sans outil) : le décompte n'apprend rien.
    let mut parts = Vec::new();
    if *status == ToolStatus::Success {
        parts.push("Terminé".to_owned());
    }
    if count > 0 {
        parts.push(plural(count as i64, "appel d’outil", "appels d’outils"));
    }
    let time = duration(b);
    if !time.is_empty() {
        parts.push(time);
    }
    parts.join(" · ")
}

/// Retire les paragraphes ajoutés pour le modèle à la fin d'un rapport (identifiant de
/// l'agent, consignes sur le worktree) : l'interface les montre autrement.
pub(crate) fn strip_agent_footer(text: &str) -> String {
    let text = text.replace("\r\n", "\n");
    text.split("\n\n")
        .filter(|p| {
            let p = p.trim_start();
            !(p.starts_with("agentId:") || p.starts_with("The agent worked in the git worktree") || p.starts_with("The agent made no changes in its worktree"))
        })
        .collect::<Vec<_>>()
        .join("\n\n")
        .trim()
        .to_owned()
}

/// Rapport du sous-agent (raisonnement et pied technique retirés) ; vide sans rapport.
pub(crate) fn task_report(b: &ToolBlock, status: &ToolStatus) -> String {
    if *status != ToolStatus::Success {
        return String::new();
    }
    let raw = match dget(b, "report") {
        Some(v) => as_text(v),
        // Bloc sans display (ancienne session) : la sortie, sauf un lancement en arrière-plan.
        None if out(b).starts_with("Async agent launched") => String::new(),
        None => out(b).to_owned(),
    };
    strip_agent_footer(&split_reasoning(&raw, false).answer)
}

static AGENT_ID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)^agentId: ([^\s(]+)").expect("regex"));

/// Identifiant du sous-agent (`display.agentId`, sinon la sortie texte).
pub(crate) fn agent_id(b: &ToolBlock) -> Option<String> {
    dstr(b, "agentId").filter(|s| !s.is_empty()).map(str::to_owned).or_else(|| AGENT_ID.captures(out(b)).map(|c| c[1].to_owned()))
}

/// Worktree d'un sous-agent isolé (`display.worktree`).
#[derive(Clone, Debug, PartialEq, Default)]
pub(crate) struct WorktreeInfo {
    pub path: String,
    pub branch: String,
    pub changed: bool,
    pub kept: bool,
    pub error: bool,
}

pub(crate) fn worktree_of(b: &ToolBlock) -> Option<WorktreeInfo> {
    let w = dget(b, "worktree")?.as_object()?;
    let s = |k: &str| w.get(k).map(as_text).unwrap_or_default();
    Some(WorktreeInfo {
        path: s("path"),
        branch: s("branch"),
        changed: truthy(w.get("changed")),
        kept: truthy(w.get("kept")),
        error: w.get("error").is_some_and(|e| truthy(Some(e))),
    })
}

/// Ligne du worktree : où sont les modifications, ou sa suppression.
fn worktree_line(ui: &mut Ui, env: &mut Env<'_>, wt: &WorktreeInfo, finished: bool) {
    let mut segs = Vec::new();
    let tone;
    if !finished {
        segs.push(Seg::text("Travaille dans le worktree "));
        tone = Tone::Muted;
    } else if wt.changed || wt.kept || wt.error {
        segs.push(Seg::text(if wt.changed { "Modifications gardées dans le worktree " } else { "Worktree conservé : " }));
        tone = if wt.error { Tone::Warn } else { Tone::Normal };
    } else {
        result_line(ui, env, Tone::Muted, &[Seg::text("Aucune modification : worktree supprimé")]);
        return;
    }
    if !wt.path.is_empty() {
        segs.push(env.path_seg(&wt.path, None));
    }
    if !wt.branch.is_empty() {
        segs.push(Seg::text(" · branche "));
        segs.push(Seg::Code(wt.branch.clone()));
    }
    result_line(ui, env, tone, &segs);
}

// --- Agent / Task ---------------------------------------------------------------

fn agent_arg(b: &ToolBlock, _: &Env<'_>) -> Option<Arg> {
    pick_text(&b.input, &["description", "title"])
        .filter(|d| !d.is_empty())
        .or_else(|| dstr(b, "description").filter(|d| !d.is_empty()).map(str::to_owned))
        .map(|d| Arg::Text(truncate(&d, 100)))
}

fn agent_title(b: &ToolBlock, _: &Env<'_>) -> Option<String> {
    let prompt = pick_text(&b.input, &["prompt", "task"]).unwrap_or_default();
    match agent_id(b) {
        Some(id) if prompt.is_empty() => Some(format!("Identifiant : {id}")),
        Some(id) => Some(format!("{prompt}\n\nIdentifiant : {id}")),
        None => Some(prompt),
    }
}

fn is_background(b: &ToolBlock) -> bool {
    truthy(dget(b, "background")) || is_true(pick(&b.input, &["run_in_background", "background", "async"]))
}

/// Badge : type (sauf « general-purpose »), nom donné, arrière-plan, worktree.
pub(crate) fn agent_badge_text(b: &ToolBlock) -> Option<String> {
    let mut parts = Vec::new();
    let kind = dstr(b, "subagentType").map(str::to_owned).or_else(|| pick_text(&b.input, &["subagent_type", "agent", "type", "agent_type"]));
    if let Some(k) = kind.filter(|k| !k.is_empty() && k != "general-purpose") {
        parts.push(k);
    }
    let name = dstr(b, "name").map(str::to_owned).or_else(|| pick_text(&b.input, &["name", "agent_name"]));
    if let Some(n) = name.filter(|n| !n.trim().is_empty()) {
        parts.push(format!("« {} »", truncate(n.trim(), 40)));
    }
    if is_background(b) {
        parts.push("arrière-plan".into());
    }
    if dget(b, "worktree").is_some_and(Value::is_object) || pick_text(&b.input, &["isolation"]).as_deref() == Some("worktree") {
        parts.push("worktree".into());
    }
    (!parts.is_empty()).then(|| parts.join(" · "))
}

fn agent_badge(b: &ToolBlock, _: &Env<'_>) -> Option<String> {
    agent_badge_text(b)
}

/// Texte envoyé par l'agent principal (consigne d'un Agent, message d'un SendMessage) :
/// visible dans le bloc, borné en hauteur (« Afficher plus » au-delà), au lieu d'une
/// info-bulle (essais Qwen4, n° 50).
fn sent_text(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock, label: &str, text: &str) {
    let text = text.trim();
    if text.is_empty() {
        return;
    }
    result_line(ui, env, Tone::Muted, &[Seg::text(label)]);
    result_block(ui, env, |ui, env| boxed_markdown(ui, env, ("sent", &b.id), text, 150.0));
}

/// « Voir les échanges » : fil complet de l'agent (consigne, travail, messages, rapports).
fn thread_button(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock, agent: Option<String>) {
    if env.compact {
        return;
    }
    let id = ui.make_persistent_id(("ct-agent-thread", &b.id));
    let resp = result_block(ui, env, |ui, _| {
        action_button(ui, id, "message-square", Some("Voir les échanges"), "Ouvrir le fil de cet agent : la consigne, ce qu’il écrit et fait, les messages et ses rapports", true, true)
    });
    if resp.clicked() {
        env.actions.push(crate::TranscriptAction::OpenAgents { agent_id: agent });
    }
}

fn agent_body(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock, st: Status<'_>) {
    let prompt = pick_text(&b.input, &["prompt", "task"]).unwrap_or_default();
    sent_text(ui, env, b, "Consigne de l’agent principal", &prompt);
    agent_work(ui, env, b, st);
    // Identifiant connu (dès le départ au premier plan, au lancement en arrière-plan).
    if let Some(id) = agent_id(b) {
        thread_button(ui, env, b, Some(id));
    }
}

fn agent_work(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock, st: Status<'_>) {
    if st.status.is_active() {
        if is_background(b) && b.children.is_empty() {
            result_line(ui, env, Tone::Muted, &[Seg::text("Lancement en arrière-plan…")]);
        } else {
            live_children(ui, env, &b.children, "Démarrage du sous-agent…");
        }
        if let Some(wt) = worktree_of(b) {
            worktree_line(ui, env, &wt, false);
        }
        return;
    }
    let success = *st.status == ToolStatus::Success;
    let launched = success && (truthy(dget(b, "background")) || out(b).starts_with("Async agent launched"));
    if launched {
        let mut segs = vec![Seg::text("Lancé en arrière-plan")];
        if let Some(id) = agent_id(b) {
            segs.push(Seg::text(" · "));
            segs.push(Seg::Code(id));
        }
        segs.push(Seg::text(" · son rapport arrivera par notification"));
        let id = agent_id(b);
        super::shell::line_with_kill(ui, env, Tone::Normal, &segs, id.as_deref());
        if let Some(wt) = worktree_of(b) {
            worktree_line(ui, env, &wt, false);
        }
        return;
    }
    finished_delegation(ui, env, b, st, "Le sous-agent n’a pas rendu de rapport.");
}

/// Travail délégué terminé : appels imbriqués repliés, statut, worktree et rapport.
fn finished_delegation(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock, st: Status<'_>, no_report: &str) {
    let success = *st.status == ToolStatus::Success;
    let summary = task_summary(b, st.status);
    if !b.children.is_empty() {
        let tone = if success { Tone::Normal } else { Tone::Muted };
        result_details(ui, env, "children", tone, &summary, |ui, env| children_box(ui, env, &b.children, false));
    } else if success {
        result_line(ui, env, Tone::Normal, &[Seg::Text(summary)]);
    }
    match st.status {
        ToolStatus::Error => error_result(ui, env, b),
        ToolStatus::Denied => denied_result(ui, env, b),
        ToolStatus::Cancelled => cancelled_result(ui, env, b, None),
        _ => {}
    }
    if let Some(wt) = worktree_of(b) {
        worktree_line(ui, env, &wt, true);
    }
    let report = task_report(b, st.status);
    if !report.is_empty() {
        result_block(ui, env, |ui, env| boxed_markdown(ui, env, "report", &report, 280.0));
    } else if success && !no_report.is_empty() {
        result_line(ui, env, Tone::Muted, &[Seg::text(no_report)]);
    }
}

// --- SendMessage ----------------------------------------------------------------

fn send_to(b: &ToolBlock) -> Option<String> {
    pick_text(&b.input, &["to", "agent", "agent_id", "agentId", "id", "recipient", "name"]).or_else(|| dstr(b, "to").map(str::to_owned)).filter(|t| !t.is_empty())
}

fn send_arg(b: &ToolBlock, _: &Env<'_>) -> Option<Arg> {
    let to = send_to(b)?;
    let summary = pick_text(&b.input, &["summary"]).or_else(|| dstr(b, "summary").map(str::to_owned)).unwrap_or_default();
    Some(Arg::Text(if summary.trim().is_empty() { to } else { truncate(&format!("{to} · {}", summary.trim()), 100) }))
}

fn send_title(b: &ToolBlock, _: &Env<'_>) -> Option<String> {
    pick_text(&b.input, &["message", "content", "text", "prompt", "instructions"])
}

/// Issue d'un SendMessage.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Delivery {
    /// Agent en arrière-plan encore actif : il lira le message à sa prochaine étape.
    Delivered,
    /// Agent en arrière-plan terminé : relancé avec le message.
    Resumed,
    /// Agent au premier plan : il a travaillé et rendu un rapport.
    Completed,
}

pub(crate) fn delivery(b: &ToolBlock) -> Delivery {
    let output = out(b);
    if output.contains("resumed in the background") {
        return Delivery::Resumed;
    }
    if output.starts_with("Message delivered") {
        return Delivery::Delivered;
    }
    match dstr(b, "status") {
        Some("running") => Delivery::Delivered,
        _ => Delivery::Completed,
    }
}

fn send_body(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock, st: Status<'_>) {
    let message = pick_text(&b.input, &["message", "content", "text", "prompt", "instructions"]).unwrap_or_default();
    sent_text(ui, env, b, "Message de l’agent principal", &message);
    send_work(ui, env, b, st);
    let agent = dstr(b, "agentId").filter(|s| !s.is_empty()).map(str::to_owned).or_else(|| send_to(b));
    if agent.is_some() {
        thread_button(ui, env, b, agent);
    }
}

fn send_work(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock, st: Status<'_>) {
    if st.status.is_active() {
        live_children(ui, env, &b.children, "Transmission du message…");
        return;
    }
    let agent = dstr(b, "agentId").filter(|s| !s.is_empty()).map(str::to_owned).or_else(|| send_to(b)).unwrap_or_else(|| "l’agent".into());
    if *st.status == ToolStatus::Success {
        match delivery(b) {
            Delivery::Delivered => {
                return result_line(ui, env, Tone::Normal, &[Seg::text("Message transmis à "), Seg::Code(agent), Seg::text(" : il le lira avant sa prochaine étape")]);
            }
            Delivery::Resumed => {
                let segs = [Seg::Code(agent.clone()), Seg::text(" relancé en arrière-plan · son rapport arrivera par notification")];
                return super::shell::line_with_kill(ui, env, Tone::Normal, &segs, Some(&agent));
            }
            Delivery::Completed => {}
        }
    }
    finished_delegation(ui, env, b, st, "L’agent n’a pas rendu de rapport.");
}

// --- ListAgents -------------------------------------------------------------------

/// Sous-agent listé par ListAgents.
#[derive(Clone, Debug, PartialEq, Default)]
pub(crate) struct AgentRow {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub description: String,
    pub status: String,
    pub background: bool,
    pub resumable: bool,
}

static AGENT_LINE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^- (\S+)(?: \(name: (.*?)\))? \[(\w+)\] ([^,:]+?)(, background)?: (.*)$").expect("regex"));

/// Sous-agents (`display.agents`, sinon la sortie texte).
pub(crate) fn agents_of(b: &ToolBlock) -> Vec<AgentRow> {
    if let Some(list) = dget(b, "agents").and_then(Value::as_array) {
        return list
            .iter()
            .filter_map(Value::as_object)
            .map(|a| {
                let s = |k: &str| a.get(k).map(as_text).unwrap_or_default();
                AgentRow {
                    id: s("id"),
                    name: s("name"),
                    kind: s("subagentType"),
                    description: s("description"),
                    status: s("status"),
                    background: truthy(a.get("background")),
                    resumable: truthy(a.get("resumable")),
                }
            })
            .filter(|a| !a.id.is_empty())
            .collect();
    }
    out(b)
        .lines()
        .filter_map(|l| AGENT_LINE.captures(l.trim_end()))
        .map(|c| AgentRow {
            id: c[1].to_owned(),
            name: c.get(2).map_or(String::new(), |m| m.as_str().to_owned()),
            status: c[3].to_owned(),
            kind: c[4].trim().to_owned(),
            background: c.get(5).is_some(),
            description: c[6].to_owned(),
            resumable: false,
        })
        .collect()
}

/// Statut d'un sous-agent : (libellé, couleur de la puce).
pub(crate) fn agent_status(status: &str) -> (&'static str, egui::Color32) {
    match status {
        "running" => ("en cours", *ACCENT_HOVER),
        "completed" => ("terminé", *OK),
        "failed" => ("en échec", *DANGER),
        "killed" => ("arrêté", *MUTED),
        _ => ("état inconnu", *MUTED),
    }
}

pub(crate) fn agents_summary(list: &[AgentRow]) -> String {
    let running = list.iter().filter(|a| a.status == "running").count();
    let mut s = plural(list.len() as i64, "sous-agent", "sous-agents");
    if running > 0 {
        s.push_str(&format!(" · {running} en cours"));
    }
    s
}

fn list_result(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock, _: Status<'_>) {
    let list = agents_of(b);
    if list.is_empty() {
        result_line(ui, env, Tone::Muted, &[Seg::text("Aucun sous-agent dans cette session")]);
        return;
    }
    let summary = agents_summary(&list);
    result_details(ui, env, "agents", Tone::Normal, &summary, |ui, _| {
        stack(ui, 4.0, |ui| {
            for a in &list {
                let (label, color) = agent_status(&a.status);
                let mut segs = vec![Seg::Code(a.id.clone())];
                if !a.name.is_empty() {
                    segs.push(Seg::text(format!(" « {} »", a.name)));
                }
                if !a.kind.is_empty() {
                    segs.push(Seg::Colored(format!("  {}", a.kind), *TEXT_DIM));
                }
                if !a.description.is_empty() {
                    segs.push(Seg::text(format!(" — {}", truncate(&a.description, 160))));
                }
                let mut meta = vec![label.to_owned()];
                if a.background {
                    meta.push("arrière-plan".into());
                }
                if a.resumable && a.status != "running" {
                    meta.push("relançable".into());
                }
                segs.push(Seg::Colored(format!(" · {}", meta.join(" · ")), *TEXT_DIM));
                let (_, row) = indented(ui, COL, |ui| rich::show(ui, &segs, RichStyle::new(RESULT, TEXT, LINE)));
                paint_dot(ui, row, color, a.status == "killed");
            }
        });
    });
}

// --- Workflow ---------------------------------------------------------------------

fn workflow_arg(b: &ToolBlock, _: &Env<'_>) -> Option<Arg> {
    dstr(b, "name").map(str::to_owned).or_else(|| pick_text(&b.input, &["name", "workflow", "title"])).filter(|n| !n.is_empty()).map(|n| Arg::Text(truncate(&n, 100)))
}

fn workflow_title(b: &ToolBlock, _: &Env<'_>) -> Option<String> {
    dstr(b, "description").map(str::to_owned).or_else(|| pick_text(&b.input, &["description", "prompt", "goal"]))
}

fn workflow_badge(b: &ToolBlock, _: &Env<'_>) -> Option<String> {
    dstr(b, "taskId").filter(|t| !t.is_empty()).map(|_| "arrière-plan".into())
}

fn workflow_live(ui: &mut Ui, env: &mut Env<'_>, _: &ToolBlock, _: Status<'_>) {
    result_line(ui, env, Tone::Muted, &[Seg::text("Préparation du workflow…")]);
}

/// Phases d'un workflow : (titre, détail).
pub(crate) fn phases_of(b: &ToolBlock) -> Vec<(String, String)> {
    let list = dget(b, "phases").filter(|v| v.is_array()).or_else(|| pick(&b.input, &["phases", "steps"]));
    let Some(Value::Array(a)) = list else { return Vec::new() };
    a.iter()
        .filter_map(|p| match p {
            Value::String(s) => Some((s.clone(), String::new())),
            Value::Object(o) => {
                let title = ["title", "name", "description"].iter().filter_map(|k| o.get(*k)).map(as_text).find(|t| !t.is_empty())?;
                let detail = o.get("detail").or_else(|| o.get("details")).map(as_text).unwrap_or_default();
                Some((title, detail))
            }
            _ => None,
        })
        .filter(|(t, _)| !t.trim().is_empty())
        .collect()
}

/// Liste numérotée des phases.
fn phase_list(ui: &mut Ui, phases: &[(String, String)]) {
    stack(ui, 4.0, |ui| {
        for (i, (title, detail)) in phases.iter().enumerate() {
            let top = ui.cursor().min;
            indented(ui, 22.0, |ui| {
                stack(ui, 0.0, |ui| {
                    ui.add(egui::Label::new(egui::RichText::new(title).font(strong(RESULT)).color(TEXT).line_height(Some(LINE))).wrap());
                    if !detail.trim().is_empty() {
                        ui.add(egui::Label::new(egui::RichText::new(detail.trim()).size(RESULT).color(TEXT_DIM).line_height(Some((RESULT * 1.5).round()))).wrap());
                    }
                });
            });
            let g = ui.fonts_mut(|f| f.layout_no_wrap(format!("{}.", i + 1), FontId::proportional(RESULT), *TEXT_DIM));
            ui.painter().galley(top + vec2(16.0 - g.size().x, (LINE - g.size().y) / 2.0), g, *TEXT_DIM);
        }
    });
}

fn workflow_result(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock, _: Status<'_>) {
    let mut segs = vec![Seg::text("Workflow lancé")];
    let task = dstr(b, "taskId").filter(|t| !t.is_empty()).map(str::to_owned);
    if let Some(id) = &task {
        segs.push(Seg::text(" en arrière-plan · "));
        segs.push(Seg::Code(id.clone()));
        segs.push(Seg::text(" · le résultat arrivera par notification"));
    }
    super::shell::line_with_kill(ui, env, Tone::Normal, &segs, task.as_deref());
    if let Some(d) = dstr(b, "description").map(str::trim).filter(|d| !d.is_empty()) {
        result_line(ui, env, Tone::Muted, &[Seg::Text(truncate(&first_line(d), 240))]);
    }
    let phases = phases_of(b);
    if phases.is_empty() {
        return;
    }
    if phases.len() <= 8 {
        result_block(ui, env, |ui, _| phase_list(ui, &phases));
    } else {
        let label = plural(phases.len() as i64, "phase", "phases");
        result_details(ui, env, "phases", Tone::Normal, &label, |ui, _| phase_list(ui, &phases));
    }
}

// --- REPL (Code Mode) ---------------------------------------------------------------

fn script_of(b: &ToolBlock) -> String {
    pick_text(&b.input, &["code", "script", "source", "js"]).or_else(|| dstr(b, "code").map(str::to_owned)).unwrap_or_default().trim().to_owned()
}

fn repl_description(b: &ToolBlock) -> Option<String> {
    pick_text(&b.input, &["description"]).or_else(|| dstr(b, "description").map(str::to_owned)).map(|d| d.trim().to_owned()).filter(|d| !d.is_empty())
}

/// En-tête « Code(description) » comme dans Claude Code.
fn repl_name(_: &ToolBlock, _: &Env<'_>) -> Option<String> {
    Some("Code".into())
}

/// Description, sinon début du code (police mono).
pub(crate) fn repl_arg_text(b: &ToolBlock) -> Option<Arg> {
    if let Some(d) = repl_description(b) {
        return Some(Arg::Text(truncate(&d, 100)));
    }
    let code = script_of(b);
    let head = first_line(&code);
    if head.is_empty() {
        return None;
    }
    let more = split_lines(&code).len() > 1;
    let head = truncate(head.trim(), 120);
    Some(Arg::Mono(if more && !head.ends_with('…') { format!("{head} …") } else { head }))
}

fn repl_arg(b: &ToolBlock, _: &Env<'_>) -> Option<Arg> {
    repl_arg_text(b)
}

fn repl_title(b: &ToolBlock, _: &Env<'_>) -> Option<String> {
    let code = script_of(b);
    Some(match repl_description(b) {
        Some(d) if !code.is_empty() => format!("{d}\n\n{code}"),
        Some(d) => d,
        None => code,
    })
}

/// Champ texte de `display` (valeurs non textuelles en JSON).
fn dtext(b: &ToolBlock, key: &str) -> String {
    dget(b, key).map(as_text).unwrap_or_default().trim().to_owned()
}

/// Sortie console d'un script (`display.logs`, ancienne forme `output`).
pub(crate) fn repl_logs(b: &ToolBlock) -> String {
    let logs = dtext(b, "logs");
    if logs.is_empty() { dtext(b, "output") } else { logs }
}

/// Valeur rendue : une ligne courte, ou un bloc (JSON indenté).
fn repl_value(ui: &mut Ui, env: &mut Env<'_>, value: &str) {
    let v = value.trim();
    let one_line = split_lines(v).len() <= 1 && v.chars().count() <= 120;
    let parsed = serde_json::from_str::<Value>(v).ok().filter(|j| j.is_object() || j.is_array());
    if one_line && parsed.as_ref().is_none_or(|j| j.to_string().chars().count() <= 60) {
        return result_line(ui, env, Tone::Normal, &[Seg::text("Valeur rendue : "), Seg::Code(v.to_owned())]);
    }
    let shown = parsed.and_then(|j| serde_json::to_string_pretty(&j).ok()).unwrap_or_else(|| v.to_owned());
    result_details(ui, env, "repl-result", Tone::Normal, "Valeur rendue", |ui, _| output_box(ui, "repl-result", &shown, OutputOpts::in_details()));
}

fn repl_body(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock, st: Status<'_>) {
    if st.status.is_active() {
        live_children(ui, env, &b.children, "Exécution du code…");
        return;
    }
    // Appels d'outils faits par le code, imbriqués comme ceux d'un sous-agent.
    let count = b.children.len().max(finite(dget(b, "calls")).map_or(0, |n| n as usize));
    if count > 0 {
        let label = plural(count as i64, "appel d’outil", "appels d’outils");
        if b.children.is_empty() {
            result_line(ui, env, Tone::Normal, &[Seg::Text(label)]);
        } else {
            result_details(ui, env, "children", Tone::Normal, &label, |ui, env| children_box(ui, env, &b.children, false));
        }
    }
    let code = script_of(b);
    // Code d'une ligne sans description : déjà entier dans l'en-tête.
    let in_header = repl_description(b).is_none() && split_lines(&code).len() <= 1 && code.chars().count() <= 120;
    if !code.is_empty() && !in_header {
        let label = format!("Code ({})", plural(split_lines(&code).len() as i64, "ligne", "lignes"));
        result_details(ui, env, "script", Tone::Muted, &label, |ui, _| code_view(ui, "repl-code", &code, "javascript", 360.0));
    }
    match st.status {
        ToolStatus::Denied => return denied_result(ui, env, b),
        ToolStatus::Cancelled => return cancelled_result(ui, env, b, Some(repl_logs(b)).filter(|l| !l.is_empty())),
        _ => {}
    }
    let logs = hector_code_model::format::strip_saved_output_hint(&repl_logs(b));
    if !logs.trim().is_empty() {
        result_block(ui, env, |ui, _| output_box(ui, "repl-logs", &logs, OutputOpts::preview(6).tail()));
    }
    let value = dtext(b, "result");
    if !value.is_empty() {
        repl_value(ui, env, &value);
    }
    let error = dtext(b, "error");
    if !error.is_empty() {
        let head = truncate(&first_line(&error), 200);
        if split_lines(&error).len() > 1 || head != error {
            result_details(ui, env, "repl-error", Tone::Danger, &head, |ui, _| pre_box(ui, "repl-error", &error, PreKind::Error));
        } else {
            result_line(ui, env, Tone::Danger, &[Seg::Text(head)]);
        }
    } else if *st.status == ToolStatus::Error {
        error_result(ui, env, b);
    } else if logs.trim().is_empty() && value.is_empty() {
        // Sans display (ancienne session) : la sortie texte rendue au modèle.
        let text = hector_code_model::format::strip_saved_output_hint(out(b));
        if super::disp(b).is_none() && !text.trim().is_empty() {
            result_block(ui, env, |ui, _| output_box(ui, "repl-out", &text, OutputOpts::preview(8)));
        } else {
            result_line(ui, env, Tone::Muted, &[Seg::text("Terminé (aucune sortie)")]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn block(input: Value, display: Value, output: &str) -> ToolBlock {
        ToolBlock { input, display: (!display.is_null()).then_some(display), output: Some(output.into()), ..Default::default() }
    }

    #[test]
    fn task_summaries_and_reports() {
        let b = ToolBlock {
            started_at: Some(1000),
            finished_at: Some(13_500),
            children: vec![ToolBlock::default(), ToolBlock::default()],
            display: Some(json!({"toolCalls":5,"report":"<think>hmm</think>Rapport final"})),
            ..Default::default()
        };
        assert_eq!(task_summary(&b, &ToolStatus::Success), "Terminé · 5 appels d’outils · 12 s");
        assert_eq!(task_report(&b, &ToolStatus::Success), "Rapport final");
        assert_eq!(task_report(&b, &ToolStatus::Error), "");
        // Sans display : la sortie, pied technique retiré.
        let b = block(json!({}), Value::Null, "Tout est vert.\n\nThe agent made no changes in its worktree, which has been removed.\n\nagentId: agent_3 (use SendMessage with to: 'agent_3' to continue this agent)");
        assert_eq!(task_report(&b, &ToolStatus::Success), "Tout est vert.");
        assert_eq!(agent_id(&b).as_deref(), Some("agent_3"));
        // Lancement en arrière-plan sans display : pas de rapport.
        let b = block(json!({"run_in_background": true}), Value::Null, "Async agent launched successfully.\nagentId: agent_4\nThe agent is working…");
        assert_eq!(task_report(&b, &ToolStatus::Success), "");
        assert_eq!(agent_id(&b).as_deref(), Some("agent_4"));
    }

    #[test]
    fn agent_badges() {
        let b = block(json!({"subagent_type":"Explore"}), Value::Null, "");
        assert_eq!(agent_badge_text(&b).as_deref(), Some("Explore"));
        let b = block(
            json!({"subagent_type":"general-purpose","name":"testeur","run_in_background":true,"isolation":"worktree"}),
            json!({"subagentType":"general-purpose","background":true,"agentId":"agent_2","name":"testeur"}),
            "",
        );
        assert_eq!(agent_badge_text(&b).as_deref(), Some("« testeur » · arrière-plan · worktree"));
        assert_eq!(agent_badge_text(&block(json!({}), Value::Null, "")), None);
    }

    #[test]
    fn worktree_info() {
        let b = block(json!({}), json!({"worktree":{"path":"C:\\p\\.wt\\agent_1","branch":"hector/agent_1","changed":true,"kept":true}}), "");
        let wt = worktree_of(&b).unwrap();
        assert!(wt.changed && wt.kept && !wt.error);
        assert_eq!(wt.branch, "hector/agent_1");
        assert!(worktree_of(&block(json!({}), json!({"worktree":null}), "")).is_none());
    }

    #[test]
    fn send_message_outcomes() {
        assert_eq!(delivery(&block(json!({}), json!({"status":"running"}), "Message delivered to agent_2: it will read it before its next step.")), Delivery::Delivered);
        assert_eq!(delivery(&block(json!({}), json!({"status":"running"}), "Agent agent_2 resumed in the background with your message.")), Delivery::Resumed);
        assert_eq!(delivery(&block(json!({}), json!({"status":"completed","report":"ok"}), "ok")), Delivery::Completed);
        assert_eq!(delivery(&block(json!({}), Value::Null, "Rapport")), Delivery::Completed);
    }

    #[test]
    fn agents_from_display_or_text() {
        let b = block(json!({}), json!({"agents":[
            {"id":"agent_2","name":"testeur","subagentType":"Explore","description":"Lire les tests","status":"running","background":true,"resumable":false},
            {"id":"agent_1","name":null,"subagentType":"general-purpose","description":"Relire","status":"completed","background":false,"resumable":true}
        ]}), "");
        let list = agents_of(&b);
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].name, "testeur");
        assert_eq!(list[1].name, "", "null → vide");
        assert_eq!(agents_summary(&list), "2 sous-agents · 1 en cours");
        let b = block(json!({}), Value::Null, "Subagents of this session (most recent first):\n- agent_2 (name: testeur) [running] Explore, background: Lire les tests\n- agent_1 [completed] general-purpose: Relire: le module");
        let list = agents_of(&b);
        assert_eq!(list.len(), 2);
        assert_eq!((list[0].id.as_str(), list[0].name.as_str(), list[0].status.as_str(), list[0].kind.as_str(), list[0].background), ("agent_2", "testeur", "running", "Explore", true));
        assert_eq!(list[1].description, "Relire: le module");
        assert_eq!(agent_status("failed").0, "en échec");
    }

    #[test]
    fn workflow_phases() {
        let b = block(json!({}), json!({"phases":[{"title":"Analyse","detail":"lire le code"},"Correction",{"name":""},{"title":" "}]}), "");
        assert_eq!(phases_of(&b), vec![("Analyse".to_owned(), "lire le code".to_owned()), ("Correction".to_owned(), String::new())]);
    }

    #[test]
    fn repl_header_and_output() {
        let b = block(json!({"code":"const r = await Read({ file_path: 'a' })\nconsole.log(r.length)"}), json!({"logs":"42","result":"undefined","calls":1}), "");
        assert!(matches!(repl_arg_text(&b), Some(Arg::Mono(t)) if t == "const r = await Read({ file_path: 'a' }) …"));
        assert_eq!(repl_logs(&b), "42");
        let b = block(json!({"code":"x","description":"Compter les fichiers"}), json!({"output":"3"}), "");
        assert!(matches!(repl_arg_text(&b), Some(Arg::Text(t)) if t == "Compter les fichiers"));
        assert_eq!(repl_logs(&b), "3", "ancienne forme `output`");
    }
}
