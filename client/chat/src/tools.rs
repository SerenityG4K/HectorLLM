//! Activité des outils d'une réponse (`ToolActivity.jsx`) : un encart repliable
//! par appel (libellé, statut, détail des arguments et résultats), suivi des
//! widgets, fichiers, images et données météo produits.

use egui::{Align, CornerRadius, CursorIcon, Frame, Id, Layout, Margin, RichText, Role, ScrollArea, Sense, Stroke, StrokeKind, Ui, WidgetInfo, pos2, vec2};
use hector_core::theme::*;
use hector_core::widgets::focus_ring;
use hector_core::{JsonExt, icons};
use serde_json::Value;

use crate::paint;
use crate::widgets::parts::{self, Cell};
use crate::widgets::{self, Cx};

/// Statut affiché d'un appel ; un appel resté « en cours » après la fin de la
/// réponse a été interrompu.
pub fn status(event: &Value, pending: bool) -> &'static str {
    match event.str_of("status") {
        "running" if !pending => "cancelled",
        "running" => "running",
        // Demande d'accord restée sans réponse à la fin de la réponse : interrompue.
        "approval" if !pending => "cancelled",
        "approval" => "approval",
        "success" => "success",
        "error" => "error",
        _ => "cancelled",
    }
}

pub fn status_label(status: &str, cached: bool) -> &'static str {
    match status {
        "running" => "En cours…",
        "approval" => "En attente de votre accord",
        "success" if cached => "Résultat réutilisé",
        "success" => "Terminé",
        "error" => "Échec",
        _ => "Interrompu",
    }
}

/// Texte de l'argument principal (requête, URL, fait, cible).
pub fn main_input(args: &Value) -> Option<&str> {
    ["query", "url", "fact", "target"].iter().find_map(|k| args.opt_str(k))
}

pub fn show(ui: &mut Ui, events: &[Value], pending: bool, cx: &mut Cx<'_>) {
    if events.is_empty() {
        return;
    }
    ui.add_space(8.0);
    for event in events {
        let st = status(event, pending);
        if st == "approval" {
            approval_card(ui, event, cx);
            ui.add_space(6.0);
            continue;
        }
        details(ui, event, st, cx);
        ui.add_space(6.0);
        if st == "success" {
            outputs(ui, event, cx);
        }
    }
    ui.add_space(10.0);
}

fn details(ui: &mut Ui, event: &Value, st: &str, cx: &mut Cx<'_>) {
    let id = Id::unique(("tool-open", cx.message_id, event.str_of("id")));
    let mut open: bool = ui.data(|d| d.get_temp(id).unwrap_or(false));
    let width = ui.available_width();
    let label = event.opt_str("label").or_else(|| event.opt_str("name")).unwrap_or("Outil").to_owned();
    let status_text = status_label(st, event.bool_of("cached"));
    Frame::new().fill(*BG_ELEV).stroke(Stroke::new(1.0, BORDER)).corner_radius(10).show(ui, |ui| {
        ui.set_width(width - 2.0);
        ui.spacing_mut().item_spacing.y = 0.0;
        let label_w = width - 2.0 - 12.0 - 15.0 - 9.0 - 9.0 - 100.0 - 13.0 - 12.0;
        let galley = paint::wrapped(ui, &label, body(13.0), TEXT, label_w.max(60.0));
        let h = (galley.size().y + 20.0).max(38.0);
        let (rect, resp) = ui.allocate_exact_size(vec2(width - 2.0, h), Sense::click());
        let a11y = format!("{label} — {status_text}");
        resp.widget_info(|| WidgetInfo::selected(Role::Button, true, open, &a11y));
        let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
        if resp.clicked() {
            open = !open;
            ui.data_mut(|d| d.insert_temp(id, open));
        }
        let cy = rect.center().y;
        let icon = tool_icon(event.str_of("name"));
        icons::paint_centered(ui, pos2(rect.left() + 12.0 + 7.5, cy), 15.0, icon, TEXT);
        paint::galley_left_center(ui, rect.left() + 12.0 + 15.0 + 9.0, cy, galley, TEXT);
        icons::chevron(ui, resp.id, pos2(rect.right() - 12.0 - 6.5, cy), 13.0, open, true, TEXT);
        let (font, color) = match st {
            "error" => (body(12.0), DANGER),
            "running" => (strong(12.0), TEXT_DIM),
            _ => (body(12.0), TEXT_DIM),
        };
        ui.painter().text(pos2(rect.right() - 12.0 - 13.0 - 9.0, cy), egui::Align2::RIGHT_CENTER, status_text, font, *color);
        focus_ring(ui, &resp, 10);
        if open {
            let r = ui.available_rect_before_wrap();
            ui.painter().hline(r.x_range(), r.top(), Stroke::new(1.0, BORDER));
            Frame::new().inner_margin(Margin::same(12)).show(ui, |ui| {
                ui.set_width(width - 26.0);
                ui.spacing_mut().item_spacing.y = 8.0;
                detail_body(ui, event, cx);
            });
        }
    });
}

/// Icône d'un appel : recherche web, outil de connecteur, autre outil.
pub fn tool_icon(name: &str) -> &'static str {
    if name.starts_with("web_") {
        "search"
    } else if name.starts_with("mcp__") {
        "plug"
    } else {
        "sparkles"
    }
}

/// Décisions proposées : (valeur envoyée, libellé du bouton).
pub const APPROVAL_CHOICES: [(&str, &str); 3] = [("once", "Autoriser une fois"), ("always", "Toujours autoriser"), ("deny", "Refuser")];

/// Phrase de la demande d'accord.
pub fn approval_title(event: &Value) -> String {
    let a = event.get("approval").cloned().unwrap_or(Value::Null);
    let tool = a.opt_str("title").or_else(|| a.opt_str("tool")).or_else(|| event.opt_str("label")).unwrap_or("un outil");
    match a.opt_str("name") {
        Some(c) => format!("Hector veut utiliser « {tool} » ({c})"),
        None => format!("Hector veut utiliser « {tool} »"),
    }
}

/// Avertissement selon la nature de l'outil.
pub fn approval_note(event: &Value) -> &'static str {
    let a = event.get("approval").cloned().unwrap_or(Value::Null);
    if a.bool_of("destructive") {
        "Cet outil peut supprimer ou écraser des données chez le service."
    } else if a.bool_of("readOnly") {
        "Cet outil lit des données chez le service sans les modifier."
    } else {
        "Cet outil peut créer ou modifier des données chez le service."
    }
}

/// Carte de demande d'accord (outil de connecteur réglé sur « demander ») : le tour est en
/// pause côté serveur jusqu'à la décision.
fn approval_card(ui: &mut Ui, event: &Value, cx: &mut Cx<'_>) {
    let call = event.str_of("id").to_owned();
    let key = format!("{}/{call}", cx.conversation_id);
    let st = cx.host.approvals.entry(key).or_default();
    if let Some((decision, t)) = st.pending.as_mut() {
        if let Some(res) = t.take() {
            match res {
                Ok(()) => st.sent = Some(decision.clone()),
                Err(e) => st.error = Some(e),
            }
            st.pending = None;
        }
    }
    let width = ui.available_width();
    let mut choice = None;
    Frame::new().fill(*WARN_BG).stroke(Stroke::new(1.0, WARN_BORDER)).corner_radius(10).inner_margin(Margin::same(12)).show(ui, |ui| {
        ui.set_width(width - 26.0);
        ui.spacing_mut().item_spacing.y = 8.0;
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            icons::show(ui, "plug", 16.0, WARN_TEXT);
            ui.add(egui::Label::new(RichText::new(approval_title(event)).font(strong(14.0)).color(TEXT)).wrap());
        });
        ui.add(egui::Label::new(RichText::new(approval_note(event)).size(12.5).color(TEXT_DIM)).wrap());
        if let Some(args) = event.get("arguments").filter(|a| a.as_object().is_some_and(|m| !m.is_empty())) {
            let text = serde_json::to_string_pretty(args).unwrap_or_default();
            Frame::new().fill(*BG_ELEV).stroke(Stroke::new(1.0, BORDER)).corner_radius(6).inner_margin(Margin::same(8)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ScrollArea::vertical().id_salt(("approval-args", &call)).max_height(160.0).auto_shrink([false, true]).show(ui, |ui| {
                    ui.add(egui::Label::new(RichText::new(text).font(mono(12.0)).color(TEXT)).wrap().selectable(true));
                });
            });
        }
        let busy = st.pending.is_some() || st.sent.is_some();
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 6.0);
            for (value, label) in APPROVAL_CHOICES {
                let btn = match value {
                    "once" => hector_core::widgets::Btn::primary(label),
                    "deny" => hector_core::widgets::Btn::ghost(label),
                    _ => hector_core::widgets::Btn::new(label),
                };
                if btn.small().enabled(!busy).show(ui).clicked() {
                    choice = Some(value);
                }
            }
            if busy {
                ui.label(RichText::new("Réponse envoyée…").size(12.5).color(MUTED));
            }
        });
        if let Some(e) = &st.error {
            ui.add(egui::Label::new(RichText::new(e).size(12.5).color(DANGER)).wrap());
        }
    });
    if let Some(decision) = choice {
        st.error = None;
        let api = cx.api.clone();
        let body = serde_json::json!({ "conversationId": cx.conversation_id, "toolCallId": call, "decision": decision });
        let t = hector_core::Task::spawn(ui.ctx(), move || api.post("/api/tools/approve", &body).map(|_| ()).map_err(|e| e.message));
        st.pending = Some((decision.to_owned(), t));
    }
}

fn text(ui: &mut Ui, s: &str, color: egui::Color32) {
    ui.add(egui::Label::new(RichText::new(s).size(13.0).color(color)).wrap().selectable(true));
}

/// Bloc préformaté défilant (CSS `.tool-content`).
fn pre(ui: &mut Ui, id: Id, s: &str) {
    ScrollArea::vertical().id_salt(id).max_height(260.0).auto_shrink([false, true]).show(ui, |ui| {
        ui.add(egui::Label::new(RichText::new(s).size(13.0).color(TEXT).line_height(Some(19.5))).wrap().selectable(true));
    });
}

fn source(ui: &mut Ui, title: &str, url: &str, snippet: &str) {
    match paint::safe_url(url) {
        Some(u) => {
            paint::link(ui, if title.is_empty() { url } else { title }, &u, 13.0, TEXT);
        }
        None => {
            ui.label(RichText::new(title).font(strong(13.0)).color(TEXT));
        }
    }
    if !snippet.is_empty() {
        text(ui, snippet, *TEXT_DIM);
    }
}

fn pretty(v: &Value) -> String {
    serde_json::to_string_pretty(v).unwrap_or_default()
}

fn detail_body(ui: &mut Ui, event: &Value, cx: &mut Cx<'_>) {
    let args = event.get("arguments").unwrap_or(&Value::Null);
    let r = event.get("result").unwrap_or(&Value::Null);
    let base = Id::unique(("tool-detail", cx.message_id, event.str_of("id")));
    if let Some(input) = main_input(args) {
        text(ui, input, *TEXT_DIM);
    }
    if let Some(e) = event.opt_str("error") {
        text(ui, e, *DANGER);
    }
    if let Some(results) = r.get("results").and_then(Value::as_array) {
        if results.is_empty() {
            text(ui, "Aucun résultat trouvé.", *TEXT);
        }
        for (i, s) in results.iter().enumerate() {
            if i > 0 {
                ui.add_space(4.0);
            }
            source(ui, s.str_of("title"), s.str_of("url"), s.str_of("snippet"));
        }
    }
    if let Some(url) = r.opt_str("url") {
        source(ui, r.str_of("title"), url, "");
    }
    if let Some(content) = r.get("content") {
        let s = content.as_str().map(str::to_owned).unwrap_or_else(|| pretty(content));
        pre(ui, base.with("content"), &s);
    }
    if r.bool_of("truncated") {
        text(ui, "Extrait limité pour préserver le contexte du modèle.", *MUTED);
    }
    if let Some(section) = r.opt_str("section") {
        let removed = r.opt_str("removed").map(|x| format!(" — Ancien fait : {x}")).unwrap_or_default();
        text(ui, &format!("Mémoire · {section}{removed}"), *TEXT);
    }
    if r.str_of("status") == "already_saved" {
        text(ui, "Ce souvenir est déjà enregistré.", *TEXT);
    }
    for (i, f) in r.arr_of("files").iter().enumerate() {
        if let Some(c) = f.get("content") {
            ui.label(RichText::new(f.str_of("path")).font(strong(13.0)).color(TEXT));
            pre(ui, base.with(("file", i)), c.as_str().unwrap_or("Fichier absent."));
        }
    }
    if let Some(p) = r.opt_str("provider") {
        let attribution = r.opt_str("attribution").map(|a| format!(" · {a}")).unwrap_or_default();
        text(ui, &format!("{p}{attribution}"), *MUTED);
    }
    if let Some(out) = r.get("output") {
        let exit = r.get("exitCode").map(|c| c.to_string()).unwrap_or_default();
        let timed = if r.bool_of("timedOut") { " · Délai dépassé" } else { "" };
        pre(ui, base.with("output"), &format!("{}\nCode de sortie : {exit}{timed}", out.as_str().unwrap_or("")));
    }
    for t in r.arr_of("tools") {
        parts::list_item(ui, "•", |ui| text(ui, t.str_of("name"), *TEXT));
    }
    for key in ["entries", "data"] {
        if let Some(v) = r.get(key) {
            pre(ui, base.with(key), &pretty(v));
        }
    }
    if let Some(msgs) = r.get("messages").and_then(Value::as_array) {
        let s = msgs.iter().map(|m| format!("{} : {}", m.str_of("role"), m.str_of("content"))).collect::<Vec<_>>().join("\n\n");
        pre(ui, base.with("messages"), &s);
    }
    for c in r.arr_of("conversations") {
        parts::list_item(ui, "•", |ui| text(ui, c.str_of("title"), *TEXT));
    }
    if let Some(note) = r.opt_str("note") {
        text(ui, note, *MUTED);
    }
}

/// Résultats visibles d'un appel réussi.
fn outputs(ui: &mut Ui, event: &Value, cx: &mut Cx<'_>) {
    let r = event.get("result").unwrap_or(&Value::Null);
    if let Some(w) = r.get("widget").filter(|w| w.is_object()) {
        widgets::show(ui, w, event, cx);
    }
    // Fichiers téléchargeables.
    let files: Vec<&Value> = match r.get("file").filter(|f| f.is_object()) {
        Some(f) => vec![f],
        None => r.arr_of("files").iter().collect(),
    };
    let files: Vec<&Value> = files.into_iter().filter(|f| f.str_of("url").starts_with("/api/artifacts/")).collect();
    if !files.is_empty() {
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(10.0, 10.0);
            for f in files {
                file_card(ui, f, cx);
            }
        });
        ui.add_space(4.0);
    }
    // Image produite (servie par le serveur local).
    if let Some(img) = r.get("image").filter(|i| i.str_of("url").starts_with("/api/artifacts/")) {
        let path = format!("{}&inline=1", img.str_of("url"));
        if let Some(src) = cx.host.images.local(cx.api, ui.ctx(), &path) {
            ui.add_space(12.0);
            let w = ui.available_width();
            let size = match src.size {
                Some((iw, ih)) if iw > 0 && ih > 0 => {
                    let k = (w / iw as f32).min(400.0 / ih as f32).min(1.0);
                    vec2(iw as f32 * k, ih as f32 * k)
                }
                _ => vec2(w.min(400.0), 300.0),
            };
            ui.add(egui::Image::from_bytes(src.uri, src.bytes).fit_to_exact_size(size).corner_radius(8));
            ui.add_space(12.0);
        } else {
            widgets::parts::small(ui, "Chargement de l’image…", MUTED);
        }
    }
    // Résultats d'une recherche d'images : liens seulement (aucune image distante chargée).
    let images = r.arr_of("images");
    if !images.is_empty() {
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(10.0, 8.0);
            for img in images {
                let title = img.opt_str("title").unwrap_or("Image");
                if let Some(url) = img.opt_str("url").and_then(paint::safe_url) {
                    image_link(ui, title, &url);
                }
            }
        });
        widgets::parts::small(ui, "Aperçus non chargés : les images d’autres sites ne sont jamais téléchargées.", MUTED);
        ui.add_space(6.0);
    }
    if let Some(cur) = r.get("current").filter(|c| c.is_object()) {
        weather(ui, r, cur);
    }
    if let Some(places) = r.get("places").filter(|p| p.is_array()) {
        let data = serde_json::json!({ "type": "places", "title": "Lieux trouvés", "places": places });
        widgets::show(ui, &data, event, cx);
    }
}

fn file_card(ui: &mut Ui, f: &Value, cx: &mut Cx<'_>) {
    let name = f.opt_str("name").or_else(|| f.opt_str("path")).unwrap_or("Fichier").to_owned();
    let size = f.f64_of("size").unwrap_or(0.0);
    let meta = format!("{} Ko · Télécharger", (size / 1024.0).ceil() as i64);
    let ng = paint::one_line(ui, &name, body(14.0), TEXT, 320.0);
    let mg = paint::one_line(ui, &meta, body(11.0), TEXT_DIM, 320.0);
    let w = 16.0 + 18.0 + 10.0 + ng.size().x.max(mg.size().x) + 16.0;
    let (rect, resp) = ui.allocate_exact_size(vec2(w, 12.0 + ng.size().y + 4.0 + mg.size().y + 12.0), Sense::click());
    let label = format!("Télécharger {name}");
    resp.widget_info(|| WidgetInfo::labeled(Role::Link, true, &label));
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    let fill = if resp.hovered() { BG_ELEV_2 } else { BG_ELEV };
    ui.painter().rect(rect, CornerRadius::same(10), fill, Stroke::new(1.0, BORDER), StrokeKind::Inside);
    icons::paint_centered(ui, pos2(rect.left() + 16.0 + 9.0, rect.center().y), 18.0, "download", TEXT);
    let x = rect.left() + 16.0 + 18.0 + 10.0;
    let ny = rect.top() + 12.0;
    let my = ny + ng.size().y + 4.0;
    ui.painter().galley(pos2(x, ny), ng, *TEXT);
    ui.painter().galley(pos2(x, my), mg, *TEXT_DIM);
    focus_ring(ui, &resp, 10);
    if resp.clicked() {
        ui.ctx().open_url(egui::OpenUrl::new_tab(cx.api.url(f.str_of("url"))));
    }
}

fn image_link(ui: &mut Ui, title: &str, url: &str) {
    let g = paint::one_line(ui, title, body(12.0), TEXT, 220.0);
    let (rect, resp) = ui.allocate_exact_size(vec2(g.size().x + 16.0 + 18.0, 30.0), Sense::click());
    let t = title.to_owned();
    resp.widget_info(|| WidgetInfo::labeled(Role::Link, true, &t));
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand).on_hover_text(url);
    let fill = if resp.hovered() { BG_ELEV_2 } else { BG_ELEV };
    ui.painter().rect(rect, CornerRadius::same(8), fill, Stroke::new(1.0, BORDER), StrokeKind::Inside);
    icons::paint_centered(ui, pos2(rect.left() + 8.0 + 6.5, rect.center().y), 13.0, "image", TEXT_DIM);
    paint::galley_left_center(ui, rect.left() + 8.0 + 13.0 + 5.0, rect.center().y, g, TEXT);
    focus_ring(ui, &resp, 8);
    if resp.clicked() {
        ui.ctx().open_url(egui::OpenUrl::new_tab(url));
    }
}

fn num(v: Option<&Value>) -> String {
    match v {
        Some(Value::Number(n)) => n.as_f64().map(crate::widgets::chart::fmt_num).unwrap_or_default(),
        Some(Value::String(s)) => s.clone(),
        _ => "—".into(),
    }
}

/// Météo Open-Meteo (`result.current`, `result.daily`).
fn weather(ui: &mut Ui, r: &Value, cur: &Value) {
    widgets::section(ui, &format!("Météo · {}", cur.str_of("time")), |ui| {
        ui.label(RichText::new(format!("{} °C", num(cur.get("temperature_2m")))).size(30.0).color(TEXT));
        widgets::parts::para(ui, &format!("Vent {} km/h · Humidité {} %", num(cur.get("wind_speed_10m")), num(cur.get("relative_humidity_2m"))), TEXT);
        let daily = r.get("daily").unwrap_or(&Value::Null);
        let col = |k: &str| daily.arr_of(k).to_vec();
        let (times, mins, maxs, rain) = (col("time"), col("temperature_2m_min"), col("temperature_2m_max"), col("precipitation_probability_max"));
        let rows: Vec<Vec<Cell>> = times
            .iter()
            .enumerate()
            .map(|(i, d)| {
                vec![
                    Cell::Text(d.as_str().unwrap_or("").to_owned()),
                    Cell::Text(format!("{} °C", num(mins.get(i)))),
                    Cell::Text(format!("{} °C", num(maxs.get(i)))),
                    Cell::Text(format!("{} %", num(rain.get(i)))),
                ]
            })
            .collect();
        if !rows.is_empty() {
            widgets::parts::table(ui, &[Cell::Text("Jour".into()), Cell::Text("Min.".into()), Cell::Text("Max.".into()), Cell::Text("Pluie".into())], &rows);
        }
        ui.with_layout(Layout::top_down(Align::Min), |ui| {
            ui.label(RichText::new(format!("Open-Meteo · Heure locale {}", r.str_of("timezone"))).size(12.0).color(MUTED));
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn running_after_the_answer_means_interrupted() {
        let ev = json!({"status": "running"});
        assert_eq!(status(&ev, true), "running");
        assert_eq!(status(&ev, false), "cancelled");
        assert_eq!(status_label("cancelled", false), "Interrompu");
        assert_eq!(status_label("success", true), "Résultat réutilisé");
        assert_eq!(status_label("success", false), "Terminé");
        assert_eq!(status_label("error", false), "Échec");
        assert_eq!(status_label("running", false), "En cours…");
    }

    #[test]
    fn approval_requests() {
        let ev = json!({"id": "c1", "name": "mcp__notion__create_page", "label": "Notion · create_page", "status": "approval",
            "approval": {"id": "notion", "name": "Notion", "tool": "create_page", "title": "Créer une page", "readOnly": false, "destructive": false}});
        assert_eq!(status(&ev, true), "approval");
        assert_eq!(status(&ev, false), "cancelled", "demande sans réponse à la fin : interrompue");
        assert_eq!(status_label("approval", false), "En attente de votre accord");
        assert_eq!(approval_title(&ev), "Hector veut utiliser « Créer une page » (Notion)");
        assert_eq!(approval_note(&ev), "Cet outil peut créer ou modifier des données chez le service.");
        let destructive = json!({"approval": {"tool": "delete", "destructive": true}});
        assert_eq!(approval_title(&destructive), "Hector veut utiliser « delete »");
        assert!(approval_note(&destructive).contains("supprimer"));
        assert_eq!(tool_icon("mcp__notion__search"), "plug");
        assert_eq!(tool_icon("web_fetch"), "search");
        assert_eq!(tool_icon("create_file"), "sparkles");
        assert_eq!(APPROVAL_CHOICES.map(|(v, _)| v), ["once", "always", "deny"]);
    }

    #[test]
    fn main_argument_order() {
        assert_eq!(main_input(&json!({"url": "u", "query": "q"})), Some("q"));
        assert_eq!(main_input(&json!({"fact": "f"})), Some("f"));
        assert_eq!(main_input(&json!({})), None);
    }
}
