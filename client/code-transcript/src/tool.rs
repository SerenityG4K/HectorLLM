//! Bloc d'appel d'outil façon Claude Code (`ToolBlock.jsx`) :
//!
//! ```text
//! ● Nom(argument principal)  [badge]           12 s
//!   ⎿ résultat compact (repliable)
//! ```
//!
//! Un « renderer » par famille d'outils (fichiers, recherche, shell, web, meta)
//! fournit l'argument, le badge, l'infobulle, le ton et les rendus des statuts ; les
//! statuts erreur / refus / interruption ont sinon un rendu commun. Communs à tous :
//! marque « autorisé automatiquement » et lien vers la sortie complète enregistrée.

use egui::text::{LayoutJob, TextFormat, TextWrapping};
use egui::{CursorIcon, FontId, Rect, Role, Sense, Stroke, Ui, Vec2, WidgetInfo, pos2, vec2};
use hector_code_model::format::{
    AutoApproval, auto_approval, first_line, first_string_arg, is_doom_loop, is_reviewing, normalize_status, saved_output, strip_error_tags, strip_saved_output_hint, truncate,
};
use hector_code_model::{ToolBlock, ToolStatus};
use hector_core::icons;
use hector_core::theme::*;
use hector_core::widgets::focus_ring;
use serde_json::Value;

use crate::common::*;
use crate::env::Env;
use crate::rich::Seg;
use crate::style::*;
use crate::tools;

/// Argument principal de l'en-tête.
pub(crate) enum Arg {
    Text(String),
    /// Texte en police mono quel que soit le rendu (début d'un code…).
    Mono(String),
    /// Chemin (lien si cliquable).
    Path(Seg),
}

/// Contexte d'un rendu de statut.
#[derive(Clone, Copy)]
pub(crate) struct Status<'s> {
    pub status: &'s ToolStatus,
    /// Sans en-tête (commande « ! » de l'utilisateur).
    pub headless: bool,
}

pub(crate) type ArgFn = fn(&ToolBlock, &Env<'_>) -> Option<Arg>;
pub(crate) type TextFn = fn(&ToolBlock, &Env<'_>) -> Option<String>;
pub(crate) type PredFn = fn(&ToolBlock) -> bool;
pub(crate) type PartialFn = fn(&ToolBlock) -> Option<String>;
pub(crate) type DrawFn = fn(&mut Ui, &mut Env<'_>, &ToolBlock, Status<'_>);

/// Rendu d'une famille d'outils (voir l'en-tête de `ToolBlock.jsx`).
pub(crate) struct Renderer {
    /// Nom affiché à la place du nom de l'outil (outils MCP : « serveur · outil »).
    pub name: Option<TextFn>,
    pub arg: Option<ArgFn>,
    /// Argument en police mono.
    pub mono: bool,
    pub badge: Option<TextFn>,
    pub title: Option<TextFn>,
    /// Pastille rouge malgré un statut success.
    pub tone_error: Option<PredFn>,
    pub waiting_text: Option<&'static str>,
    pub pending: Option<DrawFn>,
    pub live: Option<DrawFn>,
    pub result: DrawFn,
    /// Un statut « error » garde le rendu Result (commande exécutée, code ≠ 0).
    pub result_on_error: Option<PredFn>,
    /// Sortie partielle montrée sous « Interrompu ».
    pub partial: Option<PartialFn>,
    /// Rendu complet (tous statuts), ex. Task.
    pub body: Option<DrawFn>,
}

/// Arguments illisibles (JSON invalide du modèle) : chaîne brute ou premier argument texte.
pub(crate) fn raw_arg(b: &ToolBlock) -> Option<String> {
    let v = match &b.input {
        Value::String(s) => s.clone(),
        other => first_string_arg(other),
    };
    (!v.is_empty()).then(|| truncate(&first_line(&v), 100))
}

fn generic_arg(b: &ToolBlock, _: &Env<'_>) -> Option<Arg> {
    raw_arg(b).map(Arg::Text)
}

fn generic_result(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock, _: Status<'_>) {
    let text = strip_saved_output_hint(&strip_error_tags(b.output.as_deref().unwrap_or_default()));
    if text.trim().is_empty() {
        result_line(ui, env, Tone::Muted, &[Seg::text("Terminé (aucune sortie)")]);
        return;
    }
    result_block(ui, env, |ui, _| output_box(ui, "generic", &text, OutputOpts::preview(6)));
}

pub(crate) const GENERIC: Renderer = Renderer {
    name: None,
    arg: Some(generic_arg),
    mono: false,
    badge: None,
    title: None,
    tone_error: None,
    waiting_text: None,
    pending: None,
    live: None,
    result: generic_result,
    result_on_error: None,
    partial: None,
    body: None,
};

fn renderer(name: &str) -> &'static Renderer {
    tools::files::renderer(name)
        .or_else(|| tools::shell::renderer(name))
        .or_else(|| tools::search::renderer(name))
        .or_else(|| tools::sessions::renderer(name))
        .or_else(|| tools::web::renderer(name))
        .or_else(|| tools::meta::renderer(name))
        .or_else(|| tools::agents::renderer(name))
        .or_else(|| tools::tasks::renderer(name))
        .or_else(|| tools::schedule::renderer(name))
        .or_else(|| tools::workspace::renderer(name))
        .or_else(|| tools::report::renderer(name))
        .or_else(|| tools::browser::renderer(name))
        .or_else(|| tools::terminal::renderer(name))
        .or_else(|| tools::computer::renderer(name))
        .or_else(|| tools::mcp::renderer(name))
        .unwrap_or(&GENERIC)
}

/// Texte du statut « waiting » (`waitingLabel`).
fn waiting_label(r: &Renderer, block: &ToolBlock, agent: &str) -> String {
    if let Some(t) = r.waiting_text {
        return t.to_owned();
    }
    if is_doom_loop(block) { format!("{agent} répète le même appel : en attente de votre décision…") } else { "En attente de votre autorisation…".into() }
}

const TITLE_MAX: usize = 1200;

/// Dessine un bloc d'appel. `live` : appartient au message en cours de génération.
pub(crate) fn tool_block(ui: &mut Ui, env: &mut Env<'_>, block: &ToolBlock, live: bool, headless: bool, nested: bool) {
    let r = renderer(&block.name);
    let status = normalize_status(&block.status, live);
    ui.push_id(("ct-tool", &block.id, &block.name), |ui| {
        ui.spacing_mut().item_spacing = vec2(0.0, 4.0);
        if !headless {
            let mut arg = r.arg.and_then(|f| f(block, env));
            // Arguments illisibles (JSON invalide) : chaîne brute.
            let empty = match &arg {
                None => true,
                Some(Arg::Text(t) | Arg::Mono(t)) => t.is_empty(),
                Some(Arg::Path(_)) => false,
            };
            if empty && block.input.is_string() {
                arg = raw_arg(block).map(Arg::Text);
            }
            let badge = r.badge.and_then(|f| f(block, env)).filter(|b| !b.is_empty());
            let tone_error = status == ToolStatus::Success && r.tone_error.is_some_and(|f| f(block));
            let title = r.title.and_then(|f| f(block, env)).filter(|t| !t.is_empty()).unwrap_or_else(|| if block.label.is_empty() { block.name.clone() } else { block.label.clone() });
            let title = truncate(&title, TITLE_MAX);
            let auto = auto_approval(block);
            let shown_name = r.name.and_then(|f| f(block, env)).filter(|n| !n.is_empty());
            header(ui, env, block, shown_name, &status, tone_error, arg, r.mono, badge, auto, &title, nested);
            ui.add_space(2.0 - 4.0);
        }
        let done = matches!(status, ToolStatus::Success | ToolStatus::Error | ToolStatus::Cancelled);
        let saved = if done {
            saved_output(block.output.as_deref().unwrap_or_default())
                .or_else(|| block.display.as_ref().and_then(|d| d.get("output")).and_then(Value::as_str).and_then(saved_output))
        } else {
            None
        };
        let indent = if headless { 0.0 } else { COL };
        indented(ui, indent, |ui| {
            stack(ui, 4.0, |ui| {
                body(ui, env, r, block, Status { status: &status, headless });
                if let Some(s) = &saved {
                    saved_output_line(ui, env, s);
                }
            });
        });
    });
}

/// Mode Auto : l'appel n'est pas lancé et n'attend pas l'utilisateur, un modèle le juge.
const REVIEWING: &str = "Le mode Auto vérifie cette action…";

fn body(ui: &mut Ui, env: &mut Env<'_>, r: &Renderer, block: &ToolBlock, st: Status<'_>) {
    if *st.status == ToolStatus::Running && is_reviewing(block) {
        result_line(ui, env, Tone::Muted, &[Seg::text(REVIEWING)]);
        return;
    }
    if let Some(b) = r.body {
        return b(ui, env, block, st);
    }
    match st.status {
        ToolStatus::Waiting => match r.pending {
            Some(p) => p(ui, env, block, st),
            None => {
                let t = waiting_label(r, block, env.agent.name);
                result_line(ui, env, Tone::Waiting, &[Seg::Text(t)]);
            }
        },
        ToolStatus::Running => match r.live {
            Some(l) => l(ui, env, block, st),
            None => result_line(ui, env, Tone::Muted, &[Seg::text("En cours…")]),
        },
        ToolStatus::Error => {
            if r.result_on_error.is_some_and(|f| f(block)) {
                (r.result)(ui, env, block, st)
            } else {
                error_result(ui, env, block)
            }
        }
        ToolStatus::Denied => denied_result(ui, env, block),
        ToolStatus::Cancelled => {
            let partial = r.partial.and_then(|f| f(block));
            cancelled_result(ui, env, block, partial)
        }
        _ => (r.result)(ui, env, block, st),
    }
}

/// Libellé du mode d'une autorisation automatique (`AutoMark`).
pub(crate) fn auto_reason(auto: &AutoApproval) -> String {
    if let Some(r) = &auto.reason {
        return match &auto.verifier {
            Some(v) => format!("jugée sûre par le mode Auto : {r} (vérification d’accord : {v})"),
            None => format!("jugée sûre par le mode Auto : {r}"),
        };
    }
    match auto.label {
        Some(l) => format!("passage au mode « {l} » pendant la demande"),
        None => "changement de mode pendant la demande".into(),
    }
}

/// En-tête `● Nom(argument) [badge] [autorisé automatiquement]      12 s`.
#[allow(clippy::too_many_arguments)]
fn header(
    ui: &mut Ui,
    env: &mut Env<'_>,
    block: &ToolBlock,
    shown_name: Option<String>,
    status: &ToolStatus,
    tone_error: bool,
    arg: Option<Arg>,
    mono_arg: bool,
    badge: Option<String>,
    auto: Option<AutoApproval>,
    title: &str,
    nested: bool,
) {
    let size = if nested { HEAD_NESTED } else { HEAD };
    let width = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(vec2(width, LINE), Sense::hover());
    let id = resp.id;
    let name = shown_name.unwrap_or_else(|| if block.name.is_empty() { "Outil".to_owned() } else { block.name.clone() });
    // Accessibilité : la ligne d'en-tête se lit comme le texte affiché.
    let arg_text = match &arg {
        Some(Arg::Text(t) | Arg::Mono(t)) => t.clone(),
        Some(Arg::Path(Seg::Path(p))) => p.text.clone(),
        Some(Arg::Path(Seg::Text(t))) => t.clone(),
        _ => String::new(),
    };
    let mut label = if arg_text.is_empty() { name.clone() } else { format!("{name}({arg_text})") };
    if let Some(b) = &badge {
        label.push_str(&format!(" {b}"));
    }
    resp.widget_info(|| WidgetInfo::labeled(Role::Label, true, &label));
    resp.on_hover_text(title);
    status_dot(ui, env, Rect::from_min_size(rect.min, vec2(COL, LINE)), id.with("dot"), status, tone_error);

    // Chronomètre à droite.
    let mut right = rect.right();
    if *status == ToolStatus::Running {
        if let Some(t) = block.started_at.and_then(|s| elapsed_text(s, env.now_ms)) {
            let g = ui.fonts_mut(|f| f.layout_no_wrap(t, FontId::proportional(SMALL), *TEXT_DIM));
            let pos = pos2(rect.right() - g.size().x, rect.center().y - g.size().y / 2.0);
            ui.painter().galley(pos, g.clone(), *TEXT_DIM);
            right = pos.x - 10.0;
        }
        if block.started_at.is_some() {
            env.tick = true;
        }
    }
    let line = Rect::from_min_max(pos2(rect.left() + COL, rect.top()), pos2(right, rect.bottom()));
    let painter = ui.painter().with_clip_rect(line.intersect(ui.clip_rect()));
    let name_font = strong(size);
    let arg_font = if mono_arg || matches!(arg, Some(Arg::Mono(_))) { mono(MONO) } else { FontId::proportional(size) };
    let name_g = ui.fonts_mut(|f| {
        let mut job = LayoutJob::single_section(name.clone(), TextFormat::simple(name_font.clone(), *TEXT));
        job.wrap = TextWrapping::truncate_at_width(line.width().max(10.0));
        f.layout_job(job)
    });
    let base_y = rect.center().y - name_g.size().y / 2.0 + baseline(&name_g);
    let place = |g: &egui::Galley, x: f32| pos2(x, base_y - baseline(g));
    painter.galley(place(&name_g, line.left()), name_g.clone(), *TEXT);
    let mut x = line.left() + name_g.size().x;

    // Largeurs des éléments fixes (badge, marque automatique).
    let badge_w = badge.as_ref().map_or(0.0, |b| 8.0 + ui.fonts_mut(|f| f.layout_no_wrap(b.clone(), FontId::proportional(TINY), *TEXT_DIM).size().x) + 14.0);
    let auto_g = auto.as_ref().map(|_| ui.fonts_mut(|f| f.layout_no_wrap("autorisé automatiquement".into(), FontId::proportional(TINY), *OK_TEXT)));
    let auto_w = auto_g.as_ref().map_or(0.0, |g| 8.0 + 12.0 + 4.0 + g.size().x);

    if arg.is_some() && !arg_text.is_empty() {
        let paren_l = ui.fonts_mut(|f| f.layout_no_wrap("(".into(), FontId::proportional(size), *TEXT_DIM));
        let paren_r = ui.fonts_mut(|f| f.layout_no_wrap(")".into(), FontId::proportional(size), *TEXT_DIM));
        let avail = (line.right() - x - paren_l.size().x - paren_r.size().x - badge_w - auto_w).max(24.0);
        let link = match &arg {
            Some(Arg::Path(Seg::Path(p))) => Some(p.clone()),
            _ => None,
        };
        let link_id = id.with("arg");
        let hovered = link.is_some() && ui.data(|d| d.get_temp::<bool>(link_id)).unwrap_or(false);
        let color = if hovered { WAIT_TEXT } else { TEXT_DIM };
        let arg_g = ui.fonts_mut(|f| {
            let mut job = LayoutJob::single_section(arg_text.clone(), TextFormat::simple(arg_font.clone(), *color));
            job.wrap = TextWrapping::truncate_at_width(avail);
            f.layout_job(job)
        });
        painter.galley(place(&paren_l, x), paren_l.clone(), *TEXT_DIM);
        x += paren_l.size().x;
        let arg_pos = place(&arg_g, x);
        painter.galley(arg_pos, arg_g.clone(), *color);
        if let Some(link) = link {
            let r = Rect::from_min_size(arg_pos, arg_g.size()).intersect(line);
            let lr = ui.interact(r, link_id, Sense::click());
            let text = link.text.clone();
            lr.widget_info(|| WidgetInfo::labeled(Role::Link, true, &text));
            let lr = lr.on_hover_cursor(CursorIcon::PointingHand).on_hover_text(link.tip());
            if lr.hovered() != hovered {
                ui.data_mut(|d| d.insert_temp(link_id, lr.hovered()));
                ui.ctx().request_repaint();
            }
            if hovered {
                painter.hline(r.x_range(), arg_pos.y + baseline(&arg_g) + 2.0, Stroke::new(1.0, ACCENT_HOVER));
            }
            focus_ring(ui, &lr, 3);
            if lr.clicked() {
                env.emit(link);
            }
        }
        x += arg_g.size().x;
        painter.galley(place(&paren_r, x), paren_r.clone(), *TEXT_DIM);
        x += paren_r.size().x;
    }
    if let Some(b) = &badge {
        let w = paint_badge_with(&painter, ui, pos2(x + 8.0, base_y - 4.0), b);
        x += 8.0 + w;
    }
    if let (Some(a), Some(g)) = (&auto, auto_g) {
        let x0 = x + 8.0;
        icons::paint(ui, Rect::from_center_size(pos2(x0 + 6.0, base_y - 4.0), Vec2::splat(12.0)), "shield-check", OK_TEXT);
        painter.galley(place(&g, x0 + 16.0), g.clone(), *OK_TEXT);
        let why = auto_reason(a);
        let r = Rect::from_min_size(pos2(x0, rect.top()), vec2(16.0 + g.size().x, LINE)).intersect(line);
        let ar = ui.interact(r, id.with("auto"), Sense::hover());
        let l = format!("autorisé automatiquement ({why})");
        ar.widget_info(|| WidgetInfo::labeled(Role::Label, true, &l));
        ar.on_hover_text(format!("Autorisé automatiquement : {why}"));
    }
}

fn paint_badge_with(painter: &egui::Painter, ui: &Ui, left_center: egui::Pos2, text: &str) -> f32 {
    let galley = ui.fonts_mut(|f| f.layout_no_wrap(text.to_owned(), FontId::proportional(TINY), *TEXT_DIM));
    let rect = Rect::from_min_size(pos2(left_center.x, left_center.y - 9.0), vec2(galley.size().x + 14.0, 18.0));
    painter.rect_filled(rect, egui::CornerRadius::same(RADIUS_XS), BG_ELEV_2);
    painter.galley(pos2(rect.left() + 7.0, rect.center().y - galley.size().y / 2.0), galley, *TEXT_DIM);
    rect.width()
}
