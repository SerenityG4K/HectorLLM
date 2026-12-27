//! Panneau « Questions à côté » (« /btw », comme Claude Code) : des questions sur la session,
//! posées même pendant un tour, sans l'interrompre ni rien ajouter à sa conversation. Le
//! modèle de la session voit toute la conversation et les échanges précédents de ce panneau,
//! mais n'a aucun outil. État : `hector_code_model::SideQuestions` ; ce module dessine la
//! colonne (à droite de la transcription) : en-tête, échanges (question, puis réponse avec
//! son raisonnement repliable), question en cours, saisie d'une question de suivi.

use egui::{Align, CornerRadius, Frame, Id, Key, Layout, Margin, Modifiers, RichText, ScrollArea, Stroke, Ui, vec2};
use hector_code_model::format::split_reasoning;
use hector_code_model::{Agent, SideThread};
use hector_code_transcript::{AnswerView, TranscriptAction};
use hector_core::{buddy, icons};
use hector_core::theme::*;
use hector_core::widgets::{self as w, Btn, IconBtn, Tone};

/// Largeur minimale de la colonne (et largeur par défaut).
pub const MIN_WIDTH: f32 = 300.0;
pub const DEFAULT_WIDTH: f32 = 380.0;

/// Identifiant de la zone de saisie du panneau (tests, focus).
pub fn input_id() -> Id {
    Id::unique("code-side-input")
}

/// Ce que l'utilisateur a demandé dans le panneau.
#[derive(Default)]
pub struct SideOut {
    pub ask: Option<String>,
    pub stop: bool,
    pub clear: bool,
    pub close: bool,
    pub retry: bool,
    pub dismiss: bool,
    /// Liens des réponses (chemins, adresses), traités comme ceux de la transcription.
    pub actions: Vec<TranscriptAction>,
}

/// Ce que le panneau montre.
pub struct SideView<'a> {
    pub thread: Option<&'a SideThread>,
    /// Session Claude Code : questions à côté indisponibles.
    pub claude: bool,
    pub root: &'a str,
    pub agent: &'a Agent,
}

/// Panneau (ouverture, brouillon, caches des réponses).
#[derive(Default)]
pub struct SidePanel {
    pub open: bool,
    draft: String,
    answers: AnswerView,
    want_focus: bool,
    /// Question en cours arrêtée par l'utilisateur : sa fin ne se fête pas.
    stopped: bool,
}

impl SidePanel {
    /// Ouvre le panneau, le curseur dans la saisie.
    pub fn open_focused(&mut self) {
        self.open = true;
        self.want_focus = true;
    }

    pub fn show(&mut self, ui: &mut Ui, v: &SideView<'_>) -> SideOut {
        let mut out = SideOut::default();
        let thread = v.thread;
        let running = thread.is_some_and(SideThread::running);
        let has_any = thread.is_some_and(|t| !t.exchanges.is_empty() || t.failed.is_some());
        ui.spacing_mut().item_spacing = vec2(8.0, 0.0);
        let area = ui.max_rect();

        // --- En-tête ---
        egui::Panel::top("code-side-head").resizable(false).show_separator_line(true).frame(Frame::new().inner_margin(Margin::symmetric(14, 10))).show(ui, |ui| {
            ui.horizontal(|ui| {
                icons::show(ui, "message-circle-question", 16.0, TEXT_DIM);
                ui.label(RichText::new("Questions à côté").font(strong(14.0)).color(TEXT));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if IconBtn::new("x", "Fermer les questions à côté").size(26.0, 15.0).show(ui).clicked() {
                        out.close = true;
                    }
                    if IconBtn::new("eraser", "Effacer les questions à côté").size(26.0, 15.0).enabled(has_any || running).show(ui).clicked() {
                        out.clear = true;
                    }
                });
            });
        });

        // --- Saisie (en bas) ---
        egui::Panel::bottom("code-side-input").resizable(false).show_separator_line(false).frame(Frame::new().inner_margin(Margin { left: 12, right: 12, top: 8, bottom: 12 })).show(ui, |ui| {
            if v.claude {
                w::hint(ui, "Les questions à côté ne sont pas encore disponibles pour les sessions Claude Code.");
                return;
            }
            let id = input_id();
            let focused = ui.memory(|m| m.has_focus(id));
            // Entrée envoie, Maj+Entrée va à la ligne.
            let enter = focused && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter));
            let can_send = !running && !self.draft.trim().is_empty();
            let w_full = ui.available_width();
            let buddy_id = Id::unique("code-side-buddy");
            buddy::reserve_panel(ui, buddy_id);
            let card = Frame::new().fill(*INPUT_BG).stroke(Stroke::new(1.0, if focused { *ACCENT_HOVER } else { *BORDER })).corner_radius(RADIUS).inner_margin(Margin { left: 10, right: 6, top: 6, bottom: 6 }).show(ui, |ui| {
                ui.set_width(w_full - 18.0);
                ui.horizontal_top(|ui| {
                    let edit = egui::TextEdit::multiline(&mut self.draft)
                        .id(id)
                        .hint_text(if running { "Réponse en cours…" } else { "Poser une question à côté…" })
                        .desired_rows(2)
                        .desired_width(w_full - 60.0)
                        .font(body(13.5))
                        .text_color(*TEXT)
                        .frame(Frame::NONE);
                    let resp = ui.add(edit).accessible_name("Question à côté");
                    if self.want_focus {
                        resp.request_focus();
                        self.want_focus = false;
                    }
                    ui.with_layout(Layout::bottom_up(Align::Max), |ui| {
                        if running {
                            if IconBtn::new("stop", "Arrêter la question").size(28.0, 15.0).show(ui).clicked() {
                                out.stop = true;
                                self.stopped = true;
                            }
                        } else if IconBtn::new("arrow-up", "Envoyer la question").size(28.0, 15.0).enabled(can_send).show(ui).clicked() && can_send {
                            out.ask = Some(std::mem::take(&mut self.draft));
                        }
                    });
                });
            });
            if enter && can_send {
                out.ask = Some(std::mem::take(&mut self.draft));
            }
            self.stopped &= out.ask.is_none();
            buddy::on_panel(ui, buddy_id, area, card.response.rect, focused, &buddy_scene(thread, self.stopped));
        });

        // --- Échanges ---
        egui::CentralPanel::no_frame().show(ui, |ui| {
            ScrollArea::vertical().id_salt("code-side-scroll").auto_shrink([false, false]).stick_to_bottom(true).show(ui, |ui| {
                Frame::new().inner_margin(Margin { left: 14, right: 14, top: 12, bottom: 12 }).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.spacing_mut().item_spacing = vec2(8.0, 10.0);
                    let Some(t) = thread else { return };
                    if let Some(e) = &t.error {
                        w::banner(ui, Tone::Error, e, false);
                    }
                    if t.exchanges.is_empty() && t.live.is_none() && t.failed.is_none() {
                        if t.loading {
                            ui.horizontal(|ui| {
                                w::spinner(ui, 14.0);
                                ui.label(RichText::new("Chargement…").font(body(13.0)).color(TEXT_DIM));
                            });
                        } else if !v.claude {
                            ui.add_space(24.0);
                            w::empty_state(
                                ui,
                                "message-circle-question",
                                "Une question à côté ?",
                                "Posez une question sur la session, même pendant un tour, sans l’interrompre. Le modèle voit toute la conversation mais n’a aucun outil, et l’échange n’entre pas dans la session.",
                            );
                        }
                    }
                    for e in &t.exchanges {
                        question(ui, &e.question);
                        out.actions.extend(hector_code_transcript::answer(ui, &mut self.answers, &e.answer, false, &e.id, v.root, v.agent));
                        let plain = split_reasoning(&e.answer, false).answer;
                        ui.horizontal(|ui| {
                            w::copy_button(ui, plain.trim(), "Copier la réponse");
                        });
                    }
                    if let Some(l) = &t.live {
                        question(ui, &l.question);
                        if l.trimmed.as_deref() == Some("conversation") {
                            w::hint(ui, "La conversation dépasse le contexte du modèle : il n’en voit que la fin.");
                        }
                        if l.text.is_empty() {
                            ui.horizontal(|ui| {
                                w::spinner(ui, 14.0);
                                let what = if !l.started {
                                    "Envoi de la question…"
                                } else if l.busy {
                                    "Le modèle lit la session (le tour continue)…"
                                } else {
                                    "Le modèle lit la session…"
                                };
                                ui.label(RichText::new(what).font(body(13.0)).color(TEXT_DIM));
                            });
                            ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
                        } else {
                            let key = format!("live-{}", l.seq);
                            out.actions.extend(hector_code_transcript::answer(ui, &mut self.answers, &l.text, true, &key, v.root, v.agent));
                        }
                    }
                    if let Some((q, why)) = &t.failed {
                        question(ui, q);
                        w::banner(ui, Tone::Error, why, false);
                        ui.horizontal(|ui| {
                            if Btn::new("Réessayer").small().icon("refresh").enabled(!running).show(ui).clicked() {
                                out.retry = true;
                            }
                            if Btn::ghost("Oublier").small().show(ui).clicked() {
                                out.dismiss = true;
                            }
                        });
                    }
                });
            });
        });
        out
    }
}

/// Ce que Hector Buddy montre sur la saisie du panneau.
fn buddy_scene(thread: Option<&SideThread>, stopped: bool) -> buddy::Scene<'_> {
    use buddy::{End, Mood};
    let mood = match thread.and_then(|t| t.live.as_ref()) {
        Some(l) if buddy::thinks(&l.text) => Mood::Thinking,
        Some(_) => Mood::Working,
        None => Mood::Idle,
    };
    let end = match thread {
        _ if stopped => End::Stopped,
        Some(t) if t.failed.is_some() => End::Failed,
        _ => End::Done,
    };
    buddy::Scene { key: None, mood, end }
}

/// Bulle de la question.
fn question(ui: &mut Ui, text: &str) {
    Frame::new().fill(*USER_BUBBLE).corner_radius(CornerRadius::same(RADIUS)).inner_margin(Margin::symmetric(12, 8)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.add(egui::Label::new(RichText::new(text).font(body(13.5)).color(ON_USER_BUBBLE)).wrap());
    });
}
