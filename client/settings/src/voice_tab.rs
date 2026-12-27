//! Onglet « Voix » des réglages : modèle de reconnaissance vocale (installer, choisir,
//! supprimer), langue, micro et essai. Tout s'applique aussitôt : le modèle et la langue sont
//! des réglages du serveur (`/api/speech`), le micro une préférence de cette machine. L'état
//! est celui des saisies (`Shared::speech`) : une installation lancée d'un côté se suit de l'autre.

use egui::{Align, Layout, Ui, vec2};
use hector_core::api::{ApiResult, Cancel};
use hector_core::shared::Shared;
use hector_core::speech::{self, Device, End, Heard, MicError, Recorder, Status, Store};
use hector_core::task::{self, Task};
use hector_core::theme::*;
use hector_core::widgets::{self, Btn, IconBtn};

use crate::ui;

/// Langues proposées. « Automatique » laisse le modèle la reconnaître.
const LANGUAGES: [(&str, &str); 16] = [
    ("auto", "Automatique"),
    ("fr", "Français"),
    ("en", "Anglais"),
    ("es", "Espagnol"),
    ("de", "Allemand"),
    ("it", "Italien"),
    ("pt", "Portugais"),
    ("nl", "Néerlandais"),
    ("pl", "Polonais"),
    ("ru", "Russe"),
    ("uk", "Ukrainien"),
    ("tr", "Turc"),
    ("ar", "Arabe"),
    ("zh", "Chinois"),
    ("ja", "Japonais"),
    ("ko", "Coréen"),
];

/// Un essai s'arrête seul : une phrase suffit.
const TRIAL_SECS: f32 = 20.0;

/// Arrête la transcription de l'essai si l'onglet se ferme avant elle.
struct CancelOnDrop(Cancel);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

#[derive(Default)]
enum Trial {
    #[default]
    Off,
    On(Recorder),
    Reading(Task<ApiResult<Heard>>, CancelOnDrop),
    Done(Result<String, String>),
}

#[derive(Default)]
pub struct VoiceTab {
    loaded: bool,
    devices: Option<Result<Vec<Device>, MicError>>,
    listing: Option<Task<Result<Vec<Device>, MicError>>>,
    trial: Trial,
    /// Modèle à supprimer, en attente de confirmation.
    deleting: Option<String>,
}

impl VoiceTab {
    /// L'onglet n'est plus affiché : le micro de l'essai se referme.
    pub fn leave(&mut self) {
        self.trial = Trial::Off;
        self.loaded = false;
    }

    pub fn show(&mut self, ui: &mut Ui, shared: &mut Shared) {
        let store = shared.speech.clone();
        let ctx = ui.ctx().clone();
        store.poll(&ctx);
        if !self.loaded {
            self.loaded = true;
            store.refresh(&ctx);
            self.list_devices(&ctx);
        }
        ui::h3(ui, "Voix", true);
        ui::desc(ui, "Dictez vos messages dans le Chat et Hector Code : bouton micro de la saisie, ou `Ctrl+Maj+D`. Tout reste sur votre ordinateur : votre voix n’est envoyée à aucun service en ligne, et rien n’en est gardé.");
        ui.add_space(14.0);
        if let Some(e) = store.error() {
            let text = if e.status == 404 { "Ce serveur ne connaît pas la saisie vocale : mettez HectorLLM à jour.".to_owned() } else { e.message };
            ui::error_line(ui, &text, 13.0);
            ui.add_space(10.0);
        }
        match store.status() {
            Some(s) if !s.supported => ui::notice(ui, "alert", s.reason.as_deref().unwrap_or("La reconnaissance vocale n’est pas disponible sur cet ordinateur."), true),
            Some(s) => {
                self.models(ui, &store, &s);
                language(ui, &store, &s);
            }
            None if store.busy() => {
                widgets::spinner(ui, 18.0);
            }
            None => {}
        }
        self.microphone(ui, shared, &store);
    }

    fn models(&mut self, ui: &mut Ui, store: &Store, s: &Status) {
        ui::h3(ui, "Modèle", false);
        for m in &s.models {
            let usable = m.installed && s.engine_installed;
            let title = speech::model_title(&m.label, m.size, m.lightest);
            ui::setting_row(ui, &title, &m.description, vec2(196.0, 32.0), true, |ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    if m.installed {
                        let tip = format!("Supprimer {}", m.label);
                        if IconBtn::new("trash", &tip).danger().size(30.0, 16.0).enabled(!store.busy() && !s.installing()).show(ui).clicked() {
                            self.deleting = Some(m.id.clone());
                        }
                    }
                    if usable {
                        if m.id == s.model {
                            ui::pill(ui, "Utilisé", OK_TEXT, ADD_BG, ADD_STRONG);
                        } else if Btn::ghost("Utiliser").small().tooltip(&format!("Utiliser {}", m.label)).enabled(!s.installing()).show(ui).clicked() {
                            store.choose_model(ui.ctx(), &m.id);
                        }
                    } else {
                        let label = format!("Installer ({})", hector_core::util::format_bytes(s.to_download(&m.id)));
                        if Btn::ghost(&label).small().tooltip(&format!("Installer {}", m.label)).enabled(!store.busy() && !s.installing()).show(ui).clicked() {
                            store.install_model(ui.ctx(), &m.id);
                        }
                    }
                });
            });
        }
        if let Some(d) = &s.download {
            if d.busy() {
                ui.scope(|ui| {
                    ui.spacing_mut().item_spacing.y = 8.0;
                    let w = ui.available_width().min(420.0);
                    speech::progress(ui, s, d, w);
                    if Btn::ghost("Annuler l’installation").small().show(ui).clicked() {
                        store.cancel_install(ui.ctx());
                    }
                });
            } else if let Some(e) = &d.error {
                ui::error_line(ui, e, 13.0);
            }
        }
    }

    fn list_devices(&mut self, ctx: &egui::Context) {
        if let Some(mic) = speech::microphone() {
            self.listing = Some(Task::spawn(ctx, move || mic.devices()));
        }
    }

    fn microphone(&mut self, ui: &mut Ui, shared: &mut Shared, store: &Store) {
        if !speech::available() {
            return;
        }
        if let Some(r) = task::poll(&mut self.listing) {
            self.devices = Some(r);
        }
        ui::h3(ui, "Micro", false);
        let list = self.devices.as_ref().and_then(|d| d.as_ref().ok()).cloned().unwrap_or_default();
        let options = device_options(&list, store.device());
        let mut current = store.device();
        let changed = ui::setting_row(ui, "Micro à utiliser", "Il n’est ouvert que pendant une dictée. Ce choix ne vaut que pour cet ordinateur.", vec2(300.0, 34.0), true, |ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                if IconBtn::new("refresh", "Relire la liste des micros").size(30.0, 16.0).enabled(self.listing.is_none()).show(ui).clicked() {
                    self.list_devices(ui.ctx());
                }
                widgets::select(ui, "voice-device", &mut current, &options, 264.0)
            })
            .inner
        });
        if changed {
            store.set_device(&mut shared.prefs, current);
            self.trial = Trial::Off;
        }
        match &self.devices {
            Some(Err(e)) => ui::error_line(ui, &e.message(), 13.0),
            Some(Ok(l)) if l.is_empty() => ui::error_line(ui, &MicError::Missing.message(), 13.0),
            _ => {}
        }
        self.trial(ui, store);
    }

    /// Essai : ce que le micro entend, puis ce que le modèle en a compris s'il est installé.
    fn trial(&mut self, ui: &mut Ui, store: &Store) {
        let ctx = ui.ctx().clone();
        let ready = store.ready();
        let description = if ready { "Dites une phrase : vous verrez ce que le micro entend, puis ce qui a été compris." } else { "Dites une phrase : vous verrez ce que le micro entend." };
        let clicked = ui::setting_row(ui, "Essai", description, vec2(300.0, 32.0), true, |ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                match &self.trial {
                    Trial::On(r) => {
                        r.keep_alive();
                        hector_core::motion::ambient(&ctx);
                        let clicked = Btn::primary("Terminer l’essai").small().show(ui).clicked();
                        let w = ui.available_width().min(150.0);
                        speech::level_bars(ui, r, vec2(w, 24.0));
                        clicked
                    }
                    Trial::Reading(..) => {
                        widgets::spinner(ui, 18.0);
                        false
                    }
                    _ => Btn::ghost("Essayer le micro").icon("mic").small().show(ui).clicked(),
                }
            })
            .inner
        });
        let was_done = matches!(self.trial, Trial::Done(_));
        self.trial = match std::mem::take(&mut self.trial) {
            Trial::On(r) => match r.end() {
                Some(End::Failed(e)) => Trial::Done(Err(e.message())),
                None if !clicked && r.secs() < TRIAL_SECS => Trial::On(r),
                _ => {
                    let (take, store, cancel) = (r.finish(), store.clone(), Cancel::new());
                    let c = cancel.clone();
                    let read = move || if ready { speech::transcribe(&store, take, &c) } else { Ok(speech::listen_only(take)) };
                    Trial::Reading(Task::spawn(&ctx, read), CancelOnDrop(cancel))
                }
            },
            Trial::Reading(mut t, cancel) => match t.take() {
                Some(r) => Trial::Done(verdict(r, ready)),
                None => Trial::Reading(t, cancel),
            },
            _ if clicked => Trial::On(Recorder::start(&ctx, store.device())),
            other => other,
        };
        match &self.trial {
            Trial::Done(Ok(text)) => ui::status_line(ui, text),
            Trial::Done(Err(text)) => ui::error_line(ui, text, 13.0),
            _ => return,
        }
        // Le résultat arrive sous le bouton, tout en bas de l'onglet : il vient à l'écran.
        if !was_done {
            ui.scroll_to_cursor(Some(Align::BOTTOM));
        }
    }

    /// Confirmation d'une suppression, par-dessus la fenêtre des réglages.
    pub fn dialogs(&mut self, ctx: &egui::Context, store: &Store) {
        let Some(id) = self.deleting.clone() else { return };
        let label = store.status().and_then(|s| s.find(&id).map(|m| m.label.clone())).unwrap_or_else(|| id.clone());
        let text = "Son fichier sera effacé de cet ordinateur. Il faudra le télécharger de nouveau pour s’en servir.";
        if let Some(yes) = widgets::confirm(ctx, "voice-delete", &format!("Supprimer {label} ?"), text, "Supprimer", true) {
            if yes {
                store.delete_model(ctx, &id);
            }
            self.deleting = None;
        }
    }
}

fn verdict(r: ApiResult<Heard>, ready: bool) -> Result<String, String> {
    match r {
        Ok(Heard::Text(t)) => Ok(format!("Compris : « {t} »")),
        Ok(Heard::Nothing) if !ready => Ok("Le micro fonctionne. Installez un modèle pour dicter.".into()),
        Ok(Heard::Nothing) => Err("Le micro fonctionne, mais aucune parole n’a été reconnue. Parlez plus près du micro.".into()),
        Ok(Heard::Silence) => Err("Le micro n’a transmis aucun son. Vérifiez qu’il n’est pas coupé, ou choisissez-en un autre.".into()),
        Err(e) => Err(e.message),
    }
}

/// « Par défaut », les micros branchés, et le micro choisi s'il est débranché.
fn device_options(list: &[Device], chosen: Option<String>) -> Vec<(Option<String>, String)> {
    let default = list.iter().find(|d| d.default).map(|d| format!("Par défaut ({})", d.name)).unwrap_or_else(|| "Celui de Windows par défaut".into());
    let mut out = vec![(None, default)];
    out.extend(list.iter().map(|d| (Some(d.id.clone()), d.name.clone())));
    if chosen.is_some() && out.iter().all(|(id, _)| *id != chosen) {
        out.push((chosen, "Micro débranché (celui par défaut sert)".into()));
    }
    out
}

fn language(ui: &mut Ui, store: &Store, s: &Status) {
    ui::h3(ui, "Langue", false);
    let mut options: Vec<(String, String)> = LANGUAGES.iter().map(|(c, l)| ((*c).to_owned(), (*l).to_owned())).collect();
    if options.iter().all(|(c, _)| *c != s.language) {
        options.push((s.language.clone(), s.language.clone()));
    }
    let mut current = s.language.clone();
    let changed = ui::setting_row(ui, "Langue parlée", "« Automatique » convient le plus souvent. Fixez-la si de courtes phrases sont mal reconnues.", vec2(200.0, 34.0), true, |ui| {
        widgets::select(ui, "voice-language", &mut current, &options, 200.0)
    });
    if changed {
        store.set_language(ui.ctx(), &current);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_device_that_left_stays_in_the_list() {
        let d = |id: &str, default| Device { id: id.into(), name: format!("Micro {id}"), default };
        let list = [d("a", false), d("b", true)];
        let labels = |chosen: Option<&str>| device_options(&list, chosen.map(str::to_owned)).into_iter().map(|(_, l)| l).collect::<Vec<_>>();
        assert_eq!(labels(None), ["Par défaut (Micro b)", "Micro a", "Micro b"]);
        assert_eq!(labels(Some("a")).len(), 3);
        assert_eq!(labels(Some("z")).last().map(String::as_str), Some("Micro débranché (celui par défaut sert)"));
        assert_eq!(device_options(&[], None), [(None, "Celui de Windows par défaut".to_owned())]);
    }
}
