//! Diff unifié (`DiffView.jsx`) : en-tête chemin + bilan, numéros de ligne ancien /
//! nouveau, lignes +/− colorées, surlignage de la zone modifiée à l'intérieur des
//! lignes appariées, séparateurs de blocs, rendu borné puis dépliage par tranches.
//! Seules les lignes visibles sont mises en page (diffs de milliers de lignes).

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::Arc;

use egui::text::{LayoutJob, TextFormat};
use egui::{Color32, CornerRadius, FontId, Frame, Id, Margin, Rect, Role, ScrollArea, Sense, Stroke, Ui, WidgetInfo, pos2, vec2};
use hector_code_model::format::{DiffRow, DiffRowKind, build_diff_rows, diff_stats, fmt_int, plural};
use hector_core::theme::*;
use serde_json::Value;

use crate::common::more_button;
use crate::style::*;

const EXPAND_STEP: usize = 1500;
const LINE_MAX: usize = 2000;
/// Hauteur d'une ligne de code (12,5 px × 1,55).
const ROW_H: f32 = 19.0;
/// Hauteur d'un séparateur de bloc « @@ … @@ ».
const HUNK_H: f32 = 22.0;

/// Lignes d'un diff mises en cache (le calcul du surlignage n'est fait qu'une fois).
#[derive(Clone)]
struct Rows {
    rows: Arc<Vec<DiffRow>>,
    max_chars: usize,
    max_no: i64,
}

#[derive(Clone, Default)]
struct RowsCache {
    map: HashMap<u64, Rows>,
}

/// Empreinte du contenu d'un diff (clé du cache des lignes).
fn content_hash(diff: &Value) -> u64 {
    let mut h = DefaultHasher::new();
    for hunk in diff.get("hunks").and_then(Value::as_array).into_iter().flatten() {
        hunk.get("oldStart").map(|v| v.to_string()).hash(&mut h);
        hunk.get("newStart").map(|v| v.to_string()).hash(&mut h);
        for l in hunk.get("lines").and_then(Value::as_array).into_iter().flatten() {
            match l {
                Value::String(s) => s.hash(&mut h),
                other => other.to_string().hash(&mut h),
            }
        }
        0xffu8.hash(&mut h);
    }
    h.finish()
}

/// Signature du dépliage (`diffSignature`) : un autre aperçu repart replié.
fn signature(diff: &Value) -> String {
    let Some(h) = diff.get("hunks").and_then(Value::as_array) else { return String::new() };
    let edge = |x: Option<&Value>| match x {
        Some(x) => {
            let lines = x.get("lines").and_then(Value::as_array);
            format!(
                "{},{},{},{}",
                x.get("oldStart").map(|v| v.to_string()).unwrap_or_default(),
                x.get("newStart").map(|v| v.to_string()).unwrap_or_default(),
                lines.map_or(0, Vec::len),
                lines.and_then(|l| l.first()).map(|v| v.to_string()).unwrap_or_default()
            )
        }
        None => String::new(),
    };
    format!("{}|{}|{}|{}|{}", diff.get("added").map(|v| v.to_string()).unwrap_or_default(), diff.get("removed").map(|v| v.to_string()).unwrap_or_default(), h.len(), edge(h.first()), edge(h.last()))
}

fn cached_rows(ui: &Ui, diff: &Value) -> Rows {
    let key = content_hash(diff);
    let cache_id = Id::unique("ct-diff-rows");
    if let Some(r) = ui.data(|d| d.get_temp::<RowsCache>(cache_id).and_then(|c| c.map.get(&key).cloned())) {
        return r;
    }
    let rows = build_diff_rows(diff);
    let max_chars = rows.iter().filter(|r| r.kind != DiffRowKind::Hunk).map(|r| r.text.chars().count().min(LINE_MAX + 24)).max().unwrap_or(0);
    let max_no = rows.iter().flat_map(|r| [r.old_no, r.new_no]).flatten().max().unwrap_or(0);
    let r = Rows { rows: Arc::new(rows), max_chars, max_no };
    ui.data_mut(|d| {
        let c = d.get_temp_mut_or_default::<RowsCache>(cache_id);
        if c.map.len() > 64 {
            c.map.clear();
        }
        c.map.insert(key, r.clone());
    });
    r
}

/// Bilan « +N −M » (`DiffStat`) dans le flux.
pub(crate) fn diff_stat_ui(ui: &mut Ui, added: i64, removed: i64) -> egui::Response {
    let font = mono(SMALL);
    let a = ui.fonts_mut(|f| f.layout_no_wrap(format!("+{added}"), font.clone(), *ADD_TEXT));
    let r = ui.fonts_mut(|f| f.layout_no_wrap(format!("−{removed}"), font.clone(), *DEL_TEXT));
    let size = vec2(a.size().x + 6.0 + r.size().x, a.size().y.max(r.size().y));
    let (rect, resp) = ui.allocate_exact_size(size, Sense::hover());
    ui.painter().galley(rect.min, a.clone(), *ADD_TEXT);
    ui.painter().galley(pos2(rect.min.x + a.size().x + 6.0, rect.min.y), r, *DEL_TEXT);
    let label = stat_label(added, removed);
    resp.widget_info(|| WidgetInfo::labeled(Role::Label, true, &label));
    resp.on_hover_text(label)
}

/// « 3 lignes ajoutées, 1 supprimée ».
pub(crate) fn stat_label(added: i64, removed: i64) -> String {
    format!("{}, {}", plural(added, "ligne ajoutée", "lignes ajoutées"), plural(removed, "supprimée", "supprimées"))
}

/// Lignes à montrer pour une limite : (lignes, lignes utilisées). Les séparateurs ne
/// comptent pas ; un séparateur final orphelin est retiré.
pub(crate) fn visible_rows(rows: &[DiffRow], limit: usize) -> (Vec<&DiffRow>, usize) {
    let mut visible = Vec::new();
    let mut used = 0;
    for r in rows {
        if r.kind != DiffRowKind::Hunk {
            if used >= limit {
                break;
            }
            used += 1;
        }
        visible.push(r);
    }
    if visible.last().is_some_and(|r| r.kind == DiffRowKind::Hunk) {
        visible.pop();
    }
    (visible, used)
}

/// Pas du prochain dépliage (`step`).
pub(crate) fn expand_step(hidden: usize, limit: usize, initial: usize) -> usize {
    hidden.min(if limit > initial { EXPAND_STEP } else { EXPAND_STEP.max(initial) })
}

/// Diff complet : `diff` = `{ hunks, added?, removed?, truncated? }`, `max_lines` lignes
/// d'abord (0 = 1 500), zone défilante bornée à `scroll_max`.
pub(crate) fn diff_view_ex(ui: &mut Ui, diff: &Value, path: &str, max_lines: usize, scroll_max: f32) {
    if !diff.is_object() {
        return;
    }
    let initial = if max_lines > 0 { max_lines } else { EXPAND_STEP };
    let sig = signature(diff);
    let id = ui.make_persistent_id(("ct-diff", &sig));
    let limit = ui.data(|d| d.get_temp::<usize>(id)).unwrap_or(initial);
    let cached = cached_rows(ui, diff);
    let rows = &cached.rows;
    let (added, removed) = diff_stats(diff);
    let line_count = rows.iter().filter(|r| r.kind != DiffRowKind::Hunk).count();
    let (visible, used) = visible_rows(rows, limit);
    let hidden = line_count - used;
    let step = expand_step(hidden, limit, initial);
    let single_hunk = rows.iter().filter(|r| r.kind == DiffRowKind::Hunk).count() == 1;
    let show_old = rows.iter().any(|r| r.old_no.is_some());
    let show_new = rows.iter().any(|r| r.new_no.is_some());
    let w = ui.available_width();
    let label = format!("Modifications{} : {}", if path.is_empty() { String::new() } else { format!(" de {path}") }, stat_label(added, removed));
    let mut new_limit = None;
    Frame::new().fill(*BG_ELEV).stroke(Stroke::new(1.0, BORDER)).corner_radius(RADIUS_SM).inner_margin(Margin::same(1)).show(ui, |ui| {
        ui.set_width(w - 4.0);
        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
        let inner_w = w - 4.0;
        if !path.is_empty() {
            let (rect, _) = ui.allocate_exact_size(vec2(inner_w, 27.0), Sense::hover());
            ui.painter().rect_filled(rect, CornerRadius { nw: RADIUS_SM - 1, ne: RADIUS_SM - 1, sw: 0, se: 0 }, BG_ELEV_2);
            ui.painter().hline(rect.x_range(), rect.bottom() - 0.5, Stroke::new(1.0, BORDER));
            let font = mono(SMALL);
            let a = ui.fonts_mut(|f| f.layout_no_wrap(format!("+{added}"), font.clone(), *ADD_TEXT));
            let r = ui.fonts_mut(|f| f.layout_no_wrap(format!("−{removed}"), font.clone(), *DEL_TEXT));
            let stat_w = a.size().x + 6.0 + r.size().x;
            let sx = rect.right() - 10.0 - stat_w;
            let cy = rect.center().y;
            ui.painter().galley(pos2(sx, cy - a.size().y / 2.0), a.clone(), *ADD_TEXT);
            ui.painter().galley(pos2(sx + a.size().x + 6.0, cy - r.size().y / 2.0), r, *DEL_TEXT);
            let galley = ui.fonts_mut(|f| {
                let mut job = LayoutJob::single_section(path.to_owned(), TextFormat::simple(font.clone(), *TEXT));
                job.wrap = egui::text::TextWrapping::truncate_at_width((sx - rect.left() - 22.0).max(20.0));
                f.layout_job(job)
            });
            ui.painter().galley(pos2(rect.left() + 10.0, cy - galley.size().y / 2.0), galley.clone(), *TEXT);
            let pr = ui.interact(Rect::from_min_size(pos2(rect.left() + 10.0, cy - galley.size().y / 2.0), galley.size()), id.with("path"), Sense::hover());
            let p = path.to_owned();
            pr.widget_info(|| WidgetInfo::labeled(Role::Label, true, &p));
            if galley.elided {
                pr.on_hover_text(path);
            }
            let sr = ui.interact(Rect::from_min_size(pos2(sx, cy - 8.0), vec2(stat_w, 16.0)), id.with("stat"), Sense::hover());
            let sl = stat_label(added, removed);
            sr.widget_info(|| WidgetInfo::labeled(Role::Label, true, &sl));
            sr.on_hover_text(sl);
        }
        if line_count == 0 {
            empty_note(ui, inner_w, "Aucune modification.", false);
        } else {
            table(ui, id, &visible, single_hunk, show_old, show_new, &cached, inner_w, scroll_max, &label);
        }
        if hidden > 0 {
            let more = format!(
                "Afficher {}{}",
                plural(step as i64, "ligne de plus", "lignes de plus"),
                if hidden > step { format!(" ({} masquées)", fmt_int(hidden as i64)) } else { String::new() }
            );
            sep(ui, inner_w);
            if more_button(ui, id.with("more"), &more, Some(*BG_ELEV_2), 10.0).clicked() {
                new_limit = Some(Some(limit + step));
            }
        }
        if limit > initial && line_count > initial {
            sep(ui, inner_w);
            if more_button(ui, id.with("less"), "Réduire", Some(*BG_ELEV_2), 10.0).clicked() {
                new_limit = Some(None);
            }
        }
        if diff.get("truncated").is_some_and(|t| t.as_bool() == Some(true)) {
            empty_note(ui, inner_w, "Aperçu limité : le diff complet est plus long.", true);
        }
    });
    match new_limit {
        Some(Some(l)) => {
            ui.data_mut(|d| d.insert_temp(id, l));
        }
        Some(None) => ui.data_mut(|d| d.remove::<usize>(id)),
        None => {}
    }
}

fn sep(ui: &mut Ui, w: f32) {
    let (r, _) = ui.allocate_exact_size(vec2(w, 1.0), Sense::hover());
    ui.painter().hline(r.x_range(), r.center().y, Stroke::new(1.0, BORDER));
}

fn empty_note(ui: &mut Ui, w: f32, text: &str, top_border: bool) {
    let galley = ui.fonts_mut(|f| {
        let mut fmt = TextFormat::simple(FontId::proportional(SMALL), *TEXT_DIM);
        fmt.italics = true;
        let mut job = LayoutJob::single_section(text.to_owned(), fmt);
        job.wrap.max_width = w - 20.0;
        f.layout_job(job)
    });
    let (rect, resp) = ui.allocate_exact_size(vec2(w, galley.size().y + 12.0), Sense::hover());
    if top_border {
        ui.painter().hline(rect.x_range(), rect.top(), Stroke::new(1.0, BORDER));
    }
    ui.painter().galley(pos2(rect.left() + 10.0, rect.top() + 6.0), galley, *TEXT_DIM);
    let t = text.to_owned();
    resp.widget_info(|| WidgetInfo::labeled(Role::Label, true, &t));
}

/// Texte d'une ligne de code : coupe des lignes démesurées, surlignage intra-ligne.
fn code_job(row: &DiffRow, font: &FontId, color: impl Into<Color32>) -> LayoutJob {
    let color: Color32 = color.into();
    let mut job = LayoutJob::default();
    job.wrap.max_width = f32::INFINITY;
    let plain = TextFormat::simple(font.clone(), color);
    let text = row.text.replace('\t', "    ");
    let n = row.text.chars().count();
    if n > LINE_MAX {
        let head: String = text.chars().take(LINE_MAX).collect();
        job.append(&head, 0.0, plain);
        let mut cut = TextFormat::simple(font.clone(), *TEXT_DIM);
        cut.italics = true;
        job.append(&format!(" … (+{} caractères)", fmt_int((n - LINE_MAX) as i64)), 0.0, cut);
        return job;
    }
    match row.mark.filter(|_| !row.text.contains('\t')) {
        Some((s, e)) if s <= e && e <= row.text.len() && row.text.is_char_boundary(s) && row.text.is_char_boundary(e) => {
            job.append(&row.text[..s], 0.0, plain.clone());
            let mut strong = plain.clone();
            strong.background = if row.kind == DiffRowKind::Del { *DEL_STRONG } else { *ADD_STRONG };
            job.append(&row.text[s..e], 0.0, strong);
            job.append(&row.text[e..], 0.0, plain);
        }
        _ => job.append(&text, 0.0, plain),
    }
    job
}

#[allow(clippy::too_many_arguments)]
fn table(ui: &mut Ui, id: Id, rows: &[&DiffRow], single_hunk: bool, show_old: bool, show_new: bool, cached: &Rows, w: f32, scroll_max: f32, label: &str) {
    let font = mono(MONO);
    let no_font = mono(TINY);
    let char_w = ui.fonts_mut(|f| f.glyph_width(&font, '0'));
    let no_char_w = ui.fonts_mut(|f| f.glyph_width(&no_font, '0'));
    let digits = cached.max_no.max(1).to_string().len().max(3);
    let no_w = digits as f32 * no_char_w + 12.0;
    let sign_w = char_w + 10.0;
    let gutter = (if show_old { no_w } else { 0.0 }) + (if show_new { no_w } else { 0.0 }) + sign_w;
    let content_w = (gutter + cached.max_chars as f32 * char_w + 14.0).max(w);
    // Lignes affichées (le premier séparateur d'un diff à un seul bloc est omis).
    let shown: Vec<&DiffRow> = rows.iter().enumerate().filter(|(i, r)| !(single_hunk && *i == 0 && r.kind == DiffRowKind::Hunk)).map(|(_, r)| *r).collect();
    let mut tops = Vec::with_capacity(shown.len() + 1);
    let mut y = 0.0;
    for r in &shown {
        tops.push(y);
        y += if r.kind == DiffRowKind::Hunk { HUNK_H } else { ROW_H };
    }
    let total_h = y;
    ScrollArea::both().id_salt(id.with("scroll")).max_height(scroll_max).auto_shrink([false, true]).show_viewport(ui, |ui, viewport| {
        let (rect, resp) = ui.allocate_exact_size(vec2(content_w, total_h), Sense::hover());
        let l = label.to_owned();
        resp.widget_info(|| WidgetInfo::labeled(Role::Table, true, &l));
        // Lignes visibles : zone défilante du diff ET zone visible de la transcription
        // (un diff hors de l'écran ne met rien en page).
        let clip = ui.clip_rect();
        let visible_top = viewport.top().max(clip.top() - rect.top());
        let visible_bottom = viewport.bottom().min(clip.bottom() - rect.top());
        let first = tops.partition_point(|t| *t + HUNK_H < visible_top);
        let painter = ui.painter();
        for (i, r) in shown.iter().enumerate().skip(first) {
            let top = tops[i];
            if top > visible_bottom {
                break;
            }
            let h = if r.kind == DiffRowKind::Hunk { HUNK_H } else { ROW_H };
            let row = Rect::from_min_size(pos2(rect.left(), rect.top() + top), vec2(content_w, h));
            if r.kind == DiffRowKind::Hunk {
                painter.rect_filled(row, CornerRadius::ZERO, HUNK_BG);
                let g = painter.layout_no_wrap(r.text.clone(), no_font.clone(), *TEXT_DIM);
                painter.galley(pos2(row.left() + 10.0, row.center().y - g.size().y / 2.0), g, *TEXT_DIM);
                continue;
            }
            let (bg, gutter_bg, gutter_fg) = match r.kind {
                DiffRowKind::Add => (Some(ADD_BG), Some(ADD_GUTTER), ADD_TEXT),
                DiffRowKind::Del => (Some(DEL_BG), Some(DEL_GUTTER), DEL_TEXT),
                _ => (None, None, MUTED),
            };
            if let Some(bg) = bg {
                painter.rect_filled(row, CornerRadius::ZERO, bg);
            }
            let mut x = row.left();
            let mut cell = |painter: &egui::Painter, text: Option<String>, width: f32, right_pad: f32, align_right: bool| {
                let r_cell = Rect::from_min_size(pos2(x, row.top()), vec2(width, h));
                if let Some(g) = gutter_bg {
                    painter.rect_filled(r_cell, CornerRadius::ZERO, g);
                }
                if let Some(t) = text {
                    let g = painter.layout_no_wrap(t, if align_right { no_font.clone() } else { font.clone() }, *gutter_fg);
                    let gx = if align_right { r_cell.right() - right_pad - g.size().x } else { r_cell.center().x - g.size().x / 2.0 + 1.0 };
                    painter.galley(pos2(gx, r_cell.center().y - g.size().y / 2.0), g, *gutter_fg);
                }
                x += width;
            };
            if show_old {
                cell(painter, r.old_no.map(|n| n.to_string()), no_w, 6.0, true);
            }
            if show_new {
                cell(painter, r.new_no.map(|n| n.to_string()), no_w, 6.0, true);
            }
            let sign = match r.kind {
                DiffRowKind::Add => "+",
                DiffRowKind::Del => "−",
                DiffRowKind::Ctx => " ",
                _ => "",
            };
            cell(painter, Some(sign.to_owned()), sign_w, 0.0, false);
            if r.text.is_empty() {
                continue;
            }
            let color = if r.kind == DiffRowKind::Meta { TEXT_DIM } else { TEXT };
            let mut job = code_job(r, &font, *color);
            if r.kind == DiffRowKind::Meta {
                for s in &mut job.sections {
                    s.format.italics = true;
                }
            }
            let g = painter.layout_job(job);
            painter.galley(pos2(x, row.center().y - g.size().y / 2.0), g, *color);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn diff(n: usize) -> Value {
        let lines: Vec<String> = (0..n).map(|i| format!("+ligne {i}")).collect();
        json!({"hunks":[{"oldStart":0,"oldLines":0,"newStart":1,"newLines":n,"lines":lines}],"added":n,"removed":0})
    }

    #[test]
    fn rows_are_cut_after_the_limit() {
        let rows = build_diff_rows(&diff(10));
        let (v, used) = visible_rows(&rows, 4);
        assert_eq!(used, 4);
        assert_eq!(v.len(), 5, "séparateur + 4 lignes");
        let two = json!({"hunks":[{"oldStart":1,"oldLines":1,"newStart":1,"newLines":1,"lines":["-a","+b"]},{"oldStart":9,"oldLines":1,"newStart":9,"newLines":1,"lines":["-c","+d"]}]});
        let rows = build_diff_rows(&two);
        let (v, used) = visible_rows(&rows, 2);
        assert_eq!(used, 2);
        assert!(v.last().is_some_and(|r| r.kind != DiffRowKind::Hunk), "séparateur orphelin retiré");
    }

    #[test]
    fn expansion_steps_like_react() {
        assert_eq!(expand_step(5000, 400, 400), 1500);
        assert_eq!(expand_step(100, 400, 400), 100);
        assert_eq!(expand_step(9000, 1900, 400), 1500);
        assert_eq!(expand_step(9000, 2000, 2000), 2000, "premier pas : au moins la taille initiale");
    }

    #[test]
    fn signature_changes_with_the_content() {
        assert_ne!(signature(&diff(3)), signature(&diff(4)));
        assert_eq!(signature(&diff(3)), signature(&diff(3)));
        assert_ne!(content_hash(&diff(3)), content_hash(&diff(4)));
    }

    #[test]
    fn long_lines_are_cut() {
        let row = DiffRow { kind: DiffRowKind::Add, old_no: None, new_no: Some(1), text: "x".repeat(2100), mark: None };
        let job = code_job(&row, &mono(12.5), TEXT);
        assert!(job.text.ends_with(" … (+100 caractères)"));
        let row = DiffRow { kind: DiffRowKind::Del, old_no: Some(1), new_no: None, text: "let a = 1;".into(), mark: Some((8, 9)) };
        let job = code_job(&row, &mono(12.5), TEXT);
        assert_eq!(job.sections.len(), 3);
        assert_eq!(job.sections[1].format.background, DEL_STRONG);
    }

    #[test]
    fn stat_label_reads_well() {
        assert_eq!(stat_label(3, 1), "3 lignes ajoutées, 1 supprimée");
        assert_eq!(stat_label(0, 0), "0 ligne ajoutée, 0 supprimée");
    }
}
