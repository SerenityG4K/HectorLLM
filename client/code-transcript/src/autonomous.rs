//! Messages des tours autonomes (sans demande de l'utilisateur) : notifications de
//! tâches en arrière-plan (`kind: notification`, blocs `<task-notification>` bruts dans
//! `content`, résumé français dans `display`) et tâches planifiées (`kind: scheduled`,
//! prompt dans `content`). Ligne compacte de style système, dépliable : notifications
//! analysées, ou prompt complet. « Revenir ici » reste proposé au survol, comme pour
//! les demandes (la boîte de retour en arrière liste aussi ces messages) : revenir avant
//! un tour autonome annule ce qu'il a fait.

use std::sync::LazyLock;

use egui::text::{LayoutJob, TextFormat};
use egui::{Align, CursorIcon, FontId, Frame, Label, Layout, Margin, Rect, RichText, Role, ScrollArea, Sense, Stroke, Ui, UiBuilder, WidgetInfo, pos2, vec2};
use hector_code_model::format::{first_line, plural, split_reasoning, truncate};
use hector_code_model::{Message, MessageKind};
use hector_core::icons;
use hector_core::theme::*;
use hector_core::widgets::focus_ring;
use regex::Regex;

use crate::common::*;
use crate::env::Env;
use crate::message::full_date_time;
use crate::rich::{self, RichStyle, Seg};
use crate::style::*;

/// Notification d'une tâche en arrière-plan (`<task-notification>`).
#[derive(Clone, Debug, PartialEq, Default)]
pub(crate) struct TaskNote {
    pub task_id: String,
    /// `shell`, `agent`, `monitor`, `workflow` (vide si absent).
    pub kind: String,
    pub status: String,
    pub summary: String,
    pub events: Vec<String>,
    pub result: String,
    pub output_file: String,
}

const OPEN: &str = "<task-notification>";
const CLOSE: &str = "</task-notification>";
const TAGS: [&str; 8] = ["task-id", "task-type", "kind", "status", "summary", "events", "result", "output-file"];

/// Entités XML échappées par le serveur.
fn unescape(s: &str) -> String {
    s.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&#39;", "'").replace("&amp;", "&")
}

/// Contenu d'une balise ; tolérant : une balise non fermée va jusqu'à la balise connue
/// suivante (en début de ligne) ou à la fin du bloc.
fn tag<'a>(body: &'a str, name: &str) -> Option<&'a str> {
    let open = format!("<{name}>");
    let start = body.find(&open)? + open.len();
    let rest = &body[start..];
    let end = rest.find(&format!("</{name}>")).unwrap_or_else(|| {
        TAGS.iter().filter(|t| **t != name).filter_map(|t| rest.find(&format!("\n<{t}>"))).min().unwrap_or(rest.len())
    });
    Some(&rest[..end])
}

fn parse_note(body: &str) -> TaskNote {
    let field = |name: &str| tag(body, name).map(|v| unescape(v.trim())).unwrap_or_default();
    let events = tag(body, "events")
        .map(|e| e.lines().map(str::trim).filter(|l| !l.is_empty()).map(unescape).collect())
        .unwrap_or_default();
    TaskNote {
        task_id: field("task-id"),
        kind: Some(field("task-type")).filter(|k| !k.is_empty()).unwrap_or_else(|| field("kind")),
        status: field("status"),
        summary: field("summary"),
        events,
        // Le résultat n'est pas échappé par le serveur : texte brut.
        result: tag(body, "result").map(|r| r.trim().to_owned()).unwrap_or_default(),
        output_file: field("output-file"),
    }
}

/// Notifications d'un message (blocs tronqués ou non fermés tolérés).
pub(crate) fn parse_notifications(content: &str) -> Vec<TaskNote> {
    let mut out = Vec::new();
    let mut rest = content;
    while let Some(start) = rest.find(OPEN) {
        let after = &rest[start + OPEN.len()..];
        let (body, next) = match after.find(CLOSE) {
            Some(end) => (&after[..end], &after[end + CLOSE.len()..]),
            None => match after.find(OPEN) {
                Some(n) => (&after[..n], &after[n..]),
                None => (after, ""),
            },
        };
        out.push(parse_note(body));
        rest = next;
    }
    out.retain(|n| !n.task_id.is_empty() || !n.summary.is_empty() || !n.result.is_empty());
    out
}

/// Genre d'une tâche : (nom, féminin).
fn kind_noun(kind: &str) -> (&'static str, bool) {
    match kind {
        "shell" => ("Commande", true),
        "agent" => ("Sous-agent", false),
        "monitor" => ("Moniteur", false),
        "workflow" => ("Workflow", false),
        _ => ("Tâche", true),
    }
}

/// Statut accordé (« terminée », « en échec »…).
fn status_word(status: &str, feminine: bool) -> String {
    let e = if feminine { "e" } else { "" };
    match status {
        "completed" => format!("terminé{e}"),
        "failed" => "en échec".into(),
        "killed" | "stopped" => format!("arrêté{e}"),
        "running" => "en cours".into(),
        "" => String::new(),
        other => other.to_owned(),
    }
}

/// Couleur d'un statut.
fn status_color(status: &str) -> egui::Color32 {
    match status {
        "completed" => *OK_TEXT,
        "failed" => *DANGER_TEXT,
        "running" => *WAIT_TEXT,
        _ => *TEXT_DIM,
    }
}

static SUMMARY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"^(Background command|Agent|Monitor|Workflow|Task) "(.*)" (completed|failed|was stopped|is (\w+))(?: \(exit code (-?\d+)\)| with exit code (-?\d+))?\.?$"#).expect("regex")
});

/// Résumé du serveur (anglais, pour le modèle) en français quand il a la forme connue.
pub(crate) fn french_summary(summary: &str) -> String {
    let Some(c) = SUMMARY.captures(summary.trim()) else { return summary.trim().to_owned() };
    let kind = match &c[1] {
        "Background command" => "shell",
        "Agent" => "agent",
        "Monitor" => "monitor",
        "Workflow" => "workflow",
        _ => "",
    };
    let (noun, fem) = kind_noun(kind);
    let status = match &c[3] {
        "completed" => "completed",
        "failed" => "failed",
        "was stopped" => "killed",
        _ => c.get(4).map_or("", |m| m.as_str()),
    };
    let code = c.get(5).or_else(|| c.get(6)).map(|m| format!(" (code {})", m.as_str())).unwrap_or_default();
    format!("{noun} « {} » {}{code}", &c[2], status_word(status, fem))
}

/// Résumé d'une liste de notifications quand le message n'a pas de `display`.
pub(crate) fn notes_display(notes: &[TaskNote]) -> String {
    if notes.is_empty() {
        return "Notification de tâche en arrière-plan".into();
    }
    notes
        .iter()
        .map(|n| {
            let (noun, fem) = kind_noun(&n.kind);
            if !n.events.is_empty() {
                format!("{noun} {} : {}", n.task_id, plural(n.events.len() as i64, "événement", "événements"))
            } else {
                format!("{noun} {} {}", n.task_id, status_word(&n.status, fem)).trim().to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join(" · ")
}

/// Texte de la ligne compacte et libellé accessible.
pub(crate) fn line_texts(m: &Message) -> (String, String) {
    let display = m.display.as_deref().map(str::trim).filter(|d| !d.is_empty());
    match m.kind {
        MessageKind::Scheduled => {
            let shown = display.map(str::to_owned).unwrap_or_else(|| truncate(first_line(&m.content).trim(), 160));
            let text = if shown.to_lowercase().starts_with("tâche planifiée") || shown.is_empty() {
                if shown.is_empty() { "Tâche planifiée".to_owned() } else { shown }
            } else {
                format!("Tâche planifiée · {shown}")
            };
            (text.clone(), text)
        }
        _ => {
            let text = display.map(str::to_owned).unwrap_or_else(|| notes_display(&parse_notifications(&m.content)));
            (text.clone(), format!("Notification : {text}"))
        }
    }
}

/// Ligne compacte dépliable d'un message de tour autonome.
pub(crate) fn autonomous_message(ui: &mut Ui, env: &mut Env<'_>, m: &Message, running: bool) {
    let is_notification = m.kind != MessageKind::Scheduled;
    let (text, a11y) = line_texts(m);
    let base = ui.make_persistent_id(("ct-autonomous", &m.id));
    let id = base.with("open");
    let mut open = ui.data(|d| d.get_temp::<bool>(id)).unwrap_or(false);
    let can_rewind = !m.optimistic && !m.id.is_empty() && !env.compact;
    let w = ui.available_width();
    let rewind_w = if can_rewind { ui.fonts_mut(|f| f.layout_no_wrap("Revenir ici".into(), FontId::proportional(SMALL), *TEXT_DIM).size().x) + 6.0 + 14.0 + 5.0 + 6.0 + 8.0 } else { 0.0 };
    let text_w = (w - COL - 6.0 - 4.0 - 13.0 - rewind_w).max(60.0);
    let hovered_before = ui.data(|d| d.get_temp::<bool>(id.with("hover"))).unwrap_or(false);
    let color = if hovered_before { TEXT } else { TEXT_DIM };
    let mut job = LayoutJob::default();
    let mut f = TextFormat::simple(FontId::proportional(NOTE), *color);
    f.line_height = Some(LINE);
    job.append(&text, 0.0, f);
    job.wrap.max_width = text_w;
    let galley = ui.fonts_mut(|fo| fo.layout_job(job));
    let h = galley.size().y.max(LINE);
    let (rect, _) = ui.allocate_exact_size(vec2(w, h), Sense::hover());
    let hit = Rect::from_min_size(rect.min, vec2(COL + 6.0 + galley.size().x + 4.0 + 13.0, h));
    let resp = ui.interact(hit, id.with("toggle"), Sense::click());
    resp.widget_info(|| WidgetInfo::selected(Role::Button, true, open, &a11y));
    let mut resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    if let Some(t) = m.created_at.and_then(full_date_time) {
        resp = resp.on_hover_text(t);
    }
    if resp.clicked() {
        open = !open;
        ui.data_mut(|d| d.insert_temp(id, open));
    }
    if resp.hovered() != hovered_before {
        ui.data_mut(|d| d.insert_temp(id.with("hover"), resp.hovered()));
        ui.ctx().request_repaint();
    }
    let icon = if is_notification { "zap" } else { "repeat" };
    let icon_color = if is_notification { WAIT_TEXT } else { TEXT_DIM };
    icons::paint_centered(ui, pos2(rect.left() + COL / 2.0, rect.top() + LINE / 2.0), 14.0, icon, *icon_color);
    ui.painter().galley(rect.min + vec2(COL + 6.0, 0.0), galley.clone(), *color);
    let last_row_w = galley.rows.last().map_or(0.0, |r| r.rect().right());
    let caret = pos2(rect.left() + COL + 6.0 + last_row_w + 4.0 + 6.5, rect.top() + h - LINE / 2.0);
    icons::chevron(ui, resp.id, caret, 13.0, open, false, MUTED);
    focus_ring(ui, &resp, RADIUS_XS);
    // « Revenir ici » au survol de la ligne.
    if can_rewind {
        let hovered = ui.rect_contains_pointer(rect.expand2(vec2(10.0, 4.0)));
        let r = Rect::from_min_size(pos2(rect.right() - rewind_w + 8.0, rect.top() + (LINE - 24.0) / 2.0), vec2(rewind_w - 8.0, 24.0));
        let mut actions = ui.new_child(UiBuilder::new().max_rect(r).layout(Layout::left_to_right(Align::Min)));
        let tip = if running { "Disponible une fois le tour terminé" } else { "Revenir à ce message (conversation et/ou fichiers)" };
        if action_button(&mut actions, base.with("rewind"), "rotate-ccw", Some("Revenir ici"), tip, !running, hovered).clicked() {
            env.actions.push(crate::TranscriptAction::Rewind { message_id: m.id.clone() });
        }
    }
    if open {
        ui.add_space(6.0 - ui.spacing().item_spacing.y);
        indented(ui, COL + 6.0, |ui| {
            if is_notification {
                notifications_body(ui, env, m);
            } else {
                prompt_body(ui, base, &m.content);
            }
        });
    }
}

/// Notifications analysées, une carte par tâche.
fn notifications_body(ui: &mut Ui, env: &mut Env<'_>, m: &Message) {
    let notes = parse_notifications(&m.content);
    if notes.is_empty() {
        let raw = m.content.trim();
        if raw.is_empty() {
            ui.label(RichText::new("Contenu indisponible.").size(NOTE).color(TEXT_DIM));
        } else {
            pre_box(ui, ("ct-notif-raw", &m.id), raw, PreKind::Cmd);
        }
        return;
    }
    stack(ui, 6.0, |ui| {
        for (i, n) in notes.iter().enumerate() {
            note_card(ui, env, n, (&m.id, i));
        }
    });
}

fn note_card(ui: &mut Ui, env: &mut Env<'_>, n: &TaskNote, key: (&String, usize)) {
    let w = ui.available_width();
    Frame::new().fill(*BG_ELEV).stroke(Stroke::new(1.0, BORDER)).corner_radius(RADIUS_SM).inner_margin(Margin::symmetric(12, 8)).show(ui, |ui| {
        ui.set_width(w - 26.0);
        stack(ui, 4.0, |ui| {
            let (noun, fem) = kind_noun(&n.kind);
            let mut head = Vec::new();
            if !n.task_id.is_empty() {
                head.push(Seg::Code(n.task_id.clone()));
                head.push(Seg::text(" "));
            }
            // Résumé de forme connue : il dit déjà le genre et le statut de la tâche.
            let known = SUMMARY.is_match(n.summary.trim());
            if known {
                let color = if n.status == "failed" { DANGER_TEXT } else { TEXT };
                head.push(Seg::Colored(french_summary(&n.summary), *color));
            } else {
                head.push(Seg::Colored(noun.to_owned(), *TEXT_DIM));
                let status = status_word(&n.status, fem);
                if !status.is_empty() {
                    head.push(Seg::Colored(" · ".into(), *TEXT_DIM));
                    head.push(Seg::Colored(status, status_color(&n.status)));
                }
            }
            if !n.events.is_empty() {
                head.push(Seg::Colored(format!(" · {}", plural(n.events.len() as i64, "événement", "événements")), *TEXT_DIM));
            }
            rich::show(ui, &head, RichStyle::new(RESULT, TEXT, LINE));
            if !known && !n.summary.is_empty() {
                ui.add(Label::new(RichText::new(n.summary.trim()).size(RESULT).color(TEXT).line_height(Some((RESULT * 1.5).round()))).wrap().selectable(true));
            }
            if !n.events.is_empty() {
                output_box(ui, ("ct-notif-events", key), &n.events.join("\n"), OutputOpts::preview(6).tail());
            }
            if !n.result.trim().is_empty() {
                if n.kind == "agent" || n.kind == "workflow" {
                    let report = crate::tools::agents::strip_agent_footer(&split_reasoning(&n.result, false).answer);
                    boxed_markdown(ui, env, ("ct-notif-result", key), &report, 240.0);
                } else {
                    output_box(ui, ("ct-notif-result", key), &n.result, OutputOpts::preview(6).tail());
                }
            }
            // Sous-agent : son fil complet (consigne, travail, messages, rapports).
            if n.kind == "agent" && !n.task_id.is_empty() && !env.compact {
                let id = ui.make_persistent_id(("ct-notif-thread", key));
                if action_button(ui, id, "message-square", Some("Voir les échanges"), "Ouvrir le fil de cet agent : la consigne, ce qu’il a écrit et fait, ses rapports", true, true).clicked() {
                    env.actions.push(crate::TranscriptAction::OpenAgents { agent_id: Some(n.task_id.clone()) });
                }
            }
            if !n.output_file.is_empty() {
                let name = n.output_file.rsplit(['\\', '/']).find(|s| !s.is_empty()).unwrap_or(&n.output_file).to_owned();
                let link = env.path_seg(&n.output_file, Some(&name));
                let (_, hit) = rich::show(ui, &[Seg::text("Sortie complète : "), link], RichStyle::new(NOTE, TEXT_DIM, LINE));
                if let Some(l) = hit {
                    env.emit(l);
                }
            }
        });
    });
}

/// Prompt complet d'une tâche planifiée.
fn prompt_body(ui: &mut Ui, base: egui::Id, content: &str) {
    let w = ui.available_width();
    Frame::new().fill(*BG_ELEV).stroke(Stroke::new(1.0, BORDER)).corner_radius(RADIUS_SM).inner_margin(Margin::symmetric(12, 8)).show(ui, |ui| {
        ui.set_width(w - 26.0);
        let text = content.trim();
        if text.is_empty() {
            ui.label(RichText::new("Prompt indisponible.").size(NOTE).color(TEXT_DIM));
            return;
        }
        ScrollArea::vertical().id_salt(base.with("prompt")).max_height(260.0).auto_shrink([false, true]).show(ui, |ui| {
            ui.add(Label::new(RichText::new(tabs(text)).size(RESULT).color(TEXT).line_height(Some((RESULT * 1.5).round()))).wrap().selectable(true));
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const TWO: &str = "<task-notification>\n<task-id>shell_2</task-id>\n<task-type>shell</task-type>\n<status>failed</status>\n<summary>Background command &quot;npm run build&quot; failed with exit code 1</summary>\n<result>\nerreur &lt;x&gt;\n</result>\n<output-file>C:/t/shell_2.log</output-file>\n</task-notification>\n<task-notification>\n<task-id>monitor_1</task-id>\n<task-type>monitor</task-type>\n<summary>Monitor events</summary>\n<events>\nERROR a &amp; b\n\nWARN c\n</events>\n</task-notification>";

    #[test]
    fn parses_task_notifications() {
        let n = parse_notifications(TWO);
        assert_eq!(n.len(), 2);
        assert_eq!(n[0].task_id, "shell_2");
        assert_eq!(n[0].kind, "shell");
        assert_eq!(n[0].status, "failed");
        assert_eq!(n[0].summary, "Background command \"npm run build\" failed with exit code 1");
        assert_eq!(n[0].result, "erreur &lt;x&gt;", "résultat brut, non échappé par le serveur");
        assert_eq!(n[0].output_file, "C:/t/shell_2.log");
        assert_eq!(n[1].events, vec!["ERROR a & b".to_owned(), "WARN c".to_owned()]);
        assert_eq!(notes_display(&n), "Commande shell_2 en échec · Moniteur monitor_1 : 2 événements");
    }

    #[test]
    fn tolerates_broken_blocks() {
        // Bloc non fermé, balise non fermée, texte autour.
        let n = parse_notifications("Rappel\n<task-notification>\n<task-id>agent_1\n<status>completed</status>\n<summary>Agent \"Relire\" completed</summary>\n<result>\n## Rapport\nok");
        assert_eq!(n.len(), 1);
        assert_eq!(n[0].task_id, "agent_1");
        assert_eq!(n[0].status, "completed");
        assert_eq!(n[0].result, "## Rapport\nok");
        assert!(parse_notifications("aucune notification").is_empty());
        assert!(parse_notifications("<task-notification></task-notification>").is_empty());
    }

    #[test]
    fn french_summaries() {
        assert_eq!(french_summary("Background command \"npm run build\" failed with exit code 1"), "Commande « npm run build » en échec (code 1)");
        assert_eq!(french_summary("Background command \"npm test\" completed (exit code 0)"), "Commande « npm test » terminée (code 0)");
        assert_eq!(french_summary("Agent \"Relire les tests\" completed"), "Sous-agent « Relire les tests » terminé");
        assert_eq!(french_summary("Workflow \"Migration\" was stopped"), "Workflow « Migration » arrêté");
        assert_eq!(french_summary("3 new events"), "3 new events");
    }

    #[test]
    fn line_texts_by_kind() {
        let m = Message::from_value(&json!({"id":"n","role":"user","kind":"notification","content":TWO,"display":"Commande shell_2 en échec"})).unwrap();
        assert_eq!(line_texts(&m), ("Commande shell_2 en échec".into(), "Notification : Commande shell_2 en échec".into()));
        let m = Message::from_value(&json!({"id":"n","role":"user","kind":"notification","content":TWO})).unwrap();
        assert!(line_texts(&m).0.starts_with("Commande shell_2 en échec"));
        let m = Message::from_value(&json!({"id":"s","role":"user","kind":"scheduled","content":"Vérifie le déploiement\net résume","display":"cron_1 · toutes les 5 minutes"})).unwrap();
        assert_eq!(line_texts(&m).0, "Tâche planifiée · cron_1 · toutes les 5 minutes");
        let m = Message::from_value(&json!({"id":"s","role":"user","kind":"scheduled","content":"Vérifie","display":"Tâche planifiée : Vérifie"})).unwrap();
        assert_eq!(line_texts(&m).0, "Tâche planifiée : Vérifie");
        let m = Message::from_value(&json!({"id":"s","role":"user","kind":"scheduled","content":"Vérifie le déploiement\net résume"})).unwrap();
        assert_eq!(line_texts(&m).0, "Tâche planifiée · Vérifie le déploiement");
    }
}
