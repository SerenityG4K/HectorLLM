//! Tâches en arrière-plan de la session (commandes, agents, moniteurs, workflows) et
//! tâches planifiées : bouton de l'en-tête (nombre de tâches en cours), panneau
//! surgissant (liste, « Arrêter », « Détails », tâches planifiées) et dialogue de détail
//! (sortie récente en chasse fixe, résultat d'un agent en Markdown, fichier de sortie).
//!
//! Tout vient du serveur (événements `tasks` et `crons`, route du détail) : la vue
//! ne fait que mettre en forme.

use std::collections::HashSet;
use std::time::{Duration, Instant};

use egui::{Align, Align2, Color32, CornerRadius, CursorIcon, Frame, Key, Label, Layout, Margin, Order, Rect, Response, RichText, Role, ScrollArea, Sense, Stroke, StrokeKind, Ui, WidgetInfo, pos2, vec2};
use hector_code_model::format::{format_duration, format_elapsed, plural};
use hector_code_model::{BackgroundTask, CronJob, Loadable, TaskDetail, TaskKind, TaskStatus};
use hector_core::markdown::{self, MdStyle};
use hector_core::theme::*;
use hector_core::util::{clock, short_date};
use hector_core::widgets::{self, Btn, Dialog, IconBtn, focus_ring, popup_frame};
use hector_core::{icons, motion};

use crate::export::fr_datetime;
use crate::paint;

/// Relecture du détail d'une tâche en cours (sortie qui avance).
pub const DETAIL_REFRESH: Duration = Duration::from_secs(2);

// ---------------------------------------------------------------------------
// Textes (fonctions pures, testées)

/// Libellé accessible du bouton de l'en-tête.
pub fn button_label(running: usize) -> String {
    if running == 0 { "Tâches en arrière-plan".into() } else { format!("Tâches en arrière-plan : {running} en cours") }
}

/// « bash » → « Bash », « powershell » → « PowerShell ».
pub fn shell_label(shell: &str) -> String {
    match shell.to_ascii_lowercase().as_str() {
        "bash" => "Bash".into(),
        "powershell" | "pwsh" => "PowerShell".into(),
        "" => String::new(),
        other => other.to_owned(),
    }
}

/// Durée d'une tâche : chronomètre tant qu'elle tourne, durée exacte ensuite.
pub fn duration_text(t: &BackgroundTask, now: i64) -> Option<String> {
    let ms = t.duration_ms(now)?;
    Some(if t.is_running() { format_elapsed(ms as f64 / 1000.0) } else { format_duration(ms as f64) })
}

/// Ligne de précisions d'une tâche : genre, type d'agent ou shell, étapes, code de sortie, durée.
pub fn task_meta(t: &BackgroundTask, now: i64) -> String {
    let mut parts: Vec<String> = vec![t.kind.label().to_owned()];
    if let Some(s) = t.subagent_type.as_deref().filter(|s| !s.is_empty()) {
        parts.push(s.to_owned());
    }
    if t.kind == TaskKind::Shell {
        if let Some(sh) = t.shell.as_deref().map(shell_label).filter(|s| !s.is_empty()) {
            parts.push(sh);
        }
    }
    if t.steps > 0 {
        parts.push(plural(t.steps, "étape", "étapes"));
    }
    // Code de sortie : seulement s'il dit quelque chose (échec ou code non nul).
    if let Some(code) = t.exit_code.filter(|c| *c != 0 || t.status == TaskStatus::Failed) {
        parts.push(format!("code {code}"));
    }
    if let Some(d) = duration_text(t, now) {
        parts.push(d);
    }
    parts.join(" · ")
}

/// Résumé de l'en-tête du panneau (« 1 en cours · 3 au total »).
pub fn summary(tasks: &[BackgroundTask]) -> String {
    let running = hector_code_model::running_count(tasks);
    match (running, tasks.len()) {
        (_, 0) => String::new(),
        (0, n) => plural(n as i64, "tâche", "tâches"),
        (r, n) => format!("{r} en cours · {n} au total"),
    }
}

/// Prochaine exécution d'une tâche planifiée, relative à `now` (ms).
pub fn next_run_text(next: Option<i64>, now: i64) -> String {
    let Some(next) = next else { return "Prochaine exécution inconnue".into() };
    let secs = (next - now) / 1000;
    if secs <= 0 {
        return "Exécution imminente".into();
    }
    if secs < 60 {
        return "Prochaine exécution dans moins d’une minute".into();
    }
    let mins = (secs + 30) / 60;
    if mins < 60 {
        return format!("Prochaine exécution dans {mins} min");
    }
    let (h, m) = (mins / 60, mins % 60);
    if h < 24 {
        return if m == 0 { format!("Prochaine exécution dans {h} h") } else { format!("Prochaine exécution dans {h} h {m:02}") };
    }
    format!("Prochaine exécution le {} à {}", short_date(next), clock(next))
}

/// Fréquence affichée d'une tâche planifiée (texte du serveur, sinon l'expression cron).
pub fn cron_title(c: &CronJob) -> String {
    let s = c.schedule.trim();
    if !s.is_empty() {
        let mut chars = s.chars();
        // « toutes les 5 minutes » → « Toutes les 5 minutes » (début de ligne).
        return chars.next().map(|f| f.to_uppercase().chain(chars).collect()).unwrap_or_default();
    }
    if c.cron.trim().is_empty() { "Tâche planifiée".into() } else { c.cron.trim().to_owned() }
}

/// Couleurs (texte, fond) de la pastille d'un statut.
fn status_colors(s: &TaskStatus) -> (Color32, Color32) {
    match s {
        TaskStatus::Running => (*ON_ACCENT_SOFT, ACCENT.gamma_multiply(0.38)),
        TaskStatus::Completed => (*OK_TEXT, *ADD_BG),
        TaskStatus::Failed => (*DANGER_TEXT, *ERROR_BG),
        TaskStatus::Killed | TaskStatus::Other(_) => (*TEXT_DIM, *BG_ELEV_2),
    }
}

// ---------------------------------------------------------------------------
// Bouton de l'en-tête

/// Largeur du bouton (avec le nombre de tâches en cours s'il y en a).
pub fn button_width(ui: &Ui, running: usize) -> f32 {
    if running == 0 { 28.0 } else { 8.0 + 15.0 + 6.0 + paint::text_width(ui, &running.to_string(), strong(12.5)) + 7.0 + 6.0 + 8.0 }
}

/// Bouton « Tâches en arrière-plan » : icône seule, ou pastille avec le nombre de
/// tâches en cours et un point qui pulse.
pub fn header_button(ui: &mut Ui, running: usize, open: bool) -> Response {
    let w = button_width(ui, running);
    let (rect, resp) = ui.allocate_exact_size(vec2(w, 28.0), Sense::click());
    let label = button_label(running);
    resp.widget_info(|| WidgetInfo::selected(Role::Button, true, open, &label));
    let resp = resp.on_hover_text("Tâches en arrière-plan et tâches planifiées").on_hover_cursor(CursorIcon::PointingHand);
    let h = motion::hover(ui.ctx(), resp.id, resp.hovered());
    let lit = h.max(motion::toward(ui.ctx(), resp.id.with("active"), open, motion::BASE));
    let pressed = motion::press(ui.ctx(), resp.id, resp.is_pointer_button_down_on());
    let p = ui.painter();
    if running == 0 {
        if lit > 0.0 {
            p.rect_filled(rect, CornerRadius::same(RADIUS_SM), BG_ELEV_2.gamma_multiply(lit));
        }
        icons::paint_centered(ui, rect.center() + vec2(0.0, pressed), 16.0, "zap", motion::mix(TEXT_DIM, TEXT, lit));
    } else {
        let fill = ACCENT.gamma_multiply(motion::lerp(0.22, 0.36, lit));
        p.rect(rect, CornerRadius::same(RADIUS_SM), fill, Stroke::new(1.0, if open { ACCENT_HOVER } else { ACCENT }), StrokeKind::Inside);
        let cy = rect.center().y;
        icons::paint_centered(ui, pos2(rect.left() + 8.0 + 7.5, cy), 15.0, "zap", ON_ACCENT_SOFT);
        let text = running.to_string();
        let x = rect.left() + 8.0 + 15.0 + 6.0;
        ui.painter().text(pos2(x, cy), Align2::LEFT_CENTER, &text, strong(12.5), *ON_ACCENT_SOFT);
        let a = paint::pulse(ui);
        ui.painter().circle_filled(pos2(rect.right() - 8.0 - 3.0, cy), 3.0, ACCENT_HOVER.gamma_multiply(a));
    }
    focus_ring(ui, &resp, RADIUS_SM);
    resp
}

// ---------------------------------------------------------------------------
// Panneau

/// Demande du panneau des tâches.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PanelOut {
    Close,
    Stop(String),
    Details(String),
    /// Supprimer une tâche planifiée (`/crons delete <id>`).
    DeleteCron(String),
}

/// Ce que le panneau affiche.
pub struct PanelView<'a> {
    pub tasks: &'a [BackgroundTask],
    pub crons: &'a [CronJob],
    /// Tâches dont l'arrêt a été demandé (bouton désactivé en attendant le serveur).
    pub stopping: &'a HashSet<String>,
    /// Réglage `code.cron` : faux = les tâches planifiées ne se déclenchent plus.
    pub cron_enabled: bool,
    /// Un tour est en cours : la suppression d'une tâche planifiée (une commande) attendrait.
    pub busy: bool,
    pub now: i64,
}

/// Panneau surgissant sous le bouton de l'en-tête.
#[derive(Default)]
pub struct TasksPanel;

impl TasksPanel {
    pub fn show(&mut self, ctx: &egui::Context, anchor: Rect, view: &PanelView<'_>) -> Option<PanelOut> {
        let screen = ctx.content_rect();
        let width = 500.0_f32.min(screen.width() - 32.0);
        let max_h = (screen.height() * 0.62).min(560.0);
        let mut out = None;
        let area = egui::Area::new(egui::Id::unique("code-tasks-panel"))
            .order(Order::Foreground)
            .fixed_pos(pos2(anchor.right(), anchor.bottom() + 6.0))
            .pivot(Align2::RIGHT_TOP)
            .show(ctx, |ui| {
                popup_frame()
                    .inner_margin(Margin::ZERO)
                    .show(ui, |ui| {
                        ui.set_width(width);
                        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                        out = panel_body(ui, view, max_h);
                    })
                    .response
            });
        area.response.widget_info(|| WidgetInfo::labeled(Role::Dialog, true, "Tâches en arrière-plan"));
        // Échap : fermeture (sans interrompre le tour en cours).
        if out.is_none() && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape)) {
            out = Some(PanelOut::Close);
        }
        // Clic en dehors du panneau et du bouton : fermeture.
        if out.is_none() && ctx.input(|i| i.pointer.any_pressed()) {
            let pos = ctx.input(|i| i.pointer.interact_pos());
            if pos.is_some_and(|p| !area.response.rect.contains(p) && !anchor.contains(p)) {
                out = Some(PanelOut::Close);
            }
        }
        out
    }
}

fn panel_body(ui: &mut Ui, view: &PanelView<'_>, max_h: f32) -> Option<PanelOut> {
    let mut out = None;
    Frame::new().inner_margin(Margin { left: 14, right: 14, top: 12, bottom: 10 }).show(ui, |ui| {
        ui.horizontal(|ui| {
            let title = "Tâches en arrière-plan";
            let r = ui.label(RichText::new(title).font(strong(14.0)).color(TEXT));
            r.widget_info(|| WidgetInfo::labeled(Role::Heading, true, title));
            let s = summary(view.tasks);
            if !s.is_empty() {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(RichText::new(s).size(12.0).color(MUTED));
                });
            }
        });
    });
    paint::rule(ui);
    // Une Area borne son contenu à sa taille de l'image précédente : la liste reçoit un
    // rectangle à sa hauteur maximale (elle se réduit ensuite à son contenu).
    let rect = egui::Rect::from_min_size(ui.cursor().min, vec2(ui.available_width(), max_h));
    ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
        ScrollArea::vertical().id_salt("code-tasks-scroll").max_height(max_h).auto_shrink([false, true]).show(ui, |ui| {
            if view.tasks.is_empty() {
                Frame::new().inner_margin(Margin::symmetric(14, 10)).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    widgets::hint(ui, "Aucune tâche en arrière-plan. Les commandes lancées en arrière-plan, les sous-agents, les moniteurs et les workflows apparaissent ici.");
                });
            }
            for (i, t) in view.tasks.iter().enumerate() {
                if i > 0 {
                    let r = ui.available_rect_before_wrap();
                    ui.painter().hline(r.left() + 14.0..=r.right() - 14.0, r.top(), Stroke::new(1.0, BORDER));
                }
                if let Some(o) = task_row(ui, t, view) {
                    out = Some(o);
                }
            }
            // Tâches planifiées.
            ui.add_space(4.0);
            paint::rule(ui);
            Frame::new().inner_margin(Margin { left: 14, right: 14, top: 10, bottom: 2 }).show(ui, |ui| {
                ui.set_width(ui.available_width());
                widgets::field_label(ui, "Tâches planifiées");
            });
            if !view.cron_enabled {
                Frame::new().inner_margin(Margin::symmetric(14, 4)).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    widgets::hint(ui, "Désactivées dans les réglages d’Hector Code : elles ne se déclenchent plus.");
                });
            }
            if view.crons.is_empty() {
                Frame::new().inner_margin(Margin { left: 14, right: 14, top: 4, bottom: 12 }).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    widgets::hint(ui, "Aucune tâche planifiée. Demandez à Hector de programmer une demande récurrente ou différée (ou utilisez /loop).");
                });
            } else {
                for c in view.crons {
                    if let Some(o) = cron_row(ui, c, view) {
                        out = Some(o);
                    }
                }
                ui.add_space(6.0);
            }
        });
    });
    out
}

/// Pictogramme carré d'une ligne (genre de tâche, fréquence).
fn glyph(ui: &mut Ui, icon: &str, active: bool) {
    let (r, _) = ui.allocate_exact_size(vec2(28.0, 28.0), Sense::hover());
    ui.painter().rect_filled(r, CornerRadius::same(RADIUS_SM), if active { ACCENT.gamma_multiply(0.3) } else { *BG_ELEV_2 });
    icons::paint_centered(ui, r.center(), 15.0, icon, if active { ON_ACCENT_SOFT } else { TEXT_DIM });
}

/// Ligne de texte tronquée, avec le texte complet en infobulle s'il est coupé.
fn line(ui: &mut Ui, text: &str, font: egui::FontId, color: impl Into<Color32>, width: f32) -> Response {
    let color: Color32 = color.into();
    let g = paint::one_line(ui, text, font, color, width);
    let elided = g.elided;
    let (rect, resp) = ui.allocate_exact_size(g.size(), Sense::hover());
    resp.widget_info(|| WidgetInfo::labeled(Role::Label, true, text));
    ui.painter().galley(rect.min, g, color);
    if elided { resp.on_hover_text(text) } else { resp }
}

/// Pastille de statut (« En cours », « Terminée »…).
pub fn status_pill(ui: &mut Ui, status: &TaskStatus) -> Response {
    let (fg, bg) = status_colors(status);
    let text = status.label();
    let g = ui.fonts_mut(|f| f.layout_no_wrap(text.to_owned(), strong(11.0), fg));
    let (rect, resp) = ui.allocate_exact_size(vec2(g.size().x + 14.0, 18.0), Sense::hover());
    resp.widget_info(|| WidgetInfo::labeled(Role::Label, true, text));
    ui.painter().rect_filled(rect, CornerRadius::same(RADIUS_XS), bg);
    ui.painter().galley(rect.center() - g.size() / 2.0, g, fg);
    resp
}

fn task_row(ui: &mut Ui, t: &BackgroundTask, view: &PanelView<'_>) -> Option<PanelOut> {
    let mut out = None;
    let width = ui.available_width();
    let running = t.is_running();
    let stopping = view.stopping.contains(&t.id);
    let title = t.title().to_owned();
    let stop_label = if stopping { "Arrêt…" } else { "Arrêter" };
    let buttons_w = paint::text_width(ui, "Détails", body(13.0)) + 20.0 + if running { paint::text_width(ui, stop_label, body(13.0)) + 20.0 + 20.0 + 6.0 } else { 0.0 };
    Frame::new().inner_margin(Margin::symmetric(14, 10)).show(ui, |ui| {
        ui.set_width(width - 28.0);
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            glyph(ui, t.kind.icon(), running);
            let text_w = (ui.available_width() - buttons_w - 10.0).max(120.0);
            ui.allocate_ui_with_layout(vec2(text_w, 0.0), Layout::top_down(Align::Min), |ui| {
                ui.spacing_mut().item_spacing.y = 4.0;
                // Lignes de texte : pas la hauteur minimale (30 px) des widgets interactifs.
                ui.spacing_mut().interact_size.y = 18.0;
                line(ui, &title, strong(13.5), TEXT, text_w);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 7.0;
                    ui.spacing_mut().interact_size.y = 18.0;
                    let pill = status_pill(ui, &t.status);
                    let room = (text_w - pill.rect.width() - 7.0).max(40.0);
                    line(ui, &task_meta(t, view.now), body(12.0), TEXT_DIM, room);
                });
                let activity = t.activity.trim();
                if running && !activity.is_empty() {
                    let a = paint::pulse(ui);
                    let g = paint::one_line(ui, &format!("› {activity}"), body(12.0), WAIT_TEXT, text_w);
                    let (rect, resp) = ui.allocate_exact_size(g.size(), Sense::hover());
                    resp.widget_info(|| WidgetInfo::labeled(Role::Status, true, activity));
                    ui.painter().galley(rect.min, g, WAIT_TEXT.gamma_multiply(a));
                }
            });
            ui.allocate_ui_with_layout(vec2(ui.available_width(), 28.0), Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                if Btn::ghost("Détails").small().show(ui).accessible_name(format!("Détails de « {title} »")).clicked() {
                    out = Some(PanelOut::Details(t.id.clone()));
                }
                if running && Btn::danger(stop_label).small().icon("stop").enabled(!stopping).show(ui).accessible_name(format!("Arrêter « {title} »")).clicked() {
                    out = Some(PanelOut::Stop(t.id.clone()));
                }
            });
        });
    });
    out
}

fn cron_row(ui: &mut Ui, c: &CronJob, view: &PanelView<'_>) -> Option<PanelOut> {
    let mut out = None;
    let width = ui.available_width();
    let title = cron_title(c);
    Frame::new().inner_margin(Margin::symmetric(14, 8)).show(ui, |ui| {
        ui.set_width(width - 28.0);
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            glyph(ui, if c.recurring { "repeat" } else { "circle-dot" }, false);
            let expr = c.cron.trim();
            let expr_w = if expr.is_empty() || c.schedule.trim().is_empty() { 0.0 } else { paint::text_width(ui, expr, mono(11.5)) + 12.0 };
            let delete_w = if view.busy { 0.0 } else { 24.0 + 6.0 };
            let text_w = (ui.available_width() - expr_w - delete_w).max(120.0);
            ui.allocate_ui_with_layout(vec2(text_w, 0.0), Layout::top_down(Align::Min), |ui| {
                ui.spacing_mut().item_spacing.y = 3.0;
                ui.spacing_mut().interact_size.y = 18.0;
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 7.0;
                    ui.spacing_mut().interact_size.y = 18.0;
                    let tag_w = if c.loop_ { paint::text_width(ui, "/loop", strong(11.0)) + 14.0 + 7.0 } else { 0.0 };
                    line(ui, &title, strong(13.5), TEXT, text_w - tag_w);
                    if c.loop_ {
                        loop_tag(ui);
                    }
                });
                let mut meta = next_run_text(c.next_run, view.now);
                if !c.recurring && !c.schedule.contains("une fois") {
                    meta.push_str(" · une seule fois");
                }
                line(ui, &meta, body(12.0), TEXT_DIM, text_w);
                let prompt = c.prompt.trim();
                if !prompt.is_empty() {
                    let first = prompt.lines().next().unwrap_or(prompt);
                    let shown = format!("« {first} »");
                    let r = line(ui, &shown, body(12.5), TEXT, text_w);
                    if first != prompt {
                        r.on_hover_text(prompt);
                    }
                }
            });
            ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                // Suppression : la commande /crons attendrait la fin d'un tour en cours.
                if !view.busy && IconBtn::new("trash", &format!("Supprimer la tâche planifiée « {title} »")).size(24.0, 14.0).danger().show(ui).clicked() {
                    out = Some(PanelOut::DeleteCron(c.id.clone()));
                }
                if expr_w > 0.0 {
                    ui.add(Label::new(RichText::new(expr).font(mono(11.5)).color(MUTED))).on_hover_text("Expression cron");
                }
            });
        });
    });
    out
}

/// Pastille « /loop » d'une tâche planifiée créée par la commande /loop.
fn loop_tag(ui: &mut Ui) {
    let g = ui.fonts_mut(|f| f.layout_no_wrap("/loop".to_owned(), strong(11.0), *TEXT_DIM));
    let (rect, resp) = ui.allocate_exact_size(vec2(g.size().x + 14.0, 18.0), Sense::hover());
    resp.widget_info(|| WidgetInfo::labeled(Role::Label, true, "Créée par /loop"));
    ui.painter().rect_filled(rect, CornerRadius::same(RADIUS_XS), BG_ELEV_2);
    ui.painter().galley(rect.center() - g.size() / 2.0, g, *TEXT_DIM);
}

// ---------------------------------------------------------------------------
// Dialogue de détail

/// Demande du dialogue de détail.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DialogOut {
    Close,
    Stop(String),
    OpenFile(String),
    /// Sous-agent : ouvrir ses échanges (fenêtre « Échanges entre agents »).
    OpenAgents(String),
}

/// Détail d'une tâche : relu à l'ouverture, toutes les 2 s tant qu'elle tourne, et
/// une dernière fois quand elle se termine (résultat final).
pub struct TaskDialog {
    pub task_id: String,
    last_load: Option<Instant>,
    was_running: Option<bool>,
}

impl TaskDialog {
    pub fn new(task_id: impl Into<String>) -> Self {
        TaskDialog { task_id: task_id.into(), last_load: None, was_running: None }
    }

    /// Faut-il (re)lire le détail maintenant ?
    pub fn wants_refresh(&mut self, running: bool) -> bool {
        let due = match self.last_load {
            None => true,
            Some(t) => running && t.elapsed() >= DETAIL_REFRESH,
        };
        let finished = self.was_running == Some(true) && !running;
        self.was_running = Some(running);
        if due || finished {
            self.last_load = Some(Instant::now());
        }
        due || finished
    }

    /// `live` : la tâche dans la liste vivante (prioritaire sur celle du détail).
    pub fn show(&mut self, ctx: &egui::Context, live: Option<&BackgroundTask>, detail: &Loadable<TaskDetail>, now: i64, stopping: bool) -> Option<DialogOut> {
        let mut out = None;
        let value = detail.value.as_ref();
        let task = live.or_else(|| value.and_then(|d| d.task.as_ref()));
        let title = task.map(|t| t.title().to_owned()).unwrap_or_else(|| self.task_id.clone());
        let result = value.and_then(|d| d.result.as_deref());
        let output = value.map(|d| d.output.as_str()).unwrap_or("");
        let running = task.is_some_and(BackgroundTask::is_running);
        let first_load = value.is_none() && detail.loading;
        let key = paint::layout_key((&self.task_id, task.is_some(), result.is_some(), output.is_empty(), detail.error.is_some(), first_load, running));
        let close = Dialog::new(("code-task", key), title.clone()).width(780.0).show(ctx, |d| {
            d.body(|ui| {
                ui.spacing_mut().item_spacing.y = 12.0;
                if let Some(t) = task {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        icons::show(ui, t.kind.icon(), 16.0, if running { ACCENT_HOVER } else { TEXT_DIM });
                        ui.label(RichText::new(t.kind.label()).font(strong(13.5)).color(TEXT));
                        ui.label(RichText::new(&t.id).font(mono(12.0)).color(MUTED));
                        status_pill(ui, &t.status);
                    });
                    info_grid(ui, t, now);
                }
                if let Some(r) = result {
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 6.0;
                        widgets::field_label(ui, "Résultat");
                        Frame::new().fill(*BG).stroke(Stroke::new(1.0, BORDER)).corner_radius(RADIUS_SM).inner_margin(Margin::symmetric(14, 10)).show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            markdown::show(ui, r, &MdStyle::compact(13.5));
                        });
                    });
                }
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 6.0;
                    ui.horizontal(|ui| {
                        widgets::field_label(ui, "Sortie récente");
                        if !output.is_empty() {
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                widgets::copy_button(ui, output, "Copier la sortie");
                            });
                        }
                    });
                    if first_load {
                        paint::empty_hint(ui, "Chargement…");
                    } else if output.is_empty() {
                        paint::empty_hint(ui, if running { "Aucune sortie pour le moment." } else { "Aucune sortie." });
                    } else {
                        Frame::new().fill(*CODE_BG).stroke(Stroke::new(1.0, BORDER)).corner_radius(RADIUS_SM).inner_margin(Margin::symmetric(12, 10)).show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ScrollArea::vertical().id_salt(("code-task-output", &self.task_id)).max_height(280.0).auto_shrink([false, true]).stick_to_bottom(true).show(ui, |ui| {
                                ui.add(Label::new(RichText::new(output.trim_end()).font(mono(12.0)).color(TEXT)).wrap().selectable(true));
                            });
                        });
                    }
                });
                if let Some(e) = &detail.error {
                    paint::error_text(ui, e);
                }
            });
            d.footer(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                if Btn::ghost("Fermer").show(ui).clicked() {
                    out = Some(DialogOut::Close);
                }
                if task.is_some_and(|t| t.kind == TaskKind::Agent) && Btn::ghost("Voir les échanges").icon("message-square").tooltip("La consigne, ce que l’agent écrit et fait, les messages et ses rapports").show(ui).clicked() {
                    out = Some(DialogOut::OpenAgents(self.task_id.clone()));
                }
                if let Some(f) = task.and_then(|t| t.output_file.clone()) {
                    if Btn::ghost("Ouvrir le fichier de sortie").icon("external-link").tooltip(&f).show(ui).clicked() {
                        out = Some(DialogOut::OpenFile(f));
                    }
                }
                if running && Btn::danger(if stopping { "Arrêt…" } else { "Arrêter" }).icon("stop").enabled(!stopping).show(ui).clicked() {
                    out = Some(DialogOut::Stop(self.task_id.clone()));
                }
            });
        });
        if close && out.is_none() {
            out = Some(DialogOut::Close);
        }
        out
    }
}

/// Caractéristiques d'une tâche, en deux colonnes.
fn info_grid(ui: &mut Ui, t: &BackgroundTask, now: i64) {
    let mut rows: Vec<(&str, String, bool)> = Vec::new();
    if let Some(c) = t.command.as_deref().filter(|c| !c.is_empty()) {
        rows.push(("Commande", c.to_owned(), true));
    }
    if !t.description.is_empty() && Some(t.description.as_str()) != t.command.as_deref() && t.name.as_deref() != Some(t.description.as_str()) {
        rows.push(("Description", t.description.clone(), false));
    }
    if let Some(sh) = t.shell.as_deref().map(shell_label).filter(|s| !s.is_empty()) {
        rows.push(("Shell", sh, false));
    }
    if let Some(s) = &t.subagent_type {
        rows.push(("Type d’agent", s.clone(), false));
    }
    if let Some(s) = t.started_at {
        rows.push(("Lancée le", fr_datetime(s, true), false));
    }
    if let Some(d) = duration_text(t, now) {
        rows.push(("Durée", d, false));
    }
    if let Some(c) = t.exit_code {
        rows.push(("Code de sortie", c.to_string(), true));
    }
    if t.steps > 0 {
        rows.push(("Étapes", plural(t.steps, "appel d’outil", "appels d’outils"), false));
    }
    if t.is_running() && !t.activity.trim().is_empty() {
        rows.push(("Activité", t.activity.trim().to_owned(), false));
    }
    if let Some(f) = &t.output_file {
        rows.push(("Fichier de sortie", f.clone(), true));
    }
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 5.0;
        for (label, value, mono_font) in rows {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 12.0;
                ui.allocate_ui_with_layout(vec2(130.0, 18.0), Layout::top_down(Align::Min), |ui| {
                    ui.set_min_width(130.0);
                    ui.label(RichText::new(label).size(12.5).color(MUTED));
                });
                let font = if mono_font { mono(12.5) } else { body(13.0) };
                let r = ui.add(Label::new(RichText::new(&value).font(font).color(TEXT)).wrap().selectable(true));
                r.widget_info(|| WidgetInfo::labeled(Role::Label, true, format!("{label} : {value}")));
            });
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task(kind: TaskKind, status: TaskStatus) -> BackgroundTask {
        BackgroundTask { id: "shell_3".into(), kind, status, description: "npm run dev".into(), started_at: Some(1_000), ..Default::default() }
    }

    #[test]
    fn labels_and_meta() {
        assert_eq!(button_label(0), "Tâches en arrière-plan");
        assert_eq!(button_label(2), "Tâches en arrière-plan : 2 en cours");
        let mut t = task(TaskKind::Shell, TaskStatus::Running);
        t.shell = Some("powershell".into());
        assert_eq!(task_meta(&t, 126_000), "Commande · PowerShell · 2 min 05 s");
        t.status = TaskStatus::Failed;
        t.exit_code = Some(1);
        t.finished_at = Some(4_200);
        assert_eq!(task_meta(&t, 999_999), "Commande · PowerShell · code 1 · 3,2 s");
        t.status = TaskStatus::Completed;
        t.exit_code = Some(0);
        assert!(!task_meta(&t, 0).contains("code"), "code 0 d'une commande réussie : rien à dire");
        let a = BackgroundTask { kind: TaskKind::Agent, subagent_type: Some("Explore".into()), steps: 12, started_at: None, ..task(TaskKind::Agent, TaskStatus::Running) };
        assert_eq!(task_meta(&a, 0), "Agent · Explore · 12 étapes");
        assert_eq!(shell_label("bash"), "Bash");
    }

    #[test]
    fn summaries_and_schedules() {
        let list = vec![task(TaskKind::Shell, TaskStatus::Running), task(TaskKind::Agent, TaskStatus::Completed)];
        assert_eq!(summary(&list), "1 en cours · 2 au total");
        assert_eq!(summary(&list[1..]), "1 tâche");
        assert_eq!(summary(&[]), "");
        let now = 10_000_000;
        assert_eq!(next_run_text(None, now), "Prochaine exécution inconnue");
        assert_eq!(next_run_text(Some(now - 5), now), "Exécution imminente");
        assert_eq!(next_run_text(Some(now + 20_000), now), "Prochaine exécution dans moins d’une minute");
        assert_eq!(next_run_text(Some(now + 3 * 60_000 + 10_000), now), "Prochaine exécution dans 3 min");
        assert_eq!(next_run_text(Some(now + 2 * 3_600_000), now), "Prochaine exécution dans 2 h");
        assert_eq!(next_run_text(Some(now + 2 * 3_600_000 + 5 * 60_000), now), "Prochaine exécution dans 2 h 05");
        assert!(next_run_text(Some(now + 3 * 86_400_000), now).starts_with("Prochaine exécution le "));
        let c = CronJob { schedule: "toutes les 5 minutes".into(), cron: "*/5 * * * *".into(), ..Default::default() };
        assert_eq!(cron_title(&c), "Toutes les 5 minutes");
        assert_eq!(cron_title(&CronJob { schedule: String::new(), ..c }), "*/5 * * * *");
        assert_eq!(cron_title(&CronJob::default()), "Tâche planifiée");
    }

    #[test]
    fn detail_refresh_policy() {
        let mut d = TaskDialog::new("shell_1");
        assert!(d.wants_refresh(true), "ouverture");
        assert!(!d.wants_refresh(true), "pas avant 2 s");
        assert!(d.wants_refresh(false), "fin de la tâche : dernière relecture (résultat)");
        assert!(!d.wants_refresh(false), "terminée : plus de relecture");
        let mut done = TaskDialog::new("agent_1");
        assert!(done.wants_refresh(false));
        assert!(!done.wants_refresh(false));
    }
}
