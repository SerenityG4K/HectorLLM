//! Questions posées par l'agent (`QuestionPrompt.jsx`, outil AskUserQuestion) : une
//! section par question (en-tête court, options avec description, cases à cocher si
//! `multiSelect`) et toujours une réponse libre « Autre ».
//! Clavier : un chiffre choisit l'option N de la question qui a le focus (ou de la
//! première sans réponse), le chiffre suivant la dernière option place le curseur dans
//! « Autre » ; Entrée envoie (un bouton focalisé répond lui-même).

use egui::text::{LayoutJob, TextFormat};
use egui::{CornerRadius, CursorIcon, FontId, Frame, Id, Margin, Rect, RichText, Role, Sense, Stroke, StrokeKind, TextEdit, Ui, WidgetInfo, pos2, vec2};
use hector_code_model::{Agent, Question, QuestionOption, RequestResponse};
use hector_core::{icons, motion, widgets};
use hector_core::theme::*;

use super::*;

/// Réponse en cours à une question.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct AnswerState {
    pub selected: Vec<usize>,
    pub other: bool,
    pub other_text: String,
}

/// Questions nettoyées (le moteur valide déjà le schéma ; tolérance à l'affichage).
pub(crate) fn normalize(questions: &[Question]) -> Vec<Question> {
    questions
        .iter()
        .filter(|q| !q.question.trim().is_empty())
        .map(|q| Question {
            question: q.question.clone(),
            header: q.header.trim().to_owned(),
            multi_select: q.multi_select,
            options: q.options.iter().filter(|o| !o.label.trim().is_empty()).cloned().collect::<Vec<QuestionOption>>(),
        })
        .collect()
}

/// Texte de la réponse à une question (vide = pas encore répondu) (`answerText`).
pub(crate) fn answer_text(q: &Question, s: &AnswerState) -> String {
    let other = if s.other { s.other_text.trim().to_owned() } else { String::new() };
    if !q.multi_select {
        return if s.other { other } else { s.selected.first().and_then(|i| q.options.get(*i)).map(|o| o.label.clone()).unwrap_or_default() };
    }
    let mut labels: Vec<String> = q.options.iter().enumerate().filter(|(i, _)| s.selected.contains(i)).map(|(_, o)| o.label.clone()).collect();
    if !other.is_empty() {
        labels.push(other);
    }
    labels.join(", ")
}

/// Coche / choisit une option.
pub(crate) fn toggle_option(q: &Question, s: &mut AnswerState, i: usize) {
    if q.multi_select {
        if let Some(p) = s.selected.iter().position(|x| *x == i) {
            s.selected.remove(p);
        } else {
            s.selected.push(i);
        }
    } else {
        s.selected = vec![i];
        s.other = false;
    }
}

/// Active « Autre » (choix unique : décoche les options).
pub(crate) fn set_other(q: &Question, s: &mut AnswerState, on: bool) {
    s.other = on;
    if !q.multi_select && on {
        s.selected.clear();
    }
}

/// Indication sous les questions.
pub(crate) fn hint(remaining: usize) -> String {
    match remaining {
        0 => "Entrée pour envoyer.".into(),
        1 => "Choisissez une réponse ou écrivez la vôtre.".into(),
        n => format!("Il reste {n} questions sans réponse."),
    }
}

/// Question visée par un chiffre : celle qui a le focus, sinon la première sans réponse.
pub(crate) fn digit_target(focused_question: Option<usize>, answers: &[String]) -> usize {
    focused_question.or_else(|| answers.iter().position(|a| a.is_empty())).filter(|q| *q < answers.len()).unwrap_or(0)
}

fn option_id(base: Id, q: usize, o: usize) -> Id {
    base.with(("q", q, "o", o))
}

fn other_id(base: Id, q: usize) -> Id {
    base.with(("q", q, "other"))
}

fn text_id(base: Id, q: usize) -> Id {
    base.with(("q", q, "text"))
}

/// Case ronde (choix unique) ou carrée (choix multiple).
fn paint_check(ui: &Ui, center: egui::Pos2, multi: bool, on: bool, enabled: bool) {
    let a = if enabled { 1.0 } else { 0.5 };
    let p = ui.painter();
    if multi {
        let r = Rect::from_center_size(center, egui::Vec2::splat(13.0));
        if on {
            p.rect_filled(r, CornerRadius::same(3), ACCENT_HOVER.gamma_multiply(a));
            icons::paint(ui, r.shrink(1.5), "check", CHECK_FG);
        } else {
            p.rect(r, CornerRadius::same(3), SURFACE, Stroke::new(1.0, MUTED.gamma_multiply(a)), StrokeKind::Inside);
        }
    } else if on {
        p.circle_filled(center, 6.5, ACCENT_HOVER.gamma_multiply(a));
        p.circle_filled(center, 2.5, CHECK_FG);
    } else {
        p.circle(center, 6.0, SURFACE, Stroke::new(1.0, MUTED.gamma_multiply(a)));
    }
}

/// Option d'une question (`.cp-q-option`) ; renvoie vrai au clic.
#[allow(clippy::too_many_arguments)]
fn option_row(ui: &mut Ui, id: Id, key: Option<usize>, label: &str, desc: &str, multi: bool, on: bool, enabled: bool) -> bool {
    let w = ui.available_width();
    let text_w = w - 20.0 - 13.0 - 9.0;
    let mut job = LayoutJob::default();
    job.wrap.max_width = text_w - 24.0;
    job.append(label, 0.0, TextFormat::simple(strong(13.5), *TEXT));
    let label_g = ui.fonts_mut(|f| f.layout_job(job));
    let desc_g = (!desc.is_empty()).then(|| ui.fonts_mut(|f| f.layout(desc.to_owned(), FontId::proportional(NOTE), *TEXT_DIM, text_w)));
    let h = 14.0 + label_g.size().y.max(17.0) + desc_g.as_ref().map_or(0.0, |g| 1.0 + g.size().y);
    let (rect, _) = ui.allocate_exact_size(vec2(w, h), Sense::hover());
    let resp = ui.interact(rect, id, if enabled { Sense::click() } else { Sense::hover() });
    let l = label.to_owned();
    resp.widget_info(|| WidgetInfo::selected(if multi { Role::CheckBox } else { Role::RadioButton }, enabled, on, &l));
    let resp = if enabled { resp.on_hover_cursor(CursorIcon::PointingHand) } else { resp };
    let hover = motion::hover(ui.ctx(), resp.id, enabled && resp.hovered());
    let chosen = motion::toward(ui.ctx(), resp.id.with("on"), on, motion::FAST);
    let border = motion::mix(BORDER, ACCENT, hover);
    widgets::tile(ui.painter(), rect, RADIUS_SM, (*BG, border), (BG.blend(ACCENT.gamma_multiply(0.14)), *ACCENT_HOVER), chosen);
    paint_check(ui, pos2(rect.left() + 10.0 + 6.5, rect.top() + 7.0 + 9.0), multi, on, enabled);
    let mut x = rect.left() + 10.0 + 13.0 + 9.0;
    let line_c = rect.top() + 7.0 + label_g.size().y.max(17.0) / 2.0;
    if let Some(k) = key {
        let kr = Rect::from_min_size(pos2(x, line_c - 8.5), vec2(17.0, 17.0));
        paint_key(ui, kr, &k.to_string(), 10.5, false);
        x += 17.0 + 7.0;
    }
    ui.painter().galley(pos2(x, line_c - label_g.size().y / 2.0), label_g.clone(), *TEXT);
    if let Some(g) = desc_g {
        ui.painter().galley(pos2(rect.left() + 10.0 + 13.0 + 9.0, rect.top() + 7.0 + label_g.size().y.max(17.0) + 1.0), g, *TEXT_DIM);
    }
    focus_ring(ui, &resp, RADIUS_SM);
    resp.clicked()
}

pub(crate) fn card(ui: &mut Ui, view: &mut PromptView, raw: &[Question], agent: &Agent, base: Id) -> Option<RequestResponse> {
    let questions = normalize(raw);
    if view.answers.len() != questions.len() {
        view.answers = vec![AnswerState::default(); questions.len()];
    }
    let answers: Vec<String> = questions.iter().zip(&view.answers).map(|(q, s)| answer_text(q, s)).collect();
    let remaining = answers.iter().filter(|a| a.is_empty()).count();
    let complete = remaining == 0 && !questions.is_empty();
    let mut response = None;

    // Clavier : options (cases) et saisies libres de la carte.
    let mut option_ids = Vec::new();
    let mut owner = Vec::new();
    for (qi, q) in questions.iter().enumerate() {
        for oi in 0..q.options.len() {
            option_ids.push(option_id(base, qi, oi));
            owner.push(qi);
        }
        option_ids.push(other_id(base, qi));
        owner.push(qi);
    }
    let texts: Vec<Id> = (0..questions.len()).map(|qi| text_id(base, qi)).collect();
    let g = gate(ui, view, &option_ids, &texts);
    let focused_text = texts.iter().position(|t| ui.memory(|m| m.has_focus(*t)));
    if !view.busy && !questions.is_empty() {
        for key in allowed_keys(ui, view, &g) {
            match key {
                PromptKey::Digit(d) => {
                    let focused_q = match g.focus {
                        FocusAt::Option(i) => owner.get(i).copied(),
                        _ => None,
                    };
                    let qi = digit_target(focused_q, &answers);
                    let n = d - 1;
                    let q = &questions[qi];
                    if n < q.options.len() {
                        consume(ui, key);
                        toggle_option(q, &mut view.answers[qi], n);
                        view.focus_next = Some(option_id(base, qi, n));
                    } else if n == q.options.len() {
                        consume(ui, key);
                        set_other(q, &mut view.answers[qi], true);
                        view.focus_next = Some(text_id(base, qi));
                    }
                }
                PromptKey::Enter if !matches!(g.focus, FocusAt::CardOther) => {
                    consume(ui, key);
                    if complete {
                        response = response.take().or(view.respond(RequestResponse::Question { answers: questions.iter().map(|q| q.question.clone()).zip(answers.iter().cloned()).collect() }));
                    }
                }
                _ => {}
            }
        }
        // Entrée dans une réponse libre : envoi du formulaire.
        if focused_text.is_some() && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter)) && complete {
            response = response.take().or(view.respond(RequestResponse::Question { answers: questions.iter().map(|q| q.question.clone()).zip(answers.iter().cloned()).collect() }));
        }
    }
    view.text_focus_prev = focused_text.is_some();

    let title = if questions.len() > 1 { format!("{} a quelques questions", agent.name) } else { format!("{} a une question", agent.name) };
    super::card(ui, view, ACCENT, &format!("Questions {}", agent.of), |ui, view| {
        head(ui, "message-square", false, &title, &[("Votre réponse lui est transmise pour qu’il poursuive.".into(), false)]);
        let busy = view.busy;
        for (qi, q) in questions.iter().enumerate() {
            if qi > 0 {
                let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
                ui.painter().hline(r.x_range(), r.center().y, Stroke::new(1.0, BORDER));
            }
            ui.scope(|ui| {
                ui.spacing_mut().item_spacing = vec2(8.0, 6.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = vec2(8.0, 4.0);
                    if !q.header.is_empty() {
                        chip(ui, &q.header);
                    }
                    ui.add(egui::Label::new(RichText::new(&q.question).font(strong(14.0)).color(TEXT)).wrap());
                });
                if q.multi_select {
                    ui.label(RichText::new("Plusieurs réponses possibles.").size(SMALL).color(MUTED));
                }
                ui.spacing_mut().item_spacing.y = 5.0;
                let state = &mut view.answers[qi];
                for (oi, o) in q.options.iter().enumerate() {
                    let on = state.selected.contains(&oi);
                    if option_row(ui, option_id(base, qi, oi), (oi < 9).then_some(oi + 1), &o.label, &o.description, q.multi_select, on, !busy) {
                        toggle_option(q, state, oi);
                    }
                }
                other_row(ui, base, qi, q, state, busy);
            });
        }
        if questions.is_empty() {
            para(ui, "La demande ne contient aucune question lisible.", false);
        }
        let label = if questions.len() > 1 { "Envoyer les réponses" } else { "Envoyer la réponse" };
        if actions_row(ui, &hint(remaining), &[(label, true, complete && !busy)]).is_some() && complete {
            response = response.take().or(view.respond(RequestResponse::Question { answers: questions.iter().map(|q| q.question.clone()).zip(answers.iter().cloned()).collect() }));
        }
    });
    response
}

/// En-tête court d'une question (`.cp-chip`).
fn chip(ui: &mut Ui, text: &str) {
    let g = ui.fonts_mut(|f| f.layout_no_wrap(text.to_owned(), strong(TINY), *TEXT_DIM));
    let (r, resp) = ui.allocate_exact_size(vec2(g.size().x + 18.0, 20.0), Sense::hover());
    ui.painter().rect(r, CornerRadius::same(RADIUS_XS), BG_ELEV_2, Stroke::new(1.0, BORDER), StrokeKind::Inside);
    ui.painter().galley(r.center() - g.size() / 2.0, g, *TEXT_DIM);
    let t = text.to_owned();
    resp.widget_info(|| WidgetInfo::labeled(Role::Label, true, &t));
}

/// Réponse libre « Autre » : case, libellé, champ.
fn other_row(ui: &mut Ui, base: Id, qi: usize, q: &Question, state: &mut AnswerState, busy: bool) {
    let w = ui.available_width();
    let fill = if state.other { ACCENT.gamma_multiply(0.14) } else { *BG };
    let border = if state.other { ACCENT_HOVER } else { BORDER };
    let key = (q.options.len() < 9).then_some(q.options.len() + 1);
    Frame::new().fill(fill).stroke(Stroke::new(1.0, border)).corner_radius(RADIUS_SM).inner_margin(Margin::symmetric(10, 7)).show(ui, |ui| {
        ui.set_width(w - 22.0);
        ui.spacing_mut().item_spacing = vec2(9.0, 5.0);
        let head_w = ui.available_width();
        let (rect, _) = ui.allocate_exact_size(vec2(head_w, 18.0), Sense::hover());
        let resp = ui.interact(rect, other_id(base, qi), if busy { Sense::hover() } else { Sense::click() });
        let on = state.other;
        resp.widget_info(|| WidgetInfo::selected(if q.multi_select { Role::CheckBox } else { Role::RadioButton }, !busy, on, "Autre"));
        if resp.clicked() {
            let next = if q.multi_select { !state.other } else { true };
            set_other(q, state, next);
        }
        paint_check(ui, pos2(rect.left() + 6.5, rect.center().y), q.multi_select, state.other, !busy);
        let mut x = rect.left() + 13.0 + 9.0;
        if let Some(k) = key {
            paint_key(ui, Rect::from_min_size(pos2(x, rect.center().y - 8.5), vec2(17.0, 17.0)), &k.to_string(), 10.5, false);
            x += 24.0;
        }
        let g = ui.fonts_mut(|f| f.layout_no_wrap("Autre".into(), strong(13.5), *TEXT));
        ui.painter().galley(pos2(x, rect.center().y - g.size().y / 2.0), g, *TEXT);
        focus_ring(ui, &resp, RADIUS_XS);
        // Champ libre (aligné sur le libellé).
        ui.horizontal(|ui| {
            ui.add_space(22.0);
            let id = text_id(base, qi);
            let focused = ui.memory(|m| m.has_focus(id));
            let before = state.other_text.clone();
            let inner = Frame::new()
                .fill(*BG)
                .stroke(Stroke::new(1.0, if focused { ACCENT_HOVER } else { BORDER }))
                .corner_radius(RADIUS_SM)
                .inner_margin(Margin::symmetric(9, 6))
                .show(ui, |ui| {
                    let width = ui.available_width();
                    ui.add(
                        TextEdit::singleline(&mut state.other_text)
                            .id(id)
                            .frame(Frame::NONE)
                            .font(FontId::proportional(14.0))
                            .text_color(*TEXT)
                            .hint_text(RichText::new("Votre réponse…").color(MUTED))
                            .desired_width(width)
                            .char_limit(4000)
                            .interactive(!busy)
                            .margin(Margin::ZERO),
                    )
                    .accessible_name(format!("Autre réponse : {}", q.question))
                })
                .inner;
            if state.other_text != before {
                state.other = true;
                if !q.multi_select {
                    state.selected.clear();
                }
            }
            let _ = inner;
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn q(multi: bool, opts: &[&str]) -> Question {
        Question {
            question: "Quel framework ?".into(),
            header: " Framework ".into(),
            multi_select: multi,
            options: opts.iter().map(|l| QuestionOption { label: (*l).into(), description: String::new() }).collect(),
        }
    }

    #[test]
    fn single_choice_answers() {
        let q1 = q(false, &["React", "Vue"]);
        let mut s = AnswerState::default();
        assert_eq!(answer_text(&q1, &s), "");
        toggle_option(&q1, &mut s, 1);
        assert_eq!(answer_text(&q1, &s), "Vue");
        set_other(&q1, &mut s, true);
        assert_eq!(answer_text(&q1, &s), "", "« Autre » vide = sans réponse");
        s.other_text = "  Svelte ".into();
        assert_eq!(answer_text(&q1, &s), "Svelte");
        toggle_option(&q1, &mut s, 0);
        assert_eq!(answer_text(&q1, &s), "React", "une option décoche « Autre »");
    }

    #[test]
    fn multi_choice_answers() {
        let q1 = q(true, &["Tests", "Docs", "CI"]);
        let mut s = AnswerState::default();
        toggle_option(&q1, &mut s, 2);
        toggle_option(&q1, &mut s, 0);
        assert_eq!(answer_text(&q1, &s), "Tests, CI", "ordre des options");
        toggle_option(&q1, &mut s, 2);
        set_other(&q1, &mut s, true);
        s.other_text = "Bench".into();
        assert_eq!(answer_text(&q1, &s), "Tests, Bench");
    }

    #[test]
    fn normalization_and_hints() {
        let raw = vec![q(false, &["A", " ", "B"]), Question { question: "  ".into(), ..Default::default() }];
        let n = normalize(&raw);
        assert_eq!(n.len(), 1);
        assert_eq!(n[0].header, "Framework");
        assert_eq!(n[0].options.len(), 2);
        assert_eq!(hint(0), "Entrée pour envoyer.");
        assert_eq!(hint(1), "Choisissez une réponse ou écrivez la vôtre.");
        assert_eq!(hint(3), "Il reste 3 questions sans réponse.");
    }

    #[test]
    fn digits_target_the_right_question() {
        let answers = vec!["React".to_owned(), String::new()];
        assert_eq!(digit_target(None, &answers), 1, "première sans réponse");
        assert_eq!(digit_target(Some(0), &answers), 0, "question qui a le focus");
        assert_eq!(digit_target(None, &["a".into(), "b".into()]), 0);
    }
}
