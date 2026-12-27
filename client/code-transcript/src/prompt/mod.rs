//! Cartes des demandes en attente (`PermissionPrompt.jsx`, `QuestionPrompt.jsx`,
//! `PlanPrompt.jsx`, styles `code-prompts.css`) : cadre commun, options numérotées,
//! consigne libre, pied de raccourcis et gestion du clavier.
//!
//! Clavier (comme le React) : actif quand le focus est dans la carte ou nulle part,
//! jamais pendant une saisie ailleurs ni sous une fenêtre modale ; Échap depuis une
//! zone de saisie extérieure (la saisie de l'espace de travail) vaut « Non ». Une
//! touche déjà en vol à l'apparition (250 ms) ou une rafale de frappe (700 ms entre
//! deux touches) ne vaut pas réponse.

pub(crate) mod permission;
pub(crate) mod plan;
pub(crate) mod question;

use egui::text::{LayoutJob, TextFormat};
use egui::{
    Color32, CornerRadius, CursorIcon, Event, FocusDirection, FontId, Frame, Id, Key, KeyboardShortcut, Margin, Modifiers, Rect, Response, Role, RichText, ScrollArea,
    Sense, Stroke, StrokeKind, TextEdit, Ui, Vec2, WidgetInfo, pos2, vec2,
};
use hector_code_model::{Agent, PendingBody, PendingRequest, RequestResponse};
use hector_core::{icons, motion};
use hector_core::theme::*;
use hector_core::widgets::{Btn, focus_ring};

use crate::style::*;

/// Délai pendant lequel une touche déjà en vol n'est pas prise pour une réponse.
const ARM_DELAY: f64 = 0.25;
/// Rafale de frappe : chiffres et Entrée ignorés tant que l'utilisateur tape.
const TYPING_PAUSE: f64 = 0.7;

/// État d'une carte de demande (option survolée, réponses aux questions, commentaire du plan…).
#[derive(Default)]
pub struct PromptView {
    /// Demande affichée : une nouvelle demande remet la carte à zéro.
    pub(crate) request_id: Option<String>,
    pub(crate) armed_at: f64,
    /// Réponse envoyée : carte inactive jusqu'à la demande suivante (ou `release`).
    pub(crate) busy: bool,
    pub(crate) feedback_open: bool,
    pub(crate) feedback: String,
    /// Donner le focus à la consigne à la prochaine image.
    pub(crate) focus_feedback: bool,
    /// La consigne (ou une saisie de la carte) avait le focus à l'image précédente.
    pub(crate) text_focus_prev: bool,
    /// Une saisie hors de la carte avait le focus à l'image précédente.
    pub(crate) outside_text_prev: bool,
    pub(crate) last_typing: f64,
    /// Rectangle de la carte (image précédente).
    pub(crate) rect: Option<Rect>,
    pub(crate) answers: Vec<question::AnswerState>,
    /// Focus à donner à un élément de la carte à la prochaine image.
    pub(crate) focus_next: Option<Id>,
}

impl PromptView {
    /// L'envoi de la réponse a échoué : la carte redevient utilisable.
    pub fn release(&mut self) {
        self.busy = false;
    }

    /// Une réponse a été donnée et attend l'accord du serveur.
    pub fn is_busy(&self) -> bool {
        self.busy
    }

    fn reset_for(&mut self, request: &PendingRequest, now: f64) {
        let rect = self.rect;
        *self = PromptView { request_id: Some(request.request_id.clone()), armed_at: now, rect, last_typing: f64::NEG_INFINITY, ..Default::default() };
        if let PendingBody::Question { questions } = &request.body {
            self.answers = vec![question::AnswerState::default(); question::normalize(questions).len()];
        }
    }

    /// Répond (une seule fois).
    pub(crate) fn respond(&mut self, r: RequestResponse) -> Option<RequestResponse> {
        if self.busy {
            return None;
        }
        self.busy = true;
        Some(r)
    }
}

pub(crate) fn show(ui: &mut Ui, view: &mut PromptView, request: &PendingRequest, agent: &Agent) -> Option<RequestResponse> {
    let now = ui.input(|i| i.time);
    if view.request_id.as_deref() != Some(request.request_id.as_str()) {
        view.reset_for(request, now);
    }
    if let Some(id) = view.focus_next.take() {
        ui.memory_mut(|m| m.request_focus(id));
    }
    let base = Id::unique(("ct-prompt", &request.request_id));
    match &request.body {
        PendingBody::Permission { tool, .. } if tool == "doom_loop" => permission::doom_card(ui, view, request, agent, base),
        PendingBody::Permission { .. } => permission::card(ui, view, request, agent, base),
        PendingBody::Question { questions } => question::card(ui, view, questions, agent, base),
        PendingBody::Plan { plan } => plan::card(ui, view, plan, agent, base),
    }
}

// ---------------------------------------------------------------------------
// Clavier

/// Touche utile aux cartes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PromptKey {
    /// Chiffre 1 à 9.
    Digit(usize),
    Enter,
    Escape,
    Up,
    Down,
}

/// Où se trouve le focus clavier.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FocusAt {
    /// Nulle part (ou sur la carte elle-même).
    Nowhere,
    /// Sur l'option `i` (bouton, case).
    Option(usize),
    /// Dans une saisie de la carte (consigne, réponse libre).
    CardText,
    /// Sur un autre élément de la carte (bouton d'envoi…).
    CardOther,
    /// Dans une saisie hors de la carte (zone de saisie de l'espace de travail…).
    OutsideText,
    /// Sur un autre élément de l'interface.
    Outside,
}

/// Conditions de prise en compte d'une touche.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Gate {
    pub armed: bool,
    /// Une fenêtre modale est ouverte au-dessus de la carte.
    pub modal: bool,
    pub focus: FocusAt,
    /// Rafale de frappe en cours.
    pub typing: bool,
}

/// La carte peut-elle traiter cette touche ? (`usePromptKeys`)
pub(crate) fn gate_allows(g: &Gate, key: PromptKey) -> bool {
    if !g.armed || g.modal {
        return false;
    }
    let escape = key == PromptKey::Escape;
    match g.focus {
        FocusAt::OutsideText => escape,
        FocusAt::Outside | FocusAt::CardText => false,
        FocusAt::Nowhere | FocusAt::Option(_) | FocusAt::CardOther => escape || !g.typing,
    }
}

/// Touches pressées cette image (sans Ctrl/Alt/Cmd ; Maj admise pour les chiffres AZERTY).
pub(crate) fn pressed_keys(ui: &Ui) -> Vec<PromptKey> {
    ui.input(|i| {
        i.events
            .iter()
            .filter_map(|e| match e {
                Event::Key { key, pressed: true, repeat: false, modifiers, .. } if !modifiers.ctrl && !modifiers.alt && !modifiers.mac_cmd && !modifiers.command => {
                    match key {
                        Key::Num1 | Key::Num2 | Key::Num3 | Key::Num4 | Key::Num5 | Key::Num6 | Key::Num7 | Key::Num8 | Key::Num9 => {
                            Some(PromptKey::Digit(key.name().parse().unwrap_or(0)))
                        }
                        Key::Enter if !modifiers.shift => Some(PromptKey::Enter),
                        Key::Escape => Some(PromptKey::Escape),
                        Key::ArrowUp => Some(PromptKey::Up),
                        Key::ArrowDown => Some(PromptKey::Down),
                        _ => None,
                    }
                }
                _ => None,
            })
            .collect()
    })
}

/// Retire la touche des événements (personne d'autre ne la traite).
pub(crate) fn consume(ui: &Ui, key: PromptKey) {
    let target = match key {
        PromptKey::Digit(n) => [Key::Num1, Key::Num2, Key::Num3, Key::Num4, Key::Num5, Key::Num6, Key::Num7, Key::Num8, Key::Num9][n.clamp(1, 9) - 1],
        PromptKey::Enter => Key::Enter,
        PromptKey::Escape => Key::Escape,
        PromptKey::Up => Key::ArrowUp,
        PromptKey::Down => Key::ArrowDown,
    };
    ui.input_mut(|i| {
        i.events.retain(|e| !matches!(e, Event::Key { key, pressed: true, .. } if *key == target));
        if let PromptKey::Digit(n) = key {
            let s = n.to_string();
            i.events.retain(|e| !matches!(e, Event::Text(t) if *t == s));
        }
    });
    if matches!(key, PromptKey::Up | PromptKey::Down) {
        ui.memory_mut(|m| m.move_focus(FocusDirection::None));
    }
}

/// Situation du focus et conditions de la carte pour cette image ; met à jour le
/// suivi de la frappe. `options` : identifiants des options, `texts` : saisies de la carte.
pub(crate) fn gate(ui: &Ui, view: &mut PromptView, options: &[Id], texts: &[Id]) -> Gate {
    let now = ui.input(|i| i.time);
    let ctx = ui.ctx();
    let focused = ctx.memory(|m| m.focused());
    let text_edit = ctx.text_edit_focused();
    let focus = match focused {
        None => FocusAt::Nowhere,
        Some(id) => {
            if let Some(i) = options.iter().position(|o| *o == id) {
                FocusAt::Option(i)
            } else if texts.contains(&id) {
                FocusAt::CardText
            } else if ctx.read_response(id).is_some_and(|r| view.rect.is_some_and(|c| c.contains_rect(r.rect))) {
                if text_edit { FocusAt::CardText } else { FocusAt::CardOther }
            } else if text_edit {
                FocusAt::OutsideText
            } else {
                FocusAt::Outside
            }
        }
    };
    // Frappe dans une saisie hors de la carte : début ou suite de rafale.
    if focus == FocusAt::OutsideText && ui.input(|i| i.events.iter().any(|e| matches!(e, Event::Text(_) | Event::Key { pressed: true, .. }))) {
        view.last_typing = now;
    }
    // Échap a déjà retiré le focus au début de l'image : on s'en souvient.
    let escape = ui.input(|i| i.key_pressed(Key::Escape));
    let focus = if escape && focus == FocusAt::Nowhere && view.outside_text_prev { FocusAt::OutsideText } else { focus };
    view.outside_text_prev = focus == FocusAt::OutsideText;
    let modal = !ctx.memory(|m| m.is_above_modal_layer(ui.layer_id()));
    Gate { armed: now - view.armed_at >= ARM_DELAY, modal, focus, typing: now - view.last_typing < TYPING_PAUSE }
}

/// Touches à traiter cette image (filtrées par les conditions) ; une touche refusée
/// pendant une rafale prolonge la rafale.
pub(crate) fn allowed_keys(ui: &Ui, view: &mut PromptView, g: &Gate) -> Vec<PromptKey> {
    let now = ui.input(|i| i.time);
    pressed_keys(ui)
        .into_iter()
        .filter(|k| {
            let ok = gate_allows(g, *k);
            if !ok && g.typing && matches!(k, PromptKey::Digit(_) | PromptKey::Enter) && matches!(g.focus, FocusAt::Nowhere | FocusAt::Option(_) | FocusAt::CardOther) {
                view.last_typing = now;
            }
            ok
        })
        .collect()
}

/// Focus sur l'option suivante / précédente, en boucle (`moveOptionFocus`).
pub(crate) fn move_focus(ui: &Ui, options: &[Id], focus: FocusAt, delta: i32) {
    if options.is_empty() {
        return;
    }
    let n = options.len() as i32;
    let next = match focus {
        FocusAt::Option(i) => (i as i32 + delta).rem_euclid(n),
        _ => {
            if delta > 0 {
                0
            } else {
                n - 1
            }
        }
    };
    ui.memory_mut(|m| m.request_focus(options[next as usize]));
}

// ---------------------------------------------------------------------------
// Cadre et éléments communs

/// Carte (`.cp-card`) : filet coloré à gauche, défilement au-delà de 58 % de la hauteur.
pub(crate) fn card<R>(ui: &mut Ui, view: &mut PromptView, accent: impl Into<Color32>, label: &str, add: impl FnOnce(&mut Ui, &mut PromptView) -> R) -> R {
    let accent: Color32 = accent.into();
    let w = ui.available_width();
    let max_h = (ui.ctx().content_rect().height() * 0.58 - 24.0).max(160.0);
    let frame = Frame::new()
        .fill(*BG_ELEV)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(RADIUS)
        .inner_margin(Margin { left: 16, right: 14, top: 12, bottom: 12 })
        .shadow(Elevation::Raised.shadow());
    let inner = frame.show(ui, |ui| {
        ui.set_width(w - 32.0);
        ScrollArea::vertical()
            .id_salt(("cp-card", view.request_id.clone()))
            .max_height(max_h)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing = vec2(8.0, 10.0);
                add(ui, view)
            })
            .inner
    });
    let rect = inner.response.rect;
    view.rect = Some(rect);
    let strip = Rect::from_min_max(rect.min, pos2(rect.left() + 3.0, rect.bottom()));
    ui.painter().with_clip_rect(strip.intersect(ui.clip_rect())).rect_filled(rect, CornerRadius::same(RADIUS), accent);
    let l = label.to_owned();
    inner.response.widget_info(|| WidgetInfo::labeled(Role::Group, true, &l));
    inner.inner
}

/// En-tête : pastille d'icône, titre et sous-titre (`.cp-head`).
pub(crate) fn head(ui: &mut Ui, icon: &str, danger: bool, title: &str, sub: &[(String, bool)]) {
    let w = ui.available_width();
    let text_w = w - 28.0 - 10.0;
    let title_g = ui.fonts_mut(|f| f.layout(title.to_owned(), strong(14.0), *TEXT, text_w));
    let sub_g = (!sub.is_empty()).then(|| {
        let mut job = LayoutJob::default();
        job.wrap.max_width = text_w;
        for (t, code) in sub {
            let font = if *code { mono(TINY) } else { FontId::proportional(SMALL) };
            job.append(t, 0.0, TextFormat::simple(font, *TEXT_DIM));
        }
        ui.fonts_mut(|f| f.layout_job(job))
    });
    let text_h = title_g.size().y + sub_g.as_ref().map_or(0.0, |g| g.size().y);
    let h = text_h.max(28.0);
    let (rect, resp) = ui.allocate_exact_size(vec2(w, h), Sense::hover());
    let t = title.to_owned();
    resp.widget_info(|| WidgetInfo::labeled(Role::Heading, true, &t));
    let icon_rect = Rect::from_min_size(pos2(rect.left(), rect.center().y - 14.0), Vec2::splat(28.0));
    let (bg, fg) = if danger { (DANGER.gamma_multiply(0.12), DANGER) } else { (ACCENT.gamma_multiply(0.24), ON_ACCENT_SOFT) };
    ui.painter().rect_filled(icon_rect, CornerRadius::same(RADIUS_SM), bg);
    icons::paint_centered(ui, icon_rect.center(), 16.0, icon, *fg);
    let x = rect.left() + 38.0;
    let y = rect.center().y - text_h / 2.0;
    ui.painter().galley(pos2(x, y), title_g.clone(), *TEXT);
    if let Some(g) = sub_g {
        let s: String = sub.iter().map(|(t, _)| t.as_str()).collect();
        let r = ui.interact(Rect::from_min_size(pos2(x, y + title_g.size().y), g.size()), resp.id.with("sub"), Sense::hover());
        r.widget_info(|| WidgetInfo::labeled(Role::Label, true, &s));
        ui.painter().galley(pos2(x, y + title_g.size().y), g, *TEXT_DIM);
    }
}

/// Ligne du sous-agent à l'origine de la demande (`.cp-agent`).
pub(crate) fn agent_line(ui: &mut Ui, prefix: &str, name: &str, description: &str) {
    let w = ui.available_width();
    Frame::new().fill(*BG_ELEV_2).corner_radius(RADIUS_SM).inner_margin(Margin::symmetric(10, 6)).show(ui, |ui| {
        ui.set_width(w - 20.0);
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing = vec2(6.0, 0.0);
            icons::show(ui, "bot", 14.0, TEXT_DIM);
            let mut job = LayoutJob::default();
            job.wrap.max_width = ui.available_width();
            job.append(prefix, 0.0, TextFormat::simple(FontId::proportional(NOTE), *TEXT_DIM));
            job.append(name, 0.0, TextFormat::simple(strong(NOTE), *TEXT));
            if !description.is_empty() {
                job.append(&format!(" — {description}"), 0.0, TextFormat::simple(FontId::proportional(NOTE), *TEXT_DIM));
            }
            let g = ui.fonts_mut(|f| f.layout_job(job));
            ui.add(egui::Label::new(g));
        });
    });
}

/// Texte discret (`.cp-reason`) ou question en gras (`.cp-question`).
pub(crate) fn para(ui: &mut Ui, text: &str, question: bool) -> Response {
    let rt = if question { RichText::new(text).font(strong(14.0)).color(TEXT) } else { RichText::new(text).size(NOTE).color(TEXT_DIM) };
    ui.add(egui::Label::new(rt).wrap())
}

/// Option d'une carte.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PromptOption {
    pub label: String,
    pub hint: String,
    pub hint_mono: bool,
}

/// Touche dessinée (`.cp-key`, `kbd`).
pub(crate) fn paint_key(ui: &Ui, rect: Rect, text: &str, size: f32, accent_border: bool) {
    hector_core::widgets::kbd(ui, rect, text, size, TEXT_DIM, accent_border);
}

/// Liste d'options numérotées (`PromptOptions`) ; renvoie l'option cliquée.
pub(crate) fn options(ui: &mut Ui, ids: &[Id], opts: &[PromptOption], enabled: bool, active: Option<usize>) -> Option<usize> {
    let mut clicked = None;
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = 3.0;
        let w = ui.available_width();
        for (i, (o, id)) in opts.iter().zip(ids).enumerate() {
            let text_w = w - 20.0 - 20.0 - 10.0;
            let label_g = ui.fonts_mut(|f| f.layout(o.label.clone(), FontId::proportional(14.0), *TEXT, text_w));
            let hint_g = (!o.hint.is_empty()).then(|| ui.fonts_mut(|f| f.layout(o.hint.clone(), if o.hint_mono { mono(TINY) } else { FontId::proportional(SMALL) }, *MUTED, text_w)));
            let text_h = label_g.size().y + hint_g.as_ref().map_or(0.0, |g| 2.0 + g.size().y);
            let h = text_h.max(20.0) + 14.0 + 1.0;
            let (rect, _) = ui.allocate_exact_size(vec2(w, h), Sense::hover());
            let resp = ui.interact(rect, *id, if enabled { Sense::click() } else { Sense::hover() });
            let label = o.label.clone();
            resp.widget_info(|| WidgetInfo::selected(Role::Button, enabled, active == Some(i), &label));
            let resp = if enabled { resp.on_hover_cursor(CursorIcon::PointingHand) } else { resp };
            let focused = resp.has_focus();
            let hot = motion::hover(ui.ctx(), resp.id, enabled && (resp.hovered() || focused || active == Some(i)));
            let alpha = if enabled { 1.0 } else { 0.5 };
            if hot > 0.0 {
                let border = if focused { ACCENT_HOVER } else { BORDER };
                ui.painter().rect(rect, CornerRadius::same(RADIUS_SM), BG_ELEV_2.gamma_multiply(hot), Stroke::new(1.0, border.gamma_multiply(hot)), StrokeKind::Inside);
            }
            let key_rect = Rect::from_min_size(pos2(rect.left() + 10.0, rect.top() + 7.0), vec2(20.0, 20.0));
            paint_key(ui, key_rect, &(i + 1).to_string(), 11.0, i == 0);
            let x = key_rect.right() + 10.0;
            ui.painter().galley(pos2(x, rect.top() + 8.0), label_g.clone(), TEXT.gamma_multiply(alpha));
            if let Some(g) = hint_g {
                ui.painter().galley(pos2(x, rect.top() + 8.0 + label_g.size().y + 2.0), g, MUTED.gamma_multiply(alpha));
            }
            if resp.clicked() {
                clicked = Some(i);
            }
        }
    });
    clicked
}

/// Zone de consigne (`.cp-textarea`) ; renvoie (réponse, Entrée sans Maj, Échap).
pub(crate) fn feedback_box(ui: &mut Ui, view: &mut PromptView, id: Id, rows: usize, hint: &str, name: &str) -> (Response, bool, bool) {
    let focused = ui.memory(|m| m.has_focus(id));
    let (enter, escape) = if focused || view.text_focus_prev {
        ui.input_mut(|i| (i.consume_key(Modifiers::NONE, Key::Enter), i.consume_key(Modifiers::NONE, Key::Escape)))
    } else {
        (false, false)
    };
    let escape = escape || (view.text_focus_prev && !focused && ui.input(|i| i.key_pressed(Key::Escape)));
    let w = ui.available_width();
    let border = if focused { ACCENT_HOVER } else { BORDER };
    let resp = Frame::new()
        .fill(*BG)
        .stroke(Stroke::new(1.0, border))
        .corner_radius(RADIUS_SM)
        .inner_margin(Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_width(w - 22.0);
            let edit = TextEdit::multiline(&mut view.feedback)
                .id(id)
                .frame(Frame::NONE)
                .font(FontId::proportional(14.0))
                .text_color(*TEXT)
                .hint_text(RichText::new(hint).color(MUTED))
                .desired_rows(rows)
                .desired_width(w - 22.0)
                .interactive(!view.busy)
                .margin(Margin::ZERO)
                .return_key(KeyboardShortcut::new(Modifiers::SHIFT, Key::Enter));
            ui.add(edit).accessible_name(name)
        })
        .inner;
    if std::mem::take(&mut view.focus_feedback) {
        resp.request_focus();
    }
    view.text_focus_prev = resp.has_focus();
    (resp, enter && focused, escape)
}

/// Ligne d'actions : indication à gauche, boutons à droite (`.cp-actions`).
/// `buttons` : (libellé, principal, actif). Renvoie l'index du bouton cliqué.
pub(crate) fn actions_row(ui: &mut Ui, hint: &str, buttons: &[(&str, bool, bool)]) -> Option<usize> {
    let mut clicked = None;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(8.0, 6.0);
        let widths: f32 = buttons
            .iter()
            .map(|(l, primary, _)| ui.fonts_mut(|f| f.layout_no_wrap((*l).to_owned(), if *primary { strong(13.0) } else { FontId::proportional(13.0) }, *TEXT).size().x) + 20.0 + 8.0)
            .sum();
        let hint_w = (ui.available_width() - widths).max(60.0);
        ui.allocate_ui(vec2(hint_w, 28.0), |ui| {
            ui.set_min_width(hint_w);
            ui.add(egui::Label::new(RichText::new(hint).size(SMALL).color(MUTED)).wrap());
        });
        for (i, (label, primary, enabled)) in buttons.iter().enumerate() {
            let b = if *primary { Btn::primary(label) } else { Btn::ghost(label) };
            if b.small().enabled(*enabled).show(ui).clicked() {
                clicked = Some(i);
            }
        }
    });
    clicked
}

/// Pied des raccourcis (`.cp-foot`) : morceaux « touche texte ».
pub(crate) enum FootPart {
    Key(&'static str),
    Text(String),
    Warn(String),
}

/// Largeur d'une touche dessinée dans les aides du pied.
fn key_width(ui: &Ui, key: &str) -> f32 {
    (ui.fonts_mut(|f| f.layout_no_wrap(key.to_owned(), mono(10.5), *TEXT_DIM).size().x) + 10.0).max(18.0)
}

pub(crate) fn footer(ui: &mut Ui, groups: &[Vec<FootPart>]) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(14.0, 4.0);
        for g in groups {
            // Largeur connue d'avance : un groupe qui ne tient plus passe à la ligne entier (une
            // rangée imbriquée élargirait la carte, et la saisie avec elle).
            let width: f32 = g
                .iter()
                .map(|p| match p {
                    FootPart::Key(k) => key_width(ui, k),
                    FootPart::Text(t) | FootPart::Warn(t) => ui.fonts_mut(|f| f.layout_no_wrap(t.clone(), body(TINY), *MUTED).size().x),
                })
                .sum();
            let size = vec2(width + 4.0 * g.len().saturating_sub(1) as f32, 18.0);
            ui.allocate_ui_with_layout(size, egui::Layout::left_to_right(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing = vec2(4.0, 0.0);
                for p in g {
                    match p {
                        FootPart::Key(k) => {
                            let (r, _) = ui.allocate_exact_size(vec2(key_width(ui, k), 18.0), Sense::hover());
                            paint_key(ui, r, k, 10.5, false);
                        }
                        FootPart::Text(t) => {
                            ui.label(RichText::new(t).size(TINY).color(MUTED));
                        }
                        FootPart::Warn(t) => {
                            ui.label(RichText::new(t).size(TINY).color(DANGER));
                        }
                    }
                }
            });
        }
    });
}

/// Couper un texte (`clip` : coupe nette suivie de « … »).
pub(crate) fn clip(text: &str, max: usize) -> String {
    if text.chars().count() > max { format!("{}…", text.chars().take(max).collect::<String>()) } else { text.to_owned() }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn g(focus: FocusAt) -> Gate {
        Gate { armed: true, modal: false, focus, typing: false }
    }

    #[test]
    fn keys_respect_focus_and_timing() {
        assert!(gate_allows(&g(FocusAt::Nowhere), PromptKey::Digit(1)));
        assert!(gate_allows(&g(FocusAt::Option(0)), PromptKey::Enter));
        assert!(!gate_allows(&g(FocusAt::OutsideText), PromptKey::Digit(1)), "on tape ailleurs");
        assert!(gate_allows(&g(FocusAt::OutsideText), PromptKey::Escape), "Échap depuis la saisie = Non");
        assert!(!gate_allows(&g(FocusAt::Outside), PromptKey::Escape));
        assert!(!gate_allows(&g(FocusAt::CardText), PromptKey::Digit(2)), "chiffres tapés dans la consigne");
        let typing = Gate { typing: true, ..g(FocusAt::Nowhere) };
        assert!(!gate_allows(&typing, PromptKey::Digit(1)), "rafale de frappe");
        assert!(gate_allows(&typing, PromptKey::Escape), "refuser reste possible");
        let early = Gate { armed: false, ..g(FocusAt::Nowhere) };
        assert!(!gate_allows(&early, PromptKey::Escape), "touche déjà en vol");
        let modal = Gate { modal: true, ..g(FocusAt::Nowhere) };
        assert!(!gate_allows(&modal, PromptKey::Digit(1)));
    }

    #[test]
    fn clip_like_js() {
        assert_eq!(clip("abcdef", 3), "abc…");
        assert_eq!(clip("abc", 3), "abc");
    }
}
