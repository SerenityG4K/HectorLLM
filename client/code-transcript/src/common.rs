//! Briques partagées des blocs (`blocks/common.jsx`) : pastille de statut, coude
//! « ⎿ », ligne de résultat (simple ou repliable), bloc sous le coude, boîte de
//! sortie repliable et bornée, contenu borné en hauteur, badge, actions au survol,
//! résultats génériques (erreur, refus, interruption, sortie enregistrée).

use std::hash::Hash;

use egui::epaint::{PathShape, PathStroke};
use egui::{
    Align, Color32, CornerRadius, CursorIcon, FontId, Frame, Id, Label, Layout, Margin, Mesh, Painter, Pos2, Rect, Response, Role, RichText,
    ScrollArea, Sense, Shape, Stroke, StrokeKind, Ui, UiBuilder, Vec2, WidgetInfo, pos2, vec2,
};
use hector_code_model::ToolBlock;
use hector_code_model::ToolStatus;
use hector_code_model::format::{
    SavedOutput, format_elapsed, is_doom_loop, limit_lines, parse_cancelled, parse_denied, plural, split_lines, strip_error_tags, truncate,
};
use hector_core::{icons, motion};
use hector_core::theme::*;
use hector_core::widgets::focus_ring;

use crate::env::Env;
use crate::rich::{self, RichStyle, Seg};
use crate::style::*;

// ---------------------------------------------------------------------------
// Mise en page

/// Contenu décalé de `indent` points vers la droite, sur toute la largeur
/// disponible ; renvoie le résultat et le rectangle de la rangée entière.
pub(crate) fn indented<R>(ui: &mut Ui, indent: f32, add: impl FnOnce(&mut Ui) -> R) -> (R, Rect) {
    let top = ui.cursor().min;
    let avail = ui.available_width();
    let inner = Rect::from_min_size(top + vec2(indent, 0.0), vec2((avail - indent).max(12.0), f32::INFINITY));
    let r = ui.scope_builder(UiBuilder::new().max_rect(inner).layout(Layout::top_down(Align::Min)), add);
    let full = Rect::from_min_max(top, pos2(top.x + avail, r.response.rect.bottom().max(top.y)));
    (r.inner, full)
}

/// Pile verticale avec un espacement donné entre les éléments.
pub(crate) fn stack<R>(ui: &mut Ui, gap: f32, add: impl FnOnce(&mut Ui) -> R) -> R {
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing = vec2(0.0, gap);
        add(ui)
    })
    .inner
}

// ---------------------------------------------------------------------------
// Pastille de statut

/// Libellé d'un statut (`DOT_LABEL`).
pub(crate) fn status_label(status: &ToolStatus, error_tone: bool) -> String {
    if error_tone {
        return "Terminé en échec".into();
    }
    match status {
        ToolStatus::Running => "En cours".into(),
        ToolStatus::Waiting => "En attente".into(),
        ToolStatus::Success => "Terminé".into(),
        ToolStatus::Error => "Erreur".into(),
        ToolStatus::Denied => "Refusé".into(),
        ToolStatus::Cancelled => "Interrompu".into(),
        ToolStatus::Other(s) => s.clone(),
    }
}

/// Pastille de 8 px centrée dans une cellule de 18 × 20 (`.ct-dot`).
pub(crate) fn status_dot(ui: &mut Ui, env: &mut Env<'_>, cell: Rect, id: Id, status: &ToolStatus, error_tone: bool) {
    let center = pos2(cell.center().x, cell.top() + 10.0);
    let p = ui.painter();
    let fill_alpha = |c: Color32, period: f64, env: &mut Env<'_>| {
        env.animate = true;
        c.gamma_multiply(pulse(env.time, period))
    };
    if error_tone {
        p.circle_filled(center, 4.0, DANGER);
    } else {
        match status {
            ToolStatus::Success => {
                p.circle_filled(center, 4.0, OK);
            }
            ToolStatus::Error => {
                p.circle_filled(center, 4.0, DANGER);
            }
            ToolStatus::Denied => {
                p.circle_stroke(center, 3.25, Stroke::new(1.5, DANGER));
            }
            ToolStatus::Cancelled => {
                p.circle_stroke(center, 3.25, Stroke::new(1.5, MUTED));
            }
            ToolStatus::Running => {
                let c = fill_alpha(*TEXT_DIM, 1.1, env);
                ui.painter().circle_filled(center, 4.0, c);
            }
            ToolStatus::Waiting => {
                let c = fill_alpha(*ACCENT_HOVER, 1.6, env);
                ui.painter().circle_filled(center, 4.0, c);
            }
            ToolStatus::Other(_) => {
                p.circle_filled(center, 4.0, MUTED);
            }
        }
    }
    let label = status_label(status, error_tone);
    let r = ui.interact(Rect::from_center_size(center, Vec2::splat(10.0)), id, Sense::hover());
    r.widget_info(|| WidgetInfo::labeled(Role::Image, true, &label));
    r.on_hover_text(label);
}

/// Coude « ⎿ » dessiné (`.ct-elbow` : 10 × 9, traits de 1,5 px).
pub(crate) fn paint_elbow(painter: &Painter, top_left: Pos2) {
    let c = MUTED.gamma_multiply(0.75);
    let x = top_left.x + 0.75;
    let y = top_left.y;
    let bottom = y + 8.25;
    let points = vec![pos2(x, y), pos2(x, bottom - 2.0), pos2(x + 0.6, bottom - 0.6), pos2(x + 2.0, bottom), pos2(top_left.x + 10.0, bottom)];
    painter.add(PathShape::line(points, PathStroke::new(1.5, c)));
}

// ---------------------------------------------------------------------------
// Lignes de résultat

/// Ligne de résultat « ⎿ texte » (`ResultLine` sans détails).
pub(crate) fn result_line(ui: &mut Ui, env: &mut Env<'_>, tone: Tone, segs: &[Seg]) {
    result_line_sized(ui, env, tone, segs, RESULT);
}

pub(crate) fn result_line_sized(ui: &mut Ui, env: &mut Env<'_>, tone: Tone, segs: &[Seg], size: f32) {
    let (hit, row) = indented(ui, COL, |ui| rich::show_hits(ui, segs, RichStyle::new(size, tone.color(), LINE)).1);
    paint_elbow(ui.painter(), row.left_top() + vec2(0.0, 3.0));
    if let Some(h) = hit {
        env.hit(h);
    }
}

/// Ligne de résultat repliable (`ResultLine` avec `details`) : le contenu n'est
/// dessiné qu'une fois ouvert.
pub(crate) fn result_details(
    ui: &mut Ui,
    env: &mut Env<'_>,
    salt: impl Hash + std::fmt::Debug,
    tone: Tone,
    summary: &str,
    body: impl FnOnce(&mut Ui, &mut Env<'_>),
) {
    let id = ui.make_persistent_id(("ct-details", salt));
    let mut open = ui.data(|d| d.get_temp::<bool>(id)).unwrap_or(false);
    let avail = ui.available_width();
    let text_w = (avail - COL - 17.0).max(24.0);
    let font = FontId::proportional(RESULT);
    let hovered_before = ui.data(|d| d.get_temp::<bool>(id.with("hover"))).unwrap_or(false);
    let mut job = egui::text::LayoutJob::default();
    let mut f = egui::TextFormat::simple(font, tone.color());
    f.line_height = Some(LINE);
    if hovered_before {
        f.underline = Stroke::new(1.0, BORDER);
    }
    job.append(summary, 0.0, f);
    job.wrap.max_width = text_w;
    let galley = ui.fonts_mut(|fo| fo.layout_job(job));
    let size = vec2(COL + galley.size().x + 4.0 + 13.0, galley.size().y.max(LINE));
    let (rect, resp) = ui.allocate_exact_size(vec2(avail, size.y), Sense::hover());
    let hit = Rect::from_min_size(rect.min, size);
    let resp_click = ui.interact(hit, id.with("summary"), Sense::click());
    let label = summary.to_owned();
    resp_click.widget_info(|| WidgetInfo::selected(Role::Button, true, open, &label));
    let resp_click = resp_click.on_hover_cursor(CursorIcon::PointingHand);
    if resp_click.clicked() {
        open = !open;
        ui.data_mut(|d| d.insert_temp(id, open));
    }
    if resp_click.hovered() != hovered_before {
        ui.data_mut(|d| d.insert_temp(id.with("hover"), resp_click.hovered()));
        ui.ctx().request_repaint();
    }
    let _ = resp;
    let p = ui.painter();
    paint_elbow(p, rect.left_top() + vec2(0.0, 3.0));
    p.galley(rect.min + vec2(COL, 0.0), galley.clone(), tone.color());
    let caret = pos2(rect.left() + COL + galley.size().x + 4.0 + 6.5, rect.top() + 4.0 + 6.5);
    icons::chevron(ui, resp_click.id, caret, 13.0, open, false, MUTED);
    focus_ring(ui, &resp_click, RADIUS_XS);
    if open {
        ui.add_space(4.0 - ui.spacing().item_spacing.y);
    }
    // Le contenu descend en fondu à l'ouverture.
    if hector_core::motion::unfold(ui, id, open, |ui| {
        indented(ui, COL, |ui| {
            stack(ui, 4.0, |ui| body(ui, env));
        });
    })
    .is_some()
    {
        ui.add_space(2.0);
    }
}

/// Contenu en bloc sous le coude (`ResultBlock`).
pub(crate) fn result_block<R>(ui: &mut Ui, env: &mut Env<'_>, body: impl FnOnce(&mut Ui, &mut Env<'_>) -> R) -> R {
    let (r, row) = indented(ui, COL, |ui| body(ui, env));
    paint_elbow(ui.painter(), row.left_top() + vec2(0.0, 6.0));
    r
}

// ---------------------------------------------------------------------------
// Boutons discrets

/// Bouton « afficher plus » (`.ct-more`) sur toute la largeur.
pub(crate) fn more_button(ui: &mut Ui, id: Id, label: &str, fill: Option<Color32>, pad_left: f32) -> Response {
    let w = ui.available_width();
    let h = 25.0;
    let (rect, _) = ui.allocate_exact_size(vec2(w, h), Sense::hover());
    let resp = ui.interact(rect, id, Sense::click());
    let text = label.to_owned();
    resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, &text));
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    if let Some(fill) = fill {
        ui.painter().rect_filled(rect, CornerRadius::ZERO, fill);
    }
    let h = motion::hover(ui.ctx(), resp.id, resp.hovered());
    let color = motion::mix(TEXT_DIM, TEXT, h);
    let galley = ui.fonts_mut(|f| f.layout_no_wrap(label.to_owned(), FontId::proportional(SMALL), color));
    let pos = pos2(rect.left() + pad_left, rect.center().y - galley.size().y / 2.0);
    if h > 0.0 {
        let y = pos.y + galley.size().y + 0.5;
        ui.painter().hline(pos.x..=pos.x + galley.size().x, y, Stroke::new(1.0, color.gamma_multiply(h)));
    }
    ui.painter().galley(pos, galley, color);
    if resp.has_focus() {
        ui.painter().rect_stroke(rect.shrink(1.0), CornerRadius::same(2), Stroke::new(2.0, ACCENT_HOVER), StrokeKind::Inside);
    }
    resp
}

/// Action au survol (`.ct-action`) : icône et libellé facultatif. `shown` : dessinée
/// (sinon invisible mais toujours atteignable, comme l'opacité 0 du CSS).
pub(crate) fn action_button(ui: &mut Ui, id: Id, icon: &str, label: Option<&str>, tip: &str, enabled: bool, shown: bool) -> Response {
    let name = label.unwrap_or(tip).to_owned();
    action_button_named(ui, id, icon, label, tip, &name, enabled, shown)
}

/// Comme [`action_button`], avec un libellé accessible distinct du texte affiché
/// (« Ouvrir rapport.md » pour un bouton « Ouvrir » répété sur plusieurs cartes).
#[allow(clippy::too_many_arguments)]
pub(crate) fn action_button_named(ui: &mut Ui, id: Id, icon: &str, label: Option<&str>, tip: &str, a11y: &str, enabled: bool, shown: bool) -> Response {
    let galley = label.map(|l| ui.fonts_mut(|f| f.layout_no_wrap(l.to_owned(), FontId::proportional(SMALL), *TEXT_DIM)));
    let w = (6.0 + 14.0 + galley.as_ref().map_or(0.0, |g| 5.0 + g.size().x) + 6.0).max(26.0);
    let (rect, _) = ui.allocate_exact_size(vec2(w, 24.0), Sense::hover());
    let resp = ui.interact(rect, id, if enabled { Sense::click() } else { Sense::hover() });
    let name = a11y.to_owned();
    resp.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, &name));
    let resp = resp.on_hover_text(tip);
    let resp = if enabled { resp.on_hover_cursor(CursorIcon::PointingHand) } else { resp };
    let visible = motion::toward(ui.ctx(), resp.id.with("shown"), shown || resp.has_focus() || resp.hovered(), motion::FAST);
    if visible > 0.0 {
        let h = motion::hover(ui.ctx(), resp.id, enabled && resp.hovered());
        if h > 0.0 {
            ui.painter().rect_filled(rect, CornerRadius::same(RADIUS_XS), BG_ELEV.gamma_multiply(h));
        }
        let color = motion::mix(TEXT_DIM, TEXT, h).gamma_multiply(if enabled { visible } else { 0.45 * visible });
        let content = 14.0 + galley.as_ref().map_or(0.0, |g| 5.0 + g.size().x);
        let x = rect.center().x - content / 2.0;
        icons::paint_centered(ui, pos2(x + 7.0, rect.center().y), 14.0, icon, color);
        if let Some(g) = galley {
            ui.painter().galley(pos2(x + 19.0, rect.center().y - g.size().y / 2.0), g, color);
        }
        focus_ring(ui, &resp, RADIUS_XS);
    }
    resp
}

/// Badge (`.ct-badge`) placé à `pos` (bord gauche, centre vertical). Renvoie sa largeur.
pub(crate) fn paint_badge(ui: &Ui, left_center: Pos2, text: &str, in_user: bool) -> f32 {
    let galley = ui.fonts_mut(|f| f.layout_no_wrap(text.to_owned(), FontId::proportional(TINY), *TEXT_DIM));
    let rect = Rect::from_min_size(pos2(left_center.x, left_center.y - 9.0), vec2(galley.size().x + 14.0, 18.0));
    if in_user {
        ui.painter().rect(rect, CornerRadius::same(RADIUS_XS), BG_ELEV, Stroke::new(1.0, BORDER), StrokeKind::Inside);
    } else {
        ui.painter().rect_filled(rect, CornerRadius::same(RADIUS_XS), BG_ELEV_2);
    }
    ui.painter().galley(pos2(rect.left() + 7.0, rect.center().y - galley.size().y / 2.0), galley, *TEXT_DIM);
    rect.width()
}

/// Badge dans le flux (allocation).
pub(crate) fn badge(ui: &mut Ui, text: &str, in_user: bool) -> Response {
    let w = ui.fonts_mut(|f| f.layout_no_wrap(text.to_owned(), FontId::proportional(TINY), *TEXT_DIM).size().x) + 14.0;
    let (rect, resp) = ui.allocate_exact_size(vec2(w, 18.0), Sense::hover());
    paint_badge(ui, pos2(rect.left(), rect.center().y), text, in_user);
    let t = text.to_owned();
    resp.widget_info(|| WidgetInfo::labeled(Role::Label, true, &t));
    resp
}

// ---------------------------------------------------------------------------
// Textes préformatés

/// Genre d'un bloc préformaté (`.ct-cmd`, `.ct-error-full`, `.ct-diag-full`).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum PreKind {
    Cmd,
    Error,
    Diag,
}

/// Bloc préformaté borné (320 px) et défilant.
pub(crate) fn pre_box(ui: &mut Ui, salt: impl Hash + std::fmt::Debug, text: &str, kind: PreKind) {
    let (fill, border, color) = match kind {
        PreKind::Cmd => (BG_ELEV, BORDER, TEXT),
        PreKind::Error => (BG_ELEV, ERROR_BORDER, DANGER_TEXT),
        PreKind::Diag => (WARN_BG, WARN_BORDER, WARN_TEXT),
    };
    let w = ui.available_width();
    Frame::new()
        .fill(*fill)
        .stroke(Stroke::new(1.0, border))
        .corner_radius(RADIUS_SM)
        .inner_margin(Margin::symmetric(10, 7))
        .show(ui, |ui| {
            ui.set_width(w - 22.0);
            ScrollArea::vertical().id_salt(("ct-pre", salt)).max_height(320.0 - 14.0).auto_shrink([false, true]).show(ui, |ui| {
                ui.add(Label::new(RichText::new(tabs(text)).font(mono(MONO)).color(color).line_height(Some(MONO * 1.5))).wrap().selectable(true));
            });
        });
}

/// Tabulations sur 4 colonnes (`tab-size: 4`).
pub(crate) fn tabs(text: &str) -> String {
    if text.contains('\t') { text.replace('\t', "    ") } else { text.to_owned() }
}

// ---------------------------------------------------------------------------
// Sorties

/// Rendu borné des sorties : au-delà, dépliage progressif.
const PREVIEW_MAX_CHARS: usize = 2400;
const RENDER_STEP_LINES: usize = 2000;
const RENDER_STEP_CHARS: usize = 200_000;

/// Options d'une boîte de sortie (`OutputBox`).
#[derive(Clone, Copy)]
pub(crate) struct OutputOpts {
    /// Lignes montrées repliée ; None = tout (`preview={Infinity}`).
    pub preview: Option<usize>,
    /// Montre la fin plutôt que le début.
    pub tail: bool,
    /// En direct : reste collée en bas.
    pub follow: bool,
    pub empty: &'static str,
    /// Bordure rouge (bloc en échec).
    pub danger: bool,
    /// Dans un détail ouvert : hauteur bornée et défilante.
    pub bounded: bool,
}

impl OutputOpts {
    pub fn preview(n: usize) -> Self {
        OutputOpts { preview: Some(n), tail: false, follow: false, empty: "(aucune sortie)", danger: false, bounded: false }
    }
    pub fn all() -> Self {
        OutputOpts { preview: None, ..Self::preview(0) }
    }
    /// Sortie complète montrée dans un détail ouvert.
    pub fn in_details() -> Self {
        OutputOpts { bounded: true, ..Self::all() }
    }
    pub fn tail(mut self) -> Self {
        self.tail = true;
        self
    }
    pub fn follow(mut self) -> Self {
        self.follow = true;
        self
    }
    pub fn danger(mut self, danger: bool) -> Self {
        self.danger = danger;
        self
    }
    pub fn empty(mut self, empty: &'static str) -> Self {
        self.empty = empty;
        self
    }
}

/// Ce qu'une boîte de sortie montre (logique de `OutputBox`, testable).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct OutputPlan {
    pub text: String,
    /// Bouton replier/déplier (None : pas de bascule).
    pub toggle: Option<String>,
    /// Bouton « Afficher la suite » (déplié mais borné).
    pub more: Option<String>,
    pub open: bool,
    /// Coupé au milieu d'une ligne (« … »).
    pub cut: bool,
}

pub(crate) fn output_plan(lines: &[String], preview: Option<usize>, tail: bool, expanded: bool, steps: usize) -> OutputPlan {
    let total: usize = lines.iter().map(|l| l.chars().count() + 1).sum();
    let toggleable = preview.is_some_and(|p| lines.len() > p || total > PREVIEW_MAX_CHARS);
    let open = expanded || !toggleable;
    let shown = if open {
        limit_lines(lines, Some(RENDER_STEP_LINES * steps), Some(RENDER_STEP_CHARS * steps), tail)
    } else {
        limit_lines(lines, preview, Some(PREVIEW_MAX_CHARS), tail)
    };
    let hidden_lines = if open { shown.hidden_lines } else { lines.len().saturating_sub(preview.unwrap_or(0)) };
    let cut = shown.hidden_chars > 0;
    let toggle = toggleable.then(|| {
        if expanded {
            "Réduire".to_owned()
        } else if hidden_lines > 0 {
            if tail { format!("… {}", plural(hidden_lines as i64, "ligne précédente", "lignes précédentes")) } else { format!("… +{}", plural(hidden_lines as i64, "ligne", "lignes")) }
        } else {
            "Afficher tout".to_owned()
        }
    });
    let more = (open && (shown.hidden_lines > 0 || cut)).then(|| {
        if shown.hidden_lines > 0 {
            format!("Afficher la suite ({})", plural(shown.hidden_lines as i64, "ligne masquée", "lignes masquées"))
        } else {
            format!("Afficher la suite ({})", plural(shown.hidden_chars as i64, "caractère masqué", "caractères masqués"))
        }
    });
    let mut text = shown.text;
    if !open && cut {
        text = if tail { format!("… {text}") } else { format!("{text} …") };
    }
    OutputPlan { text, toggle, more, open, cut }
}

/// Sortie texte en police mono, repliable (`OutputBox`).
pub(crate) fn output_box(ui: &mut Ui, salt: impl Hash + std::fmt::Debug, text: &str, o: OutputOpts) {
    let lines = split_lines(text);
    if lines.is_empty() {
        ui.add(Label::new(RichText::new(o.empty).size(NOTE).italics().color(TEXT_DIM).line_height(Some(LINE))));
        return;
    }
    let id = ui.make_persistent_id(("ct-output", salt));
    let (expanded, steps) = ui.data(|d| d.get_temp::<(bool, usize)>(id)).unwrap_or((false, 1));
    let plan = output_plan(&lines, o.preview, o.tail, expanded, steps);
    let w = ui.available_width();
    let mut state = (expanded, steps);
    let border = if o.danger { ERROR_BORDER } else { BORDER };
    let frame = Frame::new().fill(*BG_ELEV).stroke(Stroke::new(1.0, border)).corner_radius(RADIUS_SM).inner_margin(Margin::same(1));
    let resp = frame.show(ui, |ui| {
        ui.set_width(w - 4.0);
        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
        let sep = |ui: &mut Ui| {
            let r = ui.available_rect_before_wrap();
            ui.painter().hline(r.x_range(), r.top(), Stroke::new(1.0, BORDER));
        };
        let toggle_btn = |ui: &mut Ui, label: &str, state: &mut (bool, usize)| {
            if more_button(ui, id.with("toggle"), label, Some(*BG_ELEV_2), 10.0).clicked() {
                *state = (!state.0, 1);
            }
        };
        if o.tail && !expanded {
            if let Some(t) = &plan.toggle {
                toggle_btn(ui, t, &mut state);
                sep(ui);
            }
        }
        if o.tail {
            if let Some(m) = &plan.more {
                if more_button(ui, id.with("more"), m, Some(*BG_ELEV_2), 10.0).clicked() {
                    state.1 += 1;
                }
                sep(ui);
            }
        }
        let scroll = expanded || o.bounded;
        let pre = |ui: &mut Ui| {
            Frame::new().inner_margin(Margin::symmetric(10, 6)).show(ui, |ui| {
                ui.set_width(w - 24.0);
                ui.add(Label::new(RichText::new(tabs(&plan.text)).font(mono(MONO)).color(TEXT).line_height(Some(MONO * 1.5))).wrap().selectable(true));
            });
        };
        if scroll || o.follow {
            let mut area = ScrollArea::vertical().id_salt(id.with("scroll")).auto_shrink([false, true]).stick_to_bottom(o.follow);
            if scroll {
                area = area.max_height(460.0);
            }
            area.show(ui, pre);
        } else {
            pre(ui);
        }
        if !o.tail {
            if let Some(m) = &plan.more {
                sep(ui);
                if more_button(ui, id.with("more"), m, Some(*BG_ELEV_2), 10.0).clicked() {
                    state.1 += 1;
                }
            }
        }
        if !o.tail || expanded {
            if let Some(t) = &plan.toggle {
                sep(ui);
                toggle_btn(ui, t, &mut state);
            }
        }
    });
    let _ = resp;
    if state != (expanded, steps) {
        ui.data_mut(|d| d.insert_temp(id, state));
    }
}

/// Contenu borné en hauteur avec « Afficher tout » (`Clamp` : rapports, plans).
/// `bg` : fond du conteneur (fondu du bas).
pub(crate) fn clamp(ui: &mut Ui, salt: impl Hash + std::fmt::Debug, max_height: f32, bg: impl Into<Color32>, body: impl FnOnce(&mut Ui)) {
    let bg: Color32 = bg.into();
    let id = ui.make_persistent_id(("ct-clamp", salt));
    let (open, measured) = ui.data(|d| d.get_temp::<(bool, f32)>(id)).unwrap_or((false, 0.0));
    let overflow = measured > max_height + 24.0;
    let clamped = overflow && !open;
    let top = ui.cursor().min;
    let w = ui.available_width();
    let max_rect = Rect::from_min_size(top, vec2(w, f32::INFINITY));
    let mut child = ui.new_child(UiBuilder::new().max_rect(max_rect).layout(Layout::top_down(Align::Min)));
    if clamped {
        let mut clip = child.clip_rect();
        clip.max.y = clip.max.y.min(top.y + max_height);
        child.set_clip_rect(clip);
    }
    body(&mut child);
    let full = child.min_rect().height();
    let shown_h = if clamped { full.min(max_height) } else { full };
    let rect = Rect::from_min_size(top, vec2(w, shown_h));
    ui.allocate_rect(rect, Sense::hover());
    if clamped {
        // Fondu du bas (masque CSS : opaque jusqu'à 72 %).
        let fade = Rect::from_min_max(pos2(rect.left(), rect.top() + rect.height() * 0.72), rect.max);
        let mut mesh = Mesh::default();
        let clear = bg.gamma_multiply(0.0);
        mesh.colored_vertex(fade.left_top(), clear);
        mesh.colored_vertex(fade.right_top(), clear);
        mesh.colored_vertex(fade.right_bottom(), bg);
        mesh.colored_vertex(fade.left_bottom(), bg);
        mesh.add_triangle(0, 1, 2);
        mesh.add_triangle(0, 2, 3);
        ui.painter().add(Shape::mesh(mesh));
    }
    if (full - measured).abs() > 0.5 {
        ui.data_mut(|d| d.insert_temp(id, (open, full)));
        ui.ctx().request_repaint();
    }
    if overflow {
        ui.add_space(4.0);
        if more_button(ui, id.with("btn"), if open { "Réduire" } else { "Afficher tout" }, None, 0.0).clicked() {
            ui.data_mut(|d| d.insert_temp(id, (!open, full)));
        }
    }
}

// ---------------------------------------------------------------------------
// Blocs de contenu

/// Ligne « clé  valeur » : clé discrète dans une colonne fixe, valeur enrichie.
pub(crate) fn kv_row(ui: &mut Ui, env: &mut Env<'_>, key: &str, segs: &[Seg]) {
    kv_row_w(ui, env, key, segs, 120.0);
}

pub(crate) fn kv_row_w(ui: &mut Ui, env: &mut Env<'_>, key: &str, segs: &[Seg], key_w: f32) {
    let (hit, row) = indented(ui, key_w, |ui| rich::show_hits(ui, segs, RichStyle::new(RESULT, TEXT, (RESULT * 1.6).round())).1);
    let g = ui.fonts_mut(|f| f.layout_no_wrap(key.to_owned(), FontId::proportional(RESULT), *TEXT_DIM));
    ui.painter().galley(row.left_top(), g, *TEXT_DIM);
    if let Some(h) = hit {
        env.hit(h);
    }
}

/// Encadré Markdown borné en hauteur (`.ct-plan`, `.ct-report`) : plans, rapports,
/// contenus d'outils MCP, informations de survol LSP.
pub(crate) fn boxed_markdown(ui: &mut Ui, env: &mut Env<'_>, salt: impl Hash + std::fmt::Debug, text: &str, max_height: f32) {
    let w = ui.available_width();
    Frame::new().fill(*BG_ELEV).stroke(Stroke::new(1.0, BORDER)).corner_radius(RADIUS_SM).inner_margin(Margin::symmetric(14, 10)).show(ui, |ui| {
        ui.set_width(w - 30.0);
        clamp(ui, salt, max_height, BG_ELEV, |ui| {
            crate::message::code_markdown(ui, env, text, &hector_core::markdown::MdStyle { size: 14.0, color: *TEXT, line_height: 1.6, block_gap: 8.0, code_size: 12.5 });
        });
    });
}

/// Code coloré (coloration existante de `hector_core::highlight`), encadré, défilant
/// dans les deux sens et borné en hauteur.
pub(crate) fn code_view(ui: &mut Ui, salt: impl Hash + std::fmt::Debug, code: &str, lang: &str, max_height: f32) {
    let w = ui.available_width();
    let job = hector_core::highlight::highlight(&tabs(code), lang, &mono(MONO));
    Frame::new().fill(*CODE_BG).stroke(Stroke::new(1.0, BORDER)).corner_radius(RADIUS_SM).inner_margin(Margin::symmetric(10, 7)).show(ui, |ui| {
        ui.set_width(w - 22.0);
        ScrollArea::both().id_salt(("ct-code", salt)).max_height(max_height).auto_shrink([false, true]).show(ui, |ui| {
            let galley = ui.fonts_mut(|f| f.layout_job((*job).clone()));
            ui.add(Label::new(galley).selectable(true).extend());
        });
    });
}

/// Pastilles (noms d'outils chargés…) qui passent à la ligne.
pub(crate) fn pills(ui: &mut Ui, items: &[String]) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
        for t in items {
            badge(ui, t, true);
        }
    });
}

/// Puce de couleur (8 px) dans la colonne des puces, centrée sur une ligne de résultat.
pub(crate) fn paint_dot(ui: &Ui, row: Rect, color: impl Into<Color32>, hollow: bool) {
    let color: Color32 = color.into();
    let c = pos2(row.left() + COL / 2.0, row.top() + LINE / 2.0);
    if hollow {
        ui.painter().circle_stroke(c, 3.25, Stroke::new(1.5, color));
    } else {
        ui.painter().circle_filled(c, 3.5, color);
    }
}

// ---------------------------------------------------------------------------
// Durées

/// Chronomètre d'un appel en cours (`Elapsed`) : rien avant 2 s.
pub(crate) fn elapsed_text(since_ms: i64, now_ms: i64) -> Option<String> {
    let s = ((now_ms - since_ms) as f64 / 1000.0).max(0.0);
    (s >= 2.0).then(|| format_elapsed(s))
}

/// Délai en clair (« 45 s », « 5 min », « 1 h 30 min », « 2 jours »).
pub(crate) fn format_delay(secs: f64) -> String {
    if !secs.is_finite() || secs < 0.0 {
        return String::new();
    }
    let s = secs.round() as i64;
    if s < 60 {
        return format!("{s} s");
    }
    if s < 3600 {
        let (m, r) = (s / 60, s % 60);
        return if r == 0 || m >= 10 { format!("{} min", (s as f64 / 60.0).round() as i64) } else { format!("{m} min {r:02} s") };
    }
    if s < 86_400 {
        let (h, m) = (s / 3600, (s % 3600 + 30) / 60);
        return match m {
            0 => format!("{h} h"),
            60 => format!("{} h", h + 1),
            m => format!("{h} h {m:02} min"),
        };
    }
    let d = (s as f64 / 86_400.0).round() as i64;
    plural(d, "jour", "jours")
}

/// Échéance proche en clair (« dans moins d’une minute », « dans 4 min », « dans 2 h 05 ») ;
/// None au-delà de 24 h ou si l'échéance est passée (voir [`when_text`]).
pub(crate) fn relative_in(diff_ms: i64) -> Option<String> {
    if diff_ms <= 0 || diff_ms >= 86_400_000 {
        return None;
    }
    let secs = diff_ms as f64 / 1000.0;
    if secs < 60.0 {
        return Some("dans moins d’une minute".into());
    }
    let mins = (secs / 60.0).round() as i64;
    if mins < 60 {
        return Some(format!("dans {mins} min"));
    }
    let (h, m) = (mins / 60, mins % 60);
    Some(if m == 0 { format!("dans {h} h") } else { format!("dans {h} h {m:02}") })
}

/// Moment d'une échéance : relatif s'il est proche (« dans 4 min »), sinon l'heure
/// (« à 14:05 ») ou la date (« le 7 déc. à 09:00 »). Une échéance passée (session
/// rechargée plus tard) est donnée telle quelle, sans « dans ».
pub(crate) fn when_text(target_ms: i64, now_ms: i64) -> String {
    if let Some(r) = relative_in(target_ms - now_ms) {
        return r;
    }
    let clock = hector_core::util::clock(target_ms);
    let same_day = hector_core::util::short_date(target_ms) == hector_core::util::short_date(now_ms);
    if same_day { format!("à {clock}") } else { format!("le {} à {clock}", hector_core::util::short_date(target_ms)) }
}

// ---------------------------------------------------------------------------
// Résultats communs

/// Erreur d'un outil (`ErrorResult`).
pub(crate) fn error_result(ui: &mut Ui, env: &mut Env<'_>, block: &ToolBlock) {
    let raw = block.error.as_deref().filter(|e| !e.is_empty()).or(block.output.as_deref()).unwrap_or_default();
    let mut text = strip_error_tags(raw);
    if text.is_empty() {
        text = "Échec de l’outil.".into();
    }
    let lines = split_lines(&text);
    let first = lines.first().cloned().unwrap_or_default();
    let head = truncate(if first.is_empty() { &text } else { &first }, 200);
    let more = lines.len() > 1 || head != first;
    if more {
        result_details(ui, env, "error", Tone::Danger, &head, |ui, _| pre_box(ui, "error", &text, PreKind::Error));
    } else {
        result_line(ui, env, Tone::Danger, &[Seg::Text(head)]);
    }
}

/// Texte affiché d'un refus (`DeniedResult`) : ligne principale et consigne.
pub(crate) fn denied_texts(block: &ToolBlock, agent_name: &str) -> (String, Option<String>) {
    let source = block.output.as_deref().filter(|o| !o.is_empty()).or(block.error.as_deref()).unwrap_or_default();
    let parsed = parse_denied(source);
    let doom = is_doom_loop(block);
    let reason = match block.error.as_deref() {
        Some(e) if !parsed.by_user && !e.trim().is_empty() => strip_error_tags(e),
        _ => parsed.reason.clone(),
    };
    let mut text = if parsed.by_user { "Refusé par l’utilisateur".to_owned() } else { "Refusé".to_owned() };
    if doom {
        text.push_str(&format!(" : {}", doom_text(agent_name)));
    } else if !parsed.by_user && !reason.is_empty() {
        text.push_str(&format!(" : {}", truncate(&reason, 240)));
    }
    let feedback = (!parsed.feedback.is_empty()).then(|| format!("Consigne transmise : « {} »", truncate(&parsed.feedback, 400)));
    (text, feedback)
}

/// « Hector répétait exactement le même appel ».
pub(crate) fn doom_text(agent_name: &str) -> String {
    format!("{agent_name} répétait exactement le même appel")
}

pub(crate) fn denied_result(ui: &mut Ui, env: &mut Env<'_>, block: &ToolBlock) {
    let (text, feedback) = denied_texts(block, env.agent.name);
    result_line(ui, env, Tone::Danger, &[Seg::Text(text)]);
    if let Some(f) = feedback {
        result_line(ui, env, Tone::Muted, &[Seg::Text(f)]);
    }
}

/// Interruption (`CancelledResult`) : `partial` = sortie obtenue avant l'arrêt.
pub(crate) fn cancelled_result(ui: &mut Ui, env: &mut Env<'_>, block: &ToolBlock, partial: Option<String>) {
    let line = if is_doom_loop(block) { format!("Arrêté : {}", doom_text(env.agent.name)) } else { parse_cancelled(block.output.as_deref().unwrap_or_default()).to_owned() };
    result_line(ui, env, Tone::Muted, &[Seg::Text(line)]);
    let text = partial.or_else(|| block.live_output.clone());
    if let Some(t) = text.filter(|t| !t.trim().is_empty()) {
        result_block(ui, env, |ui, _| output_box(ui, "partial", &t, OutputOpts::preview(6).tail()));
    }
}

/// Sortie trop longue pour le modèle, enregistrée en entier (`SavedOutputLine`).
pub(crate) fn saved_output_line(ui: &mut Ui, env: &mut Env<'_>, saved: &SavedOutput) {
    let name = saved.file.rsplit(['\\', '/']).find(|s| !s.is_empty()).unwrap_or(&saved.file).to_owned();
    let mut info = Vec::new();
    if let Some(n) = saved.lines {
        info.push(plural(n as i64, "ligne", "lignes"));
    }
    if let Some(s) = &saved.size {
        info.push(s.clone());
    }
    let info = if info.is_empty() { String::new() } else { format!(" ({})", info.join(", ")) };
    let link = env.path_seg(&saved.file, Some(&name));
    result_line_sized(ui, env, Tone::Muted, &[Seg::Text(format!("Sortie complète{info} : ")), link], NOTE);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(n: usize) -> Vec<String> {
        (1..=n).map(|i| format!("ligne {i}")).collect()
    }

    #[test]
    fn output_box_folds_long_outputs() {
        let p = output_plan(&lines(3), Some(6), false, false, 1);
        assert_eq!(p.toggle, None, "court : pas de bascule");
        assert!(p.open);
        let p = output_plan(&lines(10), Some(6), false, false, 1);
        assert_eq!(p.toggle.as_deref(), Some("… +4 lignes"));
        assert_eq!(p.text.lines().count(), 6);
        let p = output_plan(&lines(10), Some(6), true, false, 1);
        assert_eq!(p.toggle.as_deref(), Some("… 4 lignes précédentes"));
        assert!(p.text.starts_with("ligne 5"));
        let p = output_plan(&lines(10), Some(6), false, true, 1);
        assert_eq!(p.toggle.as_deref(), Some("Réduire"));
        assert_eq!(p.text.lines().count(), 10);
        // Peu de lignes mais très longues : « Afficher tout » et coupe « … ».
        let long = vec!["x".repeat(3000)];
        let p = output_plan(&long, Some(6), false, false, 1);
        assert_eq!(p.toggle.as_deref(), Some("Afficher tout"));
        assert!(p.cut && p.text.ends_with(" …"));
        // Tout montrer (Infinity) : jamais de bascule.
        assert_eq!(output_plan(&lines(50), None, false, false, 1).toggle, None);
    }

    #[test]
    fn output_box_unfolds_by_steps() {
        let p = output_plan(&lines(4500), Some(6), false, true, 1);
        assert_eq!(p.more.as_deref(), Some("Afficher la suite (2\u{202F}500 lignes masquées)"));
        let p = output_plan(&lines(4500), Some(6), false, true, 3);
        assert_eq!(p.more, None);
    }

    #[test]
    fn denied_and_doom_texts() {
        let b = ToolBlock {
            output: Some("The user doesn't want to proceed with this tool use. The user provided the following feedback: plutôt npm test".into()),
            status: ToolStatus::Denied,
            ..Default::default()
        };
        let (t, f) = denied_texts(&b, "Hector");
        assert_eq!(t, "Refusé par l’utilisateur");
        assert_eq!(f.as_deref(), Some("Consigne transmise : « plutôt npm test »"));
        let b = ToolBlock { error: Some("Refusé par la règle Bash(rm:*)".into()), output: Some("Permission to use Bash has been denied. rule".into()), ..Default::default() };
        assert_eq!(denied_texts(&b, "Hector").0, "Refusé : Refusé par la règle Bash(rm:*)");
        let mut b = ToolBlock::default();
        b.extra.insert("doomLoop".into(), true.into());
        assert_eq!(denied_texts(&b, "Hector").0, "Refusé : Hector répétait exactement le même appel");
    }

    #[test]
    fn delays_and_deadlines_in_french() {
        assert_eq!(format_delay(45.0), "45 s");
        assert_eq!(format_delay(300.0), "5 min");
        assert_eq!(format_delay(90.0), "1 min 30 s");
        assert_eq!(format_delay(5400.0), "1 h 30 min");
        assert_eq!(format_delay(7200.0), "2 h");
        assert_eq!(format_delay(3.0 * 86_400.0), "3 jours");
        assert_eq!(relative_in(20_000).as_deref(), Some("dans moins d’une minute"));
        assert_eq!(relative_in(4 * 60_000 + 10_000).as_deref(), Some("dans 4 min"));
        assert_eq!(relative_in(125 * 60_000).as_deref(), Some("dans 2 h 05"));
        assert_eq!(relative_in(120 * 60_000).as_deref(), Some("dans 2 h"));
        assert_eq!(relative_in(-1000), None, "échéance passée");
        assert_eq!(relative_in(2 * 86_400_000), None, "au-delà d'un jour");
        // Passée ou lointaine : heure ou date, jamais « dans ».
        assert!(when_text(1_000_000, 2_000_000).starts_with("à ") || when_text(1_000_000, 2_000_000).starts_with("le "));
        assert!(when_text(10 * 86_400_000, 0).starts_with("le "));
    }

    #[test]
    fn elapsed_appears_after_two_seconds() {
        assert_eq!(elapsed_text(0, 1500), None);
        assert_eq!(elapsed_text(0, 7400).as_deref(), Some("7 s"));
        assert_eq!(elapsed_text(0, 65_000).as_deref(), Some("1 min 05 s"));
    }
}
