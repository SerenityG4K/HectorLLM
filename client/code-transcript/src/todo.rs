//! Liste de tâches de l'agent au-dessus de la saisie (`TodoPanel.jsx`) : compacte et
//! repliable (état mémorisé dans les préférences), masquée si vide ou entièrement
//! terminée ; la tâche en cours affiche sa forme active (« Lancement des tests »).

use egui::{CornerRadius, CursorIcon, FontId, Frame, Rect, Role, RichText, ScrollArea, Sense, Stroke, StrokeKind, Ui, Vec2, WidgetInfo, pos2, vec2};
use hector_code_model::{Agent, Todo, TodoStatus};
use hector_core::{icons, motion};
use hector_core::prefs::Prefs;
use hector_core::theme::*;
use hector_core::widgets::focus_ring;
use serde_json::Value;


/// Clé des préférences (repli du panneau).
pub const TODOS_COLLAPSED_KEY: &str = "hector.code.todosCollapsed";

/// Tâche lisible (statut inconnu → à faire).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PanelTodo {
    pub content: String,
    pub active_form: String,
    pub status: TodoStatus,
}

/// Tâches lisibles uniquement (`normalizeTodos`).
pub(crate) fn normalize(todos: &[Todo]) -> Vec<PanelTodo> {
    todos
        .iter()
        .filter(|t| !t.content.trim().is_empty())
        .map(|t| PanelTodo {
            content: t.content.trim().to_owned(),
            active_form: t.active_form.as_deref().map(str::trim).unwrap_or_default().to_owned(),
            status: match t.status {
                TodoStatus::InProgress => TodoStatus::InProgress,
                TodoStatus::Completed => TodoStatus::Completed,
                _ => TodoStatus::Pending,
            },
        })
        .collect()
}

impl PanelTodo {
    fn shown(&self) -> &str {
        if self.status == TodoStatus::InProgress && !self.active_form.is_empty() { &self.active_form } else { &self.content }
    }
}

/// Panneau replié ? (« 1 » / vrai, comme le `localStorage` de l'ancienne interface).
pub(crate) fn collapsed(prefs: &Prefs) -> bool {
    match prefs.get(TODOS_COLLAPSED_KEY) {
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => s == "1",
        _ => false,
    }
}

pub(crate) fn show(ui: &mut Ui, todos: &[Todo], prefs: &mut Prefs, agent: &Agent) {
    let list = normalize(todos);
    let done = list.iter().filter(|t| t.status == TodoStatus::Completed).count();
    if list.is_empty() || done == list.len() {
        return;
    }
    let is_collapsed = collapsed(prefs);
    let current = list.iter().find(|t| t.status == TodoStatus::InProgress);
    let w = ui.available_width();
    let id = ui.make_persistent_id("cp-todos");
    let frame = Frame::new().fill(*BG_ELEV).stroke(Stroke::new(1.0, BORDER)).corner_radius(RADIUS_SM);
    let label = format!("Tâches {}", agent.of);
    let inner = frame.show(ui, |ui| {
        ui.set_width(w - 2.0);
        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
        // En-tête cliquable.
        let (rect, _) = ui.allocate_exact_size(vec2(w - 2.0, 31.0), Sense::hover());
        let resp = ui.interact(rect, id.with("head"), Sense::click());
        let count = format!("{done}/{}", list.len());
        let head_label = format!("Tâches {count}");
        resp.widget_info(|| WidgetInfo::selected(Role::Button, true, !is_collapsed, &head_label));
        let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
        let h = motion::hover(ui.ctx(), resp.id, resp.hovered());
        if h > 0.0 {
            let r = if is_collapsed { CornerRadius::same(RADIUS_SM - 1) } else { CornerRadius { nw: RADIUS_SM - 1, ne: RADIUS_SM - 1, sw: 0, se: 0 } };
            ui.painter().rect_filled(rect, r, BG_ELEV_2.gamma_multiply(h));
        }
        if resp.clicked() {
            prefs.set(TODOS_COLLAPSED_KEY, !is_collapsed);
        }
        let p = ui.painter();
        let cy = rect.center().y;
        let mut x = rect.left() + 10.0;
        icons::paint_centered(ui, pos2(x + 7.0, cy), 14.0, if is_collapsed { "chevron-right" } else { "chevron-down" }, TEXT_DIM);
        x += 14.0 + 8.0;
        let tg = p.layout_no_wrap("Tâches".into(), strong(13.0), *TEXT);
        p.galley(pos2(x, cy - tg.size().y / 2.0), tg.clone(), *TEXT);
        x += tg.size().x + 8.0;
        let cg = p.layout_no_wrap(count.clone(), FontId::proportional(13.0), *TEXT_DIM);
        p.galley(pos2(x, cy - cg.size().y / 2.0), cg.clone(), *TEXT_DIM);
        x += cg.size().x + 8.0;
        let bar = Rect::from_min_size(pos2(x, cy - 2.0), vec2(56.0, 4.0));
        p.rect_filled(bar, CornerRadius::same(255), BG_ELEV_2);
        let frac = done as f32 / list.len() as f32;
        if frac > 0.0 {
            p.rect_filled(Rect::from_min_size(bar.min, vec2(56.0 * frac, 4.0)), CornerRadius::same(255), ACCENT_HOVER);
        }
        x += 56.0 + 8.0;
        if is_collapsed {
            if let Some(c) = current {
                let g = ui.fonts_mut(|f| {
                    let mut job = egui::text::LayoutJob::single_section(c.shown().to_owned(), egui::TextFormat::simple(FontId::proportional(13.0), *TEXT_DIM));
                    job.wrap = egui::text::TextWrapping::truncate_at_width((rect.right() - 10.0 - x).max(10.0));
                    f.layout_job(job)
                });
                ui.painter().galley(pos2(x, cy - g.size().y / 2.0), g, *TEXT_DIM);
            }
        }
        if resp.has_focus() {
            ui.painter().rect_stroke(rect.shrink(1.0), CornerRadius::same(RADIUS_SM - 1), Stroke::new(2.0, ACCENT_HOVER), StrokeKind::Inside);
        }
        focus_ring(ui, &resp, 0);
        if !is_collapsed {
            let (sep, _) = ui.allocate_exact_size(vec2(w - 2.0, 1.0), Sense::hover());
            ui.painter().hline(sep.x_range(), sep.center().y, Stroke::new(1.0, BORDER));
            egui::Frame::new().inner_margin(egui::Margin { left: 12, right: 12, top: 6, bottom: 8 }).show(ui, |ui| {
                ScrollArea::vertical().id_salt(id.with("list")).max_height(180.0 - 14.0).auto_shrink([false, true]).show(ui, |ui| {
                    ui.spacing_mut().item_spacing = vec2(0.0, 3.0);
                    let t = ui.input(|i| i.time);
                    for todo in &list {
                        item(ui, todo, t);
                    }
                    if list.iter().any(|t| t.status == TodoStatus::InProgress) {
                        ui.ctx().request_repaint_after(std::time::Duration::from_millis(60));
                    }
                });
            });
        }
    });
    inner.response.widget_info(|| WidgetInfo::labeled(Role::Group, true, &label));
}

fn item(ui: &mut Ui, t: &PanelTodo, time: f64) {
    let w = ui.available_width();
    let (font, color, strike) = match t.status {
        TodoStatus::InProgress => (strong(13.0), TEXT, false),
        TodoStatus::Completed => (FontId::proportional(13.0), MUTED, true),
        _ => (FontId::proportional(13.0), TEXT, false),
    };
    let mut rt = RichText::new(t.shown()).font(font).color(color).line_height(Some((13.0f32 * 1.45).round()));
    if strike {
        rt = rt.strikethrough();
    }
    let top = ui.cursor().min;
    let rect = Rect::from_min_size(top + vec2(22.0, 0.0), vec2(w - 22.0, f32::INFINITY));
    let r = ui.scope_builder(egui::UiBuilder::new().max_rect(rect).layout(egui::Layout::top_down(egui::Align::Min)), |ui| ui.add(egui::Label::new(rt).wrap()));
    let status = match t.status {
        TodoStatus::InProgress => "En cours",
        TodoStatus::Completed => "Terminée",
        _ => "À faire",
    };
    let label = format!("{} ({status})", t.shown());
    r.inner.widget_info(|| WidgetInfo::labeled(Role::ListItem, true, &label));
    let c = pos2(top.x + 7.0, top.y + 2.0 + 7.0);
    let p = ui.painter();
    match t.status {
        TodoStatus::Completed => {
            p.circle_filled(c, 7.0, ACCENT);
            icons::paint(ui, Rect::from_center_size(c, Vec2::splat(10.0)), "check", ON_ACCENT);
        }
        TodoStatus::InProgress => {
            p.circle_stroke(c, 6.25, Stroke::new(1.5, ACCENT_HOVER));
            let phase = (time / 1.4 * std::f64::consts::TAU).cos() as f32 * 0.5 + 0.5;
            p.circle_filled(c, 3.0, ACCENT_HOVER.gamma_multiply(0.35 + 0.65 * phase));
        }
        _ => {
            p.circle_stroke(c, 6.25, Stroke::new(1.5, MUTED));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn todo(content: &str, status: TodoStatus, active: Option<&str>) -> Todo {
        Todo { content: content.into(), status, active_form: active.map(Into::into), ..Default::default() }
    }

    #[test]
    fn normalization_and_visibility() {
        let list = normalize(&[
            todo(" Lire ", TodoStatus::Completed, None),
            todo("", TodoStatus::Pending, None),
            todo("Tester", TodoStatus::InProgress, Some("Test en cours")),
            todo("Livrer", TodoStatus::Other("blocked".into()), None),
        ]);
        assert_eq!(list.len(), 3);
        assert_eq!(list[0].content, "Lire");
        assert_eq!(list[1].shown(), "Test en cours");
        assert_eq!(list[2].status, TodoStatus::Pending);
    }

    #[test]
    fn collapsed_pref_accepts_the_old_format() {
        let mut p = Prefs::in_memory();
        assert!(!collapsed(&p));
        p.set(TODOS_COLLAPSED_KEY, "1");
        assert!(collapsed(&p));
        p.set(TODOS_COLLAPSED_KEY, false);
        assert!(!collapsed(&p));
    }
}
