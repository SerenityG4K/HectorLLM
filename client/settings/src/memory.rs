//! Espace mémoire (`MemoryModal.jsx`) : le document MEMORY.md en lecture seule, les
//! fichiers mémoire, le journal des modifications (annulables) et un mini-chat avec
//! l'agent mémoire (flux SSE `POST /api/memory/agent`). L'utilisateur ne modifie pas le
//! document lui-même : il soumet des demandes à l'agent, qui seul y écrit. « Importer une
//! mémoire… » remplace le mini-chat par l'import d'une autre mémoire (`memory_import.rs`).

use egui::{Align, CornerRadius, Frame, Key, Label, Layout, Margin, Modifiers, RichText, ScrollArea, Stroke, TextEdit, Ui, pos2, vec2};
use hector_core::api::{Flow, StreamOptions, enc};
use hector_core::markdown::{self, MdStyle};
use hector_core::task::{self, Inbox, Task};
use hector_core::theme::*;
use hector_core::widgets::{self, Btn, Dialog};
use hector_core::{ApiError, JsonExt, Shared, icons, util};
use serde_json::{Value, json};

use crate::memory_import::MemoryImport;
use crate::ui;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Role {
    User,
    Agent,
}

#[derive(Clone, Debug)]
struct Msg {
    role: Role,
    content: String,
    steps: Vec<(String, String)>,
    pending: bool,
    error: Option<String>,
}

/// Événements du flux de l'agent mémoire.
#[derive(Debug)]
enum AgentMsg {
    Step(String, String),
    Memory(String),
    Message(String),
    Done,
    Error(String),
}

/// Le document ne contient que son gabarit : titre (« # Memory » côté serveur,
/// « # Mémoire » autrefois) et mention en italique « aucun souvenir ».
pub fn doc_empty(content: &str) -> bool {
    let mut rest = content.trim();
    if let Some(first) = rest.lines().next() {
        let title = first.trim_start_matches('#').trim().to_lowercase();
        if first.starts_with('#') && matches!(title.as_str(), "mémoire" | "memoire" | "memory") {
            rest = rest[first.len()..].trim();
        }
    }
    let lower = rest.to_lowercase();
    if lower.starts_with("_aucun souvenir") || lower.starts_with("_no memories") {
        if let Some(end) = rest[1..].find('_') {
            rest = rest[end + 2..].trim();
        }
    }
    rest.is_empty()
}

/// Libellé lisible d'une opération de mémoire (journal).
pub fn op_label(op: &Value) -> String {
    let section = op.str_of("section");
    match op.str_of("type") {
        "file" => {
            let kind = if op.get("after").is_none_or(Value::is_null) {
                "Suppression"
            } else if op.get("before").is_none_or(Value::is_null) {
                "Création"
            } else {
                "Modification"
            };
            format!("{kind} · {}", op.str_of("path"))
        }
        "add" => format!("+ [{section}] {}", op.str_of("fact")),
        "remove" => format!("− [{section}] {}", op.str_of("removed")),
        "update" => format!("~ [{section}] {} → {}", op.str_of("removed"), op.str_of("fact")),
        _ => op.to_string(),
    }
}

/// Historique transmis à l'agent : messages finalisés, puis la nouvelle demande.
fn history(messages: &[Msg], text: &str) -> Value {
    let mut out: Vec<Value> = messages
        .iter()
        .filter(|m| !m.content.is_empty() && m.error.is_none())
        .map(|m| json!({ "role": if m.role == Role::Agent { "assistant" } else { "user" }, "content": m.content }))
        .collect();
    out.push(json!({ "role": "user", "content": text }));
    Value::Array(out)
}

fn step_icon(tool: &str) -> &'static str {
    match tool {
        "browse_conversations" | "search_conversations" => "search",
        "add_fact" => "plus",
        "update_fact" => "pencil",
        "remove_fact" => "trash",
        _ => "check",
    }
}

fn fmt_date(ms: i64) -> String {
    if ms <= 0 { String::new() } else { format!("{}, {}", util::short_date(ms), util::clock(ms)) }
}

type LogResult = (Option<Vec<Value>>, Option<Vec<Value>>);

pub struct MemoryModal {
    provider_id: Option<String>,
    model: Option<String>,
    content: String,
    loading: bool,
    load_task: Option<Task<Result<Value, ApiError>>>,
    log: Vec<Value>,
    files: Vec<Value>,
    log_task: Option<Task<LogResult>>,
    files_open: bool,
    selected_file: Option<Value>,
    file_error: Option<String>,
    file_task: Option<Task<Result<Value, ApiError>>>,
    undo_task: Option<Task<Result<Value, ApiError>>>,
    messages: Vec<Msg>,
    input: String,
    busy: bool,
    inbox: Inbox<AgentMsg>,
    /// Import d'une autre mémoire (colonne de droite à la place de l'agent).
    import: Option<MemoryImport>,
}

impl MemoryModal {
    pub fn new(shared: &Shared) -> Self {
        let (provider_id, model) = shared.active_model();
        let api = shared.api.clone();
        let load_task = Some(Task::spawn(&shared.ctx, move || api.get("/api/memory")));
        let mut m = MemoryModal {
            provider_id,
            model,
            content: String::new(),
            loading: true,
            load_task,
            log: Vec::new(),
            files: Vec::new(),
            log_task: None,
            files_open: false,
            selected_file: None,
            file_error: None,
            file_task: None,
            undo_task: None,
            messages: Vec::new(),
            input: String::new(),
            busy: false,
            inbox: Inbox::new(&shared.ctx),
            import: None,
        };
        m.load_log(shared);
        m
    }

    fn load_log(&mut self, shared: &Shared) {
        let api = shared.api.clone();
        self.log_task = Some(Task::spawn(&shared.ctx, move || {
            let log = api.get("/api/memory/log").ok().map(|v| v.arr_of("entries").to_vec());
            let files = if log.is_some() { api.get("/api/memory/files").ok().map(|v| v.arr_of("files").to_vec()) } else { None };
            (log, files)
        }));
    }

    fn submit(&mut self, shared: &Shared) {
        let text = self.input.trim().to_owned();
        if text.is_empty() || self.busy {
            return;
        }
        let (Some(pid), Some(model)) = (self.provider_id.clone(), self.model.clone()) else { return };
        let body = json!({ "providerId": pid, "model": model, "messages": history(&self.messages, &text) });
        self.messages.push(Msg { role: Role::User, content: text, steps: Vec::new(), pending: false, error: None });
        self.messages.push(Msg { role: Role::Agent, content: String::new(), steps: Vec::new(), pending: true, error: None });
        self.input.clear();
        self.busy = true;
        let api = shared.api.clone();
        // Comme l'interface d'origine, le flux n'est pas interrompu si la fenêtre se
        // ferme : l'agent termine son travail côté serveur.
        self.inbox.sender().spawn(move |out| {
            let mut finished = false;
            let res = api.stream("POST", "/api/memory/agent", Some(&body), &StreamOptions::default(), |ev| {
                let data = ev.json();
                match ev.event.as_str() {
                    "step" => {
                        out.send(AgentMsg::Step(data.str_of("tool").to_owned(), data.str_of("summary").to_owned()));
                    }
                    "memory" => {
                        out.send(AgentMsg::Memory(data.str_of("content").to_owned()));
                    }
                    "message" => {
                        out.send(AgentMsg::Message(data.str_of("text").to_owned()));
                    }
                    "done" => {
                        finished = true;
                        out.send(AgentMsg::Done);
                        return Flow::Stop;
                    }
                    "error" => {
                        finished = true;
                        out.send(AgentMsg::Error(data.opt_str("message").unwrap_or("Erreur inconnue").to_owned()));
                        return Flow::Stop;
                    }
                    _ => {}
                }
                Flow::Continue
            });
            match res {
                Err(e) if !finished => {
                    out.send(AgentMsg::Error(e.message));
                }
                _ if !finished => {
                    out.send(AgentMsg::Done);
                }
                _ => {}
            }
        });
    }

    fn poll(&mut self, shared: &Shared) {
        if let Some(res) = task::poll(&mut self.load_task) {
            if let Ok(v) = res {
                self.content = v.str_of("content").to_owned();
            }
            self.loading = false;
        }
        if let Some((log, files)) = task::poll(&mut self.log_task) {
            if let Some(l) = log {
                self.log = l;
            }
            if let Some(f) = files {
                self.files = f;
            }
        }
        if let Some(res) = task::poll(&mut self.file_task) {
            match res {
                Ok(v) => {
                    self.selected_file = Some(v);
                    self.file_error = None;
                }
                Err(e) => self.file_error = Some(e.message),
            }
        }
        if let Some(res) = task::poll(&mut self.undo_task) {
            if let Ok(v) = res {
                if let Some(c) = v.get("content").and_then(Value::as_str) {
                    self.content = c.to_owned();
                }
                self.load_log(shared);
            }
        }
        let mut reload_log = false;
        for m in self.inbox.drain() {
            let agent = self.messages.iter_mut().rev().find(|x| x.role == Role::Agent);
            match m {
                AgentMsg::Step(tool, summary) => {
                    if let Some(a) = agent {
                        a.steps.push((tool, summary));
                    }
                }
                AgentMsg::Memory(c) => self.content = c,
                AgentMsg::Message(t) => {
                    if let Some(a) = agent {
                        a.content = t;
                    }
                }
                AgentMsg::Done => {
                    if let Some(a) = agent {
                        a.pending = false;
                    }
                    self.busy = false;
                    // Les écritures demandées créent des entrées de journal.
                    reload_log = true;
                }
                AgentMsg::Error(e) => {
                    if let Some(a) = agent {
                        a.pending = false;
                        a.error = Some(e);
                    }
                    self.busy = false;
                }
            }
        }
        if reload_log {
            self.load_log(shared);
        }
    }

    /// Dessine la fenêtre ; renvoie faux quand elle se ferme.
    pub fn show(&mut self, ctx: &egui::Context, shared: &Shared) -> bool {
        self.poll(shared);
        let screen = ctx.content_rect();
        let height = (screen.height() * 0.6).min(520.0).max(260.0);
        let mut close = false;
        let closed = Dialog::new("memory-modal", "Mémoire").width(920.0).show(ctx, |d| {
            d.raw(|ui, _max| {
                Frame::new().inner_margin(Margin::same(18)).show(ui, |ui| {
                    let w = ui.available_width();
                    let col = (w - 16.0) / 2.0;
                    ui.horizontal_top(|ui| {
                        ui.spacing_mut().item_spacing.x = 16.0;
                        ui.allocate_ui_with_layout(vec2(col, height), Layout::top_down(Align::Min), |ui| {
                            ui.set_min_size(vec2(col, height));
                            ui.set_max_height(height);
                            self.doc_pane(ui, shared, height);
                        });
                        ui.allocate_ui_with_layout(vec2(col, height), Layout::top_down(Align::Min), |ui| {
                            ui.set_min_size(vec2(col, height));
                            ui.set_max_height(height);
                            if let Some(imp) = self.import.as_mut() {
                                let out = imp.show(ui, shared, self.provider_id.as_deref(), self.model.as_deref(), height);
                                if let Some(c) = out.memory {
                                    self.content = c;
                                }
                                if out.finished {
                                    self.load_log(shared);
                                }
                                if out.back {
                                    self.import = None;
                                }
                            } else {
                                self.agent_pane(ui, shared, height);
                            }
                        });
                    });
                });
            });
            d.footer(|ui| {
                if Btn::primary("Fermer").show(ui).clicked() {
                    close = true;
                }
                if self.import.is_none() && Btn::new("Importer une mémoire…").icon("download").enabled(!self.busy).show(ui).clicked() {
                    self.import = Some(MemoryImport::new(shared));
                }
            });
        });
        !(closed || close)
    }

    fn pane_title(ui: &mut Ui, icon: Option<&str>, text: &str) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            if let Some(i) = icon {
                icons::show(ui, i, 15.0, TEXT_DIM);
            }
            ui.label(RichText::new(text).font(strong(13.0)).color(TEXT_DIM));
        });
    }

    fn doc_pane(&mut self, ui: &mut Ui, shared: &Shared, height: f32) {
        ui.spacing_mut().item_spacing.y = 8.0;
        Self::pane_title(ui, Some("sparkles"), "Document · MEMORY.md");
        let lower = (height * 0.38).max(90.0);
        let doc_h = (height - 24.0 - 8.0 - 34.0 - lower - 16.0).max(80.0);
        Frame::new().fill(*BG_ELEV).stroke(Stroke::new(1.0, BORDER)).corner_radius(RADIUS).inner_margin(Margin::symmetric(16, 12)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ScrollArea::vertical().id_salt("memory-doc").max_height(doc_h - 24.0).min_scrolled_height(doc_h - 24.0).auto_shrink([false, false]).show(ui, |ui| {
                if self.loading {
                    ui.label(RichText::new("Chargement…").size(14.0).color(MUTED));
                } else if doc_empty(&self.content) {
                    ui.vertical_centered(|ui| {
                        ui.add_space(28.0);
                        ui.add(Label::new(RichText::new("La mémoire est vide. Demandez à l’agent d’y ajouter des informations.").size(13.0).color(MUTED)).wrap());
                    });
                } else {
                    markdown::show(ui, &self.content, &MdStyle::compact(14.0));
                }
            });
        });
        ui.add(Label::new(RichText::new("Vous ne modifiez pas ce document directement : l’agent s’en charge selon vos demandes.").size(12.5).color(TEXT_DIM)).wrap());
        ScrollArea::vertical().id_salt("memory-lower").max_height(lower).auto_shrink([false, true]).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 8.0;
            self.files_section(ui, shared);
            ui.add_space(4.0);
            ui.label(RichText::new("Journal des modifications").font(strong(13.0)).color(TEXT_DIM));
            if self.log.is_empty() {
                ui.label(RichText::new("Aucune modification pour l’instant.").size(13.0).color(MUTED));
            } else {
                let entries: Vec<Value> = self.log.iter().rev().cloned().collect();
                for e in &entries {
                    self.journal_entry(ui, e, shared);
                }
            }
        });
    }

    fn files_section(&mut self, ui: &mut Ui, shared: &Shared) {
        let title = format!("Tous les fichiers mémoire ({})", self.files.len());
        ui::disclosure(ui, &mut self.files_open, &title);
        if !self.files_open {
            return;
        }
        let files = self.files.clone();
        for f in &files {
            let size = f.f64_of("size").unwrap_or(0.0);
            let label = format!("{} · {} Ko · {}", f.str_of("path"), (size / 1024.0).ceil() as i64, fmt_date(f.i64_of("modifiedAt").unwrap_or(0)));
            if Btn::ghost(&label).small().show(ui).clicked() {
                let api = shared.api.clone();
                let path = format!("/api/memory/file?path={}", enc(f.str_of("path")));
                self.file_task = Some(Task::spawn(&shared.ctx, move || api.get(&path)));
            }
        }
        if let Some(e) = self.file_error.clone() {
            ui::error_line(ui, &e, 13.0);
        }
        if let Some(sel) = &self.selected_file {
            ui.label(RichText::new(sel.str_of("path")).font(strong(13.0)).color(TEXT));
            let content = sel.get("content").and_then(Value::as_str).unwrap_or("Fichier supprimé.");
            Frame::new().fill(*CODE_BG).stroke(Stroke::new(1.0, BORDER)).corner_radius(RADIUS_SM).inner_margin(Margin::same(10)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.add(Label::new(RichText::new(content).font(mono(12.0)).color(TEXT)).wrap().selectable(true));
            });
        }
    }

    fn journal_entry(&mut self, ui: &mut Ui, e: &Value, shared: &Shared) {
        let undone = e.bool_of("undone");
        let source = e.str_of("source");
        let auto = source == "auto";
        Frame::new().fill(*BG_ELEV).stroke(Stroke::new(1.0, BORDER)).corner_radius(10).inner_margin(Margin::symmetric(10, 8)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            if undone {
                ui.multiply_opacity(0.5);
            }
            ui.spacing_mut().item_spacing.y = 6.0;
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let (fg, bg) = if auto || source == "import" { (TEXT_DIM, BG_ELEV_2) } else { (ON_ACCENT, ACCENT) };
                ui::pill(ui, if auto { "AUTO" } else if source == "import" { "IMPORT" } else { "VOUS" }, *fg, *bg, *bg);
                let date = fmt_date(e.i64_of("at").unwrap_or(0));
                let right_w = if undone { 50.0 } else { 80.0 } + date.len() as f32 * 6.0;
                let context = e.opt_str("context").unwrap_or("—");
                let w = (ui.available_width() - right_w).max(40.0);
                widgets::truncated_label(ui, context, body(12.0), TEXT_DIM, w);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if undone {
                        ui.label(RichText::new("Annulé").size(12.5).color(TEXT_DIM));
                    } else if Btn::ghost("Annuler").small().show(ui).clicked() {
                        let api = shared.api.clone();
                        let path = format!("/api/memory/log/{}/undo", enc(e.str_of("id")));
                        self.undo_task = Some(Task::spawn(&shared.ctx, move || api.post(&path, &json!({}))));
                    }
                    ui.label(RichText::new(&date).size(12.5).color(TEXT_DIM));
                });
            });
            for op in e.arr_of("ops") {
                let color = match op.str_of("type") {
                    "add" => OK_TEXT,
                    "remove" => DANGER,
                    "update" => WARN_TEXT,
                    _ => TEXT_DIM,
                };
                ui.add(Label::new(RichText::new(op_label(op)).size(12.0).color(color)).wrap());
            }
        });
    }

    fn agent_pane(&mut self, ui: &mut Ui, shared: &Shared, height: f32) {
        ui.spacing_mut().item_spacing.y = 8.0;
        Self::pane_title(ui, None, "Demander à l’agent mémoire");
        let composer_h = 52.0;
        let chat_h = (height - 24.0 - 8.0 - composer_h - 8.0).max(80.0);
        let width = ui.available_width();
        ScrollArea::vertical().id_salt("memory-chat").max_height(chat_h).min_scrolled_height(chat_h).stick_to_bottom(true).auto_shrink([false, false]).show(ui, |ui| {
            ui.set_width(width - 4.0);
            ui.spacing_mut().item_spacing.y = 10.0;
            if self.messages.is_empty() {
                ui.add(
                    Label::new(
                        RichText::new("Exemples : « Retiens que je préfère des réponses concises », « Cherche dans mes discussions ce que j’ai dit sur mon projet et ajoute-le ».")
                            .size(12.5)
                            .color(TEXT_DIM),
                    )
                    .wrap(),
                );
            }
            for m in &self.messages {
                match m.role {
                    Role::User => user_bubble(ui, &m.content, width - 4.0),
                    Role::Agent => agent_message(ui, m),
                }
            }
        });
        if self.model.is_none() || self.provider_id.is_none() {
            ui::error_line(ui, "Choisissez un fournisseur et un modèle actifs (Réglages) pour utiliser l’agent.", 13.5);
            return;
        }
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let id = ui.make_persistent_id("memory-input");
            // Entrée envoie, Maj+Entrée passe à la ligne.
            let focused = ui.memory(|m| m.has_focus(id));
            let enter = focused && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter));
            let w = ui.available_width() - 48.0;
            Frame::new().fill(*BG_ELEV_2).stroke(Stroke::new(1.0, BORDER)).corner_radius(RADIUS_SM).inner_margin(Margin::symmetric(10, 8)).show(ui, |ui| {
                let resp = ui.add_enabled(
                    !self.busy,
                    TextEdit::multiline(&mut self.input)
                        .id(id)
                        .font(body(13.5))
                        .text_color(*TEXT)
                        .hint_text(RichText::new("Que dois-je retenir, chercher ou corriger ?").color(MUTED))
                        .desired_rows(2)
                        .frame(Frame::NONE)
                        .desired_width(w - 22.0),
                );
                resp.accessible_name("Demande à l’agent mémoire");
            });
            ui.vertical(|ui| {
                ui.add_space(4.0);
                let can = !self.busy && !self.input.trim().is_empty();
                if send_button(ui, can).clicked() {
                    self.submit(shared);
                }
            });
            if enter {
                self.submit(shared);
            }
        });
    }
}

fn user_bubble(ui: &mut Ui, text: &str, width: f32) {
    ui.with_layout(Layout::top_down(Align::Max), |ui| {
        let max = width * 0.85;
        let galley_w = ui.fonts_mut(|f| f.layout(text.to_owned(), body(14.0), *ON_USER_BUBBLE, max - 24.0).size().x);
        Frame::new().fill(*USER_BUBBLE).corner_radius(RADIUS).inner_margin(Margin::symmetric(12, 8)).show(ui, |ui| {
            ui.set_max_width(galley_w + 1.0);
            ui.add(Label::new(RichText::new(text).size(14.0).color(ON_USER_BUBBLE)).wrap().selectable(true));
        });
    });
}

fn agent_message(ui: &mut Ui, m: &Msg) {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 6.0;
        if !m.steps.is_empty() {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                for (tool, summary) in &m.steps {
                    step_chip(ui, step_icon(tool), summary);
                }
            });
        }
        if let Some(e) = &m.error {
            ui::error_line(ui, e, 13.5);
        } else if !m.content.is_empty() {
            markdown::show(ui, &m.content, &MdStyle::compact(14.0));
        } else if m.pending {
            typing(ui);
        }
    });
}

fn step_chip(ui: &mut Ui, icon: &str, text: &str) {
    Frame::new().fill(*BG).stroke(Stroke::new(1.0, BORDER)).corner_radius(255).inner_margin(Margin::symmetric(8, 3)).show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 5.0;
            icons::show(ui, icon, 13.0, TEXT_DIM);
            ui.label(RichText::new(text).size(11.5).color(TEXT_DIM));
        });
    });
}

/// Trois points qui rebondissent (`.typing`).
fn typing(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(vec2(34.0, 27.0), egui::Sense::hover());
    let t = ui.input(|i| i.time) as f32;
    for k in 0..3 {
        let phase = ((t - k as f32 * 0.15) / 1.2).rem_euclid(1.0);
        let lift = if phase < 0.3 { (phase / 0.3 * std::f32::consts::PI).sin() * 5.0 } else { 0.0 };
        let c = pos2(rect.left() + 3.5 + k as f32 * 11.0, rect.center().y - lift);
        ui.painter().circle_filled(c, 3.5, MUTED);
    }
    ui.ctx().request_repaint_after(std::time::Duration::from_millis(33));
}

/// Bouton d'envoi carré (`.btn.btn-primary.btn-icon`).
fn send_button(ui: &mut Ui, enabled: bool) -> egui::Response {
    let sense = if enabled { egui::Sense::click() } else { egui::Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(vec2(40.0, 40.0), sense);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, "Envoyer"));
    let resp = if enabled { resp.on_hover_cursor(egui::CursorIcon::PointingHand) } else { resp };
    let fill = if enabled && resp.hovered() { ACCENT_HOVER } else { ACCENT };
    let alpha = if enabled { 1.0 } else { 0.45 };
    ui.painter().rect_filled(rect, CornerRadius::same(RADIUS_SM), fill.gamma_multiply(alpha));
    icons::paint_centered(ui, rect.center(), 16.0, "send", ON_ACCENT.gamma_multiply(alpha));
    widgets::focus_ring(ui, &resp, RADIUS_SM);
    resp
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_document_is_detected() {
        assert!(doc_empty(""));
        assert!(doc_empty("# Mémoire\n\n_Aucun souvenir pour le moment._\n"));
        assert!(doc_empty("# Memoire"));
        assert!(doc_empty("# Memory

_No memories yet._
"));
        assert!(!doc_empty("# Memory

## Preferences
- Concise answers."));
        assert!(!doc_empty("# Mémoire\n\n## Préférences\n- Réponses concises"));
    }

    #[test]
    fn journal_operations_are_readable() {
        assert_eq!(op_label(&json!({"type": "add", "section": "Profil", "fact": "Aime le thé"})), "+ [Profil] Aime le thé");
        assert_eq!(op_label(&json!({"type": "remove", "section": "Profil", "removed": "x"})), "− [Profil] x");
        assert_eq!(op_label(&json!({"type": "update", "section": "P", "removed": "a", "fact": "b"})), "~ [P] a → b");
        assert_eq!(op_label(&json!({"type": "file", "path": "notes.md", "before": null, "after": "x"})), "Création · notes.md");
        assert_eq!(op_label(&json!({"type": "file", "path": "notes.md", "before": "x", "after": null})), "Suppression · notes.md");
    }

    #[test]
    fn history_keeps_finished_messages() {
        let msgs = vec![
            Msg { role: Role::User, content: "a".into(), steps: vec![], pending: false, error: None },
            Msg { role: Role::Agent, content: "b".into(), steps: vec![], pending: false, error: None },
            Msg { role: Role::Agent, content: "".into(), steps: vec![], pending: false, error: Some("x".into()) },
        ];
        let h = history(&msgs, "c");
        assert_eq!(h, json!([{"role": "user", "content": "a"}, {"role": "assistant", "content": "b"}, {"role": "user", "content": "c"}]));
        assert_eq!(step_icon("add_fact"), "plus");
    }
}
