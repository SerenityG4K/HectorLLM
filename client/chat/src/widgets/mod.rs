//! Widgets structurés produits par les outils du chat (`ChatWidget.jsx`) :
//! graphique, quiz, recette, étapes et minuteurs, traduction, approches,
//! comparatif, produits, liens, lieux, carte, itinéraire, brouillons, question à
//! choix, recherche approfondie et widget HTML isolé.

pub mod chart;
pub mod map;
pub mod parts;

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::time::{Duration, Instant};

use egui::{Align, CursorIcon, DragValue, Frame, Id, Layout, Margin, Response, RichText, Role, ScrollArea, Sense, Stroke, Ui, WidgetInfo, pos2, vec2};
use hector_core::api::enc;
use hector_core::theme::*;
use hector_core::widgets::{Btn, focus_ring};
use hector_core::{Api, JsonExt, Task, icons, task};
use serde_json::{Value, json};

use crate::action::Action;
use crate::images::ImageCache;
use crate::paint;
use parts::{Cell, INNER, LINK};

/// Contexte d'un widget : discussion, message, état durable, actions à émettre.
pub struct Cx<'a> {
    pub api: &'a Api,
    pub host: &'a mut Host,
    pub actions: &'a mut Vec<Action>,
    pub conversation_id: &'a str,
    pub message_id: &'a str,
    /// Réponse en cours, discussion clôturée ou aucun modèle : envoi impossible.
    pub disabled: bool,
}

/// État durable des widgets (tâches réseau, images), possédé par le mode Chat.
#[derive(Default)]
pub struct Host {
    pub images: ImageCache,
    asks: HashMap<String, Ask>,
    research: HashMap<String, Research>,
    /// Demandes d'accord des outils de connecteurs (`POST /api/tools/approve`), par appel.
    pub approvals: HashMap<String, Approval>,
    /// Pages de connexion d'un compte déjà ouvertes d'elles-mêmes (statut `signin`), par appel.
    pub signins_opened: std::collections::HashSet<String>,
}

/// Réponse à une demande d'accord : décision envoyée, envoi en cours, erreur.
#[derive(Default)]
pub struct Approval {
    pub sent: Option<String>,
    pub pending: Option<(String, Task<Result<(), String>>)>,
    pub error: Option<String>,
}

#[derive(Default)]
struct Ask {
    draft: String,
    answer: Option<String>,
    error: Option<String>,
    pending: Option<(String, Task<Result<String, String>>)>,
}

#[derive(Default)]
struct Research {
    job: Option<Value>,
    error: Option<String>,
    checked: bool,
    check: Option<Task<Result<Option<Value>, String>>>,
    next_check: Option<Instant>,
    start: Option<Task<Result<Value, String>>>,
    cancel: Option<Task<Result<(), String>>>,
}

/// Bouton « détails » repliable (CSS `summary`).
pub fn summary(ui: &mut Ui, label: &str, open: bool) -> Response {
    let galley = paint::one_line(ui, label, body(13.0), TEXT_DIM, ui.available_width() - 20.0);
    let (rect, resp) = ui.allocate_exact_size(vec2(galley.size().x + 20.0, galley.size().y + 16.0), Sense::click());
    resp.widget_info(|| WidgetInfo::selected(Role::Button, true, open, label));
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    let color = hector_core::motion::mix(TEXT_DIM, TEXT, hector_core::motion::hover(ui.ctx(), resp.id, resp.hovered()));
    icons::chevron(ui, resp.id, pos2(rect.left() + 6.0, rect.center().y), 12.0, open, false, color);
    paint::galley_left_center(ui, rect.left() + 18.0, rect.center().y, galley, color);
    focus_ring(ui, &resp, RADIUS_XS);
    resp
}

/// Carte d'un widget (CSS `.chat-widget`), titre compris.
pub fn section(ui: &mut Ui, title: &str, add: impl FnOnce(&mut Ui)) {
    ui.add_space(12.0);
    let width = ui.available_width();
    Frame::new().fill(*BG_ELEV).stroke(Stroke::new(1.0, BORDER)).corner_radius(RADIUS_LG).inner_margin(Margin::same(20)).show(ui, |ui| {
        ui.set_width(width - 42.0);
        ui.spacing_mut().item_spacing.y = 8.0;
        if !title.is_empty() {
            ui.add(egui::Label::new(RichText::new(title).font(strong(17.0)).color(TEXT)).wrap());
            ui.add_space(8.0);
        }
        add(ui);
    });
    ui.add_space(18.0);
}

/// Dessine un widget ; `event` est l'événement d'outil qui l'a produit.
pub fn show(ui: &mut Ui, data: &Value, event: &Value, cx: &mut Cx<'_>) {
    let kind = data.str_of("type");
    let known = ["chart", "quiz", "recipe", "steps", "translation", "options", "comparison", "featured", "products", "links", "places", "map", "itinerary", "messages", "ask", "research", "html"];
    if !known.contains(&kind) {
        return;
    }
    let title = data.opt_str("title").or_else(|| data.opt_str("question")).unwrap_or("").to_owned();
    let id = Id::unique(("chat-widget", cx.message_id, event.str_of("id"), kind));
    section(ui, &title, |ui| match kind {
        "chart" => chart::show(ui, data, id),
        "quiz" => quiz(ui, data, id),
        "recipe" => recipe(ui, data, id),
        "steps" => steps(ui, data.arr_of("steps"), id),
        "translation" => translation(ui, data, id),
        "options" => options(ui, data),
        "comparison" => comparison(ui, data),
        "featured" => {
            product(ui, data.get("product").unwrap_or(&Value::Null));
            parts::para(ui, data.str_of("reason"), TEXT);
        }
        "products" => {
            let list = data.arr_of("products");
            if !list.is_empty() {
                let i = index(ui, id, list.len());
                product(ui, &list[i]);
                let n = parts::pager(ui, i, list.len());
                set_index(ui, id, n);
            }
        }
        "links" => links(ui, data),
        "places" => places(ui, data.arr_of("places")),
        "map" => {
            map::show(ui, data);
            if !data.arr_of("route").is_empty() {
                parts::small(ui, "Tracé fourni · consultez un service de navigation pour les indications routières.", MUTED);
            }
            ui.add_space(6.0);
            places(ui, data.arr_of("places"));
        }
        "itinerary" => itinerary(ui, data, id),
        "messages" => drafts(ui, data, id),
        "ask" => ask(ui, data, event, cx),
        "research" => research(ui, data, event, cx),
        "html" => html(ui, data, id),
        _ => {}
    });
}

fn index(ui: &Ui, id: Id, len: usize) -> usize {
    ui.data(|d| d.get_temp::<usize>(id.with("index")).unwrap_or(0)).min(len.saturating_sub(1))
}

fn set_index(ui: &Ui, id: Id, i: usize) {
    ui.data_mut(|d| d.insert_temp(id.with("index"), i));
}

// --- Quiz ----------------------------------------------------------------------------

#[derive(Clone, Default)]
struct QuizState {
    answers: HashMap<usize, usize>,
    cards: bool,
    flipped: bool,
}

fn quiz(ui: &mut Ui, data: &Value, id: Id) {
    let questions = data.arr_of("questions");
    if questions.is_empty() {
        return;
    }
    let i = index(ui, id, questions.len());
    let mut st: QuizState = ui.data(|d| d.get_temp(id.with("quiz")).unwrap_or_default());
    let q = &questions[i];
    let choices: Vec<&str> = q.arr_of("choices").iter().filter_map(Value::as_str).collect();
    let correct = q.i64_of("correct_index").unwrap_or(0).max(0) as usize;
    let right = choices.get(correct).copied().unwrap_or("");
    if Btn::ghost(if st.cards { "Mode QCM" } else { "Mode flashcards" }).small().show(ui).clicked() {
        st.cards = !st.cards;
        st.flipped = false;
    }
    ui.add_space(4.0);
    parts::strong_text(ui, q.str_of("question"));
    if st.cards {
        let text = if st.flipped { format!("{right} — {}", q.str_of("explanation")) } else { "Afficher la réponse".to_owned() };
        if parts::choice(ui, &text, false, true, true, 120.0).clicked() {
            st.flipped = !st.flipped;
        }
    } else {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
            for (k, c) in choices.iter().enumerate() {
                if parts::choice(ui, c, st.answers.get(&i) == Some(&k), true, false, 0.0).clicked() {
                    st.answers.insert(i, k);
                }
            }
        });
        if let Some(a) = st.answers.get(&i) {
            let verdict = if *a == correct { "Bonne réponse.".to_owned() } else { format!("Réponse attendue : {right}.") };
            let r = parts::para(ui, &format!("{verdict} {}", q.str_of("explanation")), TEXT);
            r.widget_info(|| WidgetInfo::labeled(Role::Status, true, &verdict));
        }
    }
    let n = parts::pager(ui, i, questions.len());
    if n != i {
        set_index(ui, id, n);
        st.flipped = false;
    }
    ui.data_mut(|d| d.insert_temp(id.with("quiz"), st));
}

// --- Recette, étapes, minuteur -------------------------------------------------------

fn recipe(ui: &mut Ui, data: &Value, id: Id) {
    let base = data.f64_of("servings").filter(|s| *s > 0.0).unwrap_or(1.0);
    let sid = id.with("servings");
    let mut servings: f64 = ui.data(|d| d.get_temp(sid).unwrap_or(base));
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 12.0;
        ui.label(RichText::new("Portions").size(parts::TEXT_SIZE).color(TEXT));
        let r = ui.add(DragValue::new(&mut servings).range(1.0..=100.0).speed(0.1).fixed_decimals(0));
        r.widget_info(|| WidgetInfo::labeled(Role::SpinButton, true, "Portions"));
    });
    servings = servings.round().clamp(1.0, 100.0);
    ui.data_mut(|d| d.insert_temp(sid, servings));
    ui.add_space(4.0);
    for item in data.arr_of("ingredients") {
        let qty = item.f64_of("quantity").unwrap_or(0.0) * servings / base;
        let mut parts_txt = vec![chart::fmt_num(qty)];
        if let Some(u) = item.opt_str("unit") {
            parts_txt.push(u.to_owned());
        }
        let line = format!("{} · {}", parts_txt.join(" "), item.str_of("name"));
        parts::list_item(ui, "•", |ui| {
            parts::para(ui, &line, TEXT);
        });
    }
    ui.add_space(6.0);
    steps(ui, data.arr_of("steps"), id.with("steps"));
}

fn steps(ui: &mut Ui, list: &[Value], id: Id) {
    for (i, s) in list.iter().enumerate() {
        parts::list_item(ui, &format!("{}.", i + 1), |ui| {
            parts::strong_text(ui, s.str_of("title"));
            parts::para(ui, s.str_of("text"), TEXT);
            if let Some(secs) = s.i64_of("timer_seconds").filter(|t| *t > 0) {
                timer(ui, id.with(("timer", i)), secs);
            }
        });
        ui.add_space(4.0);
    }
}

/// Texte du minuteur (« 1:05 », « 0:00 · Terminé »).
pub fn timer_text(left: i64) -> String {
    let left = left.max(0);
    format!("{}:{:02}{}", left / 60, left % 60, if left == 0 { " · Terminé" } else { "" })
}

fn timer(ui: &mut Ui, id: Id, seconds: i64) {
    let now = ui.input(|i| i.time);
    let mut end: Option<f64> = ui.data(|d| d.get_temp(id).unwrap_or(None));
    let left = match end {
        Some(e) => ((e - now).ceil() as i64).max(0),
        None => seconds,
    };
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 14.0;
        let text = timer_text(left);
        let r = ui.label(RichText::new(&text).size(13.0).color(TEXT));
        r.widget_info(|| WidgetInfo::labeled(Role::Timer, true, &text));
        if Btn::ghost(if end.is_some() { "Réinitialiser" } else { "Démarrer le minuteur" }).small().show(ui).clicked() {
            end = if end.is_some() { None } else { Some(now + seconds as f64) };
        }
    });
    if end.is_some_and(|e| e > now) {
        ui.ctx().request_repaint_after(Duration::from_millis(250));
    }
    ui.data_mut(|d| d.insert_temp(id, end));
}

// --- Traduction, approches, comparatif -----------------------------------------------

fn translation(ui: &mut Ui, data: &Value, id: Id) {
    let width = ui.available_width();
    let col = ((width - 41.0) / 2.0).max(120.0);
    let column = |ui: &mut Ui, k: usize, lang: &str, text: &str| {
        ui.allocate_ui_with_layout(vec2(col, 0.0), Layout::top_down(Align::Min), |ui| {
            ui.set_width(col);
            parts::h4(ui, data.str_of(lang));
            parts::para(ui, data.str_of(text), TEXT);
            parts::copy(ui, id.with(("copy", k)), data.str_of(text), "Copier");
        });
    };
    let inner = ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 20.0;
        column(ui, 0, "source_language", "source_text");
        let (sep, _) = ui.allocate_exact_size(vec2(1.0, 1.0), Sense::hover());
        column(ui, 1, "target_language", "translated_text");
        sep.center().x
    });
    let r = inner.response.rect;
    ui.painter().vline(inner.inner, r.top()..=r.bottom(), Stroke::new(1.0, BORDER));
}

fn inner_card(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    let width = ui.available_width();
    Frame::new().fill(*INNER).corner_radius(RADIUS_SM).inner_margin(Margin::same(14)).show(ui, |ui| {
        ui.set_width(width - 28.0);
        ui.spacing_mut().item_spacing.y = 6.0;
        add(ui);
    });
    ui.add_space(4.0);
}

fn options(ui: &mut Ui, data: &Value) {
    parts::para(ui, data.str_of("context"), TEXT);
    for o in data.arr_of("options") {
        inner_card(ui, |ui| {
            parts::strong_text(ui, o.str_of("title"));
            parts::para(ui, o.str_of("description"), TEXT);
            for a in o.arr_of("actions").iter().filter_map(Value::as_str) {
                parts::list_item(ui, "•", |ui| {
                    parts::para(ui, a, TEXT);
                });
            }
        });
    }
}

fn comparison(ui: &mut Ui, data: &Value) {
    let mut head = vec![Cell::Text("Critère".into())];
    for p in data.arr_of("products") {
        let name = p.str_of("name").to_owned();
        head.push(match p.opt_str("url").and_then(paint::safe_url) {
            Some(u) => Cell::Link(name, u),
            None => Cell::Text(name),
        });
    }
    let rows: Vec<Vec<Cell>> = data
        .arr_of("criteria")
        .iter()
        .map(|c| std::iter::once(Cell::Bold(c.str_of("label").to_owned())).chain(c.arr_of("values").iter().map(|v| Cell::Text(v.as_str().unwrap_or("").to_owned()))).collect())
        .collect();
    parts::table(ui, &head, &rows);
}

/// Fiche produit. Les images distantes ne sont jamais chargées (vie privée).
fn product(ui: &mut Ui, p: &Value) {
    parts::strong_text(ui, p.str_of("name"));
    if let Some(price) = p.opt_str("price") {
        ui.label(RichText::new(price).font(strong(20.0)).color(TEXT));
    }
    parts::para(ui, p.str_of("description"), TEXT);
    if let Some(url) = p.opt_str("url") {
        paint::link(ui, "Voir le produit", url, parts::TEXT_SIZE, LINK);
    }
}

fn links(ui: &mut Ui, data: &Value) {
    for l in data.arr_of("links") {
        inner_card(ui, |ui| {
            paint::link(ui, l.str_of("title"), l.str_of("url"), parts::TEXT_SIZE, LINK);
            parts::para(ui, l.str_of("description"), TEXT);
        });
    }
}

fn places(ui: &mut Ui, list: &[Value]) {
    for p in list {
        inner_card(ui, |ui| {
            parts::strong_text(ui, p.str_of("name"));
            if let Some(a) = p.opt_str("address") {
                parts::para(ui, a, TEXT);
            }
            if let Some(d) = p.opt_str("description") {
                parts::para(ui, d, TEXT);
            }
            if let Some(url) = p.opt_str("url") {
                paint::link(ui, "Ouvrir le lieu", url, parts::TEXT_SIZE, LINK);
            }
        });
    }
}

// --- Itinéraire et brouillons ------------------------------------------------------------

fn itinerary(ui: &mut Ui, data: &Value, id: Id) {
    let days = data.arr_of("days");
    if days.is_empty() {
        return;
    }
    let i = index(ui, id, days.len());
    let labels: Vec<String> = days.iter().map(|d| d.str_of("label").to_owned()).collect();
    let n = parts::tabs(ui, id, &labels, i);
    set_index(ui, id, n);
    for (k, item) in days[n].arr_of("items").iter().enumerate() {
        parts::list_item(ui, &format!("{}.", k + 1), |ui| {
            let mut job = egui::text::LayoutJob::default();
            if let Some(t) = item.opt_str("time") {
                job.append(&format!("{t} · "), 0.0, egui::TextFormat::simple(body(parts::TEXT_SIZE), *MUTED));
            }
            job.append(item.str_of("title"), 0.0, egui::TextFormat::simple(strong(parts::TEXT_SIZE), *TEXT));
            job.wrap.max_width = ui.available_width();
            let g = ui.fonts_mut(|f| f.layout_job(job));
            ui.add(egui::Label::new(g).selectable(true));
            parts::para(ui, item.str_of("description"), TEXT);
            if let Some(l) = item.opt_str("location") {
                parts::para(ui, l, MUTED);
            }
        });
    }
}

fn drafts(ui: &mut Ui, data: &Value, id: Id) {
    let variants = data.arr_of("variants");
    if variants.is_empty() {
        return;
    }
    let i = index(ui, id, variants.len());
    let labels: Vec<String> = variants.iter().map(|v| v.str_of("label").to_owned()).collect();
    let n = parts::tabs(ui, id, &labels, i);
    set_index(ui, id, n);
    let v = &variants[n];
    if let Some(s) = v.opt_str("subject") {
        parts::strong_text(ui, &format!("Objet : {s}"));
    }
    ui.add(egui::Label::new(RichText::new(v.str_of("body")).size(parts::TEXT_SIZE).color(TEXT).line_height(Some((parts::TEXT_SIZE * 1.75).round()))).wrap().selectable(true));
    ui.add_space(8.0);
    let text = match v.opt_str("subject") {
        Some(s) => format!("{s}\n\n{}", v.str_of("body")),
        None => v.str_of("body").to_owned(),
    };
    parts::copy(ui, id.with(("copy", n)), &text, "Copier le brouillon");
}

// --- Question à choix -------------------------------------------------------------------

fn ask(ui: &mut Ui, data: &Value, event: &Value, cx: &mut Cx<'_>) {
    let key = format!("{}/{}/{}", cx.conversation_id, cx.message_id, event.str_of("id"));
    let st = cx.host.asks.entry(key).or_insert_with(|| Ask { answer: event.opt_str("userAnswer").map(str::to_owned), ..Default::default() });
    // Réponse du serveur arrivée ?
    if let Some((value, t)) = st.pending.as_mut() {
        if let Some(res) = t.take() {
            match res {
                Ok(prompt) => {
                    st.answer = Some(value.clone());
                    cx.actions.push(Action::Send(prompt));
                }
                Err(e) => st.error = Some(e),
            }
            st.pending = None;
        } else if !t.is_pending() {
            st.pending = None;
        }
    }
    if let Some(a) = st.answer.clone() {
        let mut job = egui::text::LayoutJob::default();
        job.append("Votre réponse : ", 0.0, egui::TextFormat::simple(body(parts::TEXT_SIZE), *TEXT));
        job.append(&a, 0.0, egui::TextFormat::simple(strong(parts::TEXT_SIZE), *TEXT));
        job.wrap.max_width = ui.available_width();
        let g = ui.fonts_mut(|f| f.layout_job(job));
        ui.add(egui::Label::new(g));
    } else {
        let busy = st.pending.is_some();
        let enabled = !busy && !cx.disabled;
        let mut submit: Option<String> = None;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
            for o in data.arr_of("options").iter().filter_map(Value::as_str) {
                if parts::choice(ui, o, false, enabled, false, 0.0).clicked() {
                    submit = Some(o.to_owned());
                }
            }
        });
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let btn_w = 96.0;
            let resp = hector_core::widgets::Input::new(&mut st.draft)
                .hint("Préciser votre réponse…")
                .id_salt(("ask-answer", event.str_of("id"), cx.message_id))
                .char_limit(2000)
                .enabled(enabled)
                .fill(SURFACE)
                .width(ui.available_width() - btn_w - 8.0)
                .show(ui);
            let resp = resp.accessible_name("Réponse libre");
            let enter = resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let can = enabled && !st.draft.trim().is_empty();
            if (Btn::primary("Répondre").enabled(can).min_width(btn_w).show(ui).clicked() || enter) && can {
                submit = Some(st.draft.trim().to_owned());
            }
        });
        if let Some(value) = submit {
            st.error = None;
            let (api, body) = (cx.api.clone(), json!({ "conversationId": cx.conversation_id, "messageId": cx.message_id, "toolCallId": event.str_of("id"), "answer": value }));
            let t = Task::spawn(ui.ctx(), move || api.post("/api/tools/answer", &body).map(|v| v.str_of("prompt").to_owned()).map_err(|e| e.message));
            st.pending = Some((value, t));
        }
    }
    if let Some(e) = &st.error {
        error_text(ui, e);
    }
}

pub fn error_text(ui: &mut Ui, text: &str) {
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        icons::show(ui, "alert", 15.0, DANGER);
        ui.add(egui::Label::new(RichText::new(text).size(14.0).color(DANGER)).wrap().selectable(true));
    });
}

// --- Recherche approfondie ----------------------------------------------------------

/// Dernière tâche de recherche liée à cet appel d'outil.
pub fn job_for(jobs: &[Value], tool_call: &str) -> Option<Value> {
    jobs.iter().filter(|j| j.str_of("toolCallId") == tool_call).next_back().cloned()
}

fn research(ui: &mut Ui, data: &Value, event: &Value, cx: &mut Cx<'_>) {
    let tool_call = event.str_of("id").to_owned();
    let conv = cx.conversation_id.to_owned();
    let st = cx.host.research.entry(format!("{conv}/{tool_call}")).or_default();
    let ctx = ui.ctx().clone();
    let before = st.job.as_ref().map(|j| j.str_of("status").to_owned());
    // Relevé des tâches de fond.
    if let Some(res) = task::poll(&mut st.check) {
        match res {
            Ok(job) => st.job = job,
            Err(e) => st.error = Some(e),
        }
        if st.job.as_ref().is_some_and(|j| j.str_of("status") == "running") {
            st.next_check = Some(Instant::now() + Duration::from_secs(4));
        }
    }
    if let Some(res) = task::poll(&mut st.start) {
        match res {
            Ok(job) => {
                st.job = Some(job);
                st.next_check = Some(Instant::now());
            }
            Err(e) => st.error = Some(e),
        }
    }
    if let Some(Err(e)) = task::poll(&mut st.cancel) {
        st.error = Some(e);
    }
    let after = st.job.as_ref().map(|j| j.str_of("status").to_owned());
    if after.as_deref() == Some("complete") && before.as_deref() == Some("running") {
        cx.actions.push(Action::Refresh(conv.clone()));
    }
    let due = !st.checked || st.next_check.is_some_and(|t| Instant::now() >= t);
    if due && st.check.is_none() {
        st.checked = true;
        st.next_check = None;
        let (api, conv, call) = (cx.api.clone(), conv.clone(), tool_call.clone());
        st.check = Some(Task::spawn(&ctx, move || api.get(&format!("/api/research/{}", enc(&conv))).map(|v| job_for(v.arr_of("jobs"), &call)).map_err(|e| e.message)));
    }
    if let Some(t) = st.next_check {
        ctx.request_repaint_after(t.saturating_duration_since(Instant::now()));
    }

    parts::para(ui, data.str_of("topic"), TEXT);
    parts::para(ui, data.str_of("scope"), MUTED);
    if st.job.is_none() {
        parts::para(ui, "Recherche en arrière-plan, plusieurs sources. Durée indicative : 5 à 10 minutes.", TEXT);
    }
    let status = st.job.as_ref().map(|j| j.str_of("status").to_owned()).unwrap_or_default();
    match status.as_str() {
        "running" => {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 14.0;
                let steps = st.job.as_ref().and_then(|j| j.i64_of("steps")).unwrap_or(0);
                let text = format!("Recherche en cours · {steps} appels terminés");
                let r = ui.label(RichText::new(&text).size(13.0).color(TEXT));
                r.widget_info(|| WidgetInfo::labeled(Role::Status, true, &text));
                if Btn::ghost("Annuler la recherche").small().show(ui).clicked() {
                    let (api, id) = (cx.api.clone(), st.job.as_ref().map(|j| j.str_of("id").to_owned()).unwrap_or_default());
                    st.cancel = Some(Task::spawn(&ctx, move || api.post(&format!("/api/research/{}/cancel", enc(&id)), &json!({})).map(|_| ()).map_err(|e| e.message)));
                    st.next_check = Some(Instant::now() + Duration::from_millis(500));
                }
            });
        }
        "complete" => {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                parts::para(ui, "Recherche terminée.", TEXT);
                let url = st.job.as_ref().and_then(|j| j.get("file")).map(|f| f.str_of("url").to_owned()).unwrap_or_default();
                if url.starts_with("/api/") && paint::text_button(ui, "Télécharger le rapport", parts::TEXT_SIZE, LINK, true).clicked() {
                    ui.ctx().open_url(egui::OpenUrl::new_tab(cx.api.url(&url)));
                }
            });
        }
        _ => {
            let busy = st.start.is_some();
            let label = if busy {
                "Démarrage…"
            } else if st.job.is_some() {
                "Relancer la recherche"
            } else {
                "Lancer la recherche"
            };
            if Btn::primary(label).small().enabled(!busy && !cx.disabled).show(ui).clicked() {
                st.error = None;
                let (api, body) = (cx.api.clone(), json!({ "conversationId": conv, "messageId": cx.message_id, "toolCallId": tool_call }));
                st.start = Some(Task::spawn(&ctx, move || api.post("/api/research", &body).map_err(|e| e.message)));
            }
        }
    }
    let err = st.error.clone().or_else(|| st.job.as_ref().and_then(|j| j.opt_str("error")).map(str::to_owned));
    if let Some(e) = err {
        error_text(ui, &e);
    }
}

// --- Widget HTML isolé --------------------------------------------------------------

/// Document complet du widget, avec la même politique de sécurité que l'iframe
/// isolée de l'ancienne interface (aucun accès au réseau).
pub fn html_document(fragment: &str) -> String {
    format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data:; connect-src 'none'; form-action 'none'; base-uri 'none';\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><style>body{{font:14px system-ui;color:#463f3a;background:#fbfaf7;margin:12px}}*{{box-sizing:border-box}}</style></head><body>{fragment}</body></html>"
    )
}

fn html(ui: &mut Ui, data: &Value, id: Id) {
    let source = data.str_of("html");
    parts::para(ui, "Widget interactif : il s’ouvre isolé dans votre navigateur, sans accès au réseau.", TEXT_DIM);
    let err_id = id.with("html-error");
    ui.horizontal(|ui| {
        if Btn::ghost("Ouvrir dans le navigateur").icon("external-link").small().show(ui).clicked() {
            let mut h = DefaultHasher::new();
            source.hash(&mut h);
            let dir = std::env::temp_dir().join("hectorllm-widgets");
            let path = dir.join(format!("widget-{:x}.html", h.finish()));
            let res = std::fs::create_dir_all(&dir).and_then(|_| std::fs::write(&path, html_document(source))).map_err(|e| e.to_string()).and_then(|_| hector_core::native::open_path(&path));
            ui.data_mut(|d| d.insert_temp(err_id, res.err()));
        }
    });
    if let Some(Some(e)) = ui.data(|d| d.get_temp::<Option<String>>(err_id)) {
        error_text(ui, &e);
    }
    let open_id = id.with("source");
    let open: bool = ui.data(|d| d.get_temp(open_id).unwrap_or(false));
    if summary(ui, "Code source", open).clicked() {
        ui.data_mut(|d| d.insert_temp(open_id, !open));
    }
    if open {
        Frame::new().fill(*CODE_BG).stroke(Stroke::new(1.0, BORDER)).corner_radius(RADIUS_SM).inner_margin(Margin::same(10)).show(ui, |ui| {
            ScrollArea::vertical().id_salt(id.with("source-scroll")).max_height(240.0).auto_shrink([false, true]).show(ui, |ui| {
                ui.add(egui::Label::new(RichText::new(source).font(mono(12.5)).color(TEXT)).wrap().selectable(true));
            });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timer_reads_minutes_and_seconds() {
        assert_eq!(timer_text(125), "2:05");
        assert_eq!(timer_text(2), "0:02");
        assert_eq!(timer_text(0), "0:00 · Terminé");
        assert_eq!(timer_text(-3), "0:00 · Terminé");
    }

    #[test]
    fn research_job_is_the_last_for_the_call() {
        let jobs = vec![json!({"id": "1", "toolCallId": "a", "status": "error"}), json!({"id": "2", "toolCallId": "b"}), json!({"id": "3", "toolCallId": "a", "status": "running"})];
        assert_eq!(job_for(&jobs, "a").unwrap()["id"], "3");
        assert!(job_for(&jobs, "z").is_none());
    }

    #[test]
    fn html_widget_is_sandboxed() {
        let doc = html_document("<button>0</button>");
        assert!(doc.contains("connect-src 'none'") && doc.contains("default-src 'none'"));
        assert!(doc.contains("<body><button>0</button></body>"));
    }
}
