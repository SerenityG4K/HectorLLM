//! Menu rapide des outils du chat (bouton au-dessus de la zone de saisie) :
//! interrupteurs appliqués tout de suite (`POST /api/settings` avec `{ tools: { … } }`,
//! fusion superficielle côté serveur, via le `SettingsStore` partagé), lien vers
//! l'onglet complet des réglages, et avertissement quand la recherche web est
//! activée alors que le moteur choisi attend encore une adresse ou une clé.
//!
//! Le bouton montre l'état : « Outils », « Outils activés » ou « Web activé ».
//!
//! Section « Connecteurs » : un interrupteur par connecteur activé (disponibilité dans le
//! chat, `PATCH /api/connectors/:id`, puis relecture des réglages), et le lien vers
//! l'onglet des connecteurs.

use egui::{Align2, CornerRadius, CursorIcon, Frame, Label, Margin, PopupCloseBehavior, RectAlign, RichText, Role, Sense, Stroke, Ui, WidgetInfo, pos2, vec2};
use hector_core::api::ApiError;
use hector_core::theme::*;
use hector_core::widgets::{self, Btn, focus_ring, popup_frame};
use hector_core::{JsonExt, Request, SettingsTab, Shared, Task, icons, motion, task};
use serde_json::{Map, Value, json};

use crate::paint;

/// Interrupteur du menu : clé de `tools`, libellé, icône, valeur par défaut du serveur.
#[derive(Clone, Copy, Debug)]
pub struct Switch {
    pub key: &'static str,
    pub label: &'static str,
    pub icon: &'static str,
    pub default: bool,
}

const fn sw(key: &'static str, label: &'static str, icon: &'static str, default: bool) -> Switch {
    Switch { key, label, icon, default }
}

/// Interrupteur général (`tools.enabled`).
pub const MASTER: Switch = sw("enabled", "Outils", "sparkles", false);

/// Outils web (`browser` : navigateur intégré, un par discussion, actif par défaut).
pub const WEB: [Switch; 4] = [
    sw("webSearch", "Recherche web", "search", false),
    sw("webFetch", "Lecture de pages web", "globe", false),
    sw("browser", "Navigateur", "app-window", true),
    sw("research", "Recherche approfondie", "list-checks", false),
];

/// Autres outils (valeurs par défaut de `server/models/setting.js`).
pub const OTHERS: [Switch; 7] = [
    sw("schedules", "Tâches planifiées", "clock", true),
    sw("files", "Fichiers", "file-plus", true),
    sw("codeExecution", "Exécution de code", "code", true),
    sw("widgets", "Widgets", "image", true),
    sw("weather", "Météo", "cloud", false),
    sw("places", "Lieux", "house", false),
    sw("sports", "Sport", "circle-dot", false),
];

/// Libellé du lien vers l'onglet complet.
pub const ALL_SETTINGS: &str = "Tous les réglages des outils…";
/// Libellé du lien vers l'onglet des connecteurs.
pub const MANAGE_CONNECTORS: &str = "Gérer les connecteurs…";
pub const ADD_CONNECTOR: &str = "Ajouter un connecteur…";

/// Connecteur proposé dans le menu : (identifiant, nom, disponible dans le chat).
pub fn menu_connectors(settings: Option<&Value>) -> Vec<(String, String, bool)> {
    settings
        .map(|s| s.arr_of("connectors"))
        .unwrap_or(&[])
        .iter()
        .filter(|c| c.get("enabled") != Some(&Value::Bool(false)))
        .filter_map(|c| {
            let id = c.opt_str("id")?;
            Some((id.to_owned(), c.opt_str("name").unwrap_or(id).to_owned(), c.get("chat") != Some(&Value::Bool(false))))
        })
        .collect()
}
/// Libellé du lien de l'avertissement « moteur incomplet ».
pub const COMPLETE_SEARCH: &str = "Compléter dans les réglages";

const MENU_W: f32 = 300.0;

/// Lecture d'un booléen de `tools` (défaut du serveur si absent).
pub fn flag(tools: &Value, key: &str, default: bool) -> bool {
    tools.get(key).and_then(Value::as_bool).unwrap_or(default)
}

fn is_on(tools: &Value, s: &Switch) -> bool {
    flag(tools, s.key, s.default)
}

/// Le web est-il proposé au modèle (outils activés, recherche ou lecture de pages) ?
pub fn web_active(tools: &Value) -> bool {
    flag(tools, "enabled", false) && (flag(tools, "webSearch", false) || flag(tools, "webFetch", false))
}

/// Texte du bouton selon l'état des outils.
pub fn button_label(tools: &Value) -> &'static str {
    if web_active(tools) {
        "Web activé"
    } else if flag(tools, "enabled", false) {
        "Outils activés"
    } else {
        "Outils"
    }
}

/// Correctif envoyé pour un interrupteur. Allumer un outil quand l'interrupteur
/// général est éteint l'allume aussi : sans lui, l'outil ne serait jamais proposé.
pub fn toggle_patch(tools: &Value, key: &str, on: bool) -> Value {
    let mut t = Map::new();
    t.insert(key.to_owned(), json!(on));
    if on && key != MASTER.key && !flag(tools, MASTER.key, false) {
        t.insert(MASTER.key.to_owned(), json!(true));
    }
    json!({ "tools": t })
}

/// Moteur de recherche décrit par le serveur (`/api/settings/search-providers`).
#[derive(Clone, Debug, PartialEq, Default)]
pub struct SearchProvider {
    pub id: String,
    pub label: String,
    pub needs: Vec<String>,
}

pub fn parse_catalogue(v: &Value) -> Vec<SearchProvider> {
    v.arr_of("providers")
        .iter()
        .filter(|p| !p.str_of("id").is_empty())
        .map(|p| SearchProvider {
            id: p.str_of("id").to_owned(),
            label: p.str_of("label").to_owned(),
            needs: p.arr_of("needs").iter().filter_map(|n| n.as_str().map(str::to_owned)).collect(),
        })
        .collect()
}

/// Moteur choisi (`resolveProvider` du serveur) : une installation antérieure au
/// choix n'a pas de `searchProvider`, une URL SearXNG voulait dire « SearXNG ».
pub fn provider_id(tools: &Value) -> String {
    match tools.opt_str("searchProvider") {
        Some(p) => p.to_owned(),
        None if !tools.str_of("searxngUrl").trim().is_empty() => "searxng".into(),
        None => "builtin".into(),
    }
}

/// Ce qui manque au moteur choisi (`missingConfiguration` du serveur), ou rien.
pub fn missing_configuration(tools: &Value, catalogue: &[SearchProvider]) -> Option<String> {
    let id = provider_id(tools);
    let p = catalogue.iter().find(|p| p.id == id)?;
    let needs = |n: &str| p.needs.iter().any(|x| x == n);
    let empty = |k: &str| tools.str_of(k).trim().is_empty();
    if needs("url") && empty("searxngUrl") {
        Some(format!("{} : adresse manquante.", p.label))
    } else if needs("key") && empty("searchApiKey") {
        Some(format!("{} : clé d’API manquante.", p.label))
    } else if needs("engineId") && empty("searchEngineId") {
        Some(format!("{} : identifiant du moteur manquant.", p.label))
    } else {
        None
    }
}

/// Menu des outils : bouton, liste déroulante et catalogue des moteurs de recherche.
#[derive(Default)]
pub struct ToolsMenu {
    catalogue: Vec<SearchProvider>,
    catalogue_task: Option<Task<Result<Value, ApiError>>>,
    catalogue_asked: bool,
    connector_tasks: Vec<Task<Result<Value, ApiError>>>,
    connector_error: Option<String>,
}

impl ToolsMenu {
    /// Dessine le bouton et, s'il est ouvert, le menu.
    pub fn show(&mut self, ui: &mut Ui, shared: &mut Shared) {
        if !self.catalogue_asked {
            self.catalogue_asked = true;
            let api = shared.api.clone();
            self.catalogue_task = Some(Task::spawn(&shared.ctx, move || api.get("/api/settings/search-providers")));
        }
        if let Some(Ok(v)) = task::poll(&mut self.catalogue_task) {
            self.catalogue = parse_catalogue(&v);
        }
        let mut reload = false;
        for mut t in std::mem::take(&mut self.connector_tasks) {
            match t.take() {
                Some(Ok(_)) => reload = true,
                Some(Err(e)) => {
                    self.connector_error = Some(e.message);
                    reload = true;
                }
                None if t.is_pending() => self.connector_tasks.push(t),
                None => {}
            }
        }
        if reload {
            let (api, ctx) = (shared.api.clone(), shared.ctx.clone());
            shared.settings.load(&api, &ctx);
        }
        let connectors = menu_connectors(shared.settings.get());
        let mut connector_toggle: Option<(String, bool)> = None;
        let mut open_connectors = false;
        let tools = shared.settings.at("tools").cloned().unwrap_or_else(|| json!({}));
        let enabled = flag(&tools, MASTER.key, false);
        let label = button_label(&tools);
        let resp = Btn::subtle(label).icon(if web_active(&tools) { "globe" } else { "sparkles" }).small().show(ui);

        let mut patch = None;
        let mut open_settings = false;
        let missing = if flag(&tools, "webSearch", false) { missing_configuration(&tools, &self.catalogue) } else { None };
        let error = shared.settings.error.clone();
        egui::Popup::menu(&resp)
            .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
            .align(RectAlign::TOP_START)
            .align_alternatives(&[RectAlign::BOTTOM_START])
            .gap(6.0)
            .width(MENU_W)
            .frame(popup_frame())
            .show(|ui| {
                ui.set_width(MENU_W - 12.0);
                ui.spacing_mut().item_spacing.y = 0.0;
                if switch_row(ui, &MASTER, enabled, false, Some("Autoriser les appels d’outils")) {
                    patch = Some(toggle_patch(&tools, MASTER.key, !enabled));
                }
                section(ui, "Web");
                for s in &WEB {
                    let on = is_on(&tools, s);
                    if switch_row(ui, s, on, !enabled, None) {
                        patch = Some(toggle_patch(&tools, s.key, !on));
                    }
                }
                if let Some(m) = &missing {
                    if warning(ui, m) {
                        open_settings = true;
                        ui.close();
                    }
                }
                section(ui, "Autres outils");
                for s in &OTHERS {
                    let on = is_on(&tools, s);
                    if switch_row(ui, s, on, !enabled, None) {
                        patch = Some(toggle_patch(&tools, s.key, !on));
                    }
                }
                section(ui, "Connecteurs");
                for (id, name, on) in &connectors {
                    if switch_row_raw(ui, name, "plug", *on, !enabled, None) {
                        connector_toggle = Some((id.clone(), !on));
                    }
                }
                if let Some(e) = &self.connector_error {
                    hint(ui, e);
                }
                let link = if connectors.is_empty() { ADD_CONNECTOR } else { MANAGE_CONNECTORS };
                if widgets::menu_item(ui, Some(if connectors.is_empty() { "plus" } else { "settings" }), link, false).clicked() {
                    open_connectors = true;
                    ui.close();
                }
                if !enabled {
                    ui.add_space(4.0);
                    hint(ui, "Allumer un outil active aussi les appels d’outils. Il faut un modèle qui les prend en charge.");
                }
                if let Some(e) = &error {
                    ui.add_space(4.0);
                    Frame::new().inner_margin(Margin::symmetric(10, 4)).show(ui, |ui| {
                        ui.add(Label::new(RichText::new(e).size(12.5).color(DANGER_TEXT)).wrap());
                    });
                }
                ui.add_space(6.0);
                widgets::divider(ui);
                ui.add_space(6.0);
                if widgets::menu_item(ui, Some("settings"), ALL_SETTINGS, false).clicked() {
                    open_settings = true;
                    ui.close();
                }
            });
        if let Some(p) = patch {
            shared.settings.error = None;
            shared.save_settings(p);
        }
        if open_settings {
            shared.request(Request::OpenSettings(SettingsTab::Tools));
        }
        if open_connectors {
            shared.request(Request::OpenSettings(SettingsTab::Connectors));
        }
        if let Some((id, on)) = connector_toggle {
            self.connector_error = None;
            // Affiché tout de suite ; la relecture des réglages fait foi.
            if let Some(mut v) = shared.settings.get().cloned() {
                if let Some(c) = v.get_mut("connectors").and_then(Value::as_array_mut).and_then(|a| a.iter_mut().find(|c| c.str_of("id") == id)) {
                    c["chat"] = json!(on);
                }
                shared.settings.set(v);
            }
            // Un connecteur ne sert dans le chat qu'avec les appels d'outils.
            if on && !enabled {
                shared.save_settings(json!({ "tools": { MASTER.key: true } }));
            }
            let api = shared.api.clone();
            let path = format!("/api/connectors/{}", hector_core::api::enc(&id));
            self.connector_tasks.push(Task::spawn(&shared.ctx, move || api.patch(&path, &json!({ "chat": on }))));
        }
    }
}

/// Titre de section du menu.
fn section(ui: &mut Ui, title: &str) {
    ui.add_space(8.0);
    Frame::new().inner_margin(Margin { left: 10, right: 10, top: 0, bottom: 4 }).show(ui, |ui| {
        ui.label(RichText::new(title).font(strong(12.5)).color(TEXT_DIM));
    });
}

fn hint(ui: &mut Ui, text: &str) {
    Frame::new().inner_margin(Margin::symmetric(10, 4)).show(ui, |ui| {
        ui.add(Label::new(RichText::new(text).size(12.0).color(MUTED)).wrap());
    });
}

/// Ligne « icône, libellé, interrupteur » : toute la ligne bascule l'outil.
/// `dim` : l'outil est allumé mais l'interrupteur général est éteint.
fn switch_row(ui: &mut Ui, s: &Switch, on: bool, dim: bool, subtitle: Option<&str>) -> bool {
    switch_row_raw(ui, s.label, s.icon, on, dim, subtitle)
}

fn switch_row_raw(ui: &mut Ui, label: &str, icon: &str, on: bool, dim: bool, subtitle: Option<&str>) -> bool {
    let width = ui.available_width();
    let h = if subtitle.is_some() { 44.0 } else { 34.0 };
    let (rect, resp) = ui.allocate_exact_size(vec2(width, h), Sense::click());
    resp.widget_info(|| WidgetInfo::selected(Role::Switch, true, on, label));
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        let h = motion::hover(ui.ctx(), resp.id, resp.hovered() || resp.has_focus());
        if h > 0.0 {
            p.rect_filled(rect, CornerRadius::same(RADIUS_XS), BG_ELEV_2.gamma_multiply(h));
        }
        let alpha = if dim { 0.55 } else { 1.0 };
        let cy = rect.center().y;
        icons::paint_centered(ui, pos2(rect.left() + 10.0 + 8.0, cy), 15.0, icon, TEXT_DIM.gamma_multiply(alpha));
        let x = rect.left() + 10.0 + 16.0 + 10.0;
        match subtitle {
            Some(sub) => {
                p.text(pos2(x, cy - 8.0), Align2::LEFT_CENTER, label, strong(14.0), TEXT.gamma_multiply(alpha));
                p.text(pos2(x, cy + 9.0), Align2::LEFT_CENTER, sub, body(12.0), TEXT_DIM.gamma_multiply(alpha));
            }
            None => {
                // Nom long (connecteur) : tronqué avant l'interrupteur.
                let galley = paint::one_line(ui, label, body(14.0), TEXT.gamma_multiply(alpha), (rect.right() - 10.0 - 30.0 - 10.0 - x).max(40.0));
                paint::galley_left_center(ui, x, cy, galley, TEXT.gamma_multiply(alpha));
            }
        }
        // Interrupteur compact (mêmes jetons que `widgets::toggle`).
        let track = egui::Rect::from_center_size(pos2(rect.right() - 10.0 - 15.0, cy), vec2(30.0, 17.0));
        let t = motion::toward_eased(ui.ctx(), resp.id.with("knob"), on, motion::BASE, motion::firm).clamp(0.0, 1.0);
        p.rect_filled(track, CornerRadius::same(9), BORDER.lerp_to_gamma(*ACCENT, t).gamma_multiply(if dim && on { 0.6 } else { 1.0 }));
        let c = pos2(track.left() + 8.5 + t * 13.0, cy);
        p.add(widgets::raised_shape(egui::Rect::from_center_size(c, vec2(13.0, 13.0)), 7, *KNOB, Elevation::Resting, 1.0));
    }
    focus_ring(ui, &resp, RADIUS_XS);
    resp.clicked()
}

/// Avertissement « moteur incomplet » ; renvoie vrai si le lien est cliqué.
fn warning(ui: &mut Ui, text: &str) -> bool {
    let mut clicked = false;
    ui.add_space(4.0);
    Frame::new()
        .fill(*WARN_BG)
        .stroke(Stroke::new(1.0, WARN_BORDER))
        .corner_radius(RADIUS_XS)
        .inner_margin(Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                icons::show(ui, "alert", 14.0, WARN_TEXT);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 4.0;
                    let msg = format!("{text} La recherche web n’est pas proposée au modèle.");
                    ui.add(Label::new(RichText::new(msg).size(12.5).color(WARN_TEXT)).wrap());
                    if paint::text_button(ui, COMPLETE_SEARCH, 12.5, WARN_TEXT, true).clicked() {
                        clicked = true;
                    }
                });
            });
        });
    ui.add_space(4.0);
    clicked
}

#[cfg(test)]
mod tests {
    use super::*;

    fn catalogue() -> Vec<SearchProvider> {
        parse_catalogue(&json!({"providers": [
            {"id": "builtin", "label": "Moteurs intégrés", "needs": []},
            {"id": "searxng", "label": "Instance SearXNG", "needs": ["url"]},
            {"id": "brave", "label": "Brave Search API", "needs": ["key"]},
            {"id": "google", "label": "Google Programmable Search", "needs": ["key", "engineId"]}
        ]}))
    }

    #[test]
    fn button_tells_the_state() {
        assert_eq!(button_label(&json!({})), "Outils");
        assert_eq!(button_label(&json!({"webSearch": true})), "Outils", "web sans l'interrupteur général");
        assert_eq!(button_label(&json!({"enabled": true})), "Outils activés");
        assert_eq!(button_label(&json!({"enabled": true, "webFetch": true})), "Web activé");
        assert_eq!(button_label(&json!({"enabled": true, "webSearch": true})), "Web activé");
    }

    #[test]
    fn turning_a_tool_on_turns_tools_on() {
        assert_eq!(toggle_patch(&json!({"enabled": false}), "webSearch", true), json!({"tools": {"webSearch": true, "enabled": true}}));
        assert_eq!(toggle_patch(&json!({"enabled": true}), "webSearch", true), json!({"tools": {"webSearch": true}}));
        assert_eq!(toggle_patch(&json!({"enabled": false}), "files", false), json!({"tools": {"files": false}}));
        assert_eq!(toggle_patch(&json!({"enabled": true}), "enabled", false), json!({"tools": {"enabled": false}}));
    }

    #[test]
    fn connectors_in_the_menu() {
        assert!(menu_connectors(None).is_empty());
        let s = json!({ "connectors": [
            { "id": "notion", "name": "Notion", "enabled": true, "chat": true },
            { "id": "gh", "name": "GitHub", "chat": false },
            { "id": "off", "name": "Éteint", "enabled": false },
            { "name": "sans id" }
        ] });
        assert_eq!(menu_connectors(Some(&s)), vec![("notion".into(), "Notion".into(), true), ("gh".into(), "GitHub".into(), false)]);
    }

    #[test]
    fn defaults_follow_the_server() {
        let t = json!({});
        assert!(is_on(&t, &OTHERS[0]), "tâches planifiées actives par défaut");
        assert!(!is_on(&t, &WEB[0]));
        let browser = WEB.iter().find(|s| s.key == "browser").expect("navigateur");
        assert!(is_on(&t, browser), "navigateur actif par défaut, comme le serveur");
        assert!(!is_on(&json!({"schedules": false}), &OTHERS[0]));
    }

    #[test]
    fn missing_search_configuration() {
        let cat = catalogue();
        assert_eq!(missing_configuration(&json!({}), &cat), None, "moteurs intégrés");
        assert_eq!(missing_configuration(&json!({"searchProvider": "brave"}), &cat).as_deref(), Some("Brave Search API : clé d’API manquante."));
        assert_eq!(missing_configuration(&json!({"searchProvider": "brave", "searchApiKey": "k"}), &cat), None);
        assert_eq!(missing_configuration(&json!({"searchProvider": "searxng", "searxngUrl": " "}), &cat).as_deref(), Some("Instance SearXNG : adresse manquante."));
        assert_eq!(missing_configuration(&json!({"searxngUrl": "http://x"}), &cat), None, "ancien réglage : SearXNG renseigné");
        assert_eq!(
            missing_configuration(&json!({"searchProvider": "google", "searchApiKey": "k"}), &cat).as_deref(),
            Some("Google Programmable Search : identifiant du moteur manquant.")
        );
        assert_eq!(missing_configuration(&json!({"searchProvider": "inconnu"}), &cat), None);
        assert_eq!(missing_configuration(&json!({"searchProvider": "brave"}), &[]), None, "catalogue pas encore reçu");
    }
}
