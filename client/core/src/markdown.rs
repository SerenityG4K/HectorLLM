//! Rendu Markdown (GFM : tableaux, listes de tâches, barré) des réponses des
//! modèles, sur le modèle de `.markdown` de l'ancienne interface.
//!
//! Sécurité : le HTML brut n'est jamais interprété, il est affiché comme du texte.
//! Les images distantes ne sont pas chargées (aucune requête vers un site tiers) :
//! on affiche un lien. Les liens http(s) s'ouvrent dans le navigateur ; les autres
//! (chemins de fichiers…) sont rendus à l'appelant, qui décide.

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::{Arc, OnceLock};

use egui::text::{LayoutJob, TextFormat};
use egui::{
    Align, Color32, CornerRadius, CursorIcon, FontFamily, FontId, Frame, Galley, Label, Layout, Margin, Rect, RichText, ScrollArea,
    Sense, Stroke, Ui, Vec2, pos2, vec2,
};
use parking_lot::Mutex;
use pulldown_cmark::{Alignment, CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};

use crate::highlight;
use crate::icons;
use crate::theme::*;
use crate::widgets;

/// Apparence du rendu.
#[derive(Clone, Debug)]
pub struct MdStyle {
    pub size: f32,
    pub color: Color32,
    /// Hauteur de ligne relative (CSS : 1.55).
    pub line_height: f32,
    /// Espace entre blocs.
    pub block_gap: f32,
    pub code_size: f32,
}

impl Default for MdStyle {
    fn default() -> Self {
        MdStyle { size: BODY_SIZE, color: *TEXT, line_height: 1.55, block_gap: 10.0, code_size: 13.0 }
    }
}

impl MdStyle {
    /// Variante compacte (transcriptions d'Hector Code, panneaux).
    pub fn compact(size: f32) -> Self {
        MdStyle { size, color: *TEXT, line_height: 1.5, block_gap: 8.0, code_size: (size - 1.5).max(11.5) }
    }
}

/// Résultat : lien non web cliqué (chemin de fichier, ancre…).
#[derive(Default)]
pub struct MdResponse {
    pub clicked_link: Option<String>,
    /// Texte d'un `code` en ligne cliqué (voir [`show_with_code_links`]).
    pub clicked_code: Option<String>,
}

/// Décide si un `code` en ligne est un lien : renvoie son infobulle (None = texte ordinaire).
pub type CodeLink<'a> = &'a dyn Fn(&str) -> Option<String>;

/// État du rendu : réponse et liens de code éventuels.
struct Out<'a> {
    resp: MdResponse,
    code_link: Option<CodeLink<'a>>,
}

/// Cible d'un lien dans un paragraphe.
enum LinkTarget {
    Url(String),
    /// `code` en ligne cliquable : texte et infobulle.
    Code(String, String),
}

// --- Arbre de blocs ---------------------------------------------------------------

#[derive(Clone, Debug, Default, PartialEq)]
struct Span {
    text: String,
    bold: bool,
    italic: bool,
    strike: bool,
    code: bool,
    link: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
enum Block {
    Paragraph(Vec<Span>),
    Heading(u8, Vec<Span>),
    Code { lang: String, code: String },
    List { start: Option<u64>, items: Vec<Item> },
    Quote(Vec<Block>),
    Table { aligns: Vec<Alignment>, head: Vec<Vec<Span>>, rows: Vec<Vec<Vec<Span>>> },
    Rule,
}

#[derive(Clone, Debug, PartialEq, Default)]
struct Item {
    task: Option<bool>,
    blocks: Vec<Block>,
}

#[derive(Default)]
struct InlineState {
    bold: u32,
    italic: u32,
    strike: u32,
    link: Vec<String>,
}

enum Frame_ {
    Root(Vec<Block>),
    Quote(Vec<Block>),
    List { start: Option<u64>, items: Vec<Item> },
    Item(Item),
    Table { aligns: Vec<Alignment>, head: Vec<Vec<Span>>, rows: Vec<Vec<Vec<Span>>>, in_head: bool, row: Vec<Vec<Span>> },
}

fn parse(text: &str) -> Vec<Block> {
    let opts = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    let mut stack: Vec<Frame_> = vec![Frame_::Root(Vec::new())];
    let mut inline: Option<Vec<Span>> = None;
    let mut heading: Option<u8> = None;
    let mut code: Option<(String, String)> = None;
    let mut st = InlineState::default();
    let mut pending_task: Option<bool> = None;

    fn push_block(stack: &mut [Frame_], b: Block) {
        match stack.last_mut() {
            Some(Frame_::Root(v)) | Some(Frame_::Quote(v)) => v.push(b),
            Some(Frame_::Item(it)) => it.blocks.push(b),
            _ => {}
        }
    }
    fn add_span(spans: &mut Vec<Span>, st: &InlineState, text: &str, code: bool) {
        let span = Span {
            text: text.to_owned(),
            bold: st.bold > 0,
            italic: st.italic > 0,
            strike: st.strike > 0,
            code,
            link: st.link.last().cloned(),
        };
        if let Some(last) = spans.last_mut() {
            if !code && !last.code && last.bold == span.bold && last.italic == span.italic && last.strike == span.strike && last.link == span.link {
                last.text.push_str(text);
                return;
            }
        }
        spans.push(span);
    }
    // Texte hors paragraphe (éléments de liste « serrés ») : on ouvre un paragraphe implicite.
    fn ensure_inline(inline: &mut Option<Vec<Span>>) -> &mut Vec<Span> {
        inline.get_or_insert_with(Vec::new)
    }
    fn flush_inline(stack: &mut [Frame_], inline: &mut Option<Vec<Span>>) {
        if let Some(spans) = inline.take() {
            if !spans.is_empty() {
                push_block(stack, Block::Paragraph(spans));
            }
        }
    }

    for ev in Parser::new_ext(text, opts) {
        match ev {
            Event::Start(tag) => match tag {
                Tag::Paragraph => {
                    flush_inline(&mut stack, &mut inline);
                    inline = Some(Vec::new());
                }
                Tag::Heading { level, .. } => {
                    flush_inline(&mut stack, &mut inline);
                    heading = Some(match level {
                        HeadingLevel::H1 => 1,
                        HeadingLevel::H2 => 2,
                        HeadingLevel::H3 => 3,
                        HeadingLevel::H4 => 4,
                        HeadingLevel::H5 => 5,
                        HeadingLevel::H6 => 6,
                    });
                    inline = Some(Vec::new());
                }
                Tag::BlockQuote(_) => {
                    flush_inline(&mut stack, &mut inline);
                    stack.push(Frame_::Quote(Vec::new()));
                }
                Tag::CodeBlock(kind) => {
                    flush_inline(&mut stack, &mut inline);
                    let lang = match kind {
                        CodeBlockKind::Fenced(l) => l.to_string(),
                        CodeBlockKind::Indented => String::new(),
                    };
                    code = Some((lang, String::new()));
                }
                Tag::List(start) => {
                    flush_inline(&mut stack, &mut inline);
                    stack.push(Frame_::List { start, items: Vec::new() });
                }
                Tag::Item => {
                    flush_inline(&mut stack, &mut inline);
                    stack.push(Frame_::Item(Item::default()));
                }
                Tag::Table(aligns) => {
                    flush_inline(&mut stack, &mut inline);
                    stack.push(Frame_::Table { aligns, head: Vec::new(), rows: Vec::new(), in_head: false, row: Vec::new() });
                }
                Tag::TableHead => {
                    if let Some(Frame_::Table { in_head, row, .. }) = stack.last_mut() {
                        *in_head = true;
                        row.clear();
                    }
                }
                Tag::TableRow => {
                    if let Some(Frame_::Table { row, .. }) = stack.last_mut() {
                        row.clear();
                    }
                }
                Tag::TableCell => inline = Some(Vec::new()),
                Tag::Emphasis => st.italic += 1,
                Tag::Strong => st.bold += 1,
                Tag::Strikethrough => st.strike += 1,
                Tag::Link { dest_url, .. } => st.link.push(dest_url.to_string()),
                Tag::Image { dest_url, .. } => {
                    st.link.push(dest_url.to_string());
                    add_span(ensure_inline(&mut inline), &st, "🖼 ", false);
                }
                Tag::HtmlBlock => {
                    flush_inline(&mut stack, &mut inline);
                    inline = Some(Vec::new());
                }
                _ => {}
            },
            Event::End(tag) => match tag {
                TagEnd::Paragraph | TagEnd::HtmlBlock => flush_inline(&mut stack, &mut inline),
                TagEnd::Heading(_) => {
                    let spans = inline.take().unwrap_or_default();
                    push_block(&mut stack, Block::Heading(heading.take().unwrap_or(3), spans));
                }
                TagEnd::BlockQuote(_) => {
                    flush_inline(&mut stack, &mut inline);
                    if let Some(Frame_::Quote(blocks)) = stack.pop() {
                        push_block(&mut stack, Block::Quote(blocks));
                    }
                }
                TagEnd::CodeBlock => {
                    if let Some((lang, mut body)) = code.take() {
                        if body.ends_with('\n') {
                            body.pop();
                        }
                        push_block(&mut stack, Block::Code { lang, code: body });
                    }
                }
                TagEnd::List(_) => {
                    flush_inline(&mut stack, &mut inline);
                    if let Some(Frame_::List { start, items }) = stack.pop() {
                        push_block(&mut stack, Block::List { start, items });
                    }
                }
                TagEnd::Item => {
                    flush_inline(&mut stack, &mut inline);
                    if let Some(Frame_::Item(mut item)) = stack.pop() {
                        if item.task.is_none() {
                            item.task = pending_task.take();
                        }
                        if let Some(Frame_::List { items, .. }) = stack.last_mut() {
                            items.push(item);
                        }
                    }
                }
                TagEnd::Table => {
                    if let Some(Frame_::Table { aligns, head, rows, .. }) = stack.pop() {
                        push_block(&mut stack, Block::Table { aligns, head, rows });
                    }
                }
                TagEnd::TableHead => {
                    if let Some(Frame_::Table { in_head, head, row, .. }) = stack.last_mut() {
                        *head = std::mem::take(row);
                        *in_head = false;
                    }
                }
                TagEnd::TableRow => {
                    if let Some(Frame_::Table { rows, row, .. }) = stack.last_mut() {
                        rows.push(std::mem::take(row));
                    }
                }
                TagEnd::TableCell => {
                    let spans = inline.take().unwrap_or_default();
                    if let Some(Frame_::Table { row, .. }) = stack.last_mut() {
                        row.push(spans);
                    }
                }
                TagEnd::Emphasis => st.italic = st.italic.saturating_sub(1),
                TagEnd::Strong => st.bold = st.bold.saturating_sub(1),
                TagEnd::Strikethrough => st.strike = st.strike.saturating_sub(1),
                TagEnd::Link => {
                    st.link.pop();
                }
                TagEnd::Image => {
                    st.link.pop();
                }
                _ => {}
            },
            Event::Text(t) => {
                if let Some((_, body)) = code.as_mut() {
                    body.push_str(&t);
                } else {
                    add_span(ensure_inline(&mut inline), &st, &t, false);
                }
            }
            Event::Code(t) => add_span(ensure_inline(&mut inline), &st, &t, true),
            Event::Html(t) | Event::InlineHtml(t) => add_span(ensure_inline(&mut inline), &st, &t, false),
            Event::SoftBreak => add_span(ensure_inline(&mut inline), &st, " ", false),
            Event::HardBreak => add_span(ensure_inline(&mut inline), &st, "\n", false),
            Event::Rule => {
                flush_inline(&mut stack, &mut inline);
                push_block(&mut stack, Block::Rule);
            }
            Event::TaskListMarker(done) => {
                if let Some(Frame_::Item(item)) = stack.last_mut() {
                    item.task = Some(done);
                } else {
                    pending_task = Some(done);
                }
            }
            Event::FootnoteReference(t) => add_span(ensure_inline(&mut inline), &st, &format!("[{t}]"), false),
            _ => {}
        }
    }
    flush_inline(&mut stack, &mut inline);
    // Flux incomplet : on referme ce qui reste ouvert.
    while stack.len() > 1 {
        match stack.pop() {
            Some(Frame_::Quote(blocks)) => push_block(&mut stack, Block::Quote(blocks)),
            Some(Frame_::List { start, items }) => push_block(&mut stack, Block::List { start, items }),
            Some(Frame_::Item(item)) => {
                if let Some(Frame_::List { items, .. }) = stack.last_mut() {
                    items.push(item);
                }
            }
            Some(Frame_::Table { aligns, head, rows, .. }) => push_block(&mut stack, Block::Table { aligns, head, rows }),
            _ => {}
        }
    }
    if let Some((lang, body)) = code.take() {
        push_block(&mut stack, Block::Code { lang, code: body });
    }
    match stack.pop() {
        Some(Frame_::Root(v)) => v,
        _ => Vec::new(),
    }
}

fn parsed(text: &str) -> Arc<Vec<Block>> {
    static CACHE: OnceLock<Mutex<HashMap<u64, Arc<Vec<Block>>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    let mut h = DefaultHasher::new();
    text.hash(&mut h);
    let key = h.finish();
    if let Some(b) = cache.lock().get(&key) {
        return b.clone();
    }
    let blocks = Arc::new(parse(text));
    let mut c = cache.lock();
    if c.len() > 600 {
        c.clear();
    }
    c.insert(key, blocks.clone());
    blocks
}

// --- Rendu -------------------------------------------------------------------------

/// Affiche `text` en Markdown.
pub fn show(ui: &mut Ui, text: &str, style: &MdStyle) -> MdResponse {
    render(ui, text, style, None)
}

/// Comme [`show`], mais les `code` en ligne pour lesquels `code_link` renvoie une
/// infobulle (références de fichiers d'Hector Code…) deviennent cliquables : le clic
/// remonte dans [`MdResponse::clicked_code`].
pub fn show_with_code_links(ui: &mut Ui, text: &str, style: &MdStyle, code_link: CodeLink<'_>) -> MdResponse {
    render(ui, text, style, Some(code_link))
}

fn render(ui: &mut Ui, text: &str, style: &MdStyle, code_link: Option<CodeLink<'_>>) -> MdResponse {
    let blocks = parsed(text);
    let mut out = Out { resp: MdResponse::default(), code_link };
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = style.block_gap;
        render_blocks(ui, &blocks, style, &mut out, 0);
    });
    out.resp
}

fn render_blocks(ui: &mut Ui, blocks: &[Block], style: &MdStyle, out: &mut Out<'_>, depth: usize) {
    for b in blocks {
        render_block(ui, b, style, out, depth);
    }
}

fn span_format(span: &Span, style: &MdStyle, size: f32, base: Color32, heading: bool) -> TextFormat {
    let family = if span.bold || heading { semibold() } else { FontFamily::Proportional };
    let mut fmt = TextFormat::simple(FontId::new(size, family), base);
    fmt.line_height = Some((size * style.line_height).round());
    fmt.italics = span.italic;
    if span.strike {
        fmt.strikethrough = Stroke::new(1.0, base);
    }
    if span.code {
        fmt = widgets::inline_code(fmt, style.code_size.min(size - 1.0).max(11.0));
        fmt.color = base;
    }
    if span.link.is_some() {
        fmt.color = *ACCENT_HOVER;
        fmt.underline = Stroke::new(1.0, ACCENT_HOVER.gamma_multiply(0.6));
    }
    fmt
}

fn inline_job(
    spans: &[Span],
    style: &MdStyle,
    size: f32,
    color: Color32,
    heading: bool,
    width: f32,
    code_link: Option<CodeLink<'_>>,
) -> (LayoutJob, Vec<(std::ops::Range<usize>, LinkTarget)>) {
    let mut job = LayoutJob::default();
    job.wrap.max_width = width;
    let mut links = Vec::new();
    for s in spans {
        let start = job.text.len();
        let text = if s.code { format!("\u{2009}{}\u{2009}", s.text) } else { s.text.clone() };
        let mut fmt = span_format(s, style, size, color, heading);
        let code_tip = if s.code && s.link.is_none() { code_link.and_then(|f| f(&s.text)) } else { None };
        if code_tip.is_some() {
            fmt.underline = Stroke::new(1.0, MUTED);
        }
        job.append(&text, 0.0, fmt);
        if let Some(url) = &s.link {
            links.push((start..job.text.len(), LinkTarget::Url(url.clone())));
        } else if let Some(tip) = code_tip {
            links.push((start..job.text.len(), LinkTarget::Code(s.text.clone(), tip)));
        }
    }
    (job, links)
}

/// Paragraphe sélectionnable avec liens cliquables.
fn paragraph(ui: &mut Ui, spans: &[Span], style: &MdStyle, size: f32, color: Color32, heading: bool, out: &mut Out<'_>) {
    let width = ui.available_width().max(40.0);
    let (job, links) = inline_job(spans, style, size, color, heading, width, out.code_link);
    let galley: Arc<Galley> = ui.fonts_mut(|f| f.layout_job(job));
    let resp = widgets::text_with_code(ui, galley.clone(), |l| l.selectable(true).sense(Sense::click()));
    if links.is_empty() {
        return;
    }
    let hit = |pos: egui::Pos2| -> Option<&LinkTarget> {
        let local = pos - resp.rect.min;
        if !galley.rect.expand(2.0).contains(local.to_pos2()) {
            return None;
        }
        let cursor = galley.cursor_from_pos(local);
        let byte = char_to_byte(&galley.job.text, cursor.index.0);
        links.iter().find(|(r, _)| r.contains(&byte)).map(|(_, u)| u)
    };
    if let Some(pos) = resp.hover_pos() {
        if let Some(target) = hit(pos) {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            let tip = match target {
                LinkTarget::Url(url) => url.clone(),
                LinkTarget::Code(_, tip) => tip.clone(),
            };
            resp.clone().on_hover_text(tip);
        }
    }
    if resp.clicked() {
        if let Some(pos) = resp.interact_pointer_pos() {
            match hit(pos) {
                Some(LinkTarget::Url(url)) => open_link(ui, url, &mut out.resp),
                Some(LinkTarget::Code(text, _)) => out.resp.clicked_code = Some(text.clone()),
                None => {}
            }
        }
    }
}

fn char_to_byte(text: &str, char_index: usize) -> usize {
    text.char_indices().nth(char_index).map(|(b, _)| b).unwrap_or(text.len())
}

fn open_link(ui: &Ui, url: &str, out: &mut MdResponse) {
    let lower = url.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("mailto:") {
        ui.ctx().open_url(egui::OpenUrl::new_tab(url));
    } else {
        out.clicked_link = Some(url.to_owned());
    }
}

fn render_block(ui: &mut Ui, block: &Block, style: &MdStyle, out: &mut Out<'_>, depth: usize) {
    match block {
        Block::Paragraph(spans) => paragraph(ui, spans, style, style.size, style.color, false, out),
        Block::Heading(level, spans) => {
            let size = match level {
                1 => style.size * 1.5,
                2 => style.size * 1.3,
                3 => style.size * 1.15,
                _ => style.size,
            };
            ui.add_space(if *level <= 2 { 6.0 } else { 2.0 });
            paragraph(ui, spans, style, size.round(), style.color, true, out);
        }
        Block::Code { lang, code } => code_block(ui, lang, code, style),
        Block::List { start, items } => {
            for (i, item) in items.iter().enumerate() {
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    let gutter = if start.is_some() { 26.0 } else { 18.0 };
                    let line = (style.size * style.line_height).round();
                    let (rect, _) = ui.allocate_exact_size(vec2(gutter, line), Sense::hover());
                    match (item.task, start) {
                        (Some(done), _) => {
                            let bx = egui::Rect::from_center_size(rect.center(), Vec2::splat(13.0));
                            if done {
                                ui.painter().rect_filled(bx, CornerRadius::same(3), ACCENT_HOVER);
                                icons::paint(ui, bx.shrink(1.5), "check", CHECK_FG);
                            } else {
                                ui.painter().rect_stroke(bx, CornerRadius::same(3), Stroke::new(1.2, MUTED), egui::StrokeKind::Inside);
                            }
                        }
                        (None, Some(n)) => {
                            ui.painter().text(
                                pos2(rect.right() - 4.0, rect.center().y),
                                egui::Align2::RIGHT_CENTER,
                                format!("{}.", n + i as u64),
                                body(style.size),
                                *TEXT_DIM,
                            );
                        }
                        (None, None) => {
                            let bullet = if depth % 2 == 0 { "•" } else { "◦" };
                            ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, bullet, body(style.size), *TEXT_DIM);
                        }
                    }
                    ui.allocate_ui_with_layout(vec2(ui.available_width(), 0.0), Layout::top_down(Align::Min), |ui| {
                        ui.spacing_mut().item_spacing.y = (style.block_gap * 0.5).round();
                        render_blocks(ui, &item.blocks, style, out, depth + 1);
                    });
                });
            }
        }
        Block::Quote(blocks) => {
            let resp = Frame::new().inner_margin(Margin { left: 14, right: 0, top: 2, bottom: 2 }).show(ui, |ui| {
                let quoted = MdStyle { color: *TEXT_DIM, ..style.clone() };
                render_blocks(ui, blocks, &quoted, out, depth);
            });
            let r = resp.response.rect;
            ui.painter().vline(r.left() + 1.5, r.y_range(), Stroke::new(3.0, BORDER));
        }
        Block::Table { aligns, head, rows } => table(ui, aligns, head, rows, style, out),
        Block::Rule => widgets::divider(ui),
    }
}

fn code_block(ui: &mut Ui, lang: &str, code: &str, style: &MdStyle) {
    let font = FontId::monospace(style.code_size);
    let width = ui.available_width();
    Frame::new()
        .fill(*CODE_BG)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(RADIUS_SM)
        .inner_margin(Margin { left: 14, right: 8, top: 6, bottom: 12 })
        .show(ui, |ui| {
            // Marges et bord compris : le bloc s'arrête au bord de la colonne.
            ui.set_width(width - 24.0);
            ui.horizontal(|ui| {
                let label = if lang.trim().is_empty() { "code" } else { lang.trim() };
                ui.label(RichText::new(label).size(12.0).color(MUTED));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    widgets::copy_button(ui, code, "Copier le code");
                });
            });
            // Hors de l'écran (première mesure d'une longue discussion) : la place suffit, les
            // couleurs attendent que le bloc soit visible.
            let lines = code.lines().count().max(1) as f32;
            let place = Rect::from_min_size(ui.cursor().min, vec2(width, lines * style.code_size * 1.6));
            let job = if ui.is_rect_visible(place) { (*highlight::highlight(code, lang, &font)).clone() } else { highlight::uncolored(code, &font) };
            ScrollArea::horizontal().id_salt(("code", code.len(), lang)).auto_shrink([false, true]).show(ui, |ui| {
                let galley = ui.fonts_mut(|f| f.layout_job(job));
                ui.add(Label::new(galley).selectable(true).extend());
            });
        });
}

fn table(ui: &mut Ui, aligns: &[Alignment], head: &[Vec<Span>], rows: &[Vec<Vec<Span>>], style: &MdStyle, out: &mut Out<'_>) {
    let cols = head.len().max(rows.iter().map(Vec::len).max().unwrap_or(0));
    if cols == 0 {
        return;
    }
    let avail = ui.available_width();
    let cell_max = ((avail - 2.0) / cols as f32 - 20.0).max(60.0);
    ScrollArea::horizontal().id_salt(("table", rows.len(), cols)).auto_shrink([false, true]).show(ui, |ui| {
        Frame::new().stroke(Stroke::new(1.0, BORDER)).corner_radius(RADIUS_SM).show(ui, |ui| {
            // Fond de l'en-tête sur toute la ligne, dans l'arrondi du cadre : sa place est
            // réservée sous le texte, sa hauteur connue une fois la ligne posée.
            let ground = ui.painter().add(egui::Shape::Noop);
            let mut head_bottom = None;
            let grid = egui::Grid::new(ui.next_auto_id()).spacing(vec2(0.0, 0.0)).min_col_width(40.0);
            let shown = grid.show(ui, |ui| {
                let mut row_ui = |ui: &mut Ui, cells: &[Vec<Span>], header: bool| {
                    for c in 0..cols {
                        let spans = cells.get(c).map(Vec::as_slice).unwrap_or(&[]);
                        let align = match aligns.get(c) {
                            Some(Alignment::Center) => Align::Center,
                            Some(Alignment::Right) => Align::Max,
                            _ => Align::Min,
                        };
                        Frame::new().inner_margin(Margin::symmetric(10, 6)).show(ui, |ui| {
                            ui.set_max_width(cell_max);
                            ui.with_layout(Layout::top_down(align), |ui| {
                                let spans: Vec<Span> = if header {
                                    spans.iter().map(|s| Span { bold: true, ..s.clone() }).collect()
                                } else {
                                    spans.to_vec()
                                };
                                paragraph(ui, &spans, style, (style.size - 1.0).max(12.0), style.color, false, out);
                            });
                        });
                    }
                    ui.end_row();
                };
                if !head.is_empty() {
                    row_ui(ui, head, true);
                    head_bottom = Some(ui.cursor().top());
                }
                for r in rows {
                    row_ui(ui, r, false);
                }
            });
            if let Some(bottom) = head_bottom {
                let all = shown.response.rect;
                let rect = egui::Rect::from_min_max(all.min, egui::pos2(all.right(), bottom.min(all.bottom())));
                let r = RADIUS_SM - 1;
                ui.painter().set(ground, egui::epaint::RectShape::filled(rect, egui::CornerRadius { nw: r, ne: r, sw: 0, se: 0 }, *BG_ELEV_2));
            }
        });
    });
}

/// Texte brut d'un Markdown (copie sans balises, aperçus).
pub fn plain_text(text: &str) -> String {
    fn walk(blocks: &[Block], out: &mut String) {
        for b in blocks {
            match b {
                Block::Paragraph(s) | Block::Heading(_, s) => {
                    for sp in s {
                        out.push_str(&sp.text);
                    }
                    out.push('\n');
                }
                Block::Code { code, .. } => {
                    out.push_str(code);
                    out.push('\n');
                }
                Block::List { items, .. } => {
                    for it in items {
                        walk(&it.blocks, out);
                    }
                }
                Block::Quote(b) => walk(b, out),
                Block::Table { head, rows, .. } => {
                    for row in std::iter::once(head).chain(rows.iter()) {
                        let cells: Vec<String> = row.iter().map(|c| c.iter().map(|s| s.text.as_str()).collect()).collect();
                        out.push_str(&cells.join("\t"));
                        out.push('\n');
                    }
                }
                Block::Rule => out.push('\n'),
            }
        }
    }
    let mut out = String::new();
    walk(&parse(text), &mut out);
    out.trim_end().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_common_gfm() {
        let md = "# Titre\n\nUn **gras** et `code` avec [lien](https://ex.org).\n\n- a\n- [x] fait\n\n1. un\n2. deux\n\n> cité\n\n| A | B |\n|---|--:|\n| 1 | 2 |\n\n```rust\nfn main() {}\n```\n\n---\n";
        let b = parse(md);
        assert!(matches!(b[0], Block::Heading(1, _)));
        let Block::Paragraph(spans) = &b[1] else { panic!("{:?}", b[1]) };
        assert!(spans.iter().any(|s| s.bold && s.text == "gras"));
        assert!(spans.iter().any(|s| s.code && s.text == "code"));
        assert!(spans.iter().any(|s| s.link.as_deref() == Some("https://ex.org")));
        let Block::List { start: None, items } = &b[2] else { panic!() };
        assert_eq!(items[1].task, Some(true));
        assert!(matches!(&b[3], Block::List { start: Some(1), items } if items.len() == 2));
        assert!(matches!(&b[4], Block::Quote(_)));
        assert!(matches!(&b[5], Block::Table { head, rows, .. } if head.len() == 2 && rows.len() == 1));
        assert!(matches!(&b[6], Block::Code { lang, code } if lang == "rust" && code == "fn main() {}"));
        assert!(matches!(b[7], Block::Rule));
    }

    #[test]
    fn unfinished_stream_still_renders() {
        let b = parse("Voici :\n\n```py\nprint(1)\n");
        assert!(matches!(&b[1], Block::Code { lang, code } if lang == "py" && code.contains("print(1)")));
        let b = parse("- un\n  - deux");
        assert!(matches!(&b[0], Block::List { .. }));
    }

    #[test]
    fn raw_html_stays_text() {
        let b = parse("<script>alert(1)</script>");
        let Block::Paragraph(spans) = &b[0] else { panic!("{b:?}") };
        assert!(spans[0].text.contains("<script>"));
    }

    #[test]
    fn inline_code_can_be_a_link() {
        let code = |t: &str| Span { text: t.into(), code: true, ..Default::default() };
        let spans = vec![code("src/a.rs:3"), Span { text: " et ".into(), ..Default::default() }, code("x")];
        let f = |c: &str| c.contains('/').then(|| format!("Ouvrir {c}"));
        let (_, links) = inline_job(&spans, &MdStyle::default(), 15.0, *TEXT, false, 400.0, Some(&f));
        assert_eq!(links.len(), 1, "seul le chemin devient un lien");
        assert!(matches!(&links[0].1, LinkTarget::Code(t, tip) if t == "src/a.rs:3" && tip == "Ouvrir src/a.rs:3"));
        let (_, none) = inline_job(&spans, &MdStyle::default(), 15.0, *TEXT, false, 400.0, None);
        assert!(none.is_empty(), "rendu ordinaire inchangé");
    }

    #[test]
    fn plain_text_drops_markup() {
        assert_eq!(plain_text("**a** `b`\n\n- c"), "a b\nc");
    }
}
