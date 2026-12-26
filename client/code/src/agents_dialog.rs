//! Échanges entre agents (essais Qwen4, n° 50 : « voir ce que les agents se disent entre
//! eux ») : fenêtre de la session, avec à gauche ses sous-agents et à droite le fil de
//! celui qui est choisi. Le fil contient la consigne de l'agent principal, ce que le
//! sous-agent écrit, ses appels d'outils, les messages suivants (SendMessage) et ses rapports.
//!
//! Tout vient du serveur (`GET /sessions/:id/agents[/:agentId]`, enregistré par
//! `server/utils/code/agentThreads.js`) : la vue ne fait que mettre en forme. La liste et le
//! fil sont relus toutes les 1,5 s tant qu'un agent travaille.

use std::time::{Duration, Instant};

use egui::{CornerRadius, Frame, Label, Margin, RichText, Role, ScrollArea, Sense, Stroke, Ui, WidgetInfo};
use hector_code_model::format::{format_duration, plural, truncate};
use hector_code_model::{AgentSummary, AgentThread, EntryKind, Loadable, TaskStatus, ThreadEntry};
use hector_core::markdown::{self, MdStyle};
use hector_core::motion;
use hector_core::theme::*;
use hector_core::util::clock;
use hector_core::widgets::{self, Btn, Dialog, focus_ring};

use crate::paint;
use crate::tasks::status_pill;

/// Relecture de la liste et du fil pendant qu'un agent travaille.
pub const REFRESH: Duration = Duration::from_millis(1500);

/// Demande de la fenêtre.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AgentsOut {
    Close,
    /// Agent choisi dans la liste : charger son fil.
    Select(String),
}

/// Fenêtre « Échanges entre agents ».
pub struct AgentsDialog {
    /// Agent dont le fil est affiché (None : le plus récent, une fois la liste lue).
    pub selected: Option<String>,
    last_load: Option<Instant>,
    was_running: Option<bool>,
}

impl AgentsDialog {
    pub fn new(selected: Option<String>) -> Self {
        AgentsDialog { selected, last_load: None, was_running: None }
    }

    /// Faut-il relire la liste et le fil maintenant ? À l'ouverture, toutes les 1,5 s tant
    /// qu'un agent travaille, et une dernière fois quand il a fini.
    pub fn wants_refresh(&mut self, running: bool) -> bool {
        let due = match self.last_load {
            None => true,
            Some(t) => running && t.elapsed() >= REFRESH,
        };
        let finished = self.was_running == Some(true) && !running;
        self.was_running = Some(running);
        if due || finished {
            self.last_load = Some(Instant::now());
        }
        due || finished
    }

    /// Agent à afficher : le choisi, sinon le dernier de la liste.
    pub fn current<'a>(&'a self, list: &'a [AgentSummary]) -> Option<&'a str> {
        self.selected.as_deref().or_else(|| list.last().map(|a| a.id.as_str()))
    }

    pub fn show(&mut self, ctx: &egui::Context, list: &Loadable<Vec<AgentSummary>>, thread: &Loadable<AgentThread>, now: i64) -> Option<AgentsOut> {
        let mut out = None;
        let agents = list.value.as_deref().unwrap_or(&[]);
        let current = self.current(agents).map(str::to_owned);
        let shown = thread.value.as_ref().filter(|t| Some(t.summary.id.as_str()) == current.as_deref());
        let key = paint::layout_key((agents.len(), &current, shown.map(|t| t.entries.len()), list.loading && list.value.is_none(), list.error.is_some(), thread.error.is_some()));
        let close = Dialog::new(("code-agents", key), "Échanges entre agents").width(1000.0).show(ctx, |d| {
            d.body(|ui| {
                if list.value.is_none() && list.loading {
                    paint::empty_hint(ui, "Chargement…");
                    return;
                }
                if let Some(e) = &list.error {
                    paint::error_text(ui, e);
                }
                if agents.is_empty() {
                    if list.error.is_none() {
                        paint::empty_hint(ui, "Aucun sous-agent dans cette session : les échanges apparaissent ici dès que l’agent principal en lance un (outil Agent).");
                    }
                    return;
                }
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = 16.0;
                    // Colonne de la liste : toute la hauteur du corps (une zone de défilement
                    // posée dans une hauteur nulle retomberait à sa hauteur minimale, 64 px).
                    ui.vertical(|ui| {
                        ui.set_width(250.0);
                        widgets::field_label(ui, plural(agents.len() as i64, "sous-agent", "sous-agents").as_str());
                        ScrollArea::vertical().id_salt("code-agents-list").max_height(560.0).auto_shrink([false, true]).show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 6.0;
                            for a in agents.iter().rev() {
                                if agent_row(ui, a, current.as_deref() == Some(a.id.as_str()), now) {
                                    out = Some(AgentsOut::Select(a.id.clone()));
                                }
                            }
                        });
                    });
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 10.0;
                        match shown {
                            Some(t) => thread_view(ui, t, now),
                            None if thread.loading => paint::empty_hint(ui, "Chargement du fil…"),
                            None => {}
                        }
                        if let Some(e) = &thread.error {
                            paint::error_text(ui, e);
                        }
                    });
                });
            });
            d.footer(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                if Btn::ghost("Fermer").show(ui).clicked() {
                    out = Some(AgentsOut::Close);
                }
                if let Some(t) = shown {
                    let text = thread_text(t);
                    widgets::copy_button(ui, &text, "Copier le fil");
                }
            });
        });
        if close && out.is_none() {
            out = Some(AgentsOut::Close);
        }
        out
    }
}

/// Ligne d'un sous-agent dans la liste ; vrai si elle est cliquée.
fn agent_row(ui: &mut Ui, a: &AgentSummary, selected: bool, now: i64) -> bool {
    let w = ui.available_width();
    let fill = if selected { *SELECTED } else { egui::Color32::TRANSPARENT };
    let inner = Frame::new().fill(fill).corner_radius(RADIUS_SM).inner_margin(Margin::symmetric(10, 8)).show(ui, |ui| {
        ui.set_width(w - 20.0);
        ui.spacing_mut().item_spacing.y = 3.0;
        ui.spacing_mut().interact_size.y = 18.0;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            ui.label(RichText::new(a.label()).font(strong(13.0)).color(TEXT));
            if a.name.is_some() {
                ui.label(RichText::new(&a.id).font(mono(11.0)).color(MUTED));
            }
        });
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            status_pill(ui, &TaskStatus::parse(&a.status));
            ui.label(RichText::new(meta(a, now)).font(body(11.5)).color(TEXT_DIM));
        });
        if !a.description.is_empty() {
            ui.add(Label::new(RichText::new(truncate(&a.description, 80)).font(body(12.0)).color(TEXT_DIM)).wrap());
        }
    });
    let rect = inner.response.rect;
    let resp = ui.interact(rect, ui.make_persistent_id(("code-agents-row", &a.id)), Sense::click());
    let label = format!("Agent {}", a.label());
    resp.widget_info(|| WidgetInfo::selected(Role::Button, true, selected, &label));
    let h = motion::hover(ui.ctx(), resp.id, resp.hovered() && !selected);
    if h > 0.0 {
        ui.painter().rect_stroke(rect, CornerRadius::from(RADIUS_SM), Stroke::new(1.0, BORDER.gamma_multiply(h)), egui::StrokeKind::Inside);
    }
    focus_ring(ui, &resp, RADIUS_XS);
    resp.clicked()
}

/// Type, arrière-plan et durée d'un agent (« Explore · arrière-plan · 42 s »).
fn meta(a: &AgentSummary, now: i64) -> String {
    let mut parts = Vec::new();
    if !a.subagent_type.is_empty() {
        parts.push(a.subagent_type.clone());
    }
    if a.workflow {
        parts.push("workflow".into());
    } else if a.background {
        parts.push("arrière-plan".into());
    }
    if let Some(start) = a.started_at {
        let end = a.finished_at.unwrap_or(now);
        if end >= start {
            parts.push(format_duration((end - start) as f64));
        }
    }
    parts.join(" · ")
}

/// Fil d'un sous-agent : en-tête, puis les entrées dans l'ordre.
fn thread_view(ui: &mut Ui, t: &AgentThread, now: i64) {
    let a = &t.summary;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        hector_core::icons::show(ui, "bot", 16.0, if a.is_running() { ACCENT_HOVER } else { TEXT_DIM });
        ui.label(RichText::new(a.label()).font(strong(14.0)).color(TEXT));
        if a.name.is_some() {
            ui.label(RichText::new(&a.id).font(mono(12.0)).color(MUTED));
        }
        status_pill(ui, &TaskStatus::parse(&a.status));
        let m = meta(a, now);
        if !m.is_empty() {
            ui.label(RichText::new(m).font(body(12.0)).color(TEXT_DIM));
        }
    });
    if !a.description.is_empty() {
        ui.label(RichText::new(&a.description).font(body(13.0)).color(TEXT_DIM));
    }
    if t.trimmed > 0 {
        ui.label(RichText::new(format!("{} plus anciennes non gardées (fil très long).", plural(t.trimmed as i64, "entrée", "entrées"))).font(body(12.0)).color(MUTED));
    }
    let label = a.label().to_owned();
    ScrollArea::vertical().id_salt(("code-agents-thread", &a.id)).max_height(540.0).auto_shrink([false, true]).stick_to_bottom(a.is_running()).show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 10.0;
        if t.entries.is_empty() {
            paint::empty_hint(ui, "Rien d’enregistré pour cet agent.");
        }
        for (i, e) in t.entries.iter().enumerate() {
            entry_view(ui, e, &label, (&a.id, i));
        }
        if a.is_running() {
            let pulse = paint::pulse(ui);
            ui.label(RichText::new(format!("{label} travaille…")).font(body(12.5)).color(WAIT_TEXT.gamma_multiply(pulse)));
        }
    });
}

/// Titre d'une entrée : qui parle à qui (« Agent principal → agent_1 · consigne »).
pub fn entry_title(e: &ThreadEntry, label: &str) -> String {
    match &e.kind {
        EntryKind::Task => format!("Agent principal → {label} · consigne"),
        EntryKind::Message if e.resumed => format!("Agent principal → {label} · message (relance)"),
        EntryKind::Message => format!("Agent principal → {label} · message"),
        EntryKind::Text => format!("{label} écrit"),
        EntryKind::Tool => format!("{label} · {}", e.name),
        EntryKind::Report if e.via_notification => format!("{label} → Agent principal · rapport (notification)"),
        EntryKind::Report => format!("{label} → Agent principal · rapport"),
        EntryKind::End => format!("{label} · {}", end_word(&e.status)),
        EntryKind::Other(k) => format!("{label} · {k}"),
    }
}

fn end_word(status: &str) -> &'static str {
    match status {
        "killed" => "arrêté",
        "failed" => "en échec",
        _ => "fin",
    }
}

fn entry_view(ui: &mut Ui, e: &ThreadEntry, label: &str, key: (&String, usize)) {
    let title = entry_title(e, label);
    let time = e.at.map(clock).unwrap_or_default();
    let head = |ui: &mut Ui, color: egui::Color32| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let r = ui.label(RichText::new(&title).font(strong(12.5)).color(color));
            r.widget_info(|| WidgetInfo::labeled(Role::Label, true, &title));
            if !time.is_empty() {
                ui.label(RichText::new(&time).font(body(11.5)).color(MUTED));
            }
        });
    };
    match &e.kind {
        EntryKind::Tool => {
            let ok = e.status == "success";
            let color = if ok { *TEXT_DIM } else if e.status == "denied" || e.status == "cancelled" { *WARN_TEXT } else { *DANGER_TEXT };
            let mut line = format!("{} · {}", e.name, status_word(&e.status));
            if !e.summary.is_empty() {
                line = format!("{} {} · {}", e.name, truncate(&e.summary, 90), status_word(&e.status));
            }
            let id = ui.make_persistent_id(("code-agents-tool", key));
            egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), id, false)
                .show_header(ui, |ui| {
                    ui.label(RichText::new(&line).font(mono(12.0)).color(color));
                    if !time.is_empty() {
                        ui.label(RichText::new(&time).font(body(11.5)).color(MUTED));
                    }
                })
                .body(|ui| {
                    if !e.input.is_empty() && e.input != "{}" {
                        mono_box(ui, &e.input);
                    }
                    if let Some(err) = &e.error {
                        ui.label(RichText::new(err).font(body(12.5)).color(DANGER_TEXT));
                    }
                    if !e.output.trim().is_empty() {
                        mono_box(ui, e.output.trim_end());
                    }
                });
        }
        EntryKind::End => {
            head(ui, *DANGER_TEXT);
            if !e.text.is_empty() {
                ui.add(Label::new(RichText::new(&e.text).font(body(13.0)).color(DANGER_TEXT)).wrap().selectable(true));
            }
        }
        _ => {
            let from_main = e.from_main();
            head(ui, if from_main { *ACCENT_HOVER } else { *TEXT });
            if !e.text.trim().is_empty() {
                let fill = if from_main { *BG_ELEV_2 } else { *BG };
                Frame::new().fill(fill).stroke(Stroke::new(1.0, BORDER)).corner_radius(RADIUS_SM).inner_margin(Margin::symmetric(12, 9)).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    markdown::show(ui, e.text.trim(), &MdStyle::compact(13.5));
                });
            } else if e.kind == EntryKind::Report {
                ui.label(RichText::new("(aucun rapport écrit)").font(body(12.5)).color(MUTED));
            }
        }
    }
}

fn status_word(status: &str) -> &str {
    match status {
        "success" => "réussi",
        "error" => "erreur",
        "denied" => "refusé",
        "cancelled" => "annulé",
        "" => "…",
        other => other,
    }
}

fn mono_box(ui: &mut Ui, text: &str) {
    Frame::new().fill(*CODE_BG).stroke(Stroke::new(1.0, BORDER)).corner_radius(RADIUS_SM).inner_margin(Margin::symmetric(10, 7)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ScrollArea::vertical().max_height(200.0).auto_shrink([false, true]).show(ui, |ui| {
            ui.add(Label::new(RichText::new(text).font(mono(12.0)).color(TEXT)).wrap().selectable(true));
        });
    });
}

/// Fil en texte (bouton « Copier le fil ») : titres et contenus, dans l'ordre.
pub fn thread_text(t: &AgentThread) -> String {
    let label = t.summary.label().to_owned();
    let mut out = vec![format!("Échanges avec {label} ({})", t.summary.id)];
    for e in &t.entries {
        let mut block = entry_title(e, &label);
        match e.kind {
            EntryKind::Tool => {
                block = format!("{block} {} · {}", e.summary, status_word(&e.status));
            }
            _ if !e.text.trim().is_empty() => block = format!("{block}\n{}", e.text.trim()),
            _ => {}
        }
        out.push(block);
    }
    out.join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample() -> AgentThread {
        AgentThread::from_value(&json!({
            "id": "agent_1", "name": "analyste", "status": "completed",
            "entries": [
                { "kind": "task", "from": "main", "text": "Lis a.txt" },
                { "kind": "text", "from": "agent", "text": "Je lis." },
                { "kind": "tool", "name": "Read", "summary": "a.txt", "status": "success" },
                { "kind": "report", "from": "agent", "text": "Fait.", "via": "notification" },
                { "kind": "message", "from": "main", "text": "Et b.txt ?", "resumed": true },
                { "kind": "end", "status": "killed", "text": "Arrêté." }
            ]
        }))
        .unwrap()
    }

    #[test]
    fn titles_say_who_talks_to_whom() {
        let t = sample();
        let titles: Vec<String> = t.entries.iter().map(|e| entry_title(e, "analyste")).collect();
        assert_eq!(titles, [
            "Agent principal → analyste · consigne",
            "analyste écrit",
            "analyste · Read",
            "analyste → Agent principal · rapport (notification)",
            "Agent principal → analyste · message (relance)",
            "analyste · arrêté",
        ]);
    }

    #[test]
    fn copied_thread_keeps_the_order_and_the_texts() {
        let text = thread_text(&sample());
        assert!(text.starts_with("Échanges avec analyste (agent_1)\n\nAgent principal → analyste · consigne\nLis a.txt"), "{text}");
        assert!(text.contains("analyste · Read a.txt · réussi"));
        assert!(text.contains("analyste → Agent principal · rapport (notification)\nFait."));
    }

    #[test]
    fn refresh_while_running_then_once_at_the_end() {
        let mut d = AgentsDialog::new(None);
        assert!(d.wants_refresh(true), "à l'ouverture");
        assert!(!d.wants_refresh(true), "pas avant 1,5 s");
        assert!(d.wants_refresh(false), "une dernière fois à la fin");
        assert!(!d.wants_refresh(false));
        let list = vec![AgentSummary { id: "agent_1".into(), ..Default::default() }, AgentSummary { id: "agent_2".into(), ..Default::default() }];
        assert_eq!(d.current(&list), Some("agent_2"), "le plus récent par défaut");
        d.selected = Some("agent_1".into());
        assert_eq!(d.current(&list), Some("agent_1"));
    }
}
