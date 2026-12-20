//! Panneau « Fournisseurs & modèle » (`ProvidersPanel.jsx`) : sélecteur du modèle actif
//! groupé par fournisseur, liste des fournisseurs, ajout par préréglage.
//!
//! Ajouts, modifications et suppressions passent par `/api/providers` et s'appliquent
//! aussitôt ; le modèle actif reste un brouillon de la fenêtre (bouton « Enregistrer »).

use std::collections::{HashMap, HashSet};

use egui::{Align, CornerRadius, CursorIcon, Frame, Label, Layout, Margin, Rect, RichText, Role, Sense, Stroke, StrokeKind, Ui, UiBuilder, WidgetInfo, pos2, vec2};
use hector_core::api::{ApiError, enc};
use hector_core::providers::{self, KeyNeed, PRESETS, Preset};
use hector_core::task::{self, Task};
use hector_core::theme::*;
use hector_core::widgets::{self, Btn};
use hector_core::{JsonExt, Shared, icons};
use serde_json::{Value, json};

use crate::provider_form::{FormEvent, ProviderForm, Variant};
use crate::provider_logic::*;
use crate::ui;

/// Ce que le panneau demande à la fenêtre.
#[derive(Clone, Debug, PartialEq)]
pub enum PanelEvent {
    /// Change le brouillon du modèle actif.
    Select(Option<String>, Option<String>),
    /// Un fournisseur a été créé, modifié ou supprimé côté serveur.
    Changed,
}

enum Editing {
    Edit(String, Box<ProviderForm>),
    Add(Box<ProviderForm>),
}

type ModelsTask = Task<Result<Vec<ModelInfo>, String>>;

/// Suppression : liste relue et réglages du serveur (si c'était le fournisseur actif).
type DeleteResult = Result<(Option<Vec<Value>>, Option<Value>), String>;

pub struct ProvidersPanel {
    providers: Vec<Value>,
    list_task: Option<Task<Result<Value, ApiError>>>,
    initial_list: bool,
    models_by: HashMap<String, ModelsState>,
    model_tasks: Vec<(String, u64, ModelsTask)>,
    seq: HashMap<String, u64>,
    requested: HashSet<String>,
    editing: Option<Editing>,
    menu_open: bool,
    confirm_id: Option<String>,
    busy_id: Option<String>,
    list_error: Option<String>,
    status: Option<String>,
    toggle_tasks: Vec<(Value, bool, Task<Result<Value, ApiError>>)>,
    delete_task: Option<(Value, bool, Task<DeleteResult>)>,
    /// Hauteur du texte de chaque carte (centrage vertical du pictogramme et des actions).
    card_heights: HashMap<String, f32>,
}

impl ProvidersPanel {
    /// `initial` : fournisseurs déjà connus (affichés en attendant la liste fraîche).
    pub fn new(initial: Vec<Value>, shared: &Shared) -> Self {
        let mut p = ProvidersPanel {
            providers: initial,
            list_task: None,
            initial_list: true,
            models_by: HashMap::new(),
            model_tasks: Vec::new(),
            seq: HashMap::new(),
            requested: HashSet::new(),
            editing: None,
            menu_open: false,
            confirm_id: None,
            busy_id: None,
            list_error: None,
            status: None,
            toggle_tasks: Vec::new(),
            delete_task: None,
            card_heights: HashMap::new(),
        };
        p.refresh(shared);
        p
    }

    fn refresh(&mut self, shared: &Shared) {
        let api = shared.api.clone();
        self.list_task = Some(Task::spawn(&shared.ctx, move || api.get("/api/providers")));
    }

    fn load_models(&mut self, id: &str, shared: &Shared) {
        self.requested.insert(id.to_owned());
        let seq = self.seq.entry(id.to_owned()).or_insert(0);
        *seq += 1;
        let seq = *seq;
        let previous = self.models_by.get(id).map(|s| s.models.clone()).unwrap_or_default();
        self.models_by.insert(id.to_owned(), ModelsState { status: ModelsStatus::Loading, models: previous });
        let api = shared.api.clone();
        let path = format!("/api/providers/{}/models", enc(id));
        let t = Task::spawn(&shared.ctx, move || api.get(&path).map(|v| normalize_models(&v)).map_err(|e| e.message));
        self.model_tasks.push((id.to_owned(), seq, t));
    }

    fn reset_messages(&mut self) {
        self.status = None;
        self.list_error = None;
    }

    fn taken_labels(&self, except: Option<&str>) -> Vec<String> {
        self.providers.iter().filter(|p| Some(id_of(p)) != except).map(|p| p.str_of("label").to_owned()).collect()
    }

    fn poll(&mut self, shared: &Shared, events: &mut Vec<PanelEvent>, active_pid: Option<&str>) {
        if let Some(res) = task::poll(&mut self.list_task) {
            match res {
                Ok(v) => self.providers = provider_list(v),
                Err(e) if self.initial_list => self.list_error = Some(format!("Liste des fournisseurs indisponible : {}", e.message)),
                Err(_) => {}
            }
            self.initial_list = false;
        }
        let mut still = Vec::new();
        for (id, seq, mut t) in self.model_tasks.drain(..) {
            match t.take() {
                Some(res) => {
                    if self.seq.get(&id) == Some(&seq) {
                        let state = match res {
                            Ok(models) => ModelsState { status: ModelsStatus::Ok, models },
                            Err(e) => ModelsState { status: ModelsStatus::Error(e), models: Vec::new() },
                        };
                        self.models_by.insert(id, state);
                    }
                }
                None if t.is_pending() => still.push((id, seq, t)),
                None => {}
            }
        }
        self.model_tasks = still;

        let mut toggles = Vec::new();
        for (p, on, mut t) in std::mem::take(&mut self.toggle_tasks) {
            match t.take() {
                Some(Ok(_)) => {
                    events.push(PanelEvent::Changed);
                    if on {
                        self.load_models(id_of(&p), shared);
                    }
                    self.refresh(shared);
                }
                Some(Err(e)) => {
                    let id = id_of(&p).to_owned();
                    for x in self.providers.iter_mut().filter(|x| id_of(x) == id) {
                        x["enabled"] = json!(!on);
                    }
                    self.list_error = Some(format!("{} : {}", name_of(&p), e.message));
                }
                None if t.is_pending() => toggles.push((p, on, t)),
                None => {}
            }
        }
        self.toggle_tasks = toggles;

        if let Some((p, was_active, t)) = self.delete_task.as_mut() {
            if let Some(res) = t.take() {
                let (p, was_active) = (p.clone(), *was_active);
                self.delete_task = None;
                self.busy_id = None;
                match res {
                    Ok((list, fresh)) => {
                        events.push(PanelEvent::Changed);
                        let id = id_of(&p).to_owned();
                        self.confirm_id = None;
                        if matches!(&self.editing, Some(Editing::Edit(eid, _)) if *eid == id) {
                            self.editing = None;
                        }
                        self.status = Some(format!("« {} » a été supprimé.", name_of(&p)));
                        let list = list.unwrap_or_else(|| self.providers.iter().filter(|x| id_of(x) != id).cloned().collect());
                        self.providers = list;
                        if was_active || active_pid == Some(id.as_str()) {
                            let (pid, model) = selection_after_delete(&self.providers, fresh.as_ref());
                            events.push(PanelEvent::Select(pid, model));
                        }
                    }
                    Err(e) => self.list_error = Some(format!("Suppression impossible : {e}")),
                }
            }
        }
    }

    fn toggle_enabled(&mut self, p: &Value, on: bool, shared: &Shared) {
        self.reset_messages();
        let id = id_of(p).to_owned();
        for x in self.providers.iter_mut().filter(|x| id_of(x) == id) {
            x["enabled"] = json!(on);
        }
        let api = shared.api.clone();
        let path = format!("/api/providers/{}", enc(&id));
        let t = Task::spawn(&shared.ctx, move || api.patch(&path, &json!({ "enabled": on })));
        self.toggle_tasks.push((p.clone(), on, t));
    }

    fn remove(&mut self, p: &Value, was_active: bool, shared: &Shared) {
        self.reset_messages();
        let id = id_of(p).to_owned();
        self.busy_id = Some(id.clone());
        let api = shared.api.clone();
        let t = Task::spawn(&shared.ctx, move || {
            api.delete(&format!("/api/providers/{}", enc(&id))).map_err(|e| e.message)?;
            let list = api.get("/api/providers").ok().map(provider_list);
            let fresh = if was_active { api.get("/api/settings").ok() } else { None };
            Ok((list, fresh))
        });
        self.delete_task = Some((p.clone(), was_active, t));
    }

    fn handle_saved(&mut self, saved: Value, created: bool, shared: &Shared, events: &mut Vec<PanelEvent>) {
        events.push(PanelEvent::Changed);
        self.editing = None;
        let id = id_of(&saved).to_owned();
        match self.providers.iter_mut().find(|x| id_of(x) == id) {
            Some(x) => *x = saved.clone(),
            None => self.providers.push(saved.clone()),
        }
        let name = name_of(&saved);
        self.status = Some(if created {
            format!("« {name} » a été ajouté : choisissez l’un de ses modèles dans « Modèle actif ».")
        } else {
            format!("« {name} » a été enregistré.")
        });
        if enabled(&saved) {
            self.load_models(&id, shared);
        }
        self.refresh(shared);
    }

    /// Dessine le panneau ; `active` est le brouillon (fournisseur, modèle) de la fenêtre.
    pub fn ui(&mut self, ui: &mut Ui, shared: &Shared, active_pid: Option<&str>, active_model: Option<&str>) -> Vec<PanelEvent> {
        let mut events = Vec::new();
        self.poll(shared, &mut events, active_pid);
        // Modèles de chaque fournisseur activé (une fois ; rechargés après modification).
        let to_load: Vec<String> =
            self.providers.iter().filter(|p| enabled(p) && !self.requested.contains(id_of(p))).map(|p| id_of(p).to_owned()).collect();
        for id in to_load {
            self.load_models(&id, shared);
        }

        let active = match (active_pid, active_model) {
            (Some(p), Some(m)) => Some((p, m)),
            _ => None,
        };
        let active_provider = active_pid.and_then(|id| self.providers.iter().find(|p| id_of(p) == id)).cloned();

        // --- Modèle actif ---
        ui::h3(ui, "Modèle actif", true);
        let groups = model_groups(&self.providers, &self.models_by, active);
        let text = select_text(&self.providers, &groups, active);
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let w = ui.available_width() - 44.0;
            ui.allocate_ui_with_layout(vec2(w, 0.0), Layout::top_down(Align::Min), |ui| {
                ui::field(ui, "Modèle", |ui| {
                    if let Some((pid, model)) = ui::grouped_select(ui, "pv-active-model", &text, &groups, active, w) {
                        events.push(PanelEvent::Select(Some(pid), Some(model)));
                    }
                });
            });
            ui.vertical(|ui| {
                ui.add_space(19.0);
                if ui::ghost_icon_button(ui, "refresh", "Actualiser les listes de modèles", vec2(36.0, 34.0), false).clicked() {
                    let ids: Vec<String> = self.providers.iter().filter(|p| enabled(p)).map(|p| id_of(p).to_owned()).collect();
                    for id in ids {
                        self.load_models(&id, shared);
                    }
                }
            });
        });
        if let Some(pid) = active_pid {
            if let Some(ModelsState { status: ModelsStatus::Error(e), .. }) = self.models_by.get(pid) {
                ui.add_space(8.0);
                let name = active_provider.as_ref().map(name_of).unwrap_or_else(|| pid.to_owned());
                ui::error_line(ui, &format!("{name} injoignable : {e}"), 13.0);
            }
        }
        if let Some(p) = active_provider.as_ref().filter(|p| providers::is_cloud(p)) {
            ui.add_space(10.0);
            ui::notice(
                ui,
                "cloud",
                &format!(
                    "Avec un fournisseur cloud, vos messages et les contenus envoyés aux outils quittent votre machine vers {} et sont facturés sur votre compte.",
                    providers::vendor(p)
                ),
                false,
            );
        }

        // --- Fournisseurs ---
        ui::h3(ui, "Fournisseurs", false);
        if let Some(e) = self.list_error.clone() {
            ui::error_line(ui, &e, 13.0);
            ui.add_space(10.0);
        }
        if let Some(s) = self.status.clone() {
            ui::status_line(ui, &s);
            ui.add_space(10.0);
        }
        let adding = matches!(self.editing, Some(Editing::Add(_)));
        if self.providers.is_empty() && !adding {
            ui.add(Label::new(RichText::new("Aucun fournisseur : ajoutez-en un pour discuter avec un modèle.").size(12.5).color(TEXT_DIM)).wrap());
            ui.add_space(10.0);
        }

        let list = self.providers.clone();
        for (i, p) in list.iter().enumerate() {
            if i > 0 {
                ui.add_space(8.0);
            }
            let id = id_of(p).to_owned();
            if let Some(Editing::Edit(eid, form)) = self.editing.as_mut() {
                if *eid == id {
                    match form.show(ui, shared) {
                        Some(FormEvent::Saved { provider, created, .. }) => self.handle_saved(provider, created, shared, &mut events),
                        Some(FormEvent::Cancel) => self.editing = None,
                        None => {}
                    }
                    continue;
                }
            }
            self.card(ui, p, active_pid, active_model, shared);
        }

        // --- Ajout ---
        ui.add_space(10.0);
        if let Some(Editing::Add(form)) = self.editing.as_mut() {
            match form.show(ui, shared) {
                Some(FormEvent::Saved { provider, created, .. }) => self.handle_saved(provider, created, shared, &mut events),
                Some(FormEvent::Cancel) => self.editing = None,
                None => {}
            }
        } else {
            if ui::menu_button(ui, "plus", "Ajouter un fournisseur", self.menu_open).clicked() {
                self.menu_open = !self.menu_open;
            }
            if self.menu_open {
                ui.add_space(8.0);
                if let Some(kind) = self.preset_menu(ui) {
                    self.reset_messages();
                    self.menu_open = false;
                    self.confirm_id = None;
                    let taken = self.taken_labels(None);
                    self.editing = Some(Editing::Add(Box::new(ProviderForm::new(kind, None, &taken, Variant::Settings, true))));
                }
                if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                    self.menu_open = false;
                }
            }
        }
        ui::muted_hint(ui, "Les fournisseurs sont enregistrés dès que vous validez leur fiche ; « Enregistrer » applique le modèle actif.");
        events
    }

    /// Menu des préréglages (deux colonnes : cloud, puis compatibles et locaux).
    fn preset_menu(&mut self, ui: &mut Ui) -> Option<&'static str> {
        let mut picked = None;
        Frame::new()
            .fill(*BG_ELEV)
            .stroke(Stroke::new(1.0, BORDER))
            .corner_radius(RADIUS)
            .inner_margin(Margin::same(8))
            .shadow(egui::epaint::Shadow { offset: [0, 8], blur: 24, spread: 0, color: text_shadow(0.12) })
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                let col_w = (ui.available_width() - 4.0) / 2.0;
                for (title, cloud) in [("Cloud · clé API", true), ("Compatible OpenAI et serveurs locaux", false)] {
                    Frame::new().inner_margin(Margin { left: 8, right: 8, top: 6, bottom: 2 }).show(ui, |ui| {
                        ui.label(RichText::new(title.to_uppercase()).size(12.5).color(TEXT_DIM).extra_letter_spacing(0.5));
                    });
                    let presets: Vec<&'static Preset> = PRESETS.iter().filter(|p| p.cloud == cloud).collect();
                    for row in presets.chunks(2) {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 4.0;
                            for preset in row {
                                if preset_item(ui, preset, col_w).clicked() {
                                    picked = Some(preset.kind);
                                }
                            }
                        });
                        ui.add_space(4.0);
                    }
                }
            });
        picked
    }

    fn card(&mut self, ui: &mut Ui, p: &Value, active_pid: Option<&str>, active_model: Option<&str>, shared: &Shared) {
        let id = id_of(p).to_owned();
        let name = name_of(p);
        let cloud = providers::is_cloud(p);
        let preset = providers::preset_for(p.str_of("type"));
        let badge = providers::type_name(p.str_of("type"));
        let is_active = active_pid == Some(id.as_str()) && active_model.is_some();
        let on = enabled(p);
        let base_url = p.str_of("baseUrl").to_owned();
        let show_url = preset.is_none_or(|pr| !pr.cloud || (!base_url.is_empty() && base_url.trim_end_matches('/') != pr.base_url));
        let mut toggle_to = None;
        let mut edit = false;
        let mut ask_delete = false;
        Frame::new()
            .fill(*BG_ELEV)
            .stroke(Stroke::new(1.0, BORDER))
            .corner_radius(RADIUS)
            .inner_margin(Margin::symmetric(12, 10))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 10.0;
                // Pictogramme et actions centrés sur la hauteur du texte (mesurée à l'image
                // précédente), comme `align-items: center`.
                let row_h = self.card_heights.get(&id).copied().unwrap_or(32.0);
                let mut measured = row_h;
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = 12.0;
                    let actions_w = 40.0 + 6.0 + 30.0 + 4.0 + 30.0;
                    let main_w = ui.available_width() - 32.0 - actions_w - 24.0;
                    ui.vertical(|ui| {
                        if !on {
                            ui.multiply_opacity(0.55);
                        }
                        ui.add_space(((row_h - 32.0) / 2.0).max(0.0));
                        ui::glyph(ui, cloud, 32.0, 16.0);
                    });
                    let main = ui.allocate_ui_with_layout(vec2(main_w, 0.0), Layout::top_down(Align::Min), |ui| {
                        if !on {
                            ui.multiply_opacity(0.55);
                        }
                        ui.spacing_mut().item_spacing.y = 3.0;
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = vec2(6.0, 4.0);
                            ui.label(RichText::new(&name).font(strong(14.0)).color(TEXT));
                            if !badge.is_empty() && badge.to_lowercase() != p.str_of("label").to_lowercase() {
                                ui::pill(ui, &badge, TEXT_DIM, BG_ELEV_2, BORDER);
                            }
                            if cloud {
                                ui::pill(ui, "Cloud", ON_ACCENT_SOFT, ACCENT.gamma_multiply(0.2), ACCENT.gamma_multiply(0.9));
                            } else {
                                ui::pill(ui, "Local", TEXT_DIM, BG_ELEV, BORDER);
                            }
                            if is_active {
                                ui::pill(ui, "Modèle actif", ON_ACCENT, ACCENT, ACCENT);
                            }
                        });
                        let key_need = preset.map(|pr| pr.key);
                        let shows_key = p.bool_of("hasApiKey") || !matches!(key_need, Some(KeyNeed::None) | Some(KeyNeed::Advanced));
                        if shows_key || (show_url && !base_url.is_empty()) {
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing = vec2(12.0, 2.0);
                                if shows_key {
                                    if p.bool_of("hasApiKey") {
                                        // Icône et texte côte à côte (écart 5), dans la rangée qui se replie.
                                        icons::show(ui, "key", 13.0, TEXT_DIM);
                                        ui.add_space(-7.0);
                                        ui.label(RichText::new(format!("Clé enregistrée {}", providers::key_hint(p))).size(12.5).color(TEXT_DIM));
                                    } else {
                                        let r = ui.label(RichText::new("Aucune clé").size(12.5).color(TEXT_DIM));
                                        if let Some(env) = preset.map(|pr| pr.env).filter(|e| !e.is_empty()) {
                                            r.on_hover_text(format!("La variable d’environnement {env} est utilisée si elle est définie."));
                                        }
                                    }
                                }
                                if show_url && !base_url.is_empty() {
                                    // Sur la même ligne si la place suffit, sinon seule et tronquée.
                                    let full = ui.fonts_mut(|f| f.layout_no_wrap(base_url.clone(), mono(12.0), *TEXT_DIM).size().x);
                                    let w = if full <= ui.available_width() { full + 1.0 } else { ui.max_rect().width() };
                                    widgets::truncated_label(ui, &base_url, mono(12.0), TEXT_DIM, w);
                                }
                            });
                        }
                    });
                    measured = main.response.rect.height().max(32.0);
                    let rest = ui.available_rect_before_wrap();
                    let actions = Rect::from_min_size(pos2(rest.left(), rest.top() + ((row_h - 30.0) / 2.0).max(0.0)), vec2(rest.width(), 30.0));
                    ui.scope_builder(UiBuilder::new().max_rect(actions).layout(Layout::right_to_left(Align::Center)), |ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        if widgets::IconBtn::new("trash", &format!("Supprimer {name}")).size(30.0, 15.0).danger().show(ui).clicked() {
                            ask_delete = true;
                        }
                        if widgets::IconBtn::new("pencil", &format!("Modifier {name}")).size(30.0, 15.0).show(ui).clicked() {
                            edit = true;
                        }
                        ui.add_space(6.0);
                        let mut v = on;
                        let tip = if is_active && on {
                            "Fournisseur du modèle actif : choisissez d’abord un autre modèle."
                        } else if on {
                            "Désactiver"
                        } else {
                            "Activer"
                        };
                        let r = widgets::toggle_enabled(ui, &mut v, &format!("Activer {name}"), !(is_active && on)).on_hover_text(tip);
                        if r.changed() {
                            toggle_to = Some(v);
                        }
                    });
                });
                if (measured - row_h).abs() > 0.5 {
                    self.card_heights.insert(id.clone(), measured);
                    ui.ctx().request_repaint();
                }
                if self.confirm_id.as_deref() == Some(id.as_str()) {
                    self.confirm_block(ui, p, &name, is_active, shared);
                }
            });
        if let Some(v) = toggle_to {
            self.toggle_enabled(p, v, shared);
        }
        if edit {
            self.reset_messages();
            self.menu_open = false;
            self.confirm_id = None;
            let taken = self.taken_labels(Some(&id));
            self.editing = Some(Editing::Edit(id.clone(), Box::new(ProviderForm::new(p.str_of("type"), Some(p.clone()), &taken, Variant::Settings, true))));
        }
        if ask_delete {
            self.reset_messages();
            self.confirm_id = Some(id);
        }
    }

    fn confirm_block(&mut self, ui: &mut Ui, p: &Value, name: &str, is_active: bool, shared: &Shared) {
        let busy = self.busy_id.as_deref() == Some(id_of(p));
        let mut text = format!("Supprimer « {name} » ?");
        if p.bool_of("hasApiKey") {
            text.push_str(" Sa clé API sera effacée de cette machine.");
        }
        if is_active {
            text.push_str(" C’est le fournisseur du modèle actif : un autre sera choisi.");
        }
        Frame::new()
            .fill(DANGER.gamma_multiply(0.07))
            .stroke(Stroke::new(1.0, DANGER.gamma_multiply(0.45)))
            .corner_radius(RADIUS_SM)
            .inner_margin(Margin::symmetric(10, 8))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                // Texte à gauche, boutons à droite, centrés l'un sur l'autre.
                let buttons_w = 180.0;
                let w = (ui.available_width() - buttons_w - 12.0).max(160.0);
                let text_h = ui.fonts_mut(|f| f.layout(text.clone(), body(13.0), *TEXT, w).size().y);
                let row_h = text_h.max(28.0);
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = 12.0;
                    ui.allocate_ui_with_layout(vec2(w, row_h), Layout::top_down(Align::Min), |ui| {
                        ui.set_min_height(row_h);
                        ui.add_space(((row_h - text_h) / 2.0).max(0.0));
                        ui.add(Label::new(RichText::new(&text).size(13.0).color(TEXT)).wrap());
                    });
                    let rest = ui.available_width();
                    ui.allocate_ui_with_layout(vec2(rest, row_h), Layout::right_to_left(Align::Center), |ui| {
                        ui.set_min_height(row_h);
                        ui.spacing_mut().item_spacing.x = 8.0;
                        let label = if busy { "Suppression…" } else { "Supprimer" };
                        if Btn::danger(label).small().enabled(!busy).show(ui).clicked() {
                            let was_active = is_active;
                            self.remove(p, was_active, shared);
                        }
                        if Btn::ghost("Annuler").small().show(ui).clicked() {
                            self.confirm_id = None;
                        }
                    });
                });
            });
    }
}

/// Élément du menu des préréglages (`.pv-menu-item`) : pictogramme, titre, description.
fn preset_item(ui: &mut Ui, preset: &Preset, width: f32) -> egui::Response {
    let title = ui.fonts_mut(|f| f.layout(preset.title.to_owned(), strong(13.5), *TEXT, width - 54.0));
    let desc = ui.fonts_mut(|f| f.layout(preset.desc.to_owned(), body(12.0), *TEXT_DIM, width - 54.0));
    let h = (title.size().y + 1.0 + desc.size().y + 16.0).max(44.0);
    let (rect, resp) = ui.allocate_exact_size(vec2(width, h), Sense::click());
    resp.widget_info(|| WidgetInfo::labeled(Role::MenuItem, true, preset.title));
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    if resp.hovered() || resp.has_focus() {
        ui.painter().rect(rect, CornerRadius::same(RADIUS_SM), BG_ELEV_2, Stroke::new(1.0, BORDER), StrokeKind::Inside);
    }
    let g = Rect::from_min_size(rect.min + vec2(8.0, 8.0), vec2(28.0, 28.0));
    let (fill, color) = if preset.cloud { (ACCENT.gamma_multiply(0.24), ON_ACCENT_SOFT) } else { (BG_ELEV_2.gamma_multiply(1.0), TEXT_DIM) };
    let fill = if resp.hovered() && !preset.cloud { *BG_HOVER } else { fill };
    ui.painter().rect_filled(g, CornerRadius::same(RADIUS_SM), fill);
    icons::paint_centered(ui, g.center(), 15.0, if preset.cloud { "cloud" } else { "server" }, *color);
    let x = g.right() + 10.0;
    let y = rect.top() + 8.0;
    let th = title.size().y;
    ui.painter().galley(pos2(x, y), title, *TEXT);
    ui.painter().galley(pos2(x, y + th + 1.0), desc, *TEXT_DIM);
    widgets::focus_ring(ui, &resp, RADIUS_SM);
    resp
}
