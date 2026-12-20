//! Formulaire d'un fournisseur (`ProviderForm` de `ProvidersPanel.jsx`), partagé par
//! les réglages et l'assistant de premier démarrage.
//!
//! Création (type) ou modification (instance). Le test de connexion n'enregistre rien ;
//! l'enregistrement crée puis MODIFIE la même instance aux appels suivants. La clé API
//! ne revient jamais du serveur : champ vide = clé conservée, « Supprimer la clé » =
//! `apiKey: null` à la validation.

use std::sync::atomic::{AtomicU64, Ordering};

use egui::{Align, CornerRadius, Frame, Label, Layout, Margin, RichText, Stroke, Ui, vec2};
use hector_core::api::enc;
use hector_core::providers::{self, KeyNeed};
use hector_core::task::{self, Task};
use hector_core::theme::*;
use hector_core::widgets::{self, Btn, Input};
use hector_core::{JsonExt, Shared, icons, util};
use serde_json::{Value, json};

use crate::provider_logic::*;
use crate::ui;

static NEXT_UID: AtomicU64 = AtomicU64::new(1);

/// Variante d'affichage.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Variant {
    /// Fiche encadrée des réglages (nom, options, pied « Annuler / Ajouter »).
    Settings,
    /// Assistant : formulaire nu, modèle par défaut choisi parmi ceux du test.
    Onboarding,
}

/// Ce qui s'est passé dans le formulaire.
#[derive(Clone, Debug)]
pub enum FormEvent {
    Saved { provider: Value, model: String, created: bool },
    Cancel,
}

pub struct ProviderForm {
    uid: u64,
    preset: FormPreset,
    variant: Variant,
    current: Option<Value>,
    f: FormFields,
    show_key: bool,
    test: TestState,
    test_seq: u64,
    test_task: Option<(u64, Task<TestState>)>,
    model: String,
    save_task: Option<Task<Result<Value, String>>>,
    error: Option<String>,
    advanced_open: bool,
    focus_pending: bool,
}

impl ProviderForm {
    /// `kind` : type à créer ; `provider` : instance à modifier (son type l'emporte).
    pub fn new(kind: &str, provider: Option<Value>, taken: &[String], variant: Variant, autofocus: bool) -> Self {
        let kind = provider.as_ref().map(|p| p.str_of("type").to_owned()).filter(|k| !k.is_empty()).unwrap_or_else(|| kind.to_owned());
        let preset = FormPreset::of(&kind);
        let opts = provider.as_ref().and_then(|p| p.get("options")).cloned().unwrap_or(Value::Null);
        let f = FormFields {
            label: match &provider {
                Some(p) if p.get("label").is_some_and(Value::is_string) => p.str_of("label").to_owned(),
                _ => unique_label(&preset.default_label, taken),
            },
            base_url: match &provider {
                Some(p) if p.get("baseUrl").is_some_and(Value::is_string) => p.str_of("baseUrl").to_owned(),
                _ => preset.base_url.clone(),
            },
            api_key: String::new(),
            clear_key: false,
            effort: opts.str_of("effort").to_owned(),
            reasoning_effort: opts.str_of("reasoningEffort").to_owned(),
            max_tokens: opts.get("maxTokens").and_then(Value::as_u64).filter(|n| *n > 0).map(|n| n.to_string()).unwrap_or_default(),
            thinking: opts.get("thinking") == Some(&Value::Bool(true)),
        };
        let advanced_open = advanced_open_initially(&preset, provider.as_ref());
        ProviderForm {
            uid: NEXT_UID.fetch_add(1, Ordering::Relaxed),
            preset,
            variant,
            current: provider,
            f,
            show_key: false,
            test: TestState::Idle,
            test_seq: 0,
            test_task: None,
            model: String::new(),
            save_task: None,
            error: None,
            advanced_open,
            focus_pending: autofocus,
        }
    }

    pub fn kind(&self) -> &str {
        &self.preset.kind
    }

    pub fn saving(&self) -> bool {
        self.save_task.is_some()
    }

    /// Le bouton de validation est-il actif ? (Assistant : test réussi et modèle choisi.)
    pub fn ready(&self) -> bool {
        match self.variant {
            Variant::Onboarding => matches!(self.test, TestState::Ok(_)) && !self.model.is_empty() && !self.saving(),
            Variant::Settings => !self.saving(),
        }
    }

    fn url(&self) -> String {
        clean_url(&self.f.base_url)
    }

    fn onboarding(&self) -> bool {
        self.variant == Variant::Onboarding
    }

    /// Toute modification de ce qui sert à se connecter rend le dernier test caduc.
    fn invalidate(&mut self) {
        self.test_seq += 1;
        self.test_task = None;
        self.test = TestState::Idle;
        self.model.clear();
        self.error = None;
    }

    fn run_test(&mut self, shared: &Shared) {
        let url = self.url();
        if let Some(msg) = url_error(&url) {
            self.test = TestState::Error(msg.to_owned());
            return;
        }
        self.test_seq += 1;
        self.error = None;
        self.test = TestState::Testing;
        let payload = connection_payload(&self.preset.kind, &url, &self.f, self.current.as_ref());
        let api = shared.api.clone();
        self.test_task = Some((self.test_seq, Task::spawn(&shared.ctx, move || test_outcome(api.post("/api/providers/test", &payload)))));
    }

    /// Lance l'enregistrement (création, puis modification de la même instance).
    pub fn start_save(&mut self, shared: &Shared) {
        if self.saving() {
            return;
        }
        if let Some(msg) = save_error(&self.f) {
            self.error = Some(msg.to_owned());
            return;
        }
        self.error = None;
        let payload = save_payload(&self.preset, self.current.as_ref(), &self.f);
        let id = self.current.as_ref().and_then(|c| c.opt_str("id")).map(str::to_owned);
        let kind = self.preset.kind.clone();
        let api = shared.api.clone();
        self.save_task = Some(Task::spawn(&shared.ctx, move || {
            let res = match &id {
                None => api.post("/api/providers", &payload),
                Some(id) => api.patch(&format!("/api/providers/{}", enc(id)), &payload),
            };
            let saved = unwrap_provider(res.map_err(|e| e.message)?);
            if saved.opt_str("id").is_some() {
                return Ok(saved);
            }
            // Réponse sans l'instance : on la retrouve dans la liste.
            let list = provider_list(api.get("/api/providers").unwrap_or_default());
            let found = match &id {
                None => list.iter().rev().find(|p| p.str_of("type") == kind),
                Some(id) => list.iter().find(|p| p.str_of("id") == id),
            };
            found.cloned().ok_or_else(|| "Le serveur n’a pas renvoyé le fournisseur enregistré.".to_owned())
        }));
    }

    /// Relève les tâches de fond.
    fn poll(&mut self) -> Option<FormEvent> {
        if let Some((seq, t)) = self.test_task.as_mut() {
            let seq = *seq;
            if let Some(outcome) = t.take() {
                self.test_task = None;
                if seq == self.test_seq {
                    if let TestState::Ok(models) = &outcome {
                        if !models.iter().any(|m| m.id == self.model) {
                            self.model = models.first().map(|m| m.id.clone()).unwrap_or_default();
                        }
                    }
                    self.test = outcome;
                }
            } else if !t.is_pending() {
                self.test_task = None;
            }
        }
        match task::poll(&mut self.save_task)? {
            Ok(saved) => {
                let created = self.current.as_ref().and_then(|c| c.opt_str("id")).is_none();
                self.current = Some(saved.clone());
                // La clé ne reste pas dans l'état de l'interface une fois enregistrée.
                self.f.api_key.clear();
                self.f.clear_key = false;
                Some(FormEvent::Saved { provider: saved, model: self.model.clone(), created })
            }
            Err(e) => {
                self.error = Some(e);
                None
            }
        }
    }

    /// Dessine le formulaire. En variante « Settings », dessine aussi son pied.
    pub fn show(&mut self, ui: &mut Ui, shared: &Shared) -> Option<FormEvent> {
        let mut event = self.poll();
        if self.onboarding() {
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 12.0;
                self.body(ui, shared, &mut event);
            });
        } else {
            let frame = Frame::new()
                .fill(*BG_ELEV)
                .stroke(Stroke::new(1.0, BORDER))
                .corner_radius(RADIUS)
                .inner_margin(Margin { left: 16, right: 14, top: 14, bottom: 14 });
            let resp = frame.show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 12.0;
                self.body(ui, shared, &mut event);
            });
            // Liseré d'accent à gauche (`border-left: 3px solid var(--accent)`).
            let r = resp.response.rect;
            let bar = egui::Rect::from_min_max(r.min, egui::pos2(r.left() + 3.0, r.bottom()));
            ui.painter().rect_filled(bar, CornerRadius { nw: RADIUS, sw: RADIUS, ne: 0, se: 0 }, ACCENT);
        }
        if event.is_some() {
            ui.ctx().request_repaint();
        }
        event
    }

    fn body(&mut self, ui: &mut Ui, shared: &Shared, event: &mut Option<FormEvent>) {
        let url = self.url();
        let probe = json!({ "type": self.preset.kind, "baseUrl": url, "label": self.f.label });
        let cloud = providers::is_cloud(&probe);
        let vendor = providers::vendor(&probe);
        let onboarding = self.onboarding();

        if !onboarding {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                ui::glyph(ui, cloud, 32.0, 16.0);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 1.0;
                    let title = match &self.current {
                        Some(c) if c.opt_str("id").is_some() => format!("Modifier « {} »", name_of(c)),
                        _ => format!("Ajouter : {}", self.preset.title),
                    };
                    ui.label(RichText::new(title).font(strong(14.0)).color(TEXT));
                    if !self.preset.desc.is_empty() {
                        ui.label(RichText::new(&self.preset.desc).size(12.5).color(TEXT_DIM));
                    }
                });
            });
            let placeholder = if self.preset.kind == "openai-compatible" { "ex. OpenRouter".to_owned() } else { self.preset.default_label.clone() };
            ui::field(ui, "Nom affiché", |ui| {
                let resp = Input::new(&mut self.f.label).hint(&placeholder).id_salt(("pv-label", self.uid)).show(ui).accessible_name("Nom affiché");
                if self.focus_pending {
                    resp.request_focus();
                    self.focus_pending = false;
                }
            });
        }

        if self.preset.kind == "openai-compatible" {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                ui.label(RichText::new("Exemples :").size(12.5).color(TEXT_DIM));
                for (label, base) in providers::COMPATIBLE_EXAMPLES {
                    if ui::chip(ui, label, url == *base).clicked() {
                        self.f.base_url = (*base).to_owned();
                        let current = self.f.label.trim().to_owned();
                        if current.is_empty() || providers::COMPATIBLE_EXAMPLES.iter().any(|(l, _)| *l == current) {
                            self.f.label = (*label).to_owned();
                        }
                        self.invalidate();
                    }
                }
            });
        }

        if !self.preset.cloud {
            self.url_field(ui);
        }
        if matches!(self.preset.key, KeyNeed::Required | KeyNeed::Optional) {
            self.key_field(ui, cloud, &vendor);
        }
        if !onboarding {
            self.type_options(ui);
        }

        // Paramètres avancés (`<details>`), filet supérieur.
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 12.0;
            let full = ui.available_rect_before_wrap();
            ui.painter().hline(full.x_range(), full.top(), Stroke::new(1.0, BORDER));
            ui.add_space(-2.0);
            ui::disclosure(ui, &mut self.advanced_open, "Paramètres avancés");
            if self.advanced_open {
                if self.preset.cloud {
                    self.url_field(ui);
                }
                if self.preset.key == KeyNeed::Advanced {
                    self.key_field(ui, cloud, &vendor);
                }
                if onboarding {
                    self.type_options(ui);
                }
                if self.preset.kind == "anthropic" {
                    let mut thinking = self.f.thinking;
                    ui::setting_body(
                        ui,
                        "Réflexion étendue (anciens modèles)",
                        "Pour les modèles Claude sans réflexion adaptative. Les modèles récents décident seuls de réfléchir.",
                        vec2(40.0, 22.0),
                        false,
                        |ui| widgets::toggle(ui, &mut thinking, "Réflexion étendue (anciens modèles)"),
                    );
                    self.f.thinking = thinking;
                }
                ui::field(ui, "Jetons de sortie max", |ui| {
                    Input::new(&mut self.f.max_tokens)
                        .hint("Par défaut")
                        .width(160.0)
                        .id_salt(("pv-max", self.uid))
                        .show(ui)
                        .accessible_name("Jetons de sortie max");
                    let tail = if self.preset.kind == "anthropic" {
                        format!(" (jusqu’à {} selon le modèle)", util::format_int(64_000))
                    } else {
                        " du fournisseur".to_owned()
                    };
                    ui::desc(ui, &format!("Vide = valeur par défaut{tail}."));
                });
            }
        });

        if cloud {
            ui::notice(
                ui,
                "cloud",
                &format!("Avec un fournisseur cloud, vos messages et les contenus envoyés aux outils quittent votre machine vers {vendor} et sont facturés sur votre compte."),
                false,
            );
        }
        if self.preset.kind == "anthropic" {
            ui::notice(
                ui,
                "alert",
                "Ici, l’API Claude se règle à l’usage avec une clé de la Console Anthropic. Votre abonnement Claude (Pro/Max) s’utilise dans Hector Code : créez une session avec le moteur « Claude Code · abonnement » (le Claude Code officiel, auquel vous vous connectez vous-même).",
                true,
            );
        }

        // Test de connexion.
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            let testing = self.test == TestState::Testing;
            let label = if testing { "Test en cours…" } else { "Tester la connexion" };
            if Btn::ghost(label).enabled(!testing && !self.saving()).show(ui).clicked() {
                self.run_test(shared);
            }
            match &self.test {
                TestState::Ok(models) if !models.is_empty() => {
                    icons::show(ui, "check", 15.0, ACCENT_HOVER);
                    ui.add_space(-5.0);
                    ui.label(RichText::new(models_found(models.len())).font(strong(13.0)).color(TEXT));
                }
                TestState::Ok(_) => {
                    let tail = match self.preset.kind.as_str() {
                        "lmstudio" => " : chargez un modèle dans LM Studio.",
                        "llamacpp" => " : lancez llama-server avec un modèle (-m) ou un dossier de modèles (--models-dir).",
                        _ => ".",
                    };
                    ui.add(Label::new(RichText::new(format!("Connexion réussie, mais aucun modèle n’est disponible{tail}")).size(13.0).color(TEXT_DIM)).wrap());
                }
                TestState::Error(e) => {
                    let e = e.clone();
                    ui.allocate_ui_with_layout(vec2(ui.available_width(), 0.0), Layout::top_down(Align::Min), |ui| ui::error_line(ui, &e, 13.0));
                }
                _ => {}
            }
        });

        if let TestState::Ok(models) = &self.test {
            if !models.is_empty() && !onboarding {
                let models = models.clone();
                egui::ScrollArea::vertical().id_salt(("pv-models", self.uid)).max_height(124.0).auto_shrink([false, true]).show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                        let max_w = ui.available_width();
                        for m in models.iter().take(12) {
                            ui::model_chip(ui, &m.label, false, max_w).on_hover_text(&m.id);
                        }
                        if models.len() > 12 {
                            ui::model_chip(ui, &format!("+{} autres", models.len() - 12), true, max_w);
                        }
                    });
                });
            }
            if !models.is_empty() && onboarding {
                let options: Vec<(String, String)> = models.iter().map(|m| (m.id.clone(), m.label.clone())).collect();
                ui::field(ui, "Modèle par défaut", |ui| {
                    let w = ui.available_width();
                    widgets::select(ui, ("ob-model", self.uid), &mut self.model, &options, w);
                });
            }
        }

        if let Some(e) = self.error.clone() {
            ui::error_line(ui, &e, 13.0);
        }

        if !onboarding {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let editing = self.current.as_ref().and_then(|c| c.opt_str("id")).is_some();
                let label = if self.saving() {
                    "Enregistrement…"
                } else if editing {
                    "Valider"
                } else {
                    "Ajouter"
                };
                if Btn::primary(label).enabled(self.ready()).show(ui).clicked() {
                    self.start_save(shared);
                }
                if Btn::ghost("Annuler").enabled(!self.saving()).show(ui).clicked() {
                    *event = Some(FormEvent::Cancel);
                }
            });
        }
    }

    fn url_field(&mut self, ui: &mut Ui) {
        let focus_here = self.onboarding() && !self.preset.cloud;
        let hint = if self.preset.base_url.is_empty() { "https://…/v1".to_owned() } else { self.preset.base_url.clone() };
        ui::field(ui, "URL de base", |ui| {
            let resp = Input::new(&mut self.f.base_url).mono().hint(&hint).id_salt(("pv-url", self.uid)).show(ui).accessible_name("URL de base");
            if focus_here && self.focus_pending {
                resp.request_focus();
                self.focus_pending = false;
            }
            if resp.changed() {
                self.invalidate();
            }
            if self.preset.kind == "openai-compatible" {
                ui::desc(ui, "L’adresse de l’API, qui se termine souvent par /v1.");
            }
            let url = clean_url(&self.f.base_url);
            if self.preset.cloud && !url.is_empty() && url != self.preset.base_url {
                let label = format!("Rétablir {}", self.preset.base_url);
                if ui::link_button(ui, &label, 12.5, TEXT_DIM, TEXT, true).clicked() {
                    self.f.base_url = self.preset.base_url.clone();
                    self.invalidate();
                }
            }
        });
    }

    fn key_field(&mut self, ui: &mut Ui, cloud: bool, vendor: &str) {
        let has_key = self.current.as_ref().is_some_and(|c| c.bool_of("hasApiKey"));
        let stored = has_key && !self.f.clear_key;
        let focus_here = self.onboarding() && self.preset.cloud;
        let label = if self.preset.key == KeyNeed::Required { "Clé API" } else { "Clé API (facultative)" };
        let placeholder = if stored {
            format!("Clé enregistrée {}", self.current.as_ref().map(providers::key_hint).unwrap_or_default())
        } else {
            self.preset.key_placeholder.clone()
        };
        ui::field(ui, label, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let w = ui.available_width() - 42.0;
                let resp = Input::new(&mut self.f.api_key)
                    .mono()
                    .password(!self.show_key)
                    .hint(&placeholder)
                    .width(w)
                    .id_salt(("pv-key", self.uid))
                    .show(ui)
                    .accessible_name(label);
                if focus_here && self.focus_pending {
                    resp.request_focus();
                    self.focus_pending = false;
                }
                if resp.changed() {
                    if !self.f.api_key.is_empty() {
                        self.f.clear_key = false;
                    }
                    self.invalidate();
                }
                let (icon, tip) = if self.show_key { ("eye-off", "Masquer la clé") } else { ("eye", "Afficher la clé") };
                if ui::ghost_icon_button(ui, icon, tip, vec2(36.0, 34.0), self.show_key).clicked() {
                    self.show_key = !self.show_key;
                }
            });
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                if !self.preset.key_url.is_empty() {
                    ui::external_link(ui, &format!("Créer une clé sur {}", self.preset.key_site), &self.preset.key_url);
                    ui.label(RichText::new("·").size(12.5).color(TEXT_DIM));
                }
                let to = if cloud { vendor } else { "ce serveur" };
                ui.label(RichText::new(format!("Conservée en local, envoyée uniquement à {to}.")).size(12.5).color(TEXT_DIM));
            });
            if has_key && self.f.api_key.is_empty() {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    if self.f.clear_key {
                        ui.label(RichText::new("La clé enregistrée sera supprimée à la validation.").size(12.5).color(TEXT_DIM));
                        if ui::link_button(ui, "La garder", 12.5, TEXT_DIM, TEXT, true).clicked() {
                            self.f.clear_key = false;
                        }
                    } else {
                        ui.label(RichText::new("Laissez vide pour conserver la clé enregistrée.").size(12.5).color(TEXT_DIM));
                        if ui::link_button(ui, "Supprimer la clé", 12.5, TEXT_DIM, TEXT, true).clicked() {
                            self.f.clear_key = true;
                            self.invalidate();
                        }
                    }
                });
            }
            if !self.onboarding() && !self.preset.env.is_empty() && self.f.api_key.is_empty() && !stored {
                ui::desc(ui, &format!("Sans clé, la variable d’environnement {} est utilisée si elle est définie.", self.preset.env));
            }
        });
    }

    fn type_options(&mut self, ui: &mut Ui) {
        let w = ui.available_width();
        if self.preset.kind == "anthropic" {
            let options = effort_options(ANTHROPIC_EFFORTS, &self.f.effort);
            ui::field(ui, "Effort", |ui| {
                widgets::select(ui, ("pv-effort", self.uid), &mut self.f.effort, &options, w);
                ui::desc(
                    ui,
                    "Automatique : HectorLLM n’envoie rien, l’API applique son réglage par défaut (chat comme Hector Code). Ignoré par les modèles qui ne le gèrent pas.",
                );
            });
        }
        if self.preset.kind == "openai" {
            let options = effort_options(OPENAI_EFFORTS, &self.f.reasoning_effort);
            ui::field(ui, "Effort de raisonnement", |ui| {
                widgets::select(ui, ("pv-reasoning", self.uid), &mut self.f.reasoning_effort, &options, w);
                ui::desc(ui, "Pour les modèles de raisonnement (GPT-5, o3, o4-mini…). Selon le modèle, certaines valeurs sont refusées par l’API.");
            });
        }
    }
}
