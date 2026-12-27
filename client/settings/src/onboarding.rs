//! Assistant de premier démarrage (`Onboarding.jsx`) : bienvenue → premier fournisseur
//! (serveur local ou API cloud avec clé, même formulaire que les réglages, test de
//! connexion et modèle par défaut) → prénom. À la fin, les réglages sont enregistrés
//! avec `onboarded: true`, plus le fournisseur et le modèle actifs si l'étape 2 a été
//! validée (« Continuer » enregistre le fournisseur via `/api/providers`).

use egui::text::{LayoutJob, TextFormat};
use egui::{Align, CornerRadius, CursorIcon, Frame, Label, Layout, Margin, RichText, Role, ScrollArea, Sense, Stroke, StrokeKind, Ui, WidgetInfo, pos2, vec2};
use hector_core::task::{self, Task};
use hector_core::theme::*;
use hector_core::widgets::{self, Btn, Input};
use hector_core::{ApiError, JsonExt, Shared, buddy, icons, motion};
use serde_json::{Value, json};

use crate::provider_form::{FormEvent, ProviderForm, Variant};
use crate::provider_logic::{id_of, provider_list};
use crate::ui;

/// Choix proposés : type, nom, sous-titre, cloud.
const CHOICES: [(&str, &str, &str, bool); 6] = [
    ("lmstudio", "LM Studio", "Sur cette machine", false),
    ("llamacpp", "llama.cpp", "Sur cette machine", false),
    ("ollama", "Ollama", "Sur cette machine", false),
    ("anthropic", "Claude", "Anthropic · clé API", true),
    ("openai", "GPT", "OpenAI · clé API", true),
    ("gemini", "Gemini", "Google · clé API", true),
];

/// Correctif final de l'assistant.
pub fn finish_patch(name: &str, chosen: Option<&(String, Option<String>)>) -> Value {
    let mut patch = json!({ "userName": name.trim(), "onboarded": true });
    if let Some((pid, model)) = chosen {
        patch["activeProviderId"] = json!(pid);
        if let Some(m) = model.as_ref().filter(|m| !m.is_empty()) {
            patch["activeModel"] = json!(m);
        }
    }
    patch
}

/// Assistant de premier démarrage (`settings.onboarded` faux).
pub struct Onboarding {
    step: u8,
    providers: Option<Vec<Value>>,
    list_task: Option<Task<Result<Value, ApiError>>>,
    choice: &'static str,
    picked: bool,
    form: Option<ProviderForm>,
    continue_after_save: bool,
    chosen: Option<(String, Option<String>)>,
    name: String,
    focus_name: bool,
    finishing: Option<Task<Result<Value, ApiError>>>,
    finish_error: Option<String>,
    card_h: f32,
}

impl Onboarding {
    pub fn new(shared: &mut Shared) -> Self {
        // Fournisseurs déjà configurés (LM Studio et Ollama existent d'office).
        let api = shared.api.clone();
        let list_task = Some(Task::spawn(&shared.ctx, move || api.get("/api/providers")));
        Onboarding {
            step: 1,
            providers: None,
            list_task,
            choice: "lmstudio",
            picked: false,
            form: None,
            continue_after_save: false,
            chosen: None,
            name: shared.user_name(),
            focus_name: false,
            finishing: None,
            finish_error: None,
            card_h: 0.0,
        }
    }

    fn poll(&mut self, shared: &mut Shared) {
        if let Some(res) = task::poll(&mut self.list_task) {
            self.providers = Some(res.map(provider_list).unwrap_or_default());
        }
        if let Some(res) = task::poll(&mut self.finishing) {
            match res {
                Ok(v) if v.is_object() => {
                    shared.settings.set(v);
                    let (api, ctx) = (shared.api.clone(), shared.ctx.clone());
                    shared.providers.reload(&api, &ctx);
                }
                Ok(_) => self.finish_error = Some("Réponse du serveur illisible.".into()),
                Err(e) => self.finish_error = Some(e.message),
            }
        }
        // Formulaire du type choisi (recréé quand le choix change). Une instance du type
        // existe déjà : on la modifie au lieu d'en créer une seconde.
        if let Some(list) = &self.providers {
            if self.form.as_ref().is_none_or(|f| f.kind() != self.choice) {
                let existing = list.iter().find(|p| p.str_of("type") == self.choice).cloned();
                let taken: Vec<String> = list.iter().map(|p| p.str_of("label").to_owned()).collect();
                self.form = Some(ProviderForm::new(self.choice, existing, &taken, Variant::Onboarding, self.picked));
            }
        }
    }

    fn finish(&mut self, shared: &Shared) {
        if self.finishing.is_some() || self.name.trim().is_empty() {
            return;
        }
        self.finish_error = None;
        let patch = finish_patch(&self.name, self.chosen.as_ref());
        let api = shared.api.clone();
        self.finishing = Some(Task::spawn(&shared.ctx, move || api.post("/api/settings", &patch)));
    }

    /// Dessine l'assistant dans toute la fenêtre.
    pub fn ui(&mut self, ui: &mut Ui, shared: &mut Shared) {
        self.poll(shared);
        egui::CentralPanel::no_frame().frame(Frame::new().fill(*BG)).show(ui, |ui| {
            ScrollArea::vertical().id_salt("onboarding").auto_shrink([false, false]).show(ui, |ui| {
                let avail = ui.available_size();
                let card_w = (avail.x * 0.94).min(460.0);
                let top = ((avail.y - self.card_h) / 2.0).max(24.0);
                ui.add_space(top);
                let mut card_h = 0.0;
                ui.horizontal(|ui| {
                    ui.add_space(((avail.x - card_w) / 2.0).max(0.0));
                    let resp = Frame::new()
                        .fill(*BG_ELEV)
                        .stroke(Stroke::new(1.0, BORDER))
                        .corner_radius(RADIUS_LG)
                        .inner_margin(Margin { left: 30, right: 30, top: 32, bottom: 22 })
                        .shadow(Elevation::Modal.shadow())
                        .show(ui, |ui| {
                            ui.set_width(card_w - 60.0);
                            // Le cadre hérite de la rangée qui le centre : on revient en colonne.
                            ui.with_layout(Layout::top_down(Align::Min), |ui| {
                                ui.spacing_mut().item_spacing.y = 0.0;
                                // Chaque étape arrive en glissant depuis la droite, en fondu.
                                let t = hector_core::motion::appear(ui.ctx(), egui::Id::unique(("onboarding-step", self.step)), 0.0, motion::ENTER);
                                let e = hector_core::motion::ease::emphasized(t);
                                let enter = hector_core::motion::Entrance { opacity: (t * 1.8).min(1.0), transform: hector_core::motion::offset(vec2(16.0 * (1.0 - e), 0.0)) };
                                enter.show(ui, |ui| match self.step {
                                    1 => self.step_welcome(ui),
                                    2 => self.step_provider(ui, shared),
                                    _ => self.step_name(ui, shared),
                                });
                                dots(ui, self.step);
                            });
                        });
                    let card = resp.response.rect;
                    card_h = card.height();
                    // Après l'accueil, Hector Buddy suit les étapes depuis le bord de la carte.
                    if self.step > 1 {
                        buddy::show(ui, egui::Id::unique("onboarding-card"), buddy::Seat::card(card), &buddy::Scene::default());
                    }
                });
                ui.add_space(24.0);
                if (card_h - self.card_h).abs() > 0.5 {
                    self.card_h = card_h;
                    ui.ctx().request_repaint();
                }
            });
        });
    }

    fn step_welcome(&mut self, ui: &mut Ui) {
        ui.vertical_centered(|ui| {
            if !buddy::hero(ui, egui::Id::unique("onboarding-hero"), buddy::HERO, &buddy::Scene::default()) {
                let (rect, _) = ui.allocate_exact_size(vec2(64.0, 64.0), Sense::hover());
                ui.painter().circle_filled(rect.center(), 32.0, ACCENT.gamma_multiply(0.18));
                icons::paint_centered(ui, rect.center(), 34.0, "sparkles", ACCENT);
            }
            ui.add_space(16.0);
            title(ui, "Bienvenue dans HectorLLM", 26.0);
            ui.add_space(8.0);
            sub(ui, "Votre interface de chat pour modèles locaux (LM Studio, Ollama…) ou cloud (Claude, GPT, Gemini) avec votre propre clé API. Configurons l’essentiel en deux petites étapes.");
            ui.add_space(20.0);
            if Btn::primary("Commencer").min_width(140.0).show(ui).clicked() {
                self.step = 2;
            }
        });
    }

    fn step_provider(&mut self, ui: &mut Ui, shared: &mut Shared) {
        ui.vertical_centered(|ui| {
            title(ui, "Connectez un fournisseur", 21.0);
            ui.add_space(8.0);
            sub(ui, "Un serveur local garde tout sur votre machine ; un fournisseur cloud fonctionne avec votre clé API.");
        });
        ui.add_space(20.0);
        self.choices(ui);
        ui.add_space(16.0);

        let mut back = false;
        let mut skip = false;
        let mut cont = false;
        match self.form.as_mut() {
            None => {
                ui.label(RichText::new("Chargement…").size(12.5).color(TEXT_DIM));
                ui.add_space(8.0);
                actions(ui, true, false, "Continuer", false, &mut back, &mut skip, &mut cont);
            }
            Some(form) => {
                if let Some(FormEvent::Saved { provider, model, .. }) = form.show(ui, shared) {
                    let list = self.providers.get_or_insert_with(Vec::new);
                    let id = id_of(&provider).to_owned();
                    match list.iter_mut().find(|p| id_of(p) == id) {
                        Some(p) => *p = provider.clone(),
                        None => list.push(provider.clone()),
                    }
                    self.chosen = Some((id, Some(model).filter(|m| !m.is_empty())));
                    if self.continue_after_save {
                        self.step = 3;
                        self.focus_name = true;
                    }
                }
                if !form.saving() {
                    self.continue_after_save = false;
                }
                let saving = form.saving();
                let label = if saving { "Enregistrement…" } else { "Continuer" };
                ui.add_space(12.0);
                actions(ui, !saving, form.ready(), label, true, &mut back, &mut skip, &mut cont);
                if cont {
                    form.start_save(shared);
                    self.continue_after_save = form.saving();
                }
            }
        }
        if back {
            self.step = 1;
        }
        if skip {
            self.chosen = None;
            self.step = 3;
            self.focus_name = true;
        }
    }

    fn choices(&mut self, ui: &mut Ui) {
        let w = ui.available_width();
        let col = (w - 16.0) / 3.0;
        for (group, cloud) in [("Sur votre machine", false), ("Cloud · clé API", true)] {
            ui.label(RichText::new(group).font(strong(13.0)).color(TEXT_DIM));
            ui.add_space(8.0);
            let items: Vec<_> = CHOICES.iter().filter(|c| c.3 == cloud).collect();
            let h = items.iter().map(|c| choice_height(ui, c.2, col)).fold(0.0, f32::max);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                for (kind, name, subtitle, is_cloud) in items {
                    if choice_card(ui, name, subtitle, *is_cloud, self.choice == *kind, vec2(col, h)).clicked() && self.choice != *kind {
                        self.choice = kind;
                        self.picked = true;
                    }
                }
            });
            ui.add_space(8.0);
        }
    }

    fn step_name(&mut self, ui: &mut Ui, shared: &mut Shared) {
        ui.vertical_centered(|ui| {
            title(ui, "Comment doit-on vous appeler ?", 21.0);
            ui.add_space(8.0);
            sub(ui, "Votre prénom apparaîtra dans l’application.");
        });
        ui.add_space(20.0);
        let finishing = self.finishing.is_some();
        let mut enter = false;
        ui::field(ui, "Prénom", |ui| {
            let resp = Input::new(&mut self.name).hint("ex. Camille").id_salt("ob-name").show(ui).accessible_name("Prénom");
            if self.focus_name {
                resp.request_focus();
                self.focus_name = false;
            }
            enter = resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        });
        ui.add_space(14.0);
        if let Some(e) = self.finish_error.clone() {
            ui::error_line(ui, &e, 14.0);
            ui.add_space(8.0);
        }
        ui.add_space(8.0);
        let mut go = false;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            if Btn::ghost("Retour").show(ui).clicked() {
                self.step = 2;
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let label = if finishing { "Préparation…" } else { "C’est parti" };
                if Btn::primary(label).enabled(!finishing && !self.name.trim().is_empty()).show(ui).clicked() {
                    go = true;
                }
            });
        });
        if (go || enter) && !self.name.trim().is_empty() && !finishing {
            self.finish(shared);
        }
    }
}

/// Titre dégradé (`.ob-title` : du blush profond au taupe).
fn title(ui: &mut Ui, text: &str, size: f32) {
    let n = text.chars().count().max(2) as f32 - 1.0;
    let mut job = LayoutJob::default();
    for (i, ch) in text.chars().enumerate() {
        let color = ACCENT_HOVER.lerp_to_gamma(*TEXT, i as f32 / n);
        job.append(&ch.to_string(), 0.0, TextFormat::simple(heavy(size), color));
    }
    job.halign = Align::Center;
    ui.add(Label::new(job).wrap());
}

fn sub(ui: &mut Ui, text: &str) {
    ui.add(Label::new(RichText::new(text).size(14.0).color(TEXT_DIM).line_height(Some(21.0))).wrap());
}

/// Rangée « Retour · Configurer plus tard · Continuer » (`.ob-actions`).
#[allow(clippy::too_many_arguments)]
fn actions(ui: &mut Ui, enabled: bool, ready: bool, label: &str, with_continue: bool, back: &mut bool, skip: &mut bool, cont: &mut bool) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        if Btn::ghost("Retour").enabled(enabled).show(ui).clicked() {
            *back = true;
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            if with_continue && Btn::primary(label).enabled(ready).show(ui).clicked() {
                *cont = true;
            }
            if ui::link_button(ui, "Configurer plus tard", 13.0, MUTED, TEXT_DIM, enabled).clicked() {
                *skip = true;
            }
        });
    });
}

fn choice_height(ui: &mut Ui, subtitle: &str, width: f32) -> f32 {
    let h = ui.fonts_mut(|f| f.layout(subtitle.to_owned(), body(12.0), *TEXT_DIM, width - 20.0).size().y);
    10.0 + 28.0 + 6.0 + 18.0 + 6.0 + h + 10.0
}

/// Carte de choix d'un fournisseur (`.pv-choice`).
fn choice_card(ui: &mut Ui, name: &str, subtitle: &str, cloud: bool, pressed: bool, size: egui::Vec2) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    resp.widget_info(|| WidgetInfo::selected(Role::Button, true, pressed, name));
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    let on = motion::toward(ui.ctx(), resp.id.with("on"), pressed, motion::BASE);
    let border = motion::mix(BORDER, ACCENT, motion::hover(ui.ctx(), resp.id, resp.hovered()));
    let stroke = Stroke::new(1.0 + on, motion::mix(border, ACCENT_HOVER, on));
    ui.painter().rect(rect, CornerRadius::same(RADIUS), motion::mix(BG_ELEV, BG_ELEV.blend(ACCENT.gamma_multiply(0.14)), on), stroke, StrokeKind::Inside);
    let g = egui::Rect::from_min_size(rect.min + vec2(10.0, 10.0), vec2(28.0, 28.0));
    let (gfill, gcolor) = if cloud { (ACCENT.gamma_multiply(0.24), ON_ACCENT_SOFT) } else { (*BG_ELEV_2, TEXT_DIM) };
    ui.painter().rect_filled(g, CornerRadius::same(RADIUS_SM), gfill);
    icons::paint_centered(ui, g.center(), 15.0, if cloud { "cloud" } else { "server" }, gcolor);
    let y = g.bottom() + 6.0;
    ui.painter().text(pos2(rect.left() + 10.0, y), egui::Align2::LEFT_TOP, name, strong(14.0), *TEXT);
    let galley = ui.fonts_mut(|f| f.layout(subtitle.to_owned(), body(12.0), *TEXT_DIM, size.x - 20.0));
    ui.painter().galley(pos2(rect.left() + 10.0, y + 18.0 + 6.0), galley, *TEXT_DIM);
    widgets::focus_ring(ui, &resp, RADIUS);
    resp
}

/// Points de progression (`.ob-dots`).
fn dots(ui: &mut Ui, step: u8) {
    ui.add_space(22.0);
    ui.vertical_centered(|ui| {
        // Points des étapes ; celui de l'étape en cours s'allonge en une pastille qui
        // glisse d'une étape à l'autre.
        let (rect, _) = ui.allocate_exact_size(vec2(2.0 * 16.0 + 20.0, 7.0), Sense::hover());
        let mut glide = hector_core::motion::Glide::begin(ui, egui::Id::unique("onboarding-dots")).origin(rect.min);
        for i in 0..3u8 {
            let left = rect.left() + i as f32 * 16.0 + if i + 1 > step { 13.0 } else { 0.0 };
            if i + 1 == step {
                glide.set_target(egui::Rect::from_min_size(pos2(left, rect.top()), vec2(20.0, 7.0)));
            } else {
                ui.painter().circle_filled(pos2(left + 3.5, rect.center().y), 3.5, BORDER);
            }
        }
        glide.finish(ui, |r, a| egui::epaint::RectShape::filled(r, egui::CornerRadius::same(RADIUS_XS), ACCENT.gamma_multiply(a)).into());
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finish_patch_includes_the_chosen_model() {
        assert_eq!(finish_patch(" Alex ", None), json!({"userName": "Alex", "onboarded": true}));
        let chosen = ("lmstudio".to_owned(), Some("modele-test".to_owned()));
        assert_eq!(
            finish_patch("Alex", Some(&chosen)),
            json!({"userName": "Alex", "onboarded": true, "activeProviderId": "lmstudio", "activeModel": "modele-test"})
        );
        let no_model = ("ollama".to_owned(), None);
        assert_eq!(finish_patch("A", Some(&no_model))["activeModel"], Value::Null);
        assert!(finish_patch("A", Some(&no_model)).get("activeModel").is_none());
    }
}
