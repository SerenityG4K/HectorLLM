//! Outils « meta » (`MetaTools.jsx`) : TodoWrite (liste cochée), AskUserQuestion
//! (questions / réponses), ExitPlanMode (plan en Markdown), EnterPlanMode, Skill
//! (compétence chargée) et ToolSearch (outils différés chargés, en pastilles). Les
//! sous-agents (Agent, ex-Task) sont dans `agents`.

use egui::{Ui, Vec2, vec2};
use hector_code_model::ToolBlock;
use hector_code_model::format::{as_text, first_line, parse_answers, parse_plan_feedback, pick, plural, truncate};
use hector_core::icons;
use hector_core::theme::*;
use serde_json::Value;

use super::*;
use crate::common::*;
use crate::env::Env;
use crate::rich::Seg;
use crate::style::*;
use crate::tool::{Arg, GENERIC, Renderer, Status};

pub(crate) fn renderer(name: &str) -> Option<&'static Renderer> {
    Some(match name {
        "TodoWrite" => &TODO,
        "AskUserQuestion" => &ASK,
        "ExitPlanMode" => &PLAN,
        "EnterPlanMode" => &ENTER_PLAN,
        "Skill" => &SKILL,
        "ToolSearch" => &TOOL_SEARCH,
        _ => return None,
    })
}

const TODO: Renderer = Renderer { arg: None, badge: Some(todo_badge), live: Some(todo_result), result: todo_result, ..GENERIC };
const ASK: Renderer = Renderer { arg: Some(ask_arg), pending: Some(questions_pending), result: answers_result, ..GENERIC };
const PLAN: Renderer = Renderer { arg: None, waiting_text: Some("En attente de validation du plan…"), result: plan_result, ..GENERIC };
const ENTER_PLAN: Renderer = Renderer { arg: None, result: enter_plan_result, ..GENERIC };
const SKILL: Renderer = Renderer { arg: Some(skill_arg), badge: Some(skill_badge), title: Some(skill_title), result: skill_result, ..GENERIC };
const TOOL_SEARCH: Renderer = Renderer { arg: Some(tool_search_arg), result: tool_search_result, ..GENERIC };

// --- TodoWrite ----------------------------------------------------------------

/// Tâche lue d'un bloc TodoWrite.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct TodoItem {
    /// `completed`, `in_progress` ou `pending` (statut inconnu → à faire).
    pub status: &'static str,
    pub text: String,
}

/// Liste normalisée par le moteur (`display.todos`), sinon l'entrée du modèle.
pub(crate) fn todos_of(b: &ToolBlock) -> Vec<TodoItem> {
    let mut list = dget(b, "todos").filter(|v| v.is_array()).cloned().or_else(|| pick(&b.input, &["todos", "items", "tasks"]).cloned());
    if let Some(Value::String(s)) = &list {
        list = serde_json::from_str::<Value>(s).ok();
    }
    let Some(Value::Array(items)) = list else { return Vec::new() };
    items
        .iter()
        .filter_map(Value::as_object)
        .filter(|t| ["content", "title", "task"].iter().any(|k| truthy(t.get(*k))))
        .map(|t| {
            let raw = t.get("status").and_then(Value::as_str).unwrap_or_default();
            let status = match raw {
                "completed" => "completed",
                "in_progress" => "in_progress",
                _ => "pending",
            };
            let first = |keys: &[&str]| keys.iter().filter_map(|k| t.get(*k)).find(|v| truthy(Some(v))).map(as_text).unwrap_or_default();
            let text = if raw == "in_progress" { first(&["activeForm", "content", "title"]) } else { first(&["content", "title", "task"]) };
            TodoItem { status, text }
        })
        .collect()
}

fn todo_badge(b: &ToolBlock, _: &Env<'_>) -> Option<String> {
    let todos = todos_of(b);
    if todos.is_empty() {
        return None;
    }
    let done = todos.iter().filter(|t| t.status == "completed").count();
    Some(format!("{done}/{} terminée{}", todos.len(), if done > 1 { "s" } else { "" }))
}

/// Liste cochée (`TodoList`).
pub(crate) fn todo_list(ui: &mut Ui, todos: &[TodoItem]) {
    stack(ui, 3.0, |ui| {
        for t in todos {
            let (icon, icon_color) = match t.status {
                "completed" => ("check-circle", OK),
                "in_progress" => ("circle-dot", ACCENT_HOVER),
                _ => ("circle", MUTED),
            };
            let (_, row) = indented(ui, 24.0, |ui| {
                let mut rt = egui::RichText::new(&t.text).size(HEAD).line_height(Some(LINE));
                rt = match t.status {
                    "completed" => rt.color(TEXT_DIM).strikethrough(),
                    "in_progress" => rt.font(strong(HEAD)).color(TEXT),
                    _ => rt.color(TEXT),
                };
                ui.add(egui::Label::new(rt).wrap());
            });
            icons::paint(ui, egui::Rect::from_min_size(row.left_top() + vec2(1.0, 3.0), Vec2::splat(14.0)), icon, *icon_color);
        }
    });
}

fn todo_result(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock, _: Status<'_>) {
    let todos = todos_of(b);
    if todos.is_empty() {
        result_line(ui, env, Tone::Muted, &[Seg::text("Liste des tâches vidée")]);
        return;
    }
    result_block(ui, env, |ui, _| todo_list(ui, &todos));
}

// --- AskUserQuestion ----------------------------------------------------------

/// Question posée (texte et en-tête court).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct AskedQuestion {
    pub question: String,
    pub header: String,
}

/// Questions normalisées par le moteur (`display.questions`), sinon l'entrée.
pub(crate) fn questions_of(b: &ToolBlock) -> Vec<AskedQuestion> {
    let list = dget(b, "questions").filter(|v| v.is_array()).or_else(|| pick(&b.input, &["questions"]));
    if let Some(Value::Array(a)) = list {
        return a
            .iter()
            .filter_map(|x| match x {
                Value::String(s) => Some(AskedQuestion { question: s.clone(), header: String::new() }),
                Value::Object(o) => Some(AskedQuestion {
                    question: o.get("question").and_then(Value::as_str)?.to_owned(),
                    header: o.get("header").and_then(Value::as_str).unwrap_or_default().to_owned(),
                }),
                _ => None,
            })
            .filter(|q| !q.question.is_empty())
            .collect();
    }
    match pick_str(&b.input, &["question"]) {
        Some(q) => vec![AskedQuestion { question: q.to_owned(), header: String::new() }],
        None => Vec::new(),
    }
}

fn ask_arg(b: &ToolBlock, _: &Env<'_>) -> Option<Arg> {
    let n = questions_of(b).len();
    (n > 0).then(|| Arg::Text(plural(n as i64, "question", "questions")))
}

/// Réponses données (`display.answers`, sinon sortie texte), par question.
pub(crate) fn answers_of(b: &ToolBlock, questions: &[AskedQuestion]) -> Vec<(String, String)> {
    if let Some(Value::Object(m)) = dget(b, "answers") {
        return m.iter().map(|(k, v)| (k.clone(), as_text(v))).collect();
    }
    let qs = Value::Array(questions.iter().map(|q| Value::String(q.question.clone())).collect());
    parse_answers(out(b), &qs)
}

/// Questions et réponses (`QuestionsList`).
fn questions_list(ui: &mut Ui, questions: &[AskedQuestion], answers: Option<&[(String, String)]>) {
    stack(ui, 8.0, |ui| {
        for q in questions {
            stack(ui, 2.0, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = vec2(4.0, 0.0);
                    if !q.header.is_empty() {
                        badge(ui, &q.header, false);
                    }
                    ui.add(egui::Label::new(egui::RichText::new(&q.question).size(HEAD).color(TEXT_DIM)).wrap());
                });
                if let Some(answers) = answers {
                    let a = answers.iter().find(|(k, _)| *k == q.question).map(|(_, v)| v.trim().to_owned()).unwrap_or_default();
                    if a.is_empty() {
                        ui.label(egui::RichText::new("Sans réponse").size(NOTE).color(TEXT_DIM));
                    } else {
                        ui.add(egui::Label::new(egui::RichText::new(a).font(strong(HEAD)).color(TEXT)).wrap());
                    }
                }
            });
        }
    });
}

fn answers_result(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock, _: Status<'_>) {
    let questions = questions_of(b);
    if questions.is_empty() {
        result_line(ui, env, Tone::Normal, &[Seg::text("Réponses transmises")]);
        return;
    }
    let answers = answers_of(b, &questions);
    result_block(ui, env, |ui, _| questions_list(ui, &questions, Some(&answers)));
}

fn questions_pending(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock, _: Status<'_>) {
    let questions = questions_of(b);
    result_line(ui, env, Tone::Waiting, &[Seg::text("En attente de votre réponse…")]);
    if !questions.is_empty() {
        result_block(ui, env, |ui, _| questions_list(ui, &questions, None));
    }
}

// --- ExitPlanMode -------------------------------------------------------------

/// Ligne d'issue d'un plan : (ton, texte).
pub(crate) fn plan_outcome(b: &ToolBlock) -> (Tone, String) {
    let output = out(b);
    let approved = match dget(b, "approved").and_then(Value::as_bool) {
        Some(a) => Some(a),
        None if output.contains("User has approved your plan") => Some(true),
        None if output.contains("User has rejected your plan") => Some(false),
        None => None,
    };
    match approved {
        Some(true) => {
            let mode = (dstr(b, "mode") == Some("acceptEdits")).then_some(" · modifications acceptées automatiquement").unwrap_or_default();
            (Tone::Ok, format!("Plan approuvé{mode}"))
        }
        Some(false) => {
            let feedback = match dget(b, "feedback").and_then(Value::as_str) {
                Some(f) => f.trim().to_owned(),
                None => parse_plan_feedback(output),
            };
            let f = if feedback.is_empty() { String::new() } else { format!(" : « {} »", truncate(&feedback, 300)) };
            (Tone::Danger, format!("Plan refusé{f}"))
        }
        None if output.to_lowercase().contains("not in plan mode") => (Tone::Muted, "Hors mode plan : rien à valider".into()),
        None => (Tone::Normal, "Plan transmis".into()),
    }
}

fn plan_result(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock, _: Status<'_>) {
    let plan = dget(b, "plan").map(as_text).or_else(|| pick_text(&b.input, &["plan", "content", "text"])).unwrap_or_default();
    let (tone, line) = plan_outcome(b);
    result_line(ui, env, tone, &[Seg::Text(line)]);
    if !plan.trim().is_empty() {
        result_block(ui, env, |ui, env| boxed_markdown(ui, env, "plan", &plan, 360.0));
    }
}

// --- EnterPlanMode --------------------------------------------------------------

/// Le mode plan a-t-il été activé ? (None : on ne sait pas)
pub(crate) fn plan_entered(b: &ToolBlock) -> Option<bool> {
    if let Some(e) = dget(b, "entered").and_then(Value::as_bool) {
        return Some(e);
    }
    let output = out(b);
    if output.contains("already in plan mode") {
        Some(false)
    } else if output.starts_with("Entered plan mode") {
        Some(true)
    } else {
        None
    }
}

fn enter_plan_result(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock, _: Status<'_>) {
    match plan_entered(b) {
        Some(false) => result_line(ui, env, Tone::Muted, &[Seg::text("Déjà en mode plan")]),
        _ => result_line(ui, env, Tone::Ok, &[Seg::text("Mode plan activé : exploration et conception, sans modification")]),
    }
}

// --- Skill ----------------------------------------------------------------------

fn skill_name(b: &ToolBlock) -> Option<String> {
    dstr(b, "skill").map(str::to_owned).or_else(|| pick_text(&b.input, &["skill", "name", "command"])).map(|s| s.trim().trim_start_matches('/').to_owned()).filter(|s| !s.is_empty())
}

fn skill_arg(b: &ToolBlock, _: &Env<'_>) -> Option<Arg> {
    skill_name(b).map(|s| Arg::Text(truncate(&s, 80)))
}

/// Origine d'une compétence en clair.
pub(crate) fn skill_source(source: &str) -> Option<&'static str> {
    Some(match source {
        "project" => "projet",
        "user" => "personnelle",
        "builtin" | "bundled" => "intégrée",
        "plugin" => "extension",
        _ => return None,
    })
}

fn skill_badge(b: &ToolBlock, _: &Env<'_>) -> Option<String> {
    dstr(b, "source").and_then(skill_source).map(str::to_owned)
}

fn skill_args(b: &ToolBlock) -> String {
    dget(b, "args").map(as_text).or_else(|| pick_text(&b.input, &["args", "arguments"])).unwrap_or_default().trim().to_owned()
}

fn skill_title(b: &ToolBlock, _: &Env<'_>) -> Option<String> {
    let parts: Vec<String> = [dstr(b, "description").map(str::to_owned), Some(skill_args(b)).filter(|a| !a.is_empty()).map(|a| format!("Arguments : {a}"))]
        .into_iter()
        .flatten()
        .filter(|s| !s.is_empty())
        .collect();
    (!parts.is_empty()).then(|| parts.join("\n\n"))
}

fn skill_result(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock, _: Status<'_>) {
    let description = dstr(b, "description").map(str::trim).filter(|d| !d.is_empty()).map(|d| truncate(&first_line(d), 200));
    let mut segs = vec![Seg::text("Compétence chargée")];
    if let Some(d) = description {
        segs.push(Seg::Text(format!(" : {d}")));
    }
    result_line(ui, env, Tone::Normal, &segs);
    let args = skill_args(b);
    if !args.is_empty() {
        result_line(ui, env, Tone::Muted, &[Seg::text("Arguments : "), Seg::Code(truncate(&first_line(&args), 160))]);
    }
    if let Some(p) = dstr(b, "path").filter(|p| !p.is_empty()) {
        let seg = env.path_seg(p, None);
        result_line(ui, env, Tone::Muted, &[Seg::text("Instructions : "), seg]);
    }
}

// --- ToolSearch -----------------------------------------------------------------

fn tool_search_arg(b: &ToolBlock, _: &Env<'_>) -> Option<Arg> {
    pick_text(&b.input, &["query", "q", "search"]).filter(|q| !q.trim().is_empty()).map(|q| Arg::Text(format!("\"{}\"", truncate(q.trim(), 100))))
}

/// Outils chargés (`display.tools`) ; None sans display (ancienne session).
pub(crate) fn loaded_tools(b: &ToolBlock) -> Option<Vec<String>> {
    string_list(dget(b, "tools"))
}

fn tool_search_result(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock, st: Status<'_>) {
    match loaded_tools(b) {
        Some(tools) if tools.is_empty() => result_line(ui, env, Tone::Muted, &[Seg::text("Aucun outil trouvé")]),
        Some(tools) => {
            let label = plural(tools.len() as i64, "outil chargé", "outils chargés");
            result_line(ui, env, Tone::Normal, &[Seg::Text(label)]);
            result_block(ui, env, |ui, _| pills(ui, &tools));
        }
        None => (crate::tool::GENERIC.result)(ui, env, b, st),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn todos_from_display_input_or_string() {
        let b = ToolBlock { input: json!({"todos":[{"content":"Lire","status":"completed"},{"content":"Tester","activeForm":"Test en cours","status":"in_progress"},{"content":"x","status":"bizarre"},{"status":"pending"}]}), ..Default::default() };
        let t = todos_of(&b);
        assert_eq!(t.len(), 3);
        assert_eq!(t[1], TodoItem { status: "in_progress", text: "Test en cours".into() });
        assert_eq!(t[2].status, "pending");
        assert_eq!(todo_badge(&b, &dummy_env()).as_deref(), Some("1/3 terminée"));
        let b = ToolBlock { input: json!({"todos":"[{\"title\":\"A\",\"status\":\"completed\"}]"}), ..Default::default() };
        assert_eq!(todos_of(&b)[0].text, "A");
    }

    fn dummy_env() -> Env<'static> {
        crate::env::test_env()
    }

    #[test]
    fn questions_and_answers() {
        let b = ToolBlock {
            input: json!({"questions":[{"question":"Quel framework ?","header":"Framework","options":[]},"Et la base ?"]}),
            output: Some("User has answered your questions: \"Quel framework ?\"=\"React\", \"Et la base ?\"=\"SQLite\". You can now continue".into()),
            ..Default::default()
        };
        let q = questions_of(&b);
        assert_eq!(q.len(), 2);
        assert_eq!(q[0].header, "Framework");
        let a = answers_of(&b, &q);
        assert_eq!(a, vec![("Quel framework ?".to_owned(), "React".to_owned()), ("Et la base ?".to_owned(), "SQLite".to_owned())]);
    }

    #[test]
    fn plan_outcomes() {
        let b = ToolBlock { display: Some(json!({"plan":"# P","approved":true,"mode":"acceptEdits"})), ..Default::default() };
        assert_eq!(plan_outcome(&b), (Tone::Ok, "Plan approuvé · modifications acceptées automatiquement".into()));
        let b = ToolBlock { display: Some(json!({"approved":false,"feedback":" plus court "})), ..Default::default() };
        assert_eq!(plan_outcome(&b).1, "Plan refusé : « plus court »");
        let b = ToolBlock { output: Some("You are not in plan mode.".into()), display: Some(json!({"approved":null})), ..Default::default() };
        assert_eq!(plan_outcome(&b).1, "Hors mode plan : rien à valider");
    }

    #[test]
    fn enter_plan_skill_and_tool_search() {
        let b = ToolBlock { display: Some(json!({"entered":false})), ..Default::default() };
        assert_eq!(plan_entered(&b), Some(false));
        let b = ToolBlock { output: Some("Entered plan mode. Focus now on exploring".into()), ..Default::default() };
        assert_eq!(plan_entered(&b), Some(true));
        assert_eq!(skill_source("project"), Some("projet"));
        assert_eq!(skill_source("autre"), None);
        let b = ToolBlock { input: json!({"skill":"/revue"}), ..Default::default() };
        assert_eq!(skill_name(&b).as_deref(), Some("revue"));
        let b = ToolBlock { display: Some(json!({"query":"cron","tools":["CronCreate","CronList"]})), ..Default::default() };
        assert_eq!(loaded_tools(&b).unwrap(), vec!["CronCreate".to_owned(), "CronList".to_owned()]);
        assert_eq!(loaded_tools(&ToolBlock::default()), None);
    }
}
