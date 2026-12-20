//! Fenêtre « Tâches planifiées » : liste (fréquence, prochaine exécution, dernier
//! résultat avec lien vers sa conversation, actif ou en pause, « Exécuter
//! maintenant », modifier, supprimer avec confirmation) et formulaire de création
//! et de modification. Chaque appel au serveur part sur un fil de travail ; ses
//! réponses (et ses erreurs, en français) reviennent par une boîte de réception.

use std::collections::HashMap;

use egui::{Align, Frame, Label, Layout, Margin, Rect, RichText, Stroke, Ui, pos2, vec2};
use hector_core::api::enc;
use hector_core::theme::*;
use hector_core::util::{ellipsize, now_ms};
use hector_core::widgets::{self, Btn, Dialog, DialogUi, Input, Tone};
use hector_core::{Api, Inbox, JsonExt, Shared, icons, providers};
use serde_json::Value;
use time::UtcOffset;

use super::model::{self, FREQUENCIES, Form, Frequency, Run, Schedule, WEEKDAYS};
use crate::paint;

/// Couleur des liens (comme les widgets du chat).
const LINK: Tok = WAIT_TEXT;

const INTRO: &str = "Hector exécute chaque consigne à l’heure dite, comme un message que vous lui enverriez, avec les mêmes outils. Les tâches tournent tant qu’HectorLLM est ouvert ; une échéance manquée est rattrapée au démarrage suivant.";

/// Résultat d'un travail de fond.
enum Msg {
    Listed(Result<Vec<Schedule>, String>),
    Saved(Result<Schedule, String>),
    Updated(Result<Schedule, String>),
    Deleted { id: String, result: Result<(), String> },
    Started { id: String, result: Result<(), String> },
    Models { provider: String, result: Result<Vec<String>, String> },
}

/// Modèles d'un fournisseur (sélecteur du formulaire).
enum Models {
    Loading,
    Ready(Vec<String>),
    Failed(String),
}

/// Formulaire ouvert (création ou modification).
struct Editor {
    /// Tâche modifiée ; `None` : création.
    id: Option<String>,
    form: Form,
    original: Form,
    error: Option<String>,
    /// Une erreur vient d'arriver : faire défiler le corps jusqu'au bandeau, qui est
    /// en haut du formulaire (on a souvent défilé jusqu'au pied pour valider).
    reveal: bool,
    saving: bool,
    focus: bool,
}

/// Ce que la fenêtre demande au mode Chat.
#[derive(Debug, Default, PartialEq)]
pub struct Out {
    pub close: bool,
    /// Ouvrir la conversation d'une exécution (la fenêtre se ferme).
    pub open_conversation: Option<String>,
    /// Une exécution manuelle vient de partir (relèves rapprochées).
    pub started: bool,
}

/// Demande faite dans la liste.
enum Action {
    New,
    Toggle(String, bool),
    Run(String),
    Edit(String),
    Delete(String, String),
    Open(String),
}

pub struct SchedulesPanel {
    api: Api,
    inbox: Inbox<Msg>,
    list: Vec<Schedule>,
    loaded: bool,
    error: Option<String>,
    editor: Option<Editor>,
    /// Exécutions manuelles en cours : tâche → début (ms).
    running: HashMap<String, i64>,
    confirm_delete: Option<(String, String)>,
    models: HashMap<String, Models>,
}

fn message(e: hector_core::ApiError) -> String {
    e.message
}

fn read_schedule(v: Value) -> Result<Schedule, String> {
    Schedule::from_value(&v).ok_or_else(|| "Réponse du serveur illisible.".to_owned())
}

/// Identifiants des modèles (`[…]` ou `{ models: […] }`, objets `{ id }` ou chaînes).
pub fn model_ids(v: &Value) -> Vec<String> {
    let list = v.as_array().map(Vec::as_slice).unwrap_or_else(|| v.arr_of("models"));
    list.iter().filter_map(|m| m.opt_str("id").map(str::to_owned).or_else(|| m.as_str().map(str::to_owned))).filter(|s| !s.is_empty()).collect()
}

impl SchedulesPanel {
    pub fn new(shared: &Shared) -> Self {
        let p = SchedulesPanel {
            api: shared.api.clone(),
            inbox: Inbox::new(&shared.ctx),
            list: Vec::new(),
            loaded: false,
            error: None,
            editor: None,
            running: HashMap::new(),
            confirm_delete: None,
            models: HashMap::new(),
        };
        p.reload();
        p
    }

    fn run(&self, f: impl FnOnce(&Api) -> Msg + Send + 'static) {
        let api = self.api.clone();
        self.inbox.sender().spawn(move |out| {
            out.send(f(&api));
        });
    }

    /// Relit la liste (après une exécution, une modification…).
    pub fn reload(&self) {
        self.run(|api| Msg::Listed(api.get("/api/schedules").map(|v| model::parse_list(&v)).map_err(message)));
    }

    /// Exécutions terminées signalées par le veilleur.
    pub fn on_runs(&mut self, runs: &[Run]) {
        for r in runs {
            self.running.remove(&r.schedule_id);
        }
        self.reload();
    }

    fn fetch_models(&mut self, provider: &str) {
        if provider.is_empty() || self.models.contains_key(provider) {
            return;
        }
        self.models.insert(provider.to_owned(), Models::Loading);
        let provider = provider.to_owned();
        self.run(move |api| {
            let result = api.get(&format!("/api/providers/{}/models", enc(&provider))).map(|v| model_ids(&v)).map_err(message);
            Msg::Models { provider, result }
        });
    }

    fn drain(&mut self) {
        for m in self.inbox.drain() {
            match m {
                Msg::Listed(Ok(list)) => {
                    // Une exécution manuelle terminée se voit à sa date de dernière exécution.
                    self.running.retain(|id, started| !list.iter().any(|s| &s.id == id && s.last_run.is_some_and(|t| t >= *started)));
                    self.list = list;
                    self.loaded = true;
                }
                Msg::Listed(Err(e)) => {
                    self.loaded = true;
                    self.error = Some(e);
                }
                Msg::Saved(result) => match result {
                    Ok(s) => {
                        match self.list.iter_mut().find(|x| x.id == s.id) {
                            Some(x) => *x = s,
                            None => self.list.push(s),
                        }
                        self.editor = None;
                        // Ordre du serveur (prochaine exécution d'abord).
                        self.reload();
                    }
                    Err(e) => {
                        if let Some(ed) = self.editor.as_mut() {
                            ed.error = Some(e);
                            ed.reveal = true;
                            ed.saving = false;
                        }
                    }
                },
                Msg::Updated(result) => match result {
                    Ok(s) => {
                        if let Some(x) = self.list.iter_mut().find(|x| x.id == s.id) {
                            *x = s;
                        }
                    }
                    Err(e) => {
                        self.error = Some(e);
                        self.reload();
                    }
                },
                Msg::Deleted { id, result } => match result {
                    Ok(()) => self.list.retain(|s| s.id != id),
                    Err(e) => self.error = Some(e),
                },
                Msg::Started { id, result } => {
                    if let Err(e) = result {
                        self.running.remove(&id);
                        self.error = Some(e);
                    }
                }
                Msg::Models { provider, result } => {
                    let entry = match result {
                        Ok(list) => Models::Ready(list),
                        Err(e) => Models::Failed(e),
                    };
                    self.models.insert(provider, entry);
                }
            }
        }
    }

    /// Dessine la fenêtre.
    pub fn show(&mut self, ctx: &egui::Context, shared: &Shared) -> Out {
        self.drain();
        let mut out = Out::default();
        let title = match &self.editor {
            None => "Tâches planifiées",
            Some(e) if e.id.is_none() => "Nouvelle tâche planifiée",
            Some(_) => "Modifier la tâche planifiée",
        };
        let closed = Dialog::new("chat-schedules", title).width(660.0).show(ctx, |d| {
            if self.editor.is_some() {
                self.form_view(d, shared);
            } else {
                self.list_view(d, &mut out);
            }
        });
        if let Some((id, title)) = self.confirm_delete.clone() {
            let text = format!("La tâche « {title} » sera supprimée. Les conversations qu’elle a déjà créées sont conservées.");
            match widgets::confirm(ctx, ("schedule-delete", &id), "Supprimer la tâche planifiée", &text, "Supprimer", true) {
                Some(true) => {
                    self.confirm_delete = None;
                    self.run(move |api| {
                        let result = api.delete(&format!("/api/schedules/{}", enc(&id))).map(|_| ()).map_err(message);
                        Msg::Deleted { id, result }
                    });
                }
                Some(false) => self.confirm_delete = None,
                None => {}
            }
        } else if closed {
            out.close = true;
        }
        // Prochaine exécution « dans 5 min » : l'affichage suit l'heure.
        ctx.request_repaint_after(std::time::Duration::from_secs(30));
        out
    }

    // --- Liste ----------------------------------------------------------------------------

    fn list_view(&mut self, d: &mut DialogUi<'_>, out: &mut Out) {
        let mut action = None;
        let now = now_ms();
        let offset = model::local_offset();
        d.body(|ui| {
            ui.spacing_mut().item_spacing.y = 10.0;
            ui.add(Label::new(RichText::new(INTRO).size(13.0).color(TEXT_DIM)).wrap());
            if let Some(e) = self.error.clone() {
                if widgets::banner(ui, Tone::Error, &e, true) {
                    self.error = None;
                }
            }
            if !self.loaded {
                ui.horizontal(|ui| {
                    widgets::spinner(ui, 16.0);
                    ui.label(RichText::new("Chargement…").size(13.5).color(TEXT_DIM));
                });
            } else if self.list.is_empty() {
                ui.add_space(12.0);
                widgets::empty_state(
                    ui,
                    "clock",
                    "Aucune tâche planifiée",
                    "Créez une tâche, ou demandez-la à Hector dans une discussion : « chaque matin à 8 h, résume-moi l’actualité ».",
                );
                ui.add_space(12.0);
            } else {
                for s in &self.list {
                    card(ui, s, self.running.contains_key(&s.id), now, offset, &mut action);
                }
            }
        });
        d.footer(|ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            if Btn::primary("Nouvelle tâche").icon("plus").show(ui).clicked() {
                action = Some(Action::New);
            }
            if Btn::ghost("Fermer").show(ui).clicked() {
                out.close = true;
            }
        });
        match action {
            Some(Action::New) => {
                let form = Form::new(model::today(now, offset));
                self.editor = Some(Editor { id: None, original: form.clone(), form, error: None, reveal: false, saving: false, focus: true });
            }
            Some(Action::Edit(id)) => {
                if let Some(s) = self.list.iter().find(|s| s.id == id) {
                    let form = Form::from_schedule(s, model::today(now, offset), offset);
                    let provider = form.provider_id.clone();
                    self.editor = Some(Editor { id: Some(id), original: form.clone(), form, error: None, reveal: false, saving: false, focus: true });
                    self.fetch_models(&provider);
                }
            }
            Some(Action::Toggle(id, on)) => {
                if let Some(s) = self.list.iter_mut().find(|s| s.id == id) {
                    s.enabled = on;
                }
                self.run(move |api| {
                    let body = serde_json::json!({ "enabled": on });
                    Msg::Updated(api.patch(&format!("/api/schedules/{}", enc(&id)), &body).map_err(message).and_then(read_schedule))
                });
            }
            Some(Action::Run(id)) => {
                self.running.insert(id.clone(), now);
                out.started = true;
                self.run(move |api| {
                    let result = api.post(&format!("/api/schedules/{}/run", enc(&id)), &serde_json::json!({})).map(|_| ()).map_err(message);
                    Msg::Started { id, result }
                });
            }
            Some(Action::Delete(id, title)) => self.confirm_delete = Some((id, title)),
            Some(Action::Open(conv)) => out.open_conversation = Some(conv),
            None => {}
        }
    }

    // --- Formulaire -------------------------------------------------------------------------

    fn form_view(&mut self, d: &mut DialogUi<'_>, shared: &Shared) {
        let Some(ed) = self.editor.as_mut() else { return };
        let mut submit = false;
        let mut cancel = false;
        let mut fetch = None;
        let models = &self.models;
        d.body(|ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            if let Some(e) = ed.error.clone() {
                let top = ui.cursor().min;
                if widgets::banner(ui, Tone::Error, &e, true) {
                    ed.error = None;
                }
                if std::mem::take(&mut ed.reveal) {
                    ui.scroll_to_rect(Rect::from_min_max(top, pos2(ui.max_rect().right(), ui.cursor().min.y)), Some(Align::Min));
                }
                ui.add_space(14.0);
            }
            let f = &mut ed.form;
            label(ui, "Titre");
            let r = Input::new(&mut f.title).hint("Ex. : Revue de presse tech").char_limit(model::MAX_TITLE).id_salt("schedule-title").show(ui).accessible_name("Titre de la tâche");
            if ed.focus {
                r.request_focus();
                ed.focus = false;
            }
            ui.add_space(14.0);
            label(ui, "Consigne");
            Input::new(&mut f.prompt)
                .hint("Ce qu’Hector doit faire à chaque exécution, comme un message que vous lui enverriez…")
                .multiline(5)
                .char_limit(model::MAX_PROMPT)
                .id_salt("schedule-prompt")
                .show(ui)
                .accessible_name("Consigne");
            ui.add_space(4.0);
            desc(ui, "Écrivez une consigne complète : elle s’exécute seule, sans le contexte de vos discussions.");
            ui.add_space(14.0);

            label(ui, "Fréquence");
            let options: Vec<(Frequency, String)> = FREQUENCIES.iter().map(|(f, l)| (*f, (*l).to_owned())).collect();
            widgets::select(ui, "schedule-frequency", &mut f.frequency, &options, 300.0);
            ui.add_space(12.0);
            frequency_fields(ui, f);
            ui.add_space(16.0);

            label(ui, "Destination");
            ui.spacing_mut().item_spacing.y = 6.0;
            if widgets::choice_card(ui, !f.same_conversation, Some("plus"), "Nouvelle conversation à chaque fois", "Chaque exécution crée une conversation datée.").clicked() {
                f.same_conversation = false;
            }
            if widgets::choice_card(ui, f.same_conversation, Some("repeat"), "Toujours la même conversation", "Les réponses s’ajoutent à une seule conversation, qui garde le fil.").clicked() {
                f.same_conversation = true;
            }
            ui.spacing_mut().item_spacing.y = 0.0;
            ui.add_space(16.0);

            if let Some(p) = model_fields(ui, f, shared, models) {
                fetch = Some(p);
            }
            ui.add_space(14.0);
            desc(ui, "Heures locales de cet ordinateur. Chaque exécution envoie la consigne à Hector, avec les outils activés dans le chat.");
        });
        d.footer(|ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            let label = match (ed.saving, ed.id.is_some()) {
                (true, _) => "Enregistrement…",
                (false, true) => "Enregistrer",
                (false, false) => "Créer la tâche",
            };
            if Btn::primary(label).enabled(!ed.saving).show(ui).clicked() {
                submit = true;
            }
            if Btn::ghost("Annuler").show(ui).clicked() {
                cancel = true;
            }
        });
        let mut request = None;
        if submit {
            let body = match &ed.id {
                None => ed.form.create_body(),
                Some(_) => ed.form.update_body(&ed.original),
            };
            match body {
                Err(e) => {
                    ed.error = Some(e);
                    ed.reveal = true;
                }
                Ok(b) => {
                    ed.error = None;
                    ed.saving = true;
                    request = Some((ed.id.clone(), b));
                }
            }
        }
        if cancel {
            self.editor = None;
        }
        if let Some(p) = fetch {
            self.fetch_models(&p);
        }
        if let Some((id, body)) = request {
            self.run(move |api| {
                let r = match id {
                    None => api.post("/api/schedules", &body),
                    Some(id) => api.patch(&format!("/api/schedules/{}", enc(&id)), &body),
                };
                Msg::Saved(r.map_err(message).and_then(read_schedule))
            });
        }
    }
}

/// Étiquette de champ.
fn label(ui: &mut Ui, text: &str) {
    widgets::field_label(ui, text);
    ui.add_space(5.0);
}

fn desc(ui: &mut Ui, text: &str) {
    ui.add(Label::new(RichText::new(text).size(12.5).color(TEXT_DIM)).wrap());
}

/// Champ de largeur fixe (étiquette au-dessus).
fn column<R>(ui: &mut Ui, width: f32, title: &str, add: impl FnOnce(&mut Ui) -> R) -> R {
    ui.allocate_ui_with_layout(vec2(width, 0.0), Layout::top_down(Align::Min), |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        label(ui, title);
        add(ui)
    })
    .inner
}

fn time_field(ui: &mut Ui, f: &mut Form) {
    column(ui, 110.0, "Heure", |ui| Input::new(&mut f.time).hint("HH:MM").width(110.0).id_salt("schedule-time").show(ui).accessible_name("Heure"));
}

/// Champs propres à la fréquence choisie.
fn frequency_fields(ui: &mut Ui, f: &mut Form) {
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 14.0;
        match f.frequency {
            Frequency::Once => {
                column(ui, 150.0, "Date", |ui| Input::new(&mut f.date).hint("AAAA-MM-JJ").width(150.0).id_salt("schedule-date").show(ui).accessible_name("Date"));
                time_field(ui, f);
            }
            Frequency::Hourly => {
                column(ui, 170.0, "Minute de chaque heure", |ui| {
                    Input::new(&mut f.minute).hint("0 à 59").width(110.0).id_salt("schedule-minute").show(ui).accessible_name("Minute")
                });
            }
            Frequency::Daily | Frequency::Weekdays => time_field(ui, f),
            Frequency::Weekly => {
                column(ui, 180.0, "Jour", |ui| {
                    let opts: Vec<(usize, String)> = WEEKDAYS.iter().enumerate().map(|(i, d)| (i, model::capitalize(d))).collect();
                    widgets::select(ui, "schedule-weekday", &mut f.weekday, &opts, 180.0)
                });
                time_field(ui, f);
            }
            Frequency::Monthly => {
                column(ui, 120.0, "Jour du mois", |ui| Input::new(&mut f.day).hint("1 à 31").width(120.0).id_salt("schedule-day").show(ui).accessible_name("Jour du mois"));
                time_field(ui, f);
            }
            Frequency::Cron => {
                column(ui, 300.0, "Expression cron", |ui| {
                    Input::new(&mut f.cron).hint("0 8 * * 1-5").mono().width(300.0).id_salt("schedule-cron").show(ui).accessible_name("Expression cron")
                });
            }
        }
    });
    let note = match f.frequency {
        Frequency::Monthly if f.day.trim().parse::<u32>().is_ok_and(|d| d > 28) => Some("Les mois qui n’ont pas ce jour sont sautés."),
        Frequency::Cron => Some("Cinq champs : minute, heure, jour du mois, mois, jour de la semaine (0 = dimanche). Exemple : « 0 8 * * 1-5 », à 8 h du lundi au vendredi."),
        Frequency::Once => Some("La tâche reste dans la liste, désactivée, après son exécution."),
        _ => None,
    };
    if let Some(n) = note {
        ui.add_space(6.0);
        desc(ui, n);
    }
}

/// Fournisseur et modèle. Renvoie le fournisseur dont il faut charger les modèles.
fn model_fields(ui: &mut Ui, f: &mut Form, shared: &Shared, models: &HashMap<String, Models>) -> Option<String> {
    let mut fetch = None;
    let mut options: Vec<(String, String)> = vec![(String::new(), "Modèle par défaut du chat".to_owned())];
    for p in shared.providers.list().iter().filter(|p| p.get("enabled").and_then(Value::as_bool) != Some(false)) {
        options.push((p.str_of("id").to_owned(), providers::label(p)));
    }
    if !f.provider_id.is_empty() && !options.iter().any(|(id, _)| *id == f.provider_id) {
        options.push((f.provider_id.clone(), format!("{} (introuvable)", f.provider_id)));
    }
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 14.0;
        let before = f.provider_id.clone();
        column(ui, 260.0, "Fournisseur", |ui| widgets::select(ui, "schedule-provider", &mut f.provider_id, &options, 260.0));
        if f.provider_id != before {
            f.model.clear();
        }
        if f.provider_id.is_empty() {
            return;
        }
        match models.get(&f.provider_id) {
            None => fetch = Some(f.provider_id.clone()),
            Some(Models::Loading) => {
                column(ui, 300.0, "Modèle", |ui| {
                    ui.horizontal(|ui| {
                        widgets::spinner(ui, 14.0);
                        ui.label(RichText::new("Chargement des modèles…").size(13.0).color(TEXT_DIM));
                    });
                });
            }
            Some(Models::Ready(list)) if !list.is_empty() => {
                if f.model.is_empty() {
                    f.model = list[0].clone();
                }
                let mut opts: Vec<(String, String)> = list.iter().map(|m| (m.clone(), m.clone())).collect();
                if !list.contains(&f.model) {
                    opts.insert(0, (f.model.clone(), f.model.clone()));
                }
                column(ui, 300.0, "Modèle", |ui| widgets::select(ui, "schedule-model", &mut f.model, &opts, 300.0));
            }
            Some(other) => {
                column(ui, 300.0, "Modèle", |ui| {
                    Input::new(&mut f.model).hint("Identifiant du modèle").width(300.0).id_salt("schedule-model-id").show(ui).accessible_name("Identifiant du modèle");
                    ui.add_space(4.0);
                    let why = match other {
                        Models::Failed(e) => format!("Liste des modèles indisponible : {e}"),
                        _ => "Ce fournisseur n’a renvoyé aucun modèle.".to_owned(),
                    };
                    desc(ui, &why);
                });
            }
        }
    });
    if f.provider_id.is_empty() {
        ui.add_space(6.0);
        let (p, m) = shared.active_model();
        let text = match (p, m) {
            (Some(p), Some(m)) => {
                let name = shared.providers.find(&p).map(providers::label).unwrap_or(p);
                format!("Celui choisi au moment de l’exécution, aujourd’hui {name} · {m}.")
            }
            _ => "Aucun modèle par défaut pour l’instant : choisissez-en un dans les réglages, ou ici.".to_owned(),
        };
        desc(ui, &text);
    }
    fetch
}

/// Fiche d'une tâche de la liste.
fn card(ui: &mut Ui, s: &Schedule, running: bool, now: i64, offset: UtcOffset, action: &mut Option<Action>) {
    Frame::new().stroke(Stroke::new(1.0, BORDER)).corner_radius(RADIUS_SM + 2).inner_margin(Margin::same(14)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = 6.0;
        // En-tête : icône, titre, interrupteur actif / en pause.
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            icons::show(ui, "clock", 16.0, if s.enabled { ACCENT_HOVER } else { MUTED });
            let w = (ui.available_width() - 40.0 - 90.0).max(60.0);
            widgets::truncated_label(ui, &s.title, strong(15.0), if s.enabled { TEXT } else { TEXT_DIM }, w);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let mut on = s.enabled;
                let r = widgets::toggle(ui, &mut on, &format!("Activer « {} »", s.title));
                let r = r.on_hover_text(if s.enabled { "Mettre en pause" } else { "Réactiver" });
                if r.changed() {
                    *action = Some(Action::Toggle(s.id.clone(), on));
                }
                ui.label(RichText::new(if s.enabled { "Active" } else { "En pause" }).size(12.5).color(TEXT_DIM));
            });
        });
        // Fréquence et prochaine exécution.
        let freq = if s.frequency.is_empty() { "Fréquence inconnue".to_owned() } else { model::capitalize(&s.frequency) };
        ui.add(Label::new(RichText::new(format!("{freq} · {}", model::next_line(s, now, offset))).size(13.5).color(TEXT)).wrap());
        // Aperçu de la consigne.
        let prompt = s.prompt.split_whitespace().collect::<Vec<_>>().join(" ");
        ui.add(Label::new(RichText::new(ellipsize(&prompt, 160)).size(13.0).color(TEXT_DIM)).wrap());
        // Dernier résultat.
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let color = match s.last_ok() {
                Some(true) => {
                    icons::show(ui, "check-circle", 14.0, OK_TEXT);
                    OK_TEXT
                }
                Some(false) => {
                    icons::show(ui, "alert", 14.0, DANGER_TEXT);
                    DANGER_TEXT
                }
                None => MUTED,
            };
            ui.label(RichText::new(model::last_line(s, now, offset)).size(13.0).color(color));
            if let Some(c) = &s.last_conversation_id {
                ui.label(RichText::new("·").size(13.0).color(MUTED));
                let r = paint::text_button(ui, "Ouvrir la conversation", 13.0, LINK, true).accessible_name(format!("Ouvrir la conversation de « {} »", s.title));
                if r.clicked() {
                    *action = Some(Action::Open(c.clone()));
                }
            }
        });
        if s.last_ok() == Some(false) {
            if let Some(e) = &s.last_error {
                ui.add(Label::new(RichText::new(ellipsize(e, 300)).size(12.5).color(DANGER_TEXT)).wrap());
            }
        }
        // Actions.
        ui.add_space(2.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let text = if running { "En cours…" } else { "Exécuter maintenant" };
            let r = Btn::ghost(text).icon("play").small().enabled(!running).show(ui).accessible_name(format!("Exécuter « {} » maintenant", s.title));
            if r.clicked() {
                *action = Some(Action::Run(s.id.clone()));
            }
            if running {
                widgets::spinner(ui, 14.0);
            }
            if Btn::subtle("Modifier").icon("pencil").small().show(ui).accessible_name(format!("Modifier « {} »", s.title)).clicked() {
                *action = Some(Action::Edit(s.id.clone()));
            }
            if Btn::subtle("Supprimer").icon("trash").small().show(ui).accessible_name(format!("Supprimer « {} »", s.title)).clicked() {
                *action = Some(Action::Delete(s.id.clone(), s.title.clone()));
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn model_lists_in_both_shapes() {
        assert_eq!(model_ids(&json!([{"id": "a"}, "b", {"name": "sans id"}])), ["a", "b"]);
        assert_eq!(model_ids(&json!({"models": [{"id": "x"}]})), ["x"]);
        assert!(model_ids(&json!({})).is_empty());
    }
}
