//! Demande d'autorisation d'un appel d'outil (`PermissionPrompt.jsx`).
//!
//! Options : 1 « Oui », puis une par suggestion du serveur (règle de session/projet
//! ou changement de mode), puis « Non, et dire à Hector quoi faire » (consigne libre).
//! Clavier : 1-9 choisit, Entrée = « Oui » (désactivée pour une commande à risque),
//! Échap = « Non », ↑/↓ parcourt les options ; Maj+Tab (géré par l'espace de travail)
//! change le mode. Cas particulier `tool: 'doom_loop'` : le même appel répété.

use egui::text::{LayoutJob, TextFormat};
use egui::{Frame, Id, Margin, Rect, RichText, ScrollArea, Stroke, Ui, pos2, vec2};
use hector_code_model::format::as_text;
use hector_code_model::{Agent, PendingBody, PendingRequest, PermissionSuggestion, RequestResponse};
use hector_core::icons;
use hector_core::theme::*;
use serde_json::Value;

use super::*;
use crate::diff::diff_view_ex;

/// Borne d'affichage du diff (le serveur borne déjà l'aperçu à ~400 lignes).
const DIFF_MAX_LINES: usize = 400;

/// Réponse attachée à une option.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Choice {
    Allow(RequestResponse),
    /// « Non, et dire … quoi faire » : ouvre la consigne.
    Deny,
}

/// Libellé d'un mode proposé (`MODE_TEXT`).
fn mode_text(mode: &str) -> &str {
    match mode {
        "acceptEdits" => "Auto",
        "default" => "Normal",
        "plan" => "Plan",
        "bypassPermissions" => "Sans permissions",
        other => other,
    }
}

/// Options de réponse : « Oui », les suggestions du serveur, puis le refus avec consigne
/// (`buildPermissionOptions`).
pub(crate) fn build_options(suggestions: &[PermissionSuggestion], agent_name: &str) -> Vec<(PromptOption, Choice)> {
    let mut out = vec![(PromptOption { label: "Oui".into(), hint: String::new(), hint_mono: false }, Choice::Allow(RequestResponse::allow()))];
    for s in suggestions {
        if s.rule.is_none() && s.mode.is_none() {
            continue;
        }
        let fallback = match (&s.rule, &s.mode) {
            (Some(rule), _) => {
                let scope = match s.scope.as_deref() {
                    Some("session") => "pour cette session",
                    Some("project") => "pour ce projet",
                    _ => "",
                };
                format!("Oui, et ne plus demander pour {rule} {scope}").trim().to_owned()
            }
            (None, Some(mode)) => format!("Oui, et passer en mode « {} »", mode_text(mode)),
            (None, None) => unreachable!(),
        };
        let label = s.label.clone().filter(|l| !l.is_empty()).unwrap_or(fallback);
        out.push((PromptOption { label, hint: s.rule.clone().unwrap_or_default(), hint_mono: s.rule.is_some() }, Choice::Allow(RequestResponse::allow_suggestion(s))));
    }
    out.push((PromptOption { label: format!("Non, et dire à {agent_name} quoi faire"), hint: String::new(), hint_mono: false }, Choice::Deny));
    out
}

/// Sous-agent à l'origine de la demande (chaîne ou objet selon le moteur).
pub(crate) fn agent_info(agent: Option<&Value>) -> Option<(String, String)> {
    match agent? {
        Value::String(s) if !s.is_empty() => Some((s.clone(), String::new())),
        Value::Object(o) => {
            let name = ["name", "subagentType", "subagent_type", "type"]
                .iter()
                .filter_map(|k| o.get(*k))
                .find(|v| v.as_str().is_some_and(|s| !s.is_empty()) || v.is_number())
                .map(as_text)
                .unwrap_or_else(|| "sous-agent".into());
            Some((name, o.get("description").and_then(Value::as_str).unwrap_or_default().to_owned()))
        }
        _ => None,
    }
}

fn base_name(p: &str) -> String {
    p.split(['\\', '/']).filter(|s| !s.is_empty()).next_back().unwrap_or(p).to_owned()
}

/// Titre, question et icône selon l'aperçu (`describe`).
pub(crate) fn describe(label: &str, tool: &str, preview: Option<&Value>) -> (String, String, &'static str) {
    let ty = preview.and_then(|p| p.get("type")).and_then(Value::as_str);
    let s = |k: &str| preview.and_then(|p| p.get(k)).and_then(Value::as_str).filter(|v| !v.is_empty());
    match ty {
        Some("diff") => {
            let name = base_name(s("displayPath").or(s("path")).unwrap_or_default());
            if preview.and_then(|p| p.get("isNew")).and_then(Value::as_bool) == Some(true) {
                ("Création de fichier".into(), format!("Voulez-vous créer {name} ?"), "file-plus")
            } else {
                ("Modification de fichier".into(), format!("Voulez-vous appliquer ces modifications à {name} ?"), "file-code")
            }
        }
        Some("command") => (
            if s("shell") == Some("powershell") { "Commande PowerShell" } else { "Commande Bash" }.into(),
            "Voulez-vous exécuter cette commande ?".into(),
            "terminal",
        ),
        // TerminalTabs send / keys vers un programme (TUI, invite) ou touches non analysables.
        Some("keys") => ("Touches dans le terminal".into(), "Voulez-vous envoyer ces touches ?".into(), "terminal"),
        Some("fetch") => ("Lecture d’une page web".into(), format!("Voulez-vous autoriser la lecture de {} ?", s("domain").unwrap_or("cette adresse")), "globe"),
        // PreviewStart en mode « url » : ouverture d'une adresse dans le navigateur intégré.
        Some("browser") => {
            let url = s("url").unwrap_or_default();
            let host = hector_code_model::format::domain_of(url);
            let what = if !host.is_empty() { host } else if !url.is_empty() { clip(url, 80) } else { "cette adresse".into() };
            ("Navigateur intégré".into(), format!("Voulez-vous ouvrir {what} dans le navigateur ?"), "globe")
        }
        Some("monitor") => {
            let url = s("url").unwrap_or_default();
            let host = hector_code_model::format::domain_of(url);
            let what = if !host.is_empty() { host } else if !url.is_empty() { clip(url, 80) } else { "cette source".into() };
            ("Surveillance WebSocket".into(), format!("Voulez-vous surveiller les messages WebSocket de {what} ?"), "eye")
        }
        Some("workflow") => {
            let name = s("name").map(|n| format!(" « {} »", clip(n, 80))).unwrap_or_default();
            ("Workflow".into(), format!("Voulez-vous lancer le workflow{name} ?"), "list-checks")
        }
        // ComputerAccess : applis que le modèle veut piloter, avec leur niveau d'accès.
        Some("computer_access") => {
            let n = preview.and_then(|p| p.get("apps")).and_then(Value::as_array).map_or(0, Vec::len);
            let what = if n > 1 { "ces applis" } else { "cette appli" };
            ("Contrôle de l’ordinateur".into(), format!("Autorisez-vous Hector à utiliser {what} pendant cette session ?"), "app-window")
        }
        // McpConfig : serveur MCP ajouté, modifié, retiré, activé ou désactivé.
        Some("mcp_config") => {
            let verb = match preview.and_then(|p| p.get("action")).and_then(Value::as_str) {
                Some("update") => "modifier",
                Some("remove") => "retirer",
                Some("enable") => "activer",
                Some("disable") => "désactiver",
                _ => "ajouter",
            };
            if preview.and_then(|p| p.get("scope")).and_then(Value::as_str) == Some("connector") {
                ("Connecteur".into(), format!("Autorisez-vous Hector à {verb} ce connecteur ?"), "plug")
            } else {
                ("Serveur MCP".into(), format!("Autorisez-vous Hector à {verb} ce serveur MCP ?"), "plug")
            }
        }
        _ => {
            let title = if !label.is_empty() { label } else if !tool.is_empty() { tool } else { "Outil" }.to_owned();
            // Outils du navigateur intégré (sans aperçu) : icône du navigateur.
            let icon = if tool.starts_with("Browser") { "globe" } else { "shield" };
            (title, "Voulez-vous autoriser cette action ?".into(), icon)
        }
    }
}

/// Action d'une touche sur la carte de permission.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum KeyAct {
    Choose(usize),
    Deny,
    FocusFeedback,
    Move(i32),
}

/// Décision clavier (`usePromptKeys` de `PermissionCard`).
pub(crate) fn key_action(key: PromptKey, focus: FocusAt, n: usize, danger: bool, feedback_open: bool) -> Option<KeyAct> {
    match key {
        PromptKey::Digit(d) => (d >= 1 && d <= n).then(|| KeyAct::Choose(d - 1)),
        PromptKey::Enter => match focus {
            // Un bouton focalisé répond lui-même.
            FocusAt::Option(_) | FocusAt::CardOther => None,
            _ if feedback_open => Some(KeyAct::FocusFeedback),
            _ if danger => None,
            _ => Some(KeyAct::Choose(0)),
        },
        PromptKey::Escape => Some(KeyAct::Deny),
        PromptKey::Up => Some(KeyAct::Move(-1)),
        PromptKey::Down => Some(KeyAct::Move(1)),
    }
}

fn kv(ui: &mut Ui, rows: &[(String, String)]) {
    let key_w = rows.iter().map(|(k, _)| ui.fonts_mut(|f| f.layout_no_wrap(k.clone(), egui::FontId::proportional(13.0), *TEXT_DIM).size().x)).fold(0.0, f32::max);
    Frame::new().inner_margin(Margin::symmetric(10, 8)).show(ui, |ui| {
        ui.spacing_mut().item_spacing = vec2(12.0, 4.0);
        for (k, v) in rows {
            ui.horizontal_top(|ui| {
                ui.allocate_ui(vec2(key_w, 18.0), |ui| {
                    ui.set_min_width(key_w);
                    ui.label(RichText::new(k).size(13.0).color(TEXT_DIM));
                });
                ui.add(egui::Label::new(RichText::new(v).font(hector_core::theme::mono(MONO)).color(TEXT)).wrap().selectable(true));
            });
        }
    });
}

fn preview_frame<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    let w = ui.available_width();
    Frame::new()
        .fill(*BG)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(RADIUS_SM)
        .show(ui, |ui| {
            ui.set_width(w - 2.0);
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
            add(ui)
        })
        .inner
}

/// En-tête d'un aperçu (`.cp-preview-head`).
fn preview_head(ui: &mut Ui, icon: &str, title: &str, mono_title: bool, badge: Option<&str>) {
    let w = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(vec2(w, 30.0), egui::Sense::hover());
    ui.painter().rect_filled(rect, egui::CornerRadius { nw: RADIUS_SM - 1, ne: RADIUS_SM - 1, sw: 0, se: 0 }, BG_ELEV_2);
    ui.painter().hline(rect.x_range(), rect.bottom() - 0.5, Stroke::new(1.0, BORDER));
    icons::paint_centered(ui, pos2(rect.left() + 10.0 + 7.0, rect.center().y), 14.0, icon, TEXT_DIM);
    let badge_w = badge.map_or(0.0, |b| ui.fonts_mut(|f| f.layout_no_wrap(b.to_owned(), strong(11.0), *ON_ACCENT).size().x) + 14.0 + 8.0);
    let font = if mono_title { hector_core::theme::mono(NOTE) } else { egui::FontId::proportional(NOTE) };
    let color = if mono_title { TEXT } else { TEXT_DIM };
    let max = (rect.width() - 10.0 - 14.0 - 8.0 - badge_w - 10.0).max(20.0);
    let g = ui.fonts_mut(|f| {
        let mut job = LayoutJob::single_section(title.to_owned(), TextFormat::simple(font, *color));
        job.wrap = egui::text::TextWrapping::truncate_at_width(max);
        f.layout_job(job)
    });
    let x = rect.left() + 32.0;
    ui.painter().galley(pos2(x, rect.center().y - g.size().y / 2.0), g.clone(), *color);
    let t = title.to_owned();
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &t));
    if g.elided {
        resp.on_hover_text(title);
    }
    if let Some(b) = badge {
        let bg = ui.fonts_mut(|f| f.layout_no_wrap(b.to_owned(), strong(11.0), *ON_ACCENT));
        let r = Rect::from_min_size(pos2(x + g.size().x + 8.0, rect.center().y - 9.0), vec2(bg.size().x + 14.0, 18.0));
        ui.painter().rect_filled(r, egui::CornerRadius::same(255), ACCENT);
        ui.painter().galley(r.center() - bg.size() / 2.0, bg, *ON_ACCENT);
    }
}

fn pre(ui: &mut Ui, id: Id, add: impl FnOnce(&mut Ui)) {
    let max = ui.ctx().content_rect().height() * 0.30;
    Frame::new().inner_margin(Margin::symmetric(12, 10)).show(ui, |ui| {
        ScrollArea::vertical().id_salt(id).max_height(max).auto_shrink([false, true]).show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui);
        });
    });
}

/// Aperçu de la demande (diff, commande, page web, paramètres).
fn preview(ui: &mut Ui, base: Id, input: &Value, preview: Option<&Value>) {
    let ty = preview.and_then(|p| p.get("type")).and_then(Value::as_str);
    let p = preview.cloned().unwrap_or(Value::Null);
    let s = |k: &str| p.get(k).and_then(Value::as_str).filter(|v| !v.is_empty()).map(str::to_owned);
    match ty {
        Some("diff") => {
            let shown = s("displayPath").or_else(|| s("path")).unwrap_or_default();
            match p.get("diff").filter(|d| d.is_object()) {
                Some(d) => {
                    let max = (ui.ctx().content_rect().height() * 0.38).min(560.0);
                    diff_view_ex(ui, d, &shown, DIFF_MAX_LINES, max);
                }
                None => preview_frame(ui, |ui| {
                    let is_new = p.get("isNew").and_then(Value::as_bool) == Some(true);
                    preview_head(ui, if is_new { "file-plus" } else { "file-code" }, &shown, true, is_new.then_some("nouveau"));
                    Frame::new().inner_margin(Margin::symmetric(10, 8)).show(ui, |ui| {
                        ui.label(RichText::new("Aperçu des modifications indisponible.").size(NOTE).color(TEXT_DIM));
                    });
                }),
            }
        }
        Some("command") => preview_frame(ui, |ui| {
            let description = s("description").or_else(|| input.get("description").and_then(Value::as_str).filter(|d| !d.is_empty()).map(str::to_owned));
            let shell = if s("shell").as_deref() == Some("powershell") { "PowerShell" } else { "Bash" };
            let title = match &description {
                Some(d) => format!("{shell} — {d}"),
                None => shell.to_owned(),
            };
            let bg = crate::tools::truthy(input.get("run_in_background")).then_some("arrière-plan");
            preview_head(ui, "terminal", &title, false, bg);
            let command = p.get("command").map(as_text).filter(|c| !c.is_empty()).or_else(|| input.get("command").map(as_text)).unwrap_or_default();
            pre(ui, base.with("command"), |ui| {
                ui.add(egui::Label::new(RichText::new(crate::common::tabs(&command)).font(hector_core::theme::mono(MONO)).color(TEXT).line_height(Some(MONO * 1.5))).wrap().selectable(true));
            });
            if let Some(d) = s("danger") {
                danger_box(ui, &d);
            }
        }),
        // Touches pour un programme du terminal intégré : onglet (et programme), puis la suite.
        Some("keys") => preview_frame(ui, |ui| {
            let title = s("description").unwrap_or_else(|| "Terminal intégré".into());
            preview_head(ui, "terminal", &title, false, None);
            let text = p.get("sequence").and_then(crate::tools::terminal::sequence_text).unwrap_or_default();
            pre(ui, base.with("keys"), |ui| {
                ui.add(egui::Label::new(RichText::new(text).font(hector_core::theme::mono(MONO)).color(TEXT).line_height(Some(MONO * 1.5))).wrap().selectable(true));
            });
        }),
        Some("fetch") => preview_frame(ui, |ui| {
            let mut rows = vec![("Adresse".to_owned(), s("url").or_else(|| input.get("url").map(as_text)).unwrap_or_default())];
            if let Some(d) = s("domain") {
                rows.push(("Domaine".into(), d));
            }
            if let Some(pr) = input.get("prompt").map(as_text).filter(|v| !v.is_empty()) {
                rows.push(("Recherche".into(), clip(&pr, 600)));
            }
            kv(ui, &rows);
        }),
        // PreviewStart en mode « url » : adresse ouverte dans le navigateur intégré.
        Some("browser") => preview_frame(ui, |ui| {
            let url = s("url").or_else(|| input.get("url").map(as_text)).unwrap_or_default();
            preview_head(ui, "globe", "Ouvrir dans le navigateur intégré", false, None);
            let mut rows = vec![("Adresse".to_owned(), url.clone())];
            let host = hector_code_model::format::domain_of(&url);
            if !host.is_empty() {
                rows.push(("Domaine".into(), host));
            }
            kv(ui, &rows);
        }),
        // ComputerAccess : une ligne par appli (nom, exécutable, niveau), puis la raison.
        Some("computer_access") => preview_frame(ui, |ui| {
            preview_head(ui, "app-window", "Applis demandées", false, Some("cette session"));
            let rows: Vec<(String, String)> = p
                .get("apps")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_object)
                        .map(|o| {
                            let get = |k: &str| o.get(k).and_then(Value::as_str).filter(|v| !v.is_empty());
                            let name = get("name").or(get("exe")).unwrap_or("Appli").to_owned();
                            let tier = get("label").map(str::to_owned).unwrap_or_else(|| crate::tools::computer::tier_label(get("tier").unwrap_or("full")).to_owned());
                            let value = match get("exe").filter(|e| Some(*e) != get("name")) {
                                Some(e) => format!("{tier} · {e}"),
                                None => tier,
                            };
                            (name, value)
                        })
                        .collect()
                })
                .unwrap_or_default();
            kv(ui, &rows);
            if let Some(r) = s("reason").or_else(|| input.get("reason").and_then(Value::as_str).filter(|v| !v.is_empty()).map(str::to_owned)) {
                text_body(ui, &clip(&r, 600));
            }
        }),
        // McpConfig : nom, portée, commande ou adresse, noms des variables et en-têtes (jamais
        // leurs valeurs), ce qui change.
        Some("mcp_config") => preview_frame(ui, |ui| {
            let server = p.get("server").cloned().unwrap_or(Value::Null);
            let get = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).filter(|x| !x.is_empty()).map(str::to_owned);
            let keys = |v: &Value, k: &str| v.get(k).and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", ")).filter(|x| !x.is_empty());
            let name = get(&server, "name").unwrap_or_else(|| "serveur".into());
            let connector = s("scope").as_deref() == Some("connector");
            let scope = match s("scope").as_deref() {
                Some("project") => "ce projet (.mcp.json)",
                Some("connector") => "connecteur",
                _ => "tous les projets",
            };
            preview_head(ui, "plug", &name, true, Some(scope));
            let stdio = get(&server, "type").is_none_or(|t| t == "stdio");
            let mut rows: Vec<(String, String)> = Vec::new();
            if stdio {
                if let Some(c) = get(&server, "command") {
                    rows.push(("Commande".into(), c));
                }
                if let Some(c) = get(&server, "cwd") {
                    rows.push(("Dossier".into(), c));
                }
                if let Some(e) = keys(&server, "env") {
                    rows.push(("Variables".into(), e));
                }
            } else {
                if let Some(u) = get(&server, "url") {
                    rows.push(("Adresse".into(), u));
                }
                rows.push(("Transport".into(), get(&server, "type").unwrap_or_default()));
                if let Some(h) = keys(&server, "headers") {
                    rows.push(("En-têtes".into(), h));
                }
            }
            if connector {
                let c = p.get("connector").cloned().unwrap_or(Value::Null);
                let on = |k: &str| c.get(k).and_then(Value::as_bool) != Some(false);
                let where_ = match (on("chat"), on("code")) {
                    (true, true) => "chat et Hector Code",
                    (true, false) => "chat seulement",
                    (false, true) => "Hector Code seulement",
                    (false, false) => "nulle part",
                };
                rows.push(("Disponible".into(), where_.into()));
                if let Some(cat) = get(&c, "catalog") {
                    rows.push(("Service".into(), cat));
                }
            }
            if server.get("enabled").and_then(Value::as_bool) == Some(false) {
                rows.push(("État".into(), "désactivé".into()));
            }
            kv(ui, &rows);
            let previous = p.get("previous").filter(|v| v.is_object());
            if let Some(prev) = previous {
                let before = get(prev, "command").or_else(|| get(prev, "url")).unwrap_or_default();
                if !before.is_empty() {
                    text_body(ui, &format!("Avant : {}", clip(&before, 300)));
                }
            }
            let action = s("action").unwrap_or_default();
            if stdio && matches!(action.as_str(), "add" | "update" | "enable") {
                text_body(ui, if connector { "Ce connecteur lancera cette commande sur votre ordinateur (chat et Hector Code)." } else { "Ce serveur lancera cette commande sur votre ordinateur à chaque session." });
            } else if connector && action == "add" {
                text_body(ui, "Si le service demande un compte, sa page de connexion s’ouvrira ensuite dans votre navigateur.");
            }
            // La raison est celle de la demande, affichée sous l'aperçu.
        }),
        // Monitor sur une source WebSocket (un Monitor sur commande a l'aperçu `command`).
        Some("monitor") => preview_frame(ui, |ui| {
            let url = s("url").or_else(|| input.get("url").map(as_text)).unwrap_or_default();
            preview_head(ui, "eye", &format!("Surveiller les messages WebSocket de {url}"), false, Some("arrière-plan"));
            let description = s("description").or_else(|| input.get("description").and_then(Value::as_str).filter(|d| !d.is_empty()).map(str::to_owned));
            if let Some(d) = description {
                text_body(ui, &clip(&d, 600));
            }
        }),
        Some("workflow") => preview_frame(ui, |ui| {
            let name = s("name").or_else(|| input.get("name").map(as_text).filter(|n| !n.is_empty())).unwrap_or_else(|| "Workflow".into());
            preview_head(ui, "list-checks", &name, false, Some("arrière-plan"));
            if let Some(d) = s("description") {
                text_body(ui, &clip(&d, 600));
            }
            let phases = workflow_phases(&p);
            if !phases.is_empty() {
                Frame::new().inner_margin(Margin { left: 12, right: 12, top: 0, bottom: 8 }).show(ui, |ui| {
                    ui.spacing_mut().item_spacing = vec2(0.0, 3.0);
                    for (i, (title, detail)) in phases.iter().enumerate() {
                        let mut job = LayoutJob::default();
                        job.wrap.max_width = ui.available_width();
                        job.append(&format!("{}. ", i + 1), 0.0, TextFormat::simple(egui::FontId::proportional(13.0), *TEXT_DIM));
                        job.append(title, 0.0, TextFormat::simple(strong(13.0), *TEXT));
                        if !detail.is_empty() {
                            job.append(&format!(" — {detail}"), 0.0, TextFormat::simple(egui::FontId::proportional(13.0), *TEXT_DIM));
                        }
                        let g = ui.fonts_mut(|f| f.layout_job(job));
                        ui.add(egui::Label::new(g).selectable(true));
                    }
                });
            }
            if let Some(script) = s("script") {
                workflow_script(ui, base.with("script"), &script);
            }
        }),
        _ => input_preview(ui, base, input),
    }
}

/// Texte d'un aperçu (description) sous son en-tête.
fn text_body(ui: &mut Ui, text: &str) {
    Frame::new().inner_margin(Margin::symmetric(12, 8)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.add(egui::Label::new(RichText::new(text).size(13.0).color(TEXT).line_height(Some(19.0))).wrap().selectable(true));
    });
}

/// Phases d'un aperçu de workflow : (titre, détail).
pub(crate) fn workflow_phases(p: &Value) -> Vec<(String, String)> {
    let Some(a) = p.get("phases").and_then(Value::as_array) else { return Vec::new() };
    a.iter()
        .filter_map(|ph| match ph {
            Value::String(t) => Some((t.trim().to_owned(), String::new())),
            Value::Object(o) => Some((
                o.get("title").map(as_text).unwrap_or_default().trim().to_owned(),
                o.get("detail").map(as_text).unwrap_or_default().trim().to_owned(),
            )),
            _ => None,
        })
        .filter(|(t, _)| !t.is_empty())
        .collect()
}

/// Script du workflow : repliable (ouvert par défaut : on approuve ce qu'on a vu),
/// coloré et défilant.
fn workflow_script(ui: &mut Ui, id: Id, script: &str) {
    let lines = script.lines().count();
    let mut open = ui.data(|d| d.get_temp::<bool>(id)).unwrap_or(true);
    let label = format!("Script ({})", hector_code_model::format::plural(lines as i64, "ligne", "lignes"));
    let w = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(w, 28.0), egui::Sense::hover());
    ui.painter().hline(rect.x_range(), rect.top() + 0.5, Stroke::new(1.0, BORDER));
    let g = ui.fonts_mut(|f| f.layout_no_wrap(label.clone(), egui::FontId::proportional(NOTE), *TEXT_DIM));
    let hit = Rect::from_min_size(rect.min, vec2(12.0 + 14.0 + 4.0 + g.size().x + 12.0, rect.height()));
    let resp = ui.interact(hit, id.with("toggle"), egui::Sense::click());
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, open, &label));
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    if resp.clicked() {
        open = !open;
        ui.data_mut(|d| d.insert_temp(id, open));
    }
    let color = hector_core::motion::mix(TEXT_DIM, TEXT, hector_core::motion::hover(ui.ctx(), resp.id, resp.hovered()));
    icons::chevron(ui, resp.id, pos2(rect.left() + 12.0 + 7.0, rect.center().y), 13.0, open, false, color);
    ui.painter().galley(pos2(rect.left() + 30.0, rect.center().y - g.size().y / 2.0), g, color);
    hector_core::widgets::focus_ring(ui, &resp, RADIUS_XS);
    if open {
        // Fenêtre courte : la carte (bornée à 58 % de l'écran) garde ses options visibles.
        let max = (ui.ctx().content_rect().height() * 0.2).clamp(120.0, 180.0);
        Frame::new().inner_margin(Margin { left: 10, right: 10, top: 0, bottom: 10 }).show(ui, |ui| {
            crate::common::code_view(ui, id, script, "javascript", max);
        });
    }
}

/// Repli sans aperçu : les paramètres de l'appel (`InputPreview`).
fn input_preview(ui: &mut Ui, base: Id, input: &Value) {
    let Some(o) = input.as_object() else { return };
    let entries: Vec<(&String, &Value)> = o.iter().filter(|(_, v)| !v.is_null() && v.as_str() != Some("")).collect();
    if entries.is_empty() {
        return;
    }
    let simple = entries.iter().all(|(_, v)| !v.is_object() && !v.is_array());
    preview_frame(ui, |ui| {
        if simple {
            let rows: Vec<(String, String)> = entries.iter().take(12).map(|(k, v)| ((*k).clone(), clip(&as_text(v), 600))).collect();
            kv(ui, &rows);
        } else {
            let json = serde_json::to_string_pretty(input).unwrap_or_default();
            pre(ui, base.with("json"), |ui| {
                ui.add(egui::Label::new(RichText::new(clip(&json, 4000)).font(hector_core::theme::mono(SMALL)).color(TEXT).line_height(Some(SMALL * 1.45))).wrap().selectable(true));
            });
        }
    });
}

/// Avertissement de commande destructrice (`.cp-danger`).
fn danger_box(ui: &mut Ui, text: &str) {
    let w = ui.available_width();
    let (top, _) = ui.allocate_exact_size(vec2(w, 1.0), egui::Sense::hover());
    ui.painter().hline(top.x_range(), top.center().y, Stroke::new(1.0, DANGER.gamma_multiply(0.35)));
    Frame::new().fill(DANGER.gamma_multiply(0.1)).inner_margin(Margin::symmetric(10, 8)).show(ui, |ui| {
        ui.set_width(w - 20.0);
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 0.0);
            ui.add_space(0.0);
            icons::show(ui, "alert", 15.0, DANGER);
            let mut job = LayoutJob::default();
            job.wrap.max_width = ui.available_width();
            job.append("Commande potentiellement destructrice :", 0.0, TextFormat::simple(strong(13.0), *DANGER));
            job.append(&format!(" {text}"), 0.0, TextFormat::simple(egui::FontId::proportional(13.0), *DANGER));
            let g = ui.fonts_mut(|f| f.layout_job(job));
            ui.add(egui::Label::new(g).selectable(true));
        });
    });
}

pub(crate) fn card(ui: &mut Ui, view: &mut PromptView, request: &PendingRequest, agent: &Agent, base: Id) -> Option<RequestResponse> {
    let PendingBody::Permission { tool, label, input, preview: pv, reason, suggestions } = &request.body else { return None };
    let opts = build_options(suggestions, agent.name);
    let ids: Vec<Id> = (0..opts.len()).map(|i| base.with(("opt", i))).collect();
    let deny_index = opts.len() - 1;
    let danger = pv.as_ref().filter(|p| p.get("type").and_then(Value::as_str) == Some("command")).and_then(|p| p.get("danger")).and_then(Value::as_str).filter(|d| !d.is_empty()).map(str::to_owned);
    let (title, question, icon) = describe(label, tool, pv.as_ref());
    let feedback_id = base.with("feedback");
    let mut response = None;

    // Clavier.
    let g = gate(ui, view, &ids, &[feedback_id]);
    if !view.busy {
        for key in allowed_keys(ui, view, &g) {
            match key_action(key, g.focus, opts.len(), danger.is_some(), view.feedback_open) {
                Some(KeyAct::Choose(i)) => {
                    consume(ui, key);
                    match &opts[i].1 {
                        Choice::Allow(r) => response = view.respond(r.clone()),
                        Choice::Deny => {
                            view.feedback_open = true;
                            view.focus_feedback = true;
                        }
                    }
                }
                Some(KeyAct::Deny) => {
                    consume(ui, key);
                    response = view.respond(RequestResponse::deny(None));
                }
                Some(KeyAct::FocusFeedback) => {
                    consume(ui, key);
                    view.focus_feedback = true;
                }
                Some(KeyAct::Move(d)) => {
                    consume(ui, key);
                    move_focus(ui, &ids, g.focus, d);
                }
                None => {}
            }
        }
    }

    let accent = if danger.is_some() { DANGER } else { ACCENT };
    let aria = format!("Demande d’autorisation : {title}");
    card_frame(ui, view, *accent, &aria, |ui, view| {
        let mut sub = Vec::new();
        if !label.is_empty() && label != tool {
            sub.push((format!("{label} · "), false));
        }
        sub.push((tool.clone(), true));
        head(ui, if danger.is_some() { "alert" } else { icon }, danger.is_some(), &title, &sub);
        if let Some((name, desc)) = agent_info(request.agent.as_ref()) {
            agent_line(ui, "Demande du sous-agent ", &name, &desc);
        }
        preview(ui, base, input, pv.as_ref());
        if !reason.is_empty() {
            para(ui, reason, false);
        }
        para(ui, &question, true);
        let options_only: Vec<PromptOption> = opts.iter().map(|(o, _)| o.clone()).collect();
        if let Some(i) = options(ui, &ids, &options_only, !view.busy, view.feedback_open.then_some(deny_index)) {
            match &opts[i].1 {
                Choice::Allow(r) => response = view.respond(r.clone()),
                Choice::Deny => {
                    view.feedback_open = true;
                    view.focus_feedback = true;
                }
            }
        }
        if view.feedback_open {
            ui.scope(|ui| {
                ui.spacing_mut().item_spacing.y = 6.0;
                let (_, enter, escape) = feedback_box(ui, view, feedback_id, 2, &format!("Que doit faire {} à la place ?", agent.name), &format!("Consigne pour {}", agent.name));
                if enter {
                    response = view.respond(RequestResponse::deny(Some(view.feedback.trim().to_owned())));
                } else if escape {
                    response = view.respond(RequestResponse::deny(None));
                }
                let send = if view.feedback.trim().is_empty() { "Refuser" } else { "Refuser et envoyer la consigne" };
                match actions_row(ui, "Entrée : envoyer · Maj+Entrée : nouvelle ligne · Échap : refuser sans consigne", &[("Retour", false, !view.busy), (send, true, !view.busy)]) {
                    Some(0) => {
                        view.feedback_open = false;
                        view.text_focus_prev = false;
                        ui.memory_mut(|m| m.surrender_focus(feedback_id));
                    }
                    Some(_) => response = view.respond(RequestResponse::deny(Some(view.feedback.trim().to_owned()))),
                    None => {}
                }
            });
        } else {
            view.text_focus_prev = false;
        }
        let n = opts.len().min(9);
        let first = if danger.is_some() {
            vec![FootPart::Warn("Commande à risque : Entrée désactivée, choisissez 1 pour confirmer".into())]
        } else {
            vec![FootPart::Key("Entrée"), FootPart::Text("Oui".into())]
        };
        footer(
            ui,
            &[
                first,
                vec![FootPart::Key("1"), FootPart::Text("–".into()), FootPart::Key(KEY_DIGITS[n - 1]), FootPart::Text("choisir".into())],
                vec![FootPart::Key("Échap"), FootPart::Text("Non".into())],
                vec![FootPart::Key("Maj"), FootPart::Text("+".into()), FootPart::Key("Tab"), FootPart::Text("mode".into())],
            ],
        );
    });
    response
}

const KEY_DIGITS: [&str; 9] = ["1", "2", "3", "4", "5", "6", "7", "8", "9"];

/// Arguments de l'appel répété en une ligne (JSON compact, borné) (`compactCall`).
pub(crate) fn compact_call(input: &Value, max: usize) -> String {
    clip(&serde_json::to_string(input).unwrap_or_default(), max)
}

/// Le même appel, avec les mêmes arguments, revient plusieurs fois de suite.
pub(crate) fn doom_card(ui: &mut Ui, view: &mut PromptView, request: &PendingRequest, agent: &Agent, base: Id) -> Option<RequestResponse> {
    let PendingBody::Permission { label, input, reason, .. } = &request.body else { return None };
    let repeated = input.as_object();
    let tool = repeated.and_then(|r| r.get("tool").or_else(|| r.get("name"))).map(as_text).filter(|t| !t.is_empty()).unwrap_or_else(|| "outil".into());
    let args_v = repeated.and_then(|r| ["input", "arguments", "args"].iter().find_map(|k| r.get(*k).filter(|v| !v.is_null()))).cloned().unwrap_or(Value::Object(Default::default()));
    let args = compact_call(&args_v, 600);
    let opts = [
        PromptOption { label: "Oui, continuer".into(), hint: format!("{} refait cet appel et poursuit son travail.", agent.name), hint_mono: false },
        PromptOption { label: "Non, arrêter".into(), hint: format!("Le tour s’arrête ; dites ensuite à {} comment procéder.", agent.name), hint_mono: false },
    ];
    let ids: Vec<Id> = (0..2).map(|i| base.with(("opt", i))).collect();
    let mut response = None;
    let g = gate(ui, view, &ids, &[]);
    if !view.busy {
        for key in allowed_keys(ui, view, &g) {
            let act = match key {
                PromptKey::Digit(1) => Some(RequestResponse::allow()),
                PromptKey::Digit(2) | PromptKey::Escape => Some(RequestResponse::deny(None)),
                PromptKey::Up | PromptKey::Down => {
                    consume(ui, key);
                    move_focus(ui, &ids, g.focus, if key == PromptKey::Down { 1 } else { -1 });
                    None
                }
                _ => None,
            };
            if let Some(r) = act {
                consume(ui, key);
                response = view.respond(r);
            }
        }
    }
    let title = if label.is_empty() { format!("{} répète le même appel", agent.name) } else { label.clone() };
    card_frame(ui, view, *ACCENT_HOVER, &format!("{} répète le même appel", agent.name), |ui, view| {
        head(ui, "repeat", false, &title, &[("Le même appel, avec les mêmes arguments, revient plusieurs fois de suite.".into(), false)]);
        if let Some((name, desc)) = agent_info(request.agent.as_ref()) {
            agent_line(ui, "Sous-agent ", &name, &desc);
        }
        preview_frame(ui, |ui| {
            preview_head(ui, "terminal", "Appel répété", false, None);
            pre(ui, base.with("call"), |ui| {
                let mut job = LayoutJob::default();
                job.wrap.max_width = ui.available_width();
                let mut bold = TextFormat::simple(hector_core::theme::mono(MONO), *ACCENT_HOVER);
                bold.line_height = Some(MONO * 1.5);
                job.append(&tool, 0.0, bold);
                let mut plain = TextFormat::simple(hector_core::theme::mono(MONO), *TEXT);
                plain.line_height = Some(MONO * 1.5);
                job.append(&format!("({args})"), 0.0, plain);
                let g = ui.fonts_mut(|f| f.layout_job(job));
                ui.add(egui::Label::new(g).selectable(true));
            });
        });
        if !reason.is_empty() {
            para(ui, reason, false);
        }
        para(ui, &format!("{} semble tourner en rond. Le laisser continuer ?", agent.name), true);
        match options(ui, &ids, &opts, !view.busy, None) {
            Some(0) => response = view.respond(RequestResponse::allow()),
            Some(_) => response = view.respond(RequestResponse::deny(None)),
            None => {}
        }
        footer(
            ui,
            &[
                vec![FootPart::Key("1"), FootPart::Text("continuer".into())],
                vec![FootPart::Key("2"), FootPart::Text("ou".into()), FootPart::Key("Échap"), FootPart::Text("arrêter".into())],
                vec![FootPart::Warn("Entrée désactivée : choix explicite".into())],
            ],
        );
    });
    response
}

/// Raccourci : cadre de carte.
fn card_frame<R>(ui: &mut Ui, view: &mut PromptView, accent: egui::Color32, label: &str, add: impl FnOnce(&mut Ui, &mut PromptView) -> R) -> R {
    super::card(ui, view, accent, label, add)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sugg(rule: Option<&str>, scope: Option<&str>, mode: Option<&str>, label: Option<&str>) -> PermissionSuggestion {
        PermissionSuggestion { rule: rule.map(Into::into), scope: scope.map(Into::into), mode: mode.map(Into::into), label: label.map(Into::into) }
    }

    #[test]
    fn options_follow_the_server_suggestions() {
        let opts = build_options(
            &[sugg(Some("Bash(npm test:*)"), Some("project"), None, None), sugg(None, None, Some("acceptEdits"), None), sugg(None, None, None, Some("rien")), sugg(Some("Write(*)"), Some("session"), None, Some("Toujours autoriser Write"))],
            "Hector",
        );
        let labels: Vec<&str> = opts.iter().map(|(o, _)| o.label.as_str()).collect();
        assert_eq!(
            labels,
            [
                "Oui",
                "Oui, et ne plus demander pour Bash(npm test:*) pour ce projet",
                "Oui, et passer en mode « Auto »",
                "Toujours autoriser Write",
                "Non, et dire à Hector quoi faire"
            ]
        );
        assert!(opts[1].0.hint_mono && opts[1].0.hint == "Bash(npm test:*)");
        assert_eq!(opts[1].1, Choice::Allow(RequestResponse::Permission { allow: true, rule: Some("Bash(npm test:*)".into()), scope: Some("project".into()), mode: None, feedback: None }));
        assert_eq!(opts[2].1, Choice::Allow(RequestResponse::Permission { allow: true, rule: None, scope: None, mode: Some("acceptEdits".into()), feedback: None }));
        assert_eq!(opts.last().unwrap().1, Choice::Deny);
        let opts = build_options(&[sugg(Some("Read(*)"), None, None, None)], "Claude Code");
        assert_eq!(opts[1].0.label, "Oui, et ne plus demander pour Read(*)");
        assert_eq!(opts[2].0.label, "Non, et dire à Claude Code quoi faire");
    }

    #[test]
    fn keyboard_decisions() {
        assert_eq!(key_action(PromptKey::Digit(2), FocusAt::Nowhere, 3, false, false), Some(KeyAct::Choose(1)));
        assert_eq!(key_action(PromptKey::Digit(4), FocusAt::Nowhere, 3, false, false), None);
        assert_eq!(key_action(PromptKey::Enter, FocusAt::Nowhere, 3, false, false), Some(KeyAct::Choose(0)));
        assert_eq!(key_action(PromptKey::Enter, FocusAt::Nowhere, 3, true, false), None, "commande à risque");
        assert_eq!(key_action(PromptKey::Enter, FocusAt::Option(2), 3, false, false), None, "le bouton répond");
        assert_eq!(key_action(PromptKey::Enter, FocusAt::Nowhere, 3, false, true), Some(KeyAct::FocusFeedback));
        assert_eq!(key_action(PromptKey::Escape, FocusAt::OutsideText, 3, false, false), Some(KeyAct::Deny));
        assert_eq!(key_action(PromptKey::Down, FocusAt::Nowhere, 3, false, false), Some(KeyAct::Move(1)));
    }

    #[test]
    fn titles_from_the_preview() {
        let p = json!({"type":"diff","path":"C:\\p\\src\\app.js","isNew":true});
        assert_eq!(describe("Écriture", "Write", Some(&p)), ("Création de fichier".into(), "Voulez-vous créer app.js ?".into(), "file-plus"));
        let p = json!({"type":"diff","displayPath":"src/app.js"});
        assert_eq!(describe("", "Edit", Some(&p)).1, "Voulez-vous appliquer ces modifications à app.js ?");
        let p = json!({"type":"command","shell":"powershell"});
        assert_eq!(describe("", "PowerShell", Some(&p)).0, "Commande PowerShell");
        let p = json!({"type":"browser","url":"https://www.ex.org/app"});
        assert_eq!(describe("", "PreviewStart", Some(&p)), ("Navigateur intégré".into(), "Voulez-vous ouvrir ex.org dans le navigateur ?".into(), "globe"));
        assert_eq!(describe("Navigation", "BrowserNavigate", None).2, "globe");
        let p = json!({"type":"fetch","domain":"ex.org"});
        assert_eq!(describe("", "WebFetch", Some(&p)).1, "Voulez-vous autoriser la lecture de ex.org ?");
        assert_eq!(describe("Lecture", "Read", None), ("Lecture".into(), "Voulez-vous autoriser cette action ?".into(), "shield"));
        let p = json!({"type":"monitor","url":"wss://flux.example.org/ws?x=1","description":"Erreurs"});
        assert_eq!(describe("", "Monitor", Some(&p)), ("Surveillance WebSocket".into(), "Voulez-vous surveiller les messages WebSocket de flux.example.org ?".into(), "eye"));
        let p = json!({"type":"workflow","name":"migration","phases":[{"title":"Inventaire","detail":"lister"},"Conversion",{"title":" "}],"script":"x"});
        assert_eq!(describe("", "Workflow", Some(&p)).1, "Voulez-vous lancer le workflow « migration » ?");
        assert_eq!(workflow_phases(&p), vec![("Inventaire".to_owned(), "lister".to_owned()), ("Conversion".to_owned(), String::new())]);
        let p = json!({"type":"keys","sequence":[{"key":"Down","repeat":2},{"key":"Enter"}],"description":"Pour « npm create vite », onglet « npm create »"});
        assert_eq!(describe("Onglets du terminal", "TerminalTabs", Some(&p)), ("Touches dans le terminal".into(), "Voulez-vous envoyer ces touches ?".into(), "terminal"));
        let p = json!({"type":"computer_access","apps":[{"name":"Paint","exe":"mspaint.exe","tier":"full"}],"reason":"dessiner"});
        assert_eq!(describe("Contrôle de l’ordinateur", "ComputerAccess", Some(&p)), ("Contrôle de l’ordinateur".into(), "Autorisez-vous Hector à utiliser cette appli pendant cette session ?".into(), "app-window"));
        let p = json!({"type":"computer_access","apps":[{"name":"Paint"},{"name":"Chrome","tier":"read"}]});
        assert_eq!(describe("", "ComputerAccess", Some(&p)).1, "Autorisez-vous Hector à utiliser ces applis pendant cette session ?");
        let p = json!({"type":"mcp_config","action":"add","scope":"user","server":{"name":"notes","type":"stdio","command":"npx -y notes-mcp","env":["API_KEY"]}});
        assert_eq!(describe("Serveurs MCP", "McpConfig", Some(&p)), ("Serveur MCP".into(), "Autorisez-vous Hector à ajouter ce serveur MCP ?".into(), "plug"));
        let p = json!({"type":"mcp_config","action":"disable","server":{"name":"notes"}});
        assert_eq!(describe("Serveurs MCP", "McpConfig", Some(&p)).1, "Autorisez-vous Hector à désactiver ce serveur MCP ?");
        let p = json!({"type":"mcp_config","action":"add","scope":"connector","server":{"name":"Wiki","type":"http","url":"https://wiki.example.com/mcp"},"connector":{"id":"wiki","chat":true,"code":true}});
        assert_eq!(describe("Connecteurs", "McpConfig", Some(&p)), ("Connecteur".into(), "Autorisez-vous Hector à ajouter ce connecteur ?".into(), "plug"));
    }

    #[test]
    fn subagent_and_repeated_call() {
        assert_eq!(agent_info(Some(&json!("explorateur"))), Some(("explorateur".into(), String::new())));
        assert_eq!(agent_info(Some(&json!({"subagent_type":"revue","description":"relit le code"}))), Some(("revue".into(), "relit le code".into())));
        assert_eq!(agent_info(Some(&json!({}))), Some(("sous-agent".into(), String::new())));
        assert_eq!(compact_call(&json!({"command":"ls"}), 600), "{\"command\":\"ls\"}");
        assert_eq!(compact_call(&json!({"a":"xxxxxxxxxx"}), 5), "{\"a\":…");
    }
}
