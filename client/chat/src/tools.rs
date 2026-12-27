//! Activité des outils d'une réponse (`ToolActivity.jsx`) : un encart repliable
//! par appel (libellé, statut, détail des arguments et résultats), suivi des
//! widgets, fichiers, images et données météo produits.

use egui::{Align, CursorIcon, Frame, Id, Layout, Margin, RichText, Role, ScrollArea, Sense, Stroke, Ui, WidgetInfo, pos2, vec2};
use hector_core::theme::*;
use hector_core::widgets::{focus_ring, tile};
use hector_core::media::{self, Item};
use hector_core::{JsonExt, icons, motion, viewer};
use serde_json::Value;

use crate::paint;
use crate::widgets::parts::{self, Cell};
use crate::widgets::{self, Cx};

mod run_code;

/// Statut affiché d'un appel ; un appel resté « en cours » après la fin de la
/// réponse a été interrompu.
pub fn status(event: &Value, pending: bool) -> &'static str {
    match event.str_of("status") {
        "running" if !pending => "cancelled",
        "running" => "running",
        // Demande d'accord restée sans réponse à la fin de la réponse : interrompue.
        "approval" if !pending => "cancelled",
        "approval" => "approval",
        // Connexion d'un compte dans le navigateur (connecteur ajouté par Hector).
        "signin" if !pending => "cancelled",
        "signin" => "signin",
        "success" => "success",
        "error" => "error",
        _ => "cancelled",
    }
}

pub fn status_label(status: &str, cached: bool) -> &'static str {
    match status {
        "running" => "En cours…",
        "approval" => "En attente de votre accord",
        "signin" => "Connexion du compte…",
        "success" if cached => "Résultat réutilisé",
        "success" => "Terminé",
        "error" => "Échec",
        _ => "Interrompu",
    }
}

/// Avancement de `browser_listen` : l'écoute d'une longue vidéo prend plusieurs minutes.
fn listening(event: &Value) -> Option<String> {
    let d = event.get("browser")?;
    let step = match d.opt_str("stage")? {
        "load" => "Chargement…",
        "listen" => "Écoute…",
        "ad" => return Some("Publicité…".to_owned()),
        "transcribe" => return Some("Transcription…".to_owned()),
        _ => return None,
    };
    let done = d.get("progress").and_then(Value::as_f64).map(|p| (p.clamp(0.0, 1.0) * 100.0) as i64).filter(|p| *p > 0);
    Some(done.map_or_else(|| step.to_owned(), |p| format!("{step} {p} %")))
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
        if st == "signin" {
            signin_card(ui, event, cx);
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
    let status_text = listening(event).filter(|_| st == "running").unwrap_or_else(|| status_label(st, event.bool_of("cached")).to_owned());
    Frame::new().fill(*BG_ELEV).stroke(Stroke::new(1.0, BORDER)).corner_radius(RADIUS).show(ui, |ui| {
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
        focus_ring(ui, &resp, RADIUS);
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

/// Icône d'un appel : recherche web, navigateur intégré, outil de connecteur, code, autre outil.
pub fn tool_icon(name: &str) -> &'static str {
    if name.starts_with("web_") {
        "search"
    } else if name.starts_with("browser_") {
        "globe"
    } else if name.starts_with("mcp__") || name.starts_with("connector_") {
        "plug"
    } else if name == "run_code" {
        "code"
    } else {
        "sparkles"
    }
}

/// Décisions proposées : (valeur envoyée, libellé du bouton).
pub const APPROVAL_CHOICES: [(&str, &str); 3] = [("once", "Autoriser une fois"), ("always", "Toujours autoriser"), ("deny", "Refuser")];

/// Demande d'Hector sur un connecteur (ajout, modification, retrait par `connector_*`).
fn is_connector_request(a: &Value) -> bool {
    a.str_of("kind") == "connector"
}

/// Demande du navigateur intégré (ouvrir un site, agir sur une page : `server/utils/tools/browser.js`).
fn is_browser_request(a: &Value) -> bool {
    a.str_of("kind") == "browser"
}

/// Choix d'une demande du navigateur : accordée pour ce site dans la discussion, ou refusée.
pub const BROWSER_CHOICES: [(&str, &str); 2] = [("once", "Autoriser"), ("deny", "Refuser")];

/// Choix d'une demande sur un connecteur : oui (verbe de l'action) ou non, jamais « toujours ».
pub fn connector_choices(a: &Value) -> [(&'static str, &'static str); 2] {
    let yes = match a.str_of("action") {
        "update" => "Modifier",
        "remove" => "Retirer",
        _ => "Ajouter",
    };
    [("once", yes), ("deny", "Refuser")]
}

/// Où sert un connecteur.
pub fn connector_scope(c: &Value) -> &'static str {
    match (c.get("chat") != Some(&Value::Bool(false)), c.get("code") != Some(&Value::Bool(false))) {
        (true, true) => "Chat et Hector Code",
        (true, false) => "Chat seulement",
        (false, true) => "Hector Code seulement",
        (false, false) => "Nulle part (désactivé partout)",
    }
}

/// Lignes (libellé, valeur) d'un connecteur : adresse ou commande, noms des secrets, portée.
pub fn connector_rows(c: &Value) -> Vec<(&'static str, String)> {
    let mut rows = Vec::new();
    let names = |k: &str| c.get(k).and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", ")).filter(|s| !s.is_empty());
    if let Some(u) = c.opt_str("url") {
        rows.push(("Adresse", u.to_owned()));
    }
    if let Some(cmd) = c.opt_str("command") {
        rows.push(("Commande", cmd.to_owned()));
    }
    if let Some(h) = names("headers") {
        rows.push(("En-têtes", h));
    }
    if let Some(e) = names("env") {
        rows.push(("Variables", e));
    }
    if let Some(cat) = c.opt_str("catalog") {
        rows.push(("Service", cat.to_owned()));
    }
    rows.push(("Disponible", connector_scope(c).to_owned()));
    if c.get("enabled") == Some(&Value::Bool(false)) {
        rows.push(("État", "désactivé".to_owned()));
    }
    rows
}

/// Phrase de la demande d'accord.
pub fn approval_title(event: &Value) -> String {
    let a = event.get("approval").cloned().unwrap_or(Value::Null);
    if is_browser_request(&a) {
        let site = a.opt_str("domain").unwrap_or("ce site");
        return if a.str_of("action") == "open" {
            format!("Hector veut ouvrir {site} dans le navigateur")
        } else if a.bool_of("javascript") {
            format!("Hector veut exécuter du JavaScript sur la page {site}")
        } else {
            format!("Hector veut agir sur la page {site}")
        };
    }
    if is_connector_request(&a) {
        let name = a.get("connector").and_then(|c| c.opt_str("name")).unwrap_or("un connecteur");
        return match a.str_of("action") {
            "update" => format!("Hector veut modifier le connecteur « {name} »"),
            "remove" => format!("Hector veut retirer le connecteur « {name} »"),
            _ => format!("Hector veut ajouter le connecteur « {name} »"),
        };
    }
    let tool = a.opt_str("title").or_else(|| a.opt_str("tool")).or_else(|| event.opt_str("label")).unwrap_or("un outil");
    match a.opt_str("name") {
        Some(c) => format!("Hector veut utiliser « {tool} » ({c})"),
        None => format!("Hector veut utiliser « {tool} »"),
    }
}

/// Avertissement selon la nature de l'outil.
pub fn approval_note(event: &Value) -> &'static str {
    let a = event.get("approval").cloned().unwrap_or(Value::Null);
    if is_browser_request(&a) {
        return if a.str_of("action") == "open" {
            "La page s’ouvre dans le navigateur de cette discussion. Une fois autorisé, Hector pourra lire les pages de ce site dans cette discussion sans redemander."
        } else {
            "Hector pourra cliquer, écrire et remplir des formulaires sur ce site, dans cette discussion, sans redemander. Les connexions restent les vôtres : il ne saisit jamais vos mots de passe à votre place."
        };
    }
    if is_connector_request(&a) {
        return match a.str_of("action") {
            "remove" => "Ses outils disparaîtront du chat et d’Hector Code, et la connexion de son compte sera oubliée.",
            "update" => "Le connecteur sera reconnecté avec ces réglages ; si le service le demande, sa page de connexion s’ouvrira dans votre navigateur.",
            _ => "Hector pourra utiliser ses outils. Si le service demande un compte, sa page de connexion s’ouvrira ensuite dans votre navigateur.",
        };
    }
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
    Frame::new().fill(*WARN_BG).stroke(Stroke::new(1.0, WARN_BORDER)).corner_radius(RADIUS).inner_margin(Margin::same(12)).show(ui, |ui| {
        ui.set_width(width - 26.0);
        ui.spacing_mut().item_spacing.y = 8.0;
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let icon = if is_browser_request(event.get("approval").unwrap_or(&Value::Null)) { "globe" } else { "plug" };
            icons::show(ui, icon, 16.0, WARN_TEXT);
            ui.add(egui::Label::new(RichText::new(approval_title(event)).font(strong(14.0)).color(TEXT)).wrap());
        });
        ui.add(egui::Label::new(RichText::new(approval_note(event)).size(12.5).color(TEXT_DIM)).wrap());
        let request = event.get("approval").cloned().unwrap_or(Value::Null);
        let connector = is_connector_request(&request);
        let browser = is_browser_request(&request);
        if connector {
            connector_details(ui, &request);
        } else if browser {
            if let Some(u) = request.opt_str("url") {
                ui.add(egui::Label::new(RichText::new(u).font(mono(12.0)).color(TEXT)).wrap().selectable(true));
            }
        } else if let Some(args) = event.get("arguments").filter(|a| a.as_object().is_some_and(|m| !m.is_empty())) {
            let text = serde_json::to_string_pretty(args).unwrap_or_default();
            Frame::new().fill(*BG_ELEV).stroke(Stroke::new(1.0, BORDER)).corner_radius(RADIUS_XS).inner_margin(Margin::same(8)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ScrollArea::vertical().id_salt(("approval-args", &call)).max_height(160.0).auto_shrink([false, true]).show(ui, |ui| {
                    ui.add(egui::Label::new(RichText::new(text).font(mono(12.0)).color(TEXT)).wrap().selectable(true));
                });
            });
        }
        let busy = st.pending.is_some() || st.sent.is_some();
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 6.0);
            let choices: Vec<(&str, &str)> = if connector {
                connector_choices(&request).to_vec()
            } else if browser {
                BROWSER_CHOICES.to_vec()
            } else {
                APPROVAL_CHOICES.to_vec()
            };
            for (value, label) in choices {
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

/// Détail d'une demande sur un connecteur : lignes, état précédent, raison donnée par Hector.
fn connector_details(ui: &mut Ui, request: &Value) {
    let c = request.get("connector").cloned().unwrap_or(Value::Null);
    Frame::new().fill(*BG_ELEV).stroke(Stroke::new(1.0, BORDER)).corner_radius(RADIUS_XS).inner_margin(Margin::same(8)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = 4.0;
        for (k, v) in connector_rows(&c) {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                ui.add_sized(vec2(84.0, 16.0), egui::Label::new(RichText::new(k).size(12.0).color(MUTED)));
                let mono_value = matches!(k, "Adresse" | "Commande");
                let rt = if mono_value { RichText::new(v).font(mono(12.0)).color(TEXT) } else { RichText::new(v).size(12.5).color(TEXT) };
                ui.add(egui::Label::new(rt).wrap().selectable(true));
            });
        }
    });
    if let Some(prev) = request.get("previous").filter(|p| p.is_object()) {
        let before = prev.opt_str("url").or_else(|| prev.opt_str("command")).unwrap_or_default();
        let name = prev.opt_str("name").unwrap_or_default();
        let now = c.opt_str("name").unwrap_or_default();
        let mut parts = Vec::new();
        if !name.is_empty() && name != now {
            parts.push(format!("nom « {name} »"));
        }
        if !before.is_empty() && Some(before) != c.opt_str("url").or_else(|| c.opt_str("command")) {
            parts.push(before.to_owned());
        }
        if prev.get("chat") != c.get("chat") || prev.get("code") != c.get("code") {
            parts.push(connector_scope(prev).to_lowercase());
        }
        if !parts.is_empty() {
            ui.add(egui::Label::new(RichText::new(format!("Avant : {}", parts.join(" · "))).size(12.5).color(TEXT_DIM)).wrap());
        }
    }
    if let Some(r) = request.opt_str("reason") {
        ui.add(egui::Label::new(RichText::new(format!("« {r} »")).size(12.5).color(TEXT_DIM).italics()).wrap());
    }
}

/// Connexion d'un compte en cours (connecteur ajouté ou reconnecté par Hector) : la page du
/// service s'ouvre une fois d'elle-même après un accord, et reste accessible par le bouton ;
/// l'appel reprend dès le retour du navigateur.
fn signin_card(ui: &mut Ui, event: &Value, cx: &mut Cx<'_>) {
    let s = event.get("signin").cloned().unwrap_or(Value::Null);
    let name = s.opt_str("name").unwrap_or("le service").to_owned();
    let url = s.opt_str("url").and_then(paint::safe_url);
    let key = format!("{}/{}", cx.conversation_id, event.str_of("id"));
    if let Some(u) = &url {
        if s.bool_of("open") && cx.host.signins_opened.insert(key) {
            ui.ctx().open_url(egui::OpenUrl::new_tab(u));
        }
    }
    let width = ui.available_width();
    Frame::new().fill(*BG_ELEV).stroke(Stroke::new(1.0, BORDER)).corner_radius(RADIUS).inner_margin(Margin::same(12)).show(ui, |ui| {
        ui.set_width(width - 26.0);
        ui.spacing_mut().item_spacing.y = 8.0;
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            icons::show(ui, "plug", 16.0, ACCENT_HOVER);
            ui.add(egui::Label::new(RichText::new(format!("Connectez votre compte {name}")).font(strong(14.0)).color(TEXT)).wrap());
        });
        let note = if s.bool_of("open") {
            "La page de connexion du service s’est ouverte dans votre navigateur. Hector continue dès que vous êtes connecté."
        } else {
            "Ouvrez la page de connexion du service et connectez-vous : Hector continue dès que c’est fait."
        };
        ui.add(egui::Label::new(RichText::new(note).size(12.5).color(TEXT_DIM)).wrap());
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            if let Some(u) = &url {
                let label = if s.bool_of("open") { "Rouvrir la page de connexion" } else { "Ouvrir la page de connexion" };
                if hector_core::widgets::Btn::primary(label).small().icon("external-link").show(ui).clicked() {
                    ui.ctx().open_url(egui::OpenUrl::new_tab(u));
                }
            }
            hector_core::widgets::spinner(ui, 14.0);
            ui.label(RichText::new("En attente de votre connexion…").size(12.5).color(MUTED));
        });
    });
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
    if event.str_of("name").starts_with("browser_") {
        browser_detail(ui, event, base);
        return;
    }
    if event.str_of("name") == "run_code" {
        run_code::detail(ui, event, base);
        return;
    }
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

/// Ligne d'un appel du navigateur : ce qu'il a fait, sur quelle page.
pub fn browser_summary(event: &Value) -> Option<String> {
    let d = event.get("browser").filter(|d| d.is_object())?;
    let page = d.opt_str("title").filter(|t| !t.trim().is_empty()).or_else(|| d.opt_str("finalUrl")).or_else(|| d.opt_str("url"));
    let n = |k: &str| d.get(k).and_then(Value::as_u64).unwrap_or(0);
    let line = match event.str_of("name") {
        "browser_navigate" => page.map(|p| format!("Page ouverte : {p}")),
        "browser_read_page" => Some(format!("{} éléments lus{}", n("refs"), page.map(|p| format!(" · {p}")).unwrap_or_default())),
        "browser_find" => Some(format!("{} résultat(s) pour « {} »", n("total"), d.str_of("query"))),
        "browser_page_text" => Some(format!("{} caractères lus{}", n("chars"), page.map(|p| format!(" · {p}")).unwrap_or_default())),
        "browser_listen" => match d.opt_str("state") {
            Some("no_player") => Some("Aucune vidéo ni aucun audio sur cette page".to_owned()),
            Some("not_installed") => Some("Reconnaissance vocale absente : installez-la dans Réglages › Voix".to_owned()),
            Some(state) => {
                let what = if d.opt_str("kind") == Some("audio") { "Audio écouté" } else { "Vidéo écoutée" };
                let note = match state {
                    "silent" => " · aucune parole reconnue",
                    "no_audio" => " · sans son",
                    _ => "",
                };
                Some(format!("{what}{}{note}", page.map(|p| format!(" : {p}")).unwrap_or_default()))
            }
            None => None,
        },
        "browser_tabs" => Some(format!("{} onglet(s)", d.arr_of("tabs").len())),
        "browser_action" if d.get("image").is_some() => Some("Capture de la page".to_owned()),
        "browser_action" => d.opt_str("action").map(|a| format!("Action : {a}{}", d.get("target").and_then(|t| t.opt_str("name")).map(|t| format!(" sur « {t} »")).unwrap_or_default())),
        "browser_form_input" => Some(format!("Champ « {} » rempli", d.str_of("name"))),
        "browser_javascript" => Some("JavaScript exécuté dans la page".to_owned()),
        _ => None,
    }?;
    Some(line)
}

/// Détail d'un appel du navigateur : ce qu'il a fait, la page, le texte rendu au modèle.
fn browser_detail(ui: &mut Ui, event: &Value, base: Id) {
    if let Some(line) = browser_summary(event) {
        text(ui, &line, *TEXT);
    }
    if let Some(url) = event.get("browser").and_then(|d| d.opt_str("finalUrl").or_else(|| d.opt_str("url"))) {
        ui.add(egui::Label::new(RichText::new(url).font(mono(12.0)).color(TEXT_DIM)).wrap().selectable(true));
    }
    if let Some(e) = event.opt_str("error") {
        text(ui, e, *DANGER);
    }
    if let Some(out) = event.get("result").and_then(|r| r.opt_str("result")) {
        pre(ui, base.with("browser"), out);
    }
}

/// Résultats visibles d'un appel réussi.
fn outputs(ui: &mut Ui, event: &Value, cx: &mut Cx<'_>) {
    let r = event.get("result").unwrap_or(&Value::Null);
    // Capture du navigateur intégré : sa miniature (data URL produite par le serveur).
    if let Some(thumb) = event.get("browser").and_then(|d| d.get("image")).and_then(|i| i.opt_str("thumb")).filter(|t| t.starts_with("data:image/")) {
        if let Some(src) = cx.host.images.data_url(thumb) {
            ui.add_space(4.0);
            let w = ui.available_width().min(420.0);
            let size = match src.size {
                Some((iw, ih)) if iw > 0 && ih > 0 => {
                    let k = (w / iw as f32).min(320.0 / ih as f32).min(1.0);
                    vec2(iw as f32 * k, ih as f32 * k)
                }
                _ => vec2(w, 240.0),
            };
            let resp = ui.add(egui::Image::from_bytes(src.uri, src.bytes).fit_to_exact_size(size).corner_radius(RADIUS_SM));
            resp.widget_info(|| WidgetInfo::labeled(Role::Image, true, "Capture de la page"));
            ui.add_space(4.0);
        }
    }
    if let Some(w) = r.get("widget").filter(|w| w.is_object()) {
        widgets::show(ui, w, event, cx);
    }
    // Fichiers téléchargeables.
    let files: Vec<&Value> = match r.get("file").filter(|f| f.is_object()) {
        Some(f) => vec![f],
        None => r.arr_of("files").iter().collect(),
    };
    let files: Vec<&Value> = files.into_iter().filter(|f| f.str_of("url").starts_with("/api/artifacts/")).collect();
    // Images et vidéos : vignettes, ouvertes dans la visionneuse (qui les enregistre aussi).
    let (media, files): (Vec<&Value>, Vec<&Value>) = files.into_iter().partition(|f| media_item(cx.api, f).is_some());
    if !media.is_empty() {
        let items: Vec<Item> = media.iter().filter_map(|f| media_item(cx.api, f)).collect();
        ui.add_space(4.0);
        media::gallery(ui, ("chat-files", cx.message_id, event.str_of("id")), &items, true);
        ui.add_space(8.0);
    }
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
            let resp = ui.add(egui::Image::from_bytes(src.uri, src.bytes).fit_to_exact_size(size).corner_radius(RADIUS_SM).sense(Sense::click()));
            let item = media_item(cx.api, img);
            let label = format!("Voir l’image {}", item.as_ref().map_or("", |i| i.name.as_str()));
            resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, label.trim_end()));
            let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
            focus_ring(ui, &resp, RADIUS_SM);
            if let Some(item) = item.filter(|_| resp.clicked()) {
                viewer::open(ui.ctx(), vec![item], 0);
            }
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

/// Image ou vidéo rangée dans la discussion ; None pour un autre fichier.
fn media_item(api: &hector_core::Api, f: &Value) -> Option<Item> {
    let name = f.opt_str("name").or_else(|| f.opt_str("path"))?;
    Item::server(api, f.str_of("url"), name, f.f64_of("size").map(|n| n as u64))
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
    tile(ui.painter(), rect, RADIUS, (*BG_ELEV, *BORDER), (*BG_ELEV_2, *BORDER), motion::hover(ui.ctx(), resp.id, resp.hovered()));
    icons::paint_centered(ui, pos2(rect.left() + 16.0 + 9.0, rect.center().y), 18.0, "download", TEXT);
    let x = rect.left() + 16.0 + 18.0 + 10.0;
    let ny = rect.top() + 12.0;
    let my = ny + ng.size().y + 4.0;
    ui.painter().galley(pos2(x, ny), ng, *TEXT);
    ui.painter().galley(pos2(x, my), mg, *TEXT_DIM);
    focus_ring(ui, &resp, RADIUS);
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
    tile(ui.painter(), rect, RADIUS_SM, (*BG_ELEV, *BORDER), (*BG_ELEV_2, *BORDER), motion::hover(ui.ctx(), resp.id, resp.hovered()));
    icons::paint_centered(ui, pos2(rect.left() + 8.0 + 6.5, rect.center().y), 13.0, "image", TEXT_DIM);
    paint::galley_left_center(ui, rect.left() + 8.0 + 13.0 + 5.0, rect.center().y, g, TEXT);
    focus_ring(ui, &resp, RADIUS_SM);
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
    fn browser_requests_and_summaries() {
        let open = json!({"id": "c1", "name": "browser_navigate", "status": "approval", "approval": {"kind": "browser", "action": "open", "domain": "example.com", "url": "https://example.com/"}});
        assert_eq!(approval_title(&open), "Hector veut ouvrir example.com dans le navigateur");
        assert!(approval_note(&open).starts_with("La page s’ouvre dans le navigateur de cette discussion."));
        let act = json!({"approval": {"kind": "browser", "action": "act", "domain": "example.com"}});
        assert_eq!(approval_title(&act), "Hector veut agir sur la page example.com");
        let js = json!({"approval": {"kind": "browser", "action": "act", "domain": "example.com", "javascript": true}});
        assert_eq!(approval_title(&js), "Hector veut exécuter du JavaScript sur la page example.com");
        assert_eq!(BROWSER_CHOICES.map(|c| c.1), ["Autoriser", "Refuser"]);
        assert_eq!(tool_icon("browser_action"), "globe");
        let nav = json!({"name": "browser_navigate", "browser": {"title": "Accueil", "finalUrl": "https://example.com/"}});
        assert_eq!(browser_summary(&nav).as_deref(), Some("Page ouverte : Accueil"));
        let shot = json!({"name": "browser_action", "browser": {"action": "screenshot", "image": {"thumb": "data:image/jpeg;base64,AA"}}});
        assert_eq!(browser_summary(&shot).as_deref(), Some("Capture de la page"));
        let click = json!({"name": "browser_action", "browser": {"action": "left_click", "target": {"role": "button", "name": "Envoyer"}}});
        assert_eq!(browser_summary(&click).as_deref(), Some("Action : left_click sur « Envoyer »"));
        assert_eq!(browser_summary(&json!({"name": "browser_find"})), None, "sans display : pas de ligne");
        let listen = |d: Value| json!({"name": "browser_listen", "browser": d});
        assert_eq!(browser_summary(&listen(json!({"kind": "video", "title": "Recette", "state": "ok"}))).as_deref(), Some("Vidéo écoutée : Recette"));
        assert_eq!(browser_summary(&listen(json!({"kind": "audio", "title": "", "url": "https://example.com/", "state": "silent"}))).as_deref(), Some("Audio écouté : https://example.com/ · aucune parole reconnue"));
        assert_eq!(browser_summary(&listen(json!({"kind": "video", "stage": "listen"}))), None);
        assert_eq!(listening(&listen(json!({"stage": "listen", "progress": 0.456}))).as_deref(), Some("Écoute… 45 %"));
        assert_eq!(listening(&listen(json!({"stage": "transcribe", "progress": 0.5}))).as_deref(), Some("Transcription…"));
        assert_eq!(listening(&json!({"name": "web_search"})), None);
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
        assert_eq!(tool_icon("run_code"), "code");
        assert_eq!(APPROVAL_CHOICES.map(|(v, _)| v), ["once", "always", "deny"]);
    }

    #[test]
    fn connector_requests_and_signin() {
        let add = json!({"id": "c2", "name": "connector_add", "status": "approval", "approval": {"kind": "connector", "action": "add",
            "connector": {"id": "wiki", "name": "Wiki", "kind": "remote", "url": "https://wiki.example.com/mcp", "headers": ["Authorization"], "chat": true, "code": false}, "reason": "Pour vos pages."}});
        assert_eq!(approval_title(&add), "Hector veut ajouter le connecteur « Wiki »");
        assert!(approval_note(&add).contains("page de connexion"));
        assert_eq!(connector_choices(&add["approval"]), [("once", "Ajouter"), ("deny", "Refuser")]);
        assert_eq!(
            connector_rows(&add["approval"]["connector"]),
            vec![("Adresse", "https://wiki.example.com/mcp".to_owned()), ("En-têtes", "Authorization".to_owned()), ("Disponible", "Chat seulement".to_owned())]
        );
        let rm = json!({"approval": {"kind": "connector", "action": "remove", "connector": {"name": "Wiki"}}});
        assert_eq!(approval_title(&rm), "Hector veut retirer le connecteur « Wiki »");
        assert_eq!(connector_choices(&rm["approval"])[0], ("once", "Retirer"));
        assert!(approval_note(&rm).contains("oubliée"));
        assert_eq!(connector_scope(&json!({})), "Chat et Hector Code");
        let local = json!({"command": "npx -y notes", "env": ["TOKEN"], "chat": false, "enabled": false});
        assert_eq!(connector_rows(&local), vec![("Commande", "npx -y notes".to_owned()), ("Variables", "TOKEN".to_owned()), ("Disponible", "Hector Code seulement".to_owned()), ("État", "désactivé".to_owned())]);
        // Connexion du compte : en cours pendant la réponse, interrompue après.
        let signin = json!({"status": "signin", "signin": {"name": "Wiki", "url": "https://auth.example.com/authorize", "open": true}});
        assert_eq!(status(&signin, true), "signin");
        assert_eq!(status(&signin, false), "cancelled");
        assert_eq!(status_label("signin", false), "Connexion du compte…");
        assert_eq!(tool_icon("connector_add"), "plug");
    }

    #[test]
    fn main_argument_order() {
        assert_eq!(main_input(&json!({"url": "u", "query": "q"})), Some("q"));
        assert_eq!(main_input(&json!({"fact": "f"})), Some("f"));
        assert_eq!(main_input(&json!({})), None);
    }
}
