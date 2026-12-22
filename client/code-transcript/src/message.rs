//! Messages de la transcription (`blocks/{User,Assistant,System}Message.jsx`,
//! `TextBlock.jsx`, `CodeMarkdown.jsx`, `RunningIndicator.jsx`) et état vide.
//! Sélectionner une partie d'un message ajoute « Joindre comme contexte » à ses
//! actions (`hector_core::quote`), montré sans survol tant que la sélection tient ; le
//! clic droit sur la sélection ouvre le même choix en menu.

use std::borrow::Cow;
use std::collections::HashSet;

use egui::epaint::Shadow;
use egui::text::{LayoutJob, TextFormat};
use egui::{
    Align, Color32, CornerRadius, CursorIcon, FontId, Frame, Id, Image, Label, Layout, Margin, Rect, Response, RichText, Role, ScrollArea, Sense, Shape,
    Stroke, StrokeKind, Ui, UiBuilder, Vec2, WidgetInfo, pos2, vec2,
};
use hector_code_model::format::{
    SPINNER_FRAMES, WORK_VERBS, assistant_text, format_elapsed, nest_blocks, normalize_terminal, parse_bash_message, split_reasoning, strip_error_tags,
};
use hector_code_model::{Agent, Block, Message, MessageKind, NoticeLevel, Role as MsgRole, ToolBlock};
use hector_core::icons;
use hector_core::markdown::{self, MdStyle};
use hector_core::theme::*;
use hector_core::widgets::focus_ring;

use crate::common::*;
use crate::env::Env;
use crate::style::*;
use crate::tool::tool_block;

/// Markdown de la transcription (`CodeMarkdown`) : références de fichiers en `code`
/// cliquables, liens relatifs ouverts ou montrés, images jamais chargées.
pub(crate) fn code_markdown(ui: &mut Ui, env: &mut Env<'_>, text: &str, style: &MdStyle) {
    let resp = {
        let e: &Env<'_> = env;
        markdown::show_with_code_links(ui, text, style, &|code| e.code_tip(code))
    };
    env.markdown(resp);
}

/// Style Markdown du texte courant de la transcription (14,5 px, interligne 1,6).
pub(crate) fn transcript_md() -> MdStyle {
    MdStyle { size: BASE, color: *TEXT, line_height: 1.6, block_gap: 8.0, code_size: 13.0 }
}

/// Bouton « Copier » au survol (texte calculé au clic ; « Copié » pendant 1,2 s).
pub(crate) fn copy_action(ui: &mut Ui, id: Id, tip: &str, shown: bool, text: impl FnOnce() -> String) -> Response {
    let now = ui.input(|i| i.time);
    let copied = ui.data(|d| d.get_temp::<f64>(id)).is_some_and(|t| now - t < 1.2);
    let label = if copied { "Copié" } else { tip };
    let resp = action_button(ui, id.with("btn"), if copied { "check" } else { "copy" }, None, label, true, shown || copied);
    if resp.clicked() {
        ui.ctx().copy_text(text());
        ui.data_mut(|d| d.insert_temp(id, now));
    }
    if copied {
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(200));
    }
    resp
}

/// « Joindre comme contexte » : visible sans survol tant qu'un extrait de ce message
/// est sélectionné, absent sinon (c'est la sélection qui l'annonce). Le clic droit sur
/// la sélection ouvre le même choix en menu, avec « Copier » (`hector_core::quote::menu`).
pub(crate) fn quote_action(ui: &mut Ui, env: &mut Env<'_>, id: Id, rect: Option<Rect>) {
    let Some(rect) = rect else { return };
    if let Some(text) = hector_core::quote::menu(ui, rect, true) {
        env.actions.push(crate::TranscriptAction::Quote { text });
    }
    let Some(excerpt) = hector_core::quote::in_rect(ui.ctx(), rect) else {
        return;
    };
    if action_button(ui, id, hector_core::quote::ICON, None, hector_core::quote::ACTION, true, true).clicked() {
        env.actions.push(crate::TranscriptAction::Quote { text: excerpt });
        hector_core::quote::forget(ui.ctx());
    }
}

// ---------------------------------------------------------------------------
// Message utilisateur

/// Glyphe d'un message utilisateur (`GLYPH`).
pub(crate) fn user_glyph(kind: &MessageKind) -> (&'static str, &'static str) {
    match kind {
        MessageKind::Command => (">", "Commande : "),
        MessageKind::Bash => ("!", "Commande shell : "),
        MessageKind::Memory => ("#", "Note mémoire : "),
        _ => (">", "Vous : "),
    }
}

/// Texte affiché d'une demande et texte copié (`UserMessage`).
pub(crate) fn user_texts(m: &Message) -> (String, String) {
    let display = m.display.as_deref().unwrap_or_default();
    let content = m.content.as_str();
    let text = match m.kind {
        MessageKind::Bash => {
            let bash = parse_bash_message(content);
            if bash.structured {
                bash.command
            } else {
                let t = if display.is_empty() { bash.command.as_str() } else { display };
                strip_prefix_ws(t, '!')
            }
        }
        MessageKind::Memory => strip_prefix_ws(if display.is_empty() { content } else { display }, '#'),
        _ => (if display.is_empty() { content } else { display }).to_owned(),
    };
    let copy = match m.kind {
        MessageKind::Bash => format!("!{text}"),
        MessageKind::Memory => format!("# {text}"),
        _ => text.clone(),
    };
    (text, copy)
}

/// `replace(/^X\s*/, '')`.
fn strip_prefix_ws(s: &str, c: char) -> String {
    match s.strip_prefix(c) {
        Some(rest) => rest.trim_start().to_owned(),
        None => s.to_owned(),
    }
}

/// Date complète au survol (« 5 décembre 2026 à 14:05 »).
pub(crate) fn full_date_time(ms: i64) -> Option<String> {
    const MONTHS: [&str; 12] = ["janvier", "février", "mars", "avril", "mai", "juin", "juillet", "août", "septembre", "octobre", "novembre", "décembre"];
    let dt = time::OffsetDateTime::from_unix_timestamp(ms / 1000).ok()?;
    let offset = time::UtcOffset::current_local_offset().unwrap_or(time::UtcOffset::UTC);
    let dt = dt.to_offset(offset);
    Some(format!("{} {} {} à {:02}:{:02}", dt.day(), MONTHS[(dt.month() as usize).saturating_sub(1).min(11)], dt.year(), dt.hour(), dt.minute()))
}

/// Blocs d'outil d'une commande « ! », dédoublonnés par id (`toolBlocks`).
pub(crate) fn bang_tools(blocks: &[Block]) -> Vec<ToolBlock> {
    let mut out: Vec<ToolBlock> = Vec::new();
    for b in blocks.iter().filter_map(Block::as_tool) {
        let key = if b.id.is_empty() { format!("#{}", out.len()) } else { b.id.clone() };
        match out.iter_mut().find(|x| !x.id.is_empty() && x.id == key) {
            Some(prev) => merge_tool(prev, b),
            None => out.push(b.clone()),
        }
    }
    out
}

/// Fusion d'une fin d'appel arrivée comme un bloc distinct du début (`mergeTool`).
fn merge_tool(prev: &mut ToolBlock, next: &ToolBlock) {
    if prev.name.is_empty() {
        prev.name = next.name.clone();
    }
    if prev.label.is_empty() {
        prev.label = next.label.clone();
    }
    let empty_input = next.input.is_null() || next.input.as_object().is_some_and(|o| o.is_empty());
    if !empty_input {
        prev.input = next.input.clone();
    }
    prev.status = next.status.clone();
    macro_rules! take {
        ($($f:ident),*) => {$( if next.$f.is_some() { prev.$f = next.$f.clone(); } )*};
    }
    take!(output, display, error, preview, live_output, started_at, finished_at, parent_id);
    if !next.children.is_empty() {
        prev.children = next.children.clone();
    }
    for (k, v) in &next.extra {
        if !v.is_null() {
            prev.extra.insert(k.clone(), v.clone());
        }
    }
}

pub(crate) fn user_message(ui: &mut Ui, env: &mut Env<'_>, m: &Message, live: bool, running: bool) {
    // Tours autonomes : ligne compacte de style système.
    if matches!(m.kind, MessageKind::Notification | MessageKind::Scheduled) {
        return crate::autonomous::autonomous_message(ui, env, m, running);
    }
    // Agent extérieur qui pilote la session (MCP) : bulle distincte, à son nom.
    if m.kind == MessageKind::Orchestrator {
        return crate::orchestrator::orchestrator_message(ui, env, m, running);
    }
    let (glyph, sr) = user_glyph(&m.kind);
    let (text, copy) = user_texts(m);
    // Extraits joints (« Joindre comme contexte ») : cartes au-dessus de la demande.
    let (quotes, text) = match m.kind {
        MessageKind::Prompt => {
            let (q, rest) = hector_core::quote::split(&text);
            (q, rest.to_owned())
        }
        _ => (Vec::new(), text),
    };
    let mono_text = matches!(m.kind, MessageKind::Command | MessageKind::Bash);
    let expanded = m.kind == MessageKind::Command
        && !m.content.is_empty()
        && m.display.as_deref().is_some_and(|d| !d.is_empty() && m.content.trim() != d.trim());
    let can_rewind = !m.optimistic && !m.id.is_empty();
    let base = ui.make_persistent_id(("ct-user", &m.id));
    // Zone du message à l'image précédente : dit si la sélection est dans celui-ci.
    let rect_id = base.with("rect");
    let quoted = ui.data(|d| d.get_temp::<Rect>(rect_id));
    let glyph_color = match m.kind {
        MessageKind::Bash => WAIT_TEXT,
        MessageKind::Memory => OK_TEXT,
        _ => TEXT_DIM,
    };
    let frame = Frame::new()
        .fill(*BG_ELEV_2)
        .corner_radius(RADIUS_SM)
        .inner_margin(Margin { left: 6, right: 10, top: 7, bottom: 7 })
        .outer_margin(Margin { left: -6, right: 0, top: 0, bottom: 0 });
    let resp = frame.show(ui, |ui| {
        let w = ui.available_width();
        let top = ui.cursor().min;
        // Actions (droite) : largeur fixe.
        let rewind_w = ui.fonts_mut(|f| f.layout_no_wrap("Revenir ici".into(), FontId::proportional(SMALL), *TEXT_DIM).size().x) + 6.0 + 14.0 + 5.0 + 6.0;
        let quoting = quoted.is_some_and(|r| hector_core::quote::in_rect(ui.ctx(), r).is_some());
        let actions_w = 8.0 + 26.0 + if quoting { 2.0 + 26.0 } else { 0.0 } + if can_rewind { 2.0 + rewind_w } else { 0.0 };
        let body_rect = Rect::from_min_size(top + vec2(COL + 4.0, 0.0), vec2((w - COL - 4.0 - actions_w).max(40.0), f32::INFINITY));
        let mut body = ui.new_child(UiBuilder::new().max_rect(body_rect).layout(Layout::top_down(Align::Min)));
        body.spacing_mut().item_spacing = vec2(8.0, 6.0);
        if !quotes.is_empty() {
            let qw = body_rect.width().min(560.0);
            for (i, q) in quotes.iter().enumerate() {
                hector_core::quote::card(&mut body, base.with(("quote", i)), q, qw, hector_core::quote::CardStyle::on_raised(), false);
            }
        }
        body.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 2.0);
            let font = if mono_text { mono(13.0) } else { FontId::proportional(BASE) };
            let r = ui.add(Label::new(RichText::new(&text).font(font).color(TEXT).line_height(Some(22.0))).wrap().selectable(true));
            let label = format!("{sr}{text}");
            r.widget_info(|| WidgetInfo::labeled(Role::Label, true, &label));
            if m.kind == MessageKind::Command {
                ui.vertical(|ui| {
                    ui.add_space(2.0);
                    badge(ui, "commande", true);
                });
            }
        });
        user_images(&mut body, env, m);
        let body_bottom = body.min_rect().bottom().max(top.y + 22.0);
        // Glyphe (« > », « ! », « # ») en gras simulé.
        let g = ui.fonts_mut(|f| f.layout_no_wrap(glyph.to_owned(), mono(BASE), *glyph_color));
        let gp = pos2(top.x + COL / 2.0 - g.size().x / 2.0, top.y + (22.0 - g.size().y) / 2.0);
        ui.painter().galley(gp, g.clone(), *glyph_color);
        ui.painter().galley(gp + vec2(0.6, 0.0), g, *glyph_color);
        // Actions au survol.
        let row = Rect::from_min_max(top, pos2(top.x + w, body_bottom));
        let hovered = ui.rect_contains_pointer(row.expand2(vec2(10.0, 7.0)));
        let actions_rect = Rect::from_min_size(pos2(top.x + w - actions_w + 8.0, top.y - 1.0), vec2(actions_w - 8.0, 24.0));
        let mut actions = ui.new_child(UiBuilder::new().max_rect(actions_rect).layout(Layout::left_to_right(Align::Min)));
        actions.spacing_mut().item_spacing = vec2(2.0, 0.0);
        let copy_text = copy.clone();
        quote_action(&mut actions, env, base.with("quote"), quoted);
        copy_action(&mut actions, base.with("copy"), "Copier la demande", hovered, move || copy_text);
        if can_rewind {
            let tip = if running { "Disponible une fois le tour terminé" } else { "Revenir à ce message (conversation et/ou fichiers)" };
            if action_button(&mut actions, base.with("rewind"), "rotate-ccw", Some("Revenir ici"), tip, !running, hovered).clicked() {
                env.actions.push(crate::TranscriptAction::Rewind { message_id: m.id.clone() });
            }
        }
        ui.allocate_rect(row, Sense::hover());
        if expanded {
            ui.add_space(4.0 - ui.spacing().item_spacing.y);
            indented(ui, 22.0, |ui| expanded_prompt(ui, base, &m.content));
        }
        if m.kind == MessageKind::Bash {
            ui.add_space(4.0 - ui.spacing().item_spacing.y);
            indented(ui, 22.0, |ui| stack(ui, 4.0, |ui| bang_result(ui, env, m, live)));
        }
        if m.kind == MessageKind::Memory {
            ui.add_space(2.0 - ui.spacing().item_spacing.y);
            indented(ui, 22.0, |ui| {
                ui.label(RichText::new(format!("Note ajoutée à la mémoire ({})", env.agent.memory)).size(NOTE).color(TEXT_DIM));
            });
        }
    });
    let rect = resp.response.rect;
    ui.data_mut(|d| d.insert_temp(rect_id, rect));
    if m.kind == MessageKind::Bash {
        // Filet d'accent à gauche (box-shadow inset 2 px).
        let p = ui.painter().with_clip_rect(Rect::from_min_max(rect.min, pos2(rect.left() + 2.0, rect.bottom())).intersect(ui.clip_rect()));
        p.rect_filled(rect, CornerRadius::same(RADIUS_SM), ACCENT);
    }
    if let Some(t) = m.created_at.and_then(full_date_time) {
        resp.response.on_hover_text(t);
    }
}

/// Images jointes (data URL décodées une fois) ; au survol, le fichier de l'image (celui
/// d'origine, ou celui où le serveur a enregistré une image collée), donné au modèle.
pub(crate) fn user_images(ui: &mut Ui, env: &mut Env<'_>, m: &Message) {
    let images: Vec<_> = m.attachments.iter().filter(|a| a.is_image()).collect();
    if images.is_empty() {
        return;
    }
    let mut clicked = None;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
        for (i, a) in images.iter().enumerate() {
            let (key, bytes) = env.images.get(&a.data_url);
            let Some(bytes) = bytes else { continue };
            let alt = a.name.clone().unwrap_or_else(|| format!("Image jointe {}", i + 1));
            let img = Image::from_bytes(format!("bytes://ct-image/{key}"), egui::load::Bytes::Shared(bytes))
                .fit_to_original_size(1.0)
                .max_size(vec2(140.0, 110.0))
                .corner_radius(6)
                .sense(Sense::click());
            let r = ui.add(img);
            ui.painter().rect_stroke(r.rect, CornerRadius::same(6), Stroke::new(1.0, BORDER), StrokeKind::Inside);
            r.widget_info(|| WidgetInfo::labeled(Role::Image, true, &alt));
            focus_ring(ui, &r, 6);
            if r.clicked() {
                clicked = Some(i);
            }
            let r = r.on_hover_cursor(CursorIcon::PointingHand);
            if let Some(path) = &a.path {
                r.on_hover_text(path);
            }
        }
    });
    // La visionneuse montre l'image reçue : l'originale a pu changer ou partir depuis.
    if let Some(at) = clicked {
        let items = images.iter().enumerate().filter_map(|(i, a)| Some(hector_core::media::Item::image_bytes(a.name.clone().unwrap_or_else(|| format!("Image jointe {}", i + 1)), env.images.get(&a.data_url).1?)));
        hector_core::viewer::open(ui.ctx(), items.collect(), at);
    }
}

/// « Voir le prompt envoyé au modèle » (commande dont le prompt diffère de l'affichage).
fn expanded_prompt(ui: &mut Ui, base: Id, content: &str) {
    let id = base.with("expanded");
    let mut open = ui.data(|d| d.get_temp::<bool>(id)).unwrap_or(false);
    let label = "Voir le prompt envoyé au modèle";
    let g = ui.fonts_mut(|f| f.layout_no_wrap(label.into(), FontId::proportional(NOTE), *TEXT_DIM));
    let (rect, resp) = ui.allocate_exact_size(vec2(14.0 + g.size().x, g.size().y.max(18.0)), Sense::click());
    resp.widget_info(|| WidgetInfo::selected(Role::Button, true, open, label));
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    if resp.clicked() {
        open = !open;
        ui.data_mut(|d| d.insert_temp(id, open));
    }
    icons::chevron(ui, resp.id, pos2(rect.left() + 5.0, rect.center().y), 11.0, open, false, TEXT_DIM);
    ui.painter().galley(pos2(rect.left() + 14.0, rect.center().y - g.size().y / 2.0), g, *TEXT_DIM);
    focus_ring(ui, &resp, 4);
    if open {
        let w = ui.available_width();
        Frame::new().fill(*BG_ELEV).stroke(Stroke::new(1.0, BORDER)).corner_radius(6).inner_margin(Margin::symmetric(10, 8)).show(ui, |ui| {
            ui.set_width(w - 22.0);
            ScrollArea::vertical().id_salt(id.with("scroll")).max_height(244.0).auto_shrink([false, true]).show(ui, |ui| {
                ui.add(Label::new(RichText::new(tabs(content)).font(mono(SMALL)).color(TEXT)).wrap().selectable(true));
            });
        });
    }
}

/// Résultat d'une commande « ! » : bloc d'outil sans en-tête, sinon le contenu
/// persisté `<bash-stdout>` / `<bash-stderr>` (`BangResult`).
fn bang_result(ui: &mut Ui, env: &mut Env<'_>, m: &Message, live: bool) {
    let tools = bang_tools(&m.blocks);
    if !tools.is_empty() {
        for t in &tools {
            tool_block(ui, env, t, live, true, false);
        }
        return;
    }
    let bash = parse_bash_message(&m.content);
    if !bash.structured {
        if live {
            result_line(ui, env, Tone::Muted, &[crate::rich::Seg::text("Exécution…")]);
        }
        return;
    }
    let stdout = bash.stdout.unwrap_or_default();
    let stderr = bash.stderr.unwrap_or_default();
    let out: Vec<&str> = [stdout.as_str(), stderr.as_str()].into_iter().filter(|s| !s.trim().is_empty()).collect();
    let danger = !stderr.trim().is_empty() && stdout.trim().is_empty();
    let text = normalize_terminal(&out.join("\n"));
    result_block(ui, env, |ui, _| output_box(ui, "bang", &text, OutputOpts::preview(8).danger(danger)));
}

// ---------------------------------------------------------------------------
// Message assistant

/// Blocs à afficher : rangement des sous-appels seulement s'il le faut (pas de copie).
fn shown_blocks(m: &Message) -> Cow<'_, [Block]> {
    if m.blocks.is_empty() {
        return if m.content.is_empty() { Cow::Borrowed(&[]) } else { Cow::Owned(vec![Block::Text(m.content.clone())]) };
    }
    let ids: HashSet<&str> = m.blocks.iter().filter_map(Block::as_tool).map(|t| t.id.as_str()).filter(|i| !i.is_empty()).collect();
    let needs = m.blocks.iter().filter_map(Block::as_tool).any(|t| t.parent_id.as_deref().is_some_and(|p| p != t.id && ids.contains(p)));
    if needs { Cow::Owned(nest_blocks(&m.blocks)) } else { Cow::Borrowed(&m.blocks) }
}

pub(crate) fn assistant_message(ui: &mut Ui, env: &mut Env<'_>, m: &Message, live: bool) {
    let blocks = shown_blocks(m);
    let error = m.error.as_deref().map(strip_error_tags).filter(|e| !e.is_empty());
    if blocks.is_empty() && error.is_none() {
        return;
    }
    let base = ui.make_persistent_id(("ct-assistant", &m.id));
    let top = ui.cursor().min;
    let has_text = !live && blocks.iter().any(|b| b.as_text().is_some_and(|t| !t.trim().is_empty()));
    stack(ui, 10.0, |ui| {
        let last = blocks.len().saturating_sub(1);
        for (i, b) in blocks.iter().enumerate() {
            match b {
                Block::Tool(t) => tool_block(ui, env, t, live, false, false),
                Block::Text(t) => text_block(ui, env, t, live && i == last, &format!("{}#{i}", m.id)),
                Block::Other(_) => {}
            }
        }
        if let Some(e) = &error {
            notice_box(ui, env, NoticeLevel::Error, e, false);
        }
        if has_text {
            let full = Rect::from_min_max(top, pos2(top.x + ui.available_width(), ui.cursor().min.y + 24.0));
            let hovered = ui.rect_contains_pointer(full);
            ui.add_space(-4.0);
            indented(ui, 14.0, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    quote_action(ui, env, base.with("quote"), Some(full));
                    copy_action(ui, base.with("copy"), "Copier la réponse", hovered, || assistant_text(m));
                });
            });
        }
    });
}

// ---------------------------------------------------------------------------
// Bloc texte et raisonnement

/// `formatSeconds` de `TextBlock.jsx` (« 3,4 s », « 1 min 5 s »).
pub(crate) fn format_seconds(s: f64) -> String {
    if s < 60.0 { format!("{:.1} s", s).replace('.', ",") } else { format!("{} min {} s", (s / 60.0).floor(), (s % 60.0).round()) }
}

/// Libellé du raisonnement (`ReasoningLabel`).
pub(crate) fn reasoning_label(agent: &Agent, thinking: bool, seconds: Option<f64>) -> String {
    match (thinking, seconds.map(format_seconds)) {
        (true, Some(d)) => format!("{} réfléchit… {d}", agent.name),
        (true, None) => format!("{} réfléchit…", agent.name),
        (false, Some(d)) => format!("A réfléchi pendant {d}"),
        (false, None) => "Raisonnement".into(),
    }
}

/// Bloc texte : raisonnement `<think>` repliable, puis réponse en Markdown.
pub(crate) fn text_block(ui: &mut Ui, env: &mut Env<'_>, text: &str, streaming: bool, key: &str) {
    let split = split_reasoning(text, streaming);
    let thinking = split.thinking && streaming;
    let has_answer = !split.answer.trim().is_empty();
    if !has_answer && split.reasoning.is_empty() && !thinking {
        return;
    }
    stack(ui, 4.0, |ui| {
        if !split.reasoning.is_empty() || thinking {
            indented(ui, 8.0, |ui| reasoning_panel(ui, env, key, &split.reasoning, thinking));
        }
        if has_answer {
            let (_, row) = indented(ui, COL, |ui| code_markdown(ui, env, &split.answer, &transcript_md()));
            ui.painter().circle_filled(pos2(row.left() + COL / 2.0, row.top() + 12.0), 3.0, TEXT.gamma_multiply(0.55));
        }
    });
}

fn reasoning_panel(ui: &mut Ui, env: &mut Env<'_>, key: &str, text: &str, thinking: bool) {
    let id = ui.make_persistent_id(("ct-reasoning", key));
    let mut open = ui.data(|d| d.get_temp::<bool>(id)).unwrap_or(false);
    let expanded = open || thinking;
    let seconds = env.clocks.track(key, thinking, env.time);
    let label = reasoning_label(env.agent, thinking, seconds);
    let w = ui.available_width();
    let frame = if expanded { Frame::new().fill(*BG_ELEV_2).stroke(Stroke::new(1.0, BORDER)).corner_radius(10) } else { Frame::new().stroke(Stroke::new(1.0, Color32::TRANSPARENT)).corner_radius(10) };
    frame.show(ui, |ui| {
        ui.set_width(w - 2.0);
        ui.spacing_mut().item_spacing.y = 0.0;
        let (rect, resp) = ui.allocate_exact_size(vec2(w - 2.0, 30.0), Sense::click());
        resp.widget_info(|| WidgetInfo::selected(Role::Button, true, expanded, &label));
        let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
        if resp.clicked() {
            open = !open;
            ui.data_mut(|d| d.insert_temp(id, open));
        }
        let mut color = hector_core::motion::mix(TEXT_DIM, TEXT, hector_core::motion::hover(ui.ctx(), resp.id, resp.hovered()));
        if thinking {
            let phase = (env.time / 1.4 * std::f64::consts::TAU).cos() as f32 * 0.5 + 0.5;
            color = color.gamma_multiply(0.45 + 0.55 * phase);
            env.animate = true;
        }
        icons::chevron(ui, resp.id, pos2(rect.left() + 10.0 + 7.5, rect.center().y), 15.0, expanded, false, TEXT_DIM.gamma_multiply(0.6));
        ui.painter().text(pos2(rect.left() + 31.0, rect.center().y), egui::Align2::LEFT_CENTER, &label, FontId::proportional(NOTE), color);
        focus_ring(ui, &resp, 10);
        if expanded && !text.is_empty() {
            // Pas de défilement interne : le bloc grandit avec le raisonnement (c'est la
            // transcription qui défile, et elle suit le bas pendant la réflexion en direct).
            Frame::new().inner_margin(Margin { left: 12, right: 12, top: 2, bottom: 10 }).show(ui, |ui| {
                ui.set_width(ui.available_width());
                code_markdown(ui, env, text, &MdStyle { size: NOTE, color: *TEXT_DIM, line_height: 1.55, block_gap: 8.0, code_size: 12.0 });
            });
        }
    });
}

// ---------------------------------------------------------------------------
// Messages système

/// Encart info / avertissement / erreur (`.ct-notice`).
pub(crate) fn notice_box(ui: &mut Ui, env: &mut Env<'_>, level: NoticeLevel, text: &str, markdown: bool) {
    let (fill, border, color, icon, icon_color) = match level {
        NoticeLevel::Info => (BG_ELEV, BORDER, TEXT, "sparkles", TEXT_DIM),
        NoticeLevel::Warn => (WARN_BG, WARN_BORDER, TEXT, "alert", WARN_TEXT),
        NoticeLevel::Error => (ERROR_BG, ERROR_BORDER, DANGER_TEXT, "alert", DANGER),
    };
    let w = ui.available_width();
    Frame::new().fill(*fill).stroke(Stroke::new(1.0, border)).corner_radius(RADIUS_SM).inner_margin(Margin::symmetric(12, 9)).show(ui, |ui| {
        ui.set_width(w - 26.0);
        let (_, row) = indented(ui, COL + 8.0, |ui| {
            if markdown {
                code_markdown(ui, env, text, &MdStyle { size: HEAD, color: *color, line_height: 1.6, block_gap: 8.0, code_size: 12.5 });
            } else {
                let r = ui.add(Label::new(RichText::new(text).size(HEAD).color(color).line_height(Some((HEAD * 1.6).round()))).wrap().selectable(true));
                let t = text.to_owned();
                r.widget_info(|| WidgetInfo::labeled(Role::Label, true, &t));
            }
        });
        icons::paint(ui, Rect::from_min_size(row.left_top() + vec2(1.5, 3.0), Vec2::splat(15.0)), icon, *icon_color);
    });
}

/// Compaction manuelle : le résumé suit la commande « /compact ».
pub(crate) fn is_manual_compact(prev: Option<&Message>) -> bool {
    prev.is_some_and(|p| {
        p.role == MsgRole::User && p.kind == MessageKind::Command && {
            let t = p.shown_text().trim();
            t.strip_prefix("/compact").is_some_and(|rest| rest.is_empty() || !rest.starts_with(|c: char| c.is_alphanumeric() || c == '_'))
        }
    })
}

pub(crate) fn system_message(ui: &mut Ui, env: &mut Env<'_>, m: &Message, auto_compact: bool) {
    if m.kind == MessageKind::Compact {
        return compact(ui, env, m, auto_compact);
    }
    let text = if !m.content.is_empty() {
        m.content.clone()
    } else {
        m.extra.get("text").map(hector_code_model::format::as_text).filter(|t| !t.is_empty()).or_else(|| m.error.clone()).unwrap_or_default()
    };
    let text = text.trim();
    if text.is_empty() {
        return;
    }
    notice_box(ui, env, m.level, text, m.markdown);
}

/// Séparateur « Contexte compacté » dépliable sur le résumé.
fn compact(ui: &mut Ui, env: &mut Env<'_>, m: &Message, auto_compact: bool) {
    let id = ui.make_persistent_id(("ct-compact", &m.id));
    let mut open = ui.data(|d| d.get_temp::<bool>(id)).unwrap_or(false);
    let is_auto = if m.extra.contains_key("auto") || m.auto { m.auto } else { auto_compact };
    let label = if is_auto { "Contexte compacté automatiquement" } else { "Contexte compacté" };
    let w = ui.available_width();
    let g = ui.fonts_mut(|f| f.layout_no_wrap(label.into(), FontId::proportional(NOTE), *TEXT_DIM));
    let pill_w = 10.0 + 13.0 + 6.0 + g.size().x + 6.0 + 12.0 + 10.0;
    let (rect, _) = ui.allocate_exact_size(vec2(w, 24.0), Sense::hover());
    let pill = Rect::from_center_size(rect.center(), vec2(pill_w, 24.0));
    let resp = ui.interact(pill, id.with("pill"), Sense::click());
    resp.widget_info(|| WidgetInfo::selected(Role::Button, true, open, label));
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    if resp.clicked() {
        open = !open;
        ui.data_mut(|d| d.insert_temp(id, open));
    }
    let color = hector_core::motion::mix(TEXT_DIM, TEXT, hector_core::motion::hover(ui.ctx(), resp.id, resp.hovered()));
    let p = ui.painter();
    let dash = |a: f32, b: f32| Shape::dashed_line(&[pos2(a, rect.center().y), pos2(b, rect.center().y)], Stroke::new(1.0, BORDER), 3.0, 3.0);
    p.extend(dash(rect.left(), pill.left() - 10.0));
    p.extend(dash(pill.right() + 10.0, rect.right()));
    p.rect(pill, CornerRadius::same(255), BG_ELEV, Stroke::new(1.0, BORDER), StrokeKind::Inside);
    let mut x = pill.left() + 10.0;
    icons::paint_centered(ui, pos2(x + 6.5, pill.center().y), 13.0, "refresh", color);
    x += 13.0 + 6.0;
    ui.painter().galley(pos2(x, pill.center().y - g.size().y / 2.0), g.clone(), color);
    x += g.size().x + 6.0;
    icons::chevron(ui, resp.id, pos2(x + 6.0, pill.center().y), 12.0, open, false, MUTED);
    focus_ring(ui, &resp, 255);
    if open {
        ui.add_space(10.0 - ui.spacing().item_spacing.y);
        let summary = m.content.trim().to_owned();
        Frame::new().fill(*BG_ELEV).stroke(Stroke::new(1.0, BORDER)).corner_radius(RADIUS_SM).inner_margin(Margin::symmetric(14, 12)).show(ui, |ui| {
            ui.set_width(w - 30.0);
            ScrollArea::vertical().id_salt(id.with("body")).max_height(396.0).auto_shrink([false, true]).show(ui, |ui| {
                if summary.is_empty() {
                    ui.label(RichText::new("Résumé indisponible.").size(NOTE).color(TEXT_DIM));
                } else {
                    code_markdown(ui, env, &summary, &MdStyle { size: HEAD, color: *TEXT, line_height: 1.6, block_gap: 8.0, code_size: 12.5 });
                }
            });
        });
    }
}

// ---------------------------------------------------------------------------
// Indicateur de travail

/// Demande en attente d'une décision (`waiting`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Waiting {
    Permission,
    Question,
    Plan,
}

impl Waiting {
    pub(crate) fn text(self) -> &'static str {
        match self {
            Waiting::Permission => "En attente de votre autorisation…",
            Waiting::Question => "En attente de votre réponse…",
            Waiting::Plan => "En attente de validation du plan…",
        }
    }
}

/// Textes de l'indicateur : (symbole, verbe, précision).
pub(crate) fn indicator_texts(agent: &Agent, elapsed: f64, now_ms: i64, waiting: Option<Waiting>) -> (String, String, String) {
    match waiting {
        Some(w) => ("◆".into(), w.text().into(), format!("({})", format_elapsed(elapsed))),
        None => {
            let frame = SPINNER_FRAMES[((now_ms / 120).rem_euclid(SPINNER_FRAMES.len() as i64)) as usize];
            let verb = WORK_VERBS[((elapsed / 12.0).floor() as usize) % WORK_VERBS.len()];
            (frame.into(), format!("{} {verb}…", agent.name), format!("({} · Échap pour interrompre)", format_elapsed(elapsed)))
        }
    }
}

/// « ✻ Hector travaille… (12 s · Échap pour interrompre) » (`RunningIndicator`).
pub(crate) fn running_indicator(ui: &mut Ui, env: &mut Env<'_>, start_ms: i64, waiting: Option<Waiting>) {
    let elapsed = ((env.now_ms - start_ms) as f64 / 1000.0).max(0.0);
    let (frame, verb, meta) = indicator_texts(env.agent, elapsed, env.now_ms, waiting);
    env.animate = true;
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), LINE), Sense::hover());
    let label = match waiting {
        Some(w) => w.text().replace('…', ""),
        None => format!("{} travaille", env.agent.name),
    };
    resp.widget_info(|| WidgetInfo::labeled(Role::Status, true, &label));
    let p = ui.painter();
    let spin_color = if waiting.is_some() { ACCENT_HOVER.gamma_multiply(pulse(env.time, 1.6)) } else { *ACCENT_HOVER };
    let sg = p.layout_no_wrap(frame, mono(HEAD), spin_color);
    let verb_g = shimmer(ui, &verb, env.time, waiting.is_none());
    let base_y = rect.center().y - verb_g.size().y / 2.0 + baseline(&verb_g);
    let p = ui.painter();
    p.galley(pos2(rect.left() + COL / 2.0 - sg.size().x / 2.0, base_y - baseline(&sg)), sg, spin_color);
    let x = rect.left() + COL + 6.0;
    p.galley(pos2(x, base_y - baseline(&verb_g)), verb_g.clone(), *WAIT_TEXT);
    let mg = p.layout_no_wrap(meta, FontId::proportional(NOTE), *TEXT_DIM);
    p.galley(pos2(x + verb_g.size().x + 6.0, base_y - baseline(&mg)), mg, *TEXT_DIM);
}

/// Verbe en dégradé mouvant (`.ct-working-verb.is-shimmer`, 2,4 s).
fn shimmer(ui: &Ui, text: &str, time: f64, animated: bool) -> std::sync::Arc<egui::Galley> {
    let font = FontId::proportional(HEAD);
    let plain = ui.painter().layout_no_wrap(text.to_owned(), font.clone(), *WAIT_TEXT);
    if !animated {
        return plain;
    }
    let w = plain.size().x.max(1.0);
    let t = (time % 2.4) / 2.4;
    let center = -0.25 * w + 1.5 * w * t as f32;
    let mut job = LayoutJob::default();
    let mut x = 0.0;
    let glyphs: Vec<(char, f32)> = plain.rows.iter().flat_map(|r| r.glyphs.iter().map(|g| (g.chr, g.advance_width))).collect();
    for (c, adv) in glyphs {
        let mid = x + adv / 2.0;
        let mix = (1.0 - ((mid - center).abs() / (0.25 * w))).clamp(0.0, 1.0);
        let color = WAIT_TEXT.lerp_to_gamma(*ACCENT, mix);
        job.append(&c.to_string(), 0.0, TextFormat::simple(font.clone(), color));
        x += adv;
    }
    ui.painter().layout_job(job)
}

// ---------------------------------------------------------------------------
// État vide

fn kbd(ui: &mut Ui, text: &str) {
    let g = ui.fonts_mut(|f| f.layout_no_wrap(text.to_owned(), mono(SMALL), *TEXT));
    let w = (g.size().x + 10.0).max(20.0);
    let (rect, _) = ui.allocate_exact_size(vec2(w, 20.0), Sense::hover());
    let p = ui.painter();
    p.rect(rect, CornerRadius::same(5), BG_ELEV, Stroke::new(1.0, BORDER), StrokeKind::Inside);
    p.hline(rect.x_range().shrink(3.0), rect.bottom() - 1.0, Stroke::new(1.0, BORDER));
    p.galley(rect.center() - g.size() / 2.0 - vec2(0.0, 1.0), g, *TEXT);
}

/// Aide de la session vide (`EmptyState`) ; `scratch` : session sans dossier (pas de
/// projet à décrire ni de mémoire de projet à créer).
pub(crate) fn empty_state(ui: &mut Ui, agent: &Agent, scratch: bool) {
    let screen_h = ui.ctx().content_rect().height();
    ui.add_space(screen_h * 0.12);
    let w = ui.available_width().min(460.0);
    let left = (ui.available_width() - w) / 2.0;
    let top = ui.cursor().min;
    let rect = Rect::from_min_size(top + vec2(left, 0.0), vec2(w, f32::INFINITY));
    ui.scope_builder(UiBuilder::new().max_rect(rect).layout(Layout::top_down(Align::Min)), |ui| {
        ui.spacing_mut().item_spacing = vec2(0.0, 6.0);
        // Lignes de 22 px (`ui.horizontal` prend la hauteur des éléments interactifs).
        ui.spacing_mut().interact_size.y = 22.0;
        let lead = if scratch {
            format!("Demandez ce que vous voulez à {} : cette session n’a pas de dossier, elle travaille dans un espace vide qui n’est qu’à elle.", agent.name)
        } else {
            format!("Décrivez ce que {} doit faire dans ce dossier.", agent.name)
        };
        ui.add(Label::new(RichText::new(lead).font(strong(14.0)).color(TEXT)).wrap());
        ui.add_space(4.0);
        let item = |ui: &mut Ui, keys: &[&str], text: &str, code: Option<(&str, &str)>| {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                for (i, k) in keys.iter().enumerate() {
                    if i > 0 {
                        ui.label(RichText::new("+").size(14.0).color(TEXT_DIM));
                    }
                    kbd(ui, k);
                }
                // Le texte passe à la ligne, aligné après les touches, quand la colonne est
                // étroite (panneau du navigateur ouvert, petite fenêtre).
                ui.vertical(|ui| {
                    ui.add_space(1.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                        ui.label(RichText::new(format!(" {text}")).size(14.0).color(TEXT_DIM));
                        if let Some((code, after)) = code {
                            ui.label(RichText::new(code).font(mono(NOTE)).color(TEXT_DIM));
                            ui.label(RichText::new(after).size(14.0).color(TEXT_DIM));
                        }
                    });
                });
            });
        };
        if scratch {
            item(ui, &["/"], "commandes", None);
        } else {
            item(ui, &["/"], "commandes (", Some(("/init", &format!(" crée un {})", agent.memory))));
        }
        item(ui, &["@"], "mentionner un fichier, une session, une conversation, une fenêtre ou une application", None);
        item(ui, &["!"], "exécuter une commande shell", None);
        item(ui, &["#"], "ajouter une note à la mémoire", None);
        item(ui, &["Maj", "Tab"], "changer de mode de permission", None);
    });
}

/// Ombre portée d'un bouton flottant.
pub(crate) fn float_shadow() -> Shadow {
    Shadow { offset: [0, 4], blur: 14, spread: 0, color: warm_shadow(36) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hector_code_model::HECTOR_AGENT;
    use serde_json::json;

    fn msg(v: serde_json::Value) -> Message {
        Message::from_value(&v).unwrap()
    }

    #[test]
    fn user_texts_by_kind() {
        let m = msg(json!({"id":"u","role":"user","kind":"bash","content":"<bash-input>ls -la</bash-input><bash-stdout>x</bash-stdout>"}));
        assert_eq!(user_texts(&m), ("ls -la".into(), "!ls -la".into()));
        let m = msg(json!({"id":"u","role":"user","kind":"bash","content":"! npm test"}));
        assert_eq!(user_texts(&m).0, "npm test");
        let m = msg(json!({"id":"u","role":"user","kind":"memory","content":"#  toujours tester"}));
        assert_eq!(user_texts(&m), ("toujours tester".into(), "# toujours tester".into()));
        let m = msg(json!({"id":"u","role":"user","kind":"command","content":"Analyse le projet…","display":"/init"}));
        assert_eq!(user_texts(&m).0, "/init");
    }

    #[test]
    fn manual_compact_detection() {
        let c = msg(json!({"id":"c","role":"user","kind":"command","display":"/compact focus tests"}));
        assert!(is_manual_compact(Some(&c)));
        let c = msg(json!({"id":"c","role":"user","kind":"command","display":"/compacter"}));
        assert!(!is_manual_compact(Some(&c)));
        assert!(!is_manual_compact(None));
    }

    #[test]
    fn reasoning_labels_like_react() {
        assert_eq!(reasoning_label(&HECTOR_AGENT, true, None), "Hector réfléchit…");
        assert_eq!(reasoning_label(&HECTOR_AGENT, true, Some(3.42)), "Hector réfléchit… 3,4 s");
        assert_eq!(reasoning_label(&HECTOR_AGENT, false, Some(65.4)), "A réfléchi pendant 1 min 5 s");
        assert_eq!(reasoning_label(&HECTOR_AGENT, false, None), "Raisonnement");
    }

    #[test]
    fn indicator_texts_cycle() {
        let (f, verb, meta) = indicator_texts(&HECTOR_AGENT, 13.0, 240, None);
        assert_eq!(f, SPINNER_FRAMES[2]);
        assert_eq!(verb, "Hector réfléchit…");
        assert_eq!(meta, "(13 s · Échap pour interrompre)");
        let (f, verb, meta) = indicator_texts(&HECTOR_AGENT, 5.0, 0, Some(Waiting::Plan));
        assert_eq!((f.as_str(), verb.as_str(), meta.as_str()), ("◆", "En attente de validation du plan…", "(5 s)"));
    }

    #[test]
    fn bang_tool_blocks_merge_by_id() {
        let m = msg(json!({"id":"u","role":"user","kind":"bash","blocks":[
            {"type":"tool","id":"t1","name":"Bash","status":"running","input":{"command":"ls"}},
            {"type":"tool","id":"t1","status":"success","input":{},"output":"a"}
        ]}));
        let t = bang_tools(&m.blocks);
        assert_eq!(t.len(), 1);
        assert_eq!(t[0].name, "Bash");
        assert_eq!(t[0].input, json!({"command":"ls"}));
        assert_eq!(t[0].output.as_deref(), Some("a"));
    }

    #[test]
    fn date_time_in_french() {
        let s = full_date_time(1_764_936_300_000).unwrap();
        assert!(s.contains("2025") && s.contains(" à "), "{s}");
    }
}
