//! Outils de tâches (`code.taskTools: 'tasks'`, remplacent TodoWrite) : TaskCreate,
//! TaskGet, TaskUpdate et TaskList. Une tâche a un numéro (« #3 »), un statut, des
//! dépendances (« bloquée par #1 ») et un responsable éventuel.

use egui::text::{LayoutJob, TextFormat};
use egui::{FontId, Label, Rect, RichText, Role, Sense, Stroke, Ui, Vec2, WidgetInfo, vec2};
use hector_code_model::ToolBlock;
use hector_code_model::format::{as_text, truncate};
use hector_core::icons;
use hector_core::theme::*;
use serde_json::{Map, Value};

use super::*;
use crate::common::*;
use crate::env::Env;
use crate::rich::Seg;
use crate::style::*;
use crate::tool::{Arg, GENERIC, Renderer, Status};

pub(crate) fn renderer(name: &str) -> Option<&'static Renderer> {
    Some(match name {
        "TaskCreate" => &CREATE,
        "TaskGet" => &GET,
        "TaskUpdate" => &UPDATE,
        "TaskList" => &LIST,
        _ => return None,
    })
}

const CREATE: Renderer = Renderer { arg: Some(create_arg), title: Some(task_title), result: create_result, ..GENERIC };
const GET: Renderer = Renderer { arg: Some(id_arg), title: Some(task_title), result: get_result, ..GENERIC };
const UPDATE: Renderer = Renderer { arg: Some(id_arg), title: Some(task_title), badge: Some(update_badge), result: update_result, ..GENERIC };
const LIST: Renderer = Renderer { arg: None, badge: Some(list_badge), result: list_result, ..GENERIC };

/// Tâche lue d'un bloc.
#[derive(Clone, Debug, PartialEq, Default)]
pub(crate) struct TaskRec {
    pub id: String,
    pub subject: String,
    pub description: String,
    /// `pending`, `in_progress` ou `completed` (inconnu → `pending`).
    pub status: &'static str,
    pub active_form: String,
    pub owner: String,
    pub blocked_by: Vec<String>,
    pub blocks: Vec<String>,
}

/// Identifiants (nombres ou chaînes, « #3 » accepté) d'une liste.
fn ids(v: Option<&Value>) -> Vec<String> {
    match v {
        Some(Value::Array(a)) => a.iter().map(as_text).map(|s| s.trim().trim_start_matches('#').to_owned()).filter(|s| !s.is_empty()).collect(),
        Some(v @ (Value::String(_) | Value::Number(_))) => {
            let s = as_text(v);
            s.split([',', ' ']).map(|p| p.trim().trim_start_matches('#').to_owned()).filter(|p| !p.is_empty()).collect()
        }
        _ => Vec::new(),
    }
}

fn status_of(v: Option<&Value>) -> &'static str {
    match v.and_then(Value::as_str) {
        Some("in_progress") => "in_progress",
        Some("completed") => "completed",
        _ => "pending",
    }
}

/// Tâche d'un objet (`display.task`, élément de `display.tasks` ou entrée du modèle).
pub(crate) fn task_from(o: &Map<String, Value>) -> TaskRec {
    let s = |keys: &[&str]| keys.iter().filter_map(|k| o.get(*k)).map(as_text).find(|t| !t.trim().is_empty()).unwrap_or_default();
    TaskRec {
        id: s(&["id", "taskId", "task_id"]).trim_start_matches('#').to_owned(),
        subject: s(&["subject", "content", "title"]),
        description: s(&["description"]),
        status: status_of(o.get("status")),
        active_form: s(&["activeForm", "active_form"]),
        owner: s(&["owner"]),
        blocked_by: ids(o.get("blockedBy").or_else(|| o.get("blocked_by"))),
        blocks: ids(o.get("blocks")),
    }
}

/// Tâche du bloc : `display.task`, sinon l'entrée (TaskCreate / TaskUpdate).
pub(crate) fn task_of(b: &ToolBlock) -> Option<TaskRec> {
    if let Some(t) = dget(b, "task").and_then(Value::as_object) {
        return Some(task_from(t));
    }
    let mut t = task_from(b.input.as_object()?);
    // TaskUpdate : `addBlockedBy` / `addBlocks` de l'entrée.
    if t.blocked_by.is_empty() {
        t.blocked_by = ids(b.input.get("addBlockedBy"));
    }
    if t.blocks.is_empty() {
        t.blocks = ids(b.input.get("addBlocks"));
    }
    (!t.id.is_empty() || !t.subject.is_empty()).then_some(t)
}

/// Tâches de TaskList (`display.tasks`).
pub(crate) fn tasks_of(b: &ToolBlock) -> Option<Vec<TaskRec>> {
    dget(b, "tasks").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_object).map(task_from).filter(|t| !t.id.is_empty() || !t.subject.is_empty()).collect())
}

/// Statut en clair.
pub(crate) fn status_label(status: &str) -> &'static str {
    match status {
        "in_progress" => "En cours",
        "completed" => "Terminée",
        _ => "À faire",
    }
}

/// « #1, #2 ».
fn refs(list: &[String]) -> String {
    list.iter().map(|i| format!("#{i}")).collect::<Vec<_>>().join(", ")
}

/// Précisions d'une tâche : dépendances et responsable.
pub(crate) fn task_meta(t: &TaskRec) -> Vec<String> {
    let mut meta = Vec::new();
    if !t.blocked_by.is_empty() && t.status != "completed" {
        meta.push(format!("bloquée par {}", refs(&t.blocked_by)));
    }
    if !t.blocks.is_empty() {
        meta.push(format!("bloque {}", refs(&t.blocks)));
    }
    if !t.owner.is_empty() {
        meta.push(format!("confiée à {}", t.owner));
    }
    meta
}

/// Champs modifiés par TaskUpdate, en clair.
pub(crate) fn change_label(field: &str) -> String {
    match field {
        "status" => "statut".into(),
        "subject" => "intitulé".into(),
        "description" => "description".into(),
        "activeForm" | "active_form" => "libellé en cours".into(),
        "owner" => "responsable".into(),
        "blockedBy" | "addBlockedBy" => "dépendances".into(),
        "blocks" | "addBlocks" => "tâches bloquées".into(),
        "metadata" => "métadonnées".into(),
        other => other.to_owned(),
    }
}

fn changes_of(b: &ToolBlock) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for c in string_list(dget(b, "changes")).unwrap_or_default() {
        let l = change_label(&c);
        if !out.contains(&l) {
            out.push(l);
        }
    }
    out
}

fn task_id_input(b: &ToolBlock) -> Option<String> {
    dget(b, "task").and_then(|t| t.get("id")).map(as_text).or_else(|| pick_text(&b.input, &["taskId", "task_id", "id"])).map(|s| s.trim().trim_start_matches('#').to_owned()).filter(|s| !s.is_empty())
}

fn id_arg(b: &ToolBlock, _: &Env<'_>) -> Option<Arg> {
    task_id_input(b).map(|id| Arg::Text(format!("#{id}")))
}

fn create_arg(b: &ToolBlock, _: &Env<'_>) -> Option<Arg> {
    let t = task_of(b)?;
    (!t.subject.is_empty()).then(|| Arg::Text(truncate(&t.subject, 100)))
}

fn task_title(b: &ToolBlock, _: &Env<'_>) -> Option<String> {
    let t = task_of(b)?;
    let parts: Vec<&str> = [t.subject.as_str(), t.description.as_str()].into_iter().filter(|s| !s.is_empty()).collect();
    (!parts.is_empty()).then(|| parts.join("\n\n"))
}

fn update_badge(b: &ToolBlock, _: &Env<'_>) -> Option<String> {
    if truthy(dget(b, "deleted")) || b.input.get("status").and_then(Value::as_str) == Some("deleted") {
        return Some("suppression".into());
    }
    let c = changes_of(b);
    (!c.is_empty()).then(|| truncate(&c.join(", "), 60))
}

fn list_badge(b: &ToolBlock, _: &Env<'_>) -> Option<String> {
    let tasks = tasks_of(b)?;
    if tasks.is_empty() {
        return None;
    }
    let done = tasks.iter().filter(|t| t.status == "completed").count();
    Some(format!("{done}/{} terminée{}", tasks.len(), if done > 1 { "s" } else { "" }))
}

/// Lignes de tâches : case d'état, numéro, intitulé, précisions.
pub(crate) fn task_rows(ui: &mut Ui, tasks: &[TaskRec]) {
    stack(ui, 3.0, |ui| {
        for t in tasks {
            let (icon, icon_color) = match t.status {
                "completed" => ("check-circle", OK),
                "in_progress" => ("circle-dot", ACCENT_HOVER),
                _ => ("circle", MUTED),
            };
            let text = if t.status == "in_progress" && !t.active_form.is_empty() { &t.active_form } else { &t.subject };
            let meta = task_meta(t);
            let (resp, row) = indented(ui, 24.0, |ui| {
                let mut job = LayoutJob::default();
                job.wrap.max_width = ui.available_width();
                let fmt = |font: FontId, color| {
                    let mut f = TextFormat::simple(font, color);
                    f.line_height = Some(LINE);
                    f
                };
                if !t.id.is_empty() {
                    job.append(&format!("#{} ", t.id), 0.0, fmt(mono(SMALL), *TEXT_DIM));
                }
                let mut f = match t.status {
                    "completed" => fmt(FontId::proportional(HEAD), *TEXT_DIM),
                    "in_progress" => fmt(strong(HEAD), *TEXT),
                    _ => fmt(FontId::proportional(HEAD), *TEXT),
                };
                if t.status == "completed" {
                    f.strikethrough = Stroke::new(1.0, TEXT_DIM);
                }
                job.append(text, 0.0, f);
                if !meta.is_empty() {
                    let color = if t.blocked_by.is_empty() || t.status == "completed" { TEXT_DIM } else { WARN_TEXT };
                    job.append(&format!("  · {}", meta.join(" · ")), 0.0, fmt(FontId::proportional(RESULT), *color));
                }
                let galley = ui.fonts_mut(|f| f.layout_job(job));
                ui.add(Label::new(galley).selectable(true).sense(Sense::hover()))
            });
            let mut label = format!("{}{text} ({})", if t.id.is_empty() { String::new() } else { format!("#{} ", t.id) }, status_label(t.status));
            if !meta.is_empty() {
                label.push_str(&format!(", {}", meta.join(", ")));
            }
            resp.widget_info(|| WidgetInfo::labeled(Role::Label, true, &label));
            icons::paint(ui, Rect::from_min_size(row.left_top() + vec2(1.0, 3.0), Vec2::splat(14.0)), icon, *icon_color);
        }
    });
}

/// Description d'une tâche (texte discret, borné).
fn description_block(ui: &mut Ui, env: &mut Env<'_>, text: &str) {
    result_block(ui, env, |ui, _| {
        ui.add(Label::new(RichText::new(truncate(text.trim(), 2000)).size(RESULT).color(TEXT_DIM).line_height(Some((RESULT * 1.5).round()))).wrap().selectable(true));
    });
}

fn create_result(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock, _: Status<'_>) {
    let Some(t) = task_of(b) else {
        return result_line(ui, env, Tone::Normal, &[Seg::text("Tâche créée")]);
    };
    let mut segs = vec![Seg::text("Tâche ")];
    if !t.id.is_empty() {
        segs.push(Seg::Code(format!("#{}", t.id)));
        segs.push(Seg::text(" "));
    }
    segs.push(Seg::text("créée"));
    let meta = task_meta(&t);
    if !meta.is_empty() {
        segs.push(Seg::Colored(format!(" · {}", meta.join(" · ")), *TEXT_DIM));
    }
    result_line(ui, env, Tone::Normal, &segs);
    if !t.description.trim().is_empty() {
        description_block(ui, env, &t.description);
    }
}

fn get_result(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock, _: Status<'_>) {
    let Some(t) = dget(b, "task").and_then(Value::as_object).map(task_from) else {
        return result_line(ui, env, Tone::Muted, &[Seg::text("Tâche introuvable")]);
    };
    result_block(ui, env, |ui, _| task_rows(ui, std::slice::from_ref(&t)));
    if !t.description.trim().is_empty() {
        description_block(ui, env, &t.description);
    }
}

fn update_result(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock, _: Status<'_>) {
    let id = task_id_input(b).map(|i| format!("#{i}")).unwrap_or_default();
    if truthy(dget(b, "deleted")) {
        return result_line(ui, env, Tone::Muted, &[Seg::text("Tâche "), Seg::Code(id), Seg::text(" supprimée")]);
    }
    let Some(t) = dget(b, "task").and_then(Value::as_object).map(task_from) else {
        return result_line(ui, env, Tone::Normal, &[Seg::text("Tâche mise à jour")]);
    };
    result_block(ui, env, |ui, _| task_rows(ui, std::slice::from_ref(&t)));
    let changes = changes_of(b);
    if !changes.is_empty() {
        result_line(ui, env, Tone::Muted, &[Seg::Text(format!("Modifié : {}", changes.join(", ")))]);
    }
}

/// Retire des dépendances les tâches déjà terminées de la liste (`blockedBy` les garde).
pub(crate) fn open_blockers(tasks: &mut [TaskRec]) {
    let done: Vec<String> = tasks.iter().filter(|t| t.status == "completed").map(|t| t.id.clone()).collect();
    for t in tasks.iter_mut() {
        t.blocked_by.retain(|id| !done.contains(id));
    }
}

fn list_result(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock, st: Status<'_>) {
    match tasks_of(b) {
        Some(tasks) if tasks.is_empty() => result_line(ui, env, Tone::Muted, &[Seg::text("Aucune tâche")]),
        Some(mut tasks) => {
            open_blockers(&mut tasks);
            result_block(ui, env, |ui, _| task_rows(ui, &tasks));
        }
        None => (GENERIC.result)(ui, env, b, st),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn block(input: Value, display: Value) -> ToolBlock {
        ToolBlock { input, display: (!display.is_null()).then_some(display), ..Default::default() }
    }

    #[test]
    fn tasks_from_display_or_input() {
        let b = block(json!({"subject":"Écrire les tests"}), json!({"task":{"id":3,"subject":"Écrire les tests","description":"Couvrir le cas vide","status":"in_progress","activeForm":"Écriture des tests","blockedBy":[1,"#2"],"blocks":[]}}));
        let t = task_of(&b).unwrap();
        assert_eq!(t.id, "3");
        assert_eq!(t.blocked_by, vec!["1".to_owned(), "2".to_owned()]);
        assert_eq!(task_meta(&t), vec!["bloquée par #1, #2".to_owned()]);
        // Sans display : l'entrée du modèle.
        let b = block(json!({"taskId":"#4","status":"bizarre","owner":"agent_2","addBlockedBy":"1, 3"}), Value::Null);
        let t = task_of(&b).unwrap();
        assert_eq!((t.id.as_str(), t.status, t.owner.as_str()), ("4", "pending", "agent_2"));
        assert_eq!(task_meta(&t), vec!["bloquée par #1, #3".to_owned(), "confiée à agent_2".to_owned()]);
        // Une tâche terminée n'est plus « bloquée ».
        let done = TaskRec { status: "completed", blocked_by: vec!["1".into()], ..Default::default() };
        assert!(task_meta(&done).is_empty());
    }

    #[test]
    fn lists_badges_and_changes() {
        let b = block(json!({}), json!({"tasks":[{"id":"1","subject":"A","status":"completed"},{"id":"2","subject":"B","status":"pending"},{"subject":""}]}));
        let tasks = tasks_of(&b).unwrap();
        assert_eq!(tasks.len(), 2);
        assert_eq!(list_badge(&b, &crate::env::test_env()).as_deref(), Some("1/2 terminée"));
        let b = block(json!({"taskId":"2"}), json!({"task":{"id":"2","subject":"B","status":"in_progress"},"changes":["status","owner","addBlockedBy","blockedBy"]}));
        assert_eq!(update_badge(&b, &crate::env::test_env()).as_deref(), Some("statut, responsable, dépendances"));
        let b = block(json!({"taskId":"2","status":"deleted"}), json!({"task":{"id":"2"},"changes":[],"deleted":true}));
        assert_eq!(update_badge(&b, &crate::env::test_env()).as_deref(), Some("suppression"));
        assert_eq!(status_label("completed"), "Terminée");
        let b = block(json!({}), json!({"tasks":[{"id":"1","subject":"A","status":"completed"},{"id":"2","subject":"B","status":"pending","blockedBy":["1","3"]},{"id":"3","subject":"C","status":"in_progress"}]}));
        let mut tasks = tasks_of(&b).unwrap();
        open_blockers(&mut tasks);
        assert_eq!(tasks[1].blocked_by, vec!["3".to_owned()], "bloqueur terminé retiré");
    }
}
