//! Outils de fichiers (`FileTools.jsx`) : Read, Write, Edit (une modification ou une liste
//! `edits`), MultiEdit (ancien nom, historique des sessions),
//! NotebookEdit. Données : `display` du moteur, avec repli sur input / preview / output.

use egui::Ui;
use hector_code_model::ToolBlock;
use hector_code_model::format::{
    count_cat_lines, count_directory_entries, diff_stats, first_line, fmt_int, format_bytes, format_duration, input_path, is_true, parse_diagnostics, pick, plural, split_lines,
    strategy_label, strip_saved_output_hint, truncate,
};
use regex::Regex;
use serde_json::Value;
use std::sync::LazyLock;

use super::*;
use crate::common::*;
use crate::diff::diff_view_ex;
use crate::env::Env;
use crate::rich::Seg;
use crate::style::Tone;
use crate::tool::{Arg, GENERIC, Renderer, Status};

pub(crate) fn renderer(name: &str) -> Option<&'static Renderer> {
    Some(match name {
        "Read" => &READ,
        "Write" => &WRITE,
        "Edit" => &EDIT,
        "MultiEdit" => &MULTI_EDIT,
        "NotebookEdit" => &NOTEBOOK,
        _ => return None,
    })
}

const READ: Renderer = Renderer { arg: Some(path_arg), badge: Some(read_range), live: Some(read_live), result: read_result, ..GENERIC };
const WRITE: Renderer = Renderer { arg: Some(path_arg), badge: None, result: write_result, ..GENERIC };
const EDIT: Renderer = Renderer { arg: Some(path_arg), badge: Some(edit_badge), result: edit_result, ..GENERIC };
const MULTI_EDIT: Renderer = Renderer { arg: Some(path_arg), badge: Some(multi_badge), result: multi_edit_result, ..GENERIC };
const NOTEBOOK: Renderer = Renderer { arg: Some(path_arg), badge: Some(notebook_badge), result: notebook_result, ..GENERIC };

fn path_of(b: &ToolBlock) -> Option<String> {
    dstr(b, "path").filter(|p| !p.is_empty()).map(str::to_owned).or_else(|| input_path(&b.input))
}

/// Diff du résultat, sinon celui de l'aperçu de permission.
pub(crate) fn diff_of(b: &ToolBlock) -> Option<&Value> {
    dget(b, "diff").filter(|d| d.is_object()).or_else(|| {
        let p = b.preview.as_ref()?;
        (p.get("type").and_then(Value::as_str) == Some("diff")).then(|| p.get("diff")).flatten().filter(|d| d.is_object())
    })
}

fn path_arg(b: &ToolBlock, env: &Env<'_>) -> Option<Arg> {
    let p = path_of(b).filter(|p| !p.is_empty())?;
    Some(Arg::Path(env.path_seg(&p, dstr(b, "displayPath"))))
}

/// Bilan « +N −M », ou mention explicite si rien n'a changé (`Changes`).
fn changes(diff: &Value) -> Seg {
    let (added, removed) = diff_stats(diff);
    if added == 0 && removed == 0 { Seg::text("aucune ligne modifiée") } else { Seg::Stat { added, removed } }
}

/// Texte retrouvé par une correspondance tolérante (`StrategyNote`).
fn strategy_note(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock) {
    if let Some(label) = strategy_label(dstr(b, "strategy")) {
        let tip = "Le texte à remplacer ne correspondait pas exactement au fichier : il a été retrouvé par une correspondance tolérante. Vérifiez le diff.";
        ui.scope(|ui| {
            result_line_sized(ui, env, Tone::Muted, &[Seg::Text(format!("Correspondance tolérante : {label}"))], crate::style::NOTE);
        })
        .response
        .on_hover_text(tip);
    }
}

/// Diagnostics du contrôle syntaxique après écriture (`Diagnostics`).
pub(crate) fn diagnostics_texts(b: &ToolBlock) -> Option<(String, String, bool)> {
    let list = parse_diagnostics(b.display.as_ref(), out(b));
    let first = list.first()?;
    let where_ = match first.line {
        Some(l) => format!("ligne {}{}", fmt_int(l), first.column.map(|c| format!(", colonne {}", fmt_int(c))).unwrap_or_default()),
        None => String::new(),
    };
    let head = if list.len() > 1 {
        plural(list.len() as i64, "erreur de syntaxe détectée", "erreurs de syntaxe détectées")
    } else {
        format!("Erreur de syntaxe détectée{}", if where_.is_empty() { String::new() } else { format!(" ({where_})") })
    };
    let summary = truncate(&first_line(&first.message), 160);
    let full = list
        .iter()
        .map(|d| {
            [d.source.as_ref().map(|s| format!("[{s}]")), d.file.clone(), Some(d.message.clone())]
                .into_iter()
                .flatten()
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect::<Vec<_>>()
        .join("\n\n");
    let more = list.len() > 1 || full != summary;
    Some((format!("{head} : {summary}"), full, more))
}

fn diagnostics(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock) {
    let Some((line, full, more)) = diagnostics_texts(b) else { return };
    if more {
        result_details(ui, env, "diag", Tone::Warn, &line, |ui, _| pre_box(ui, "diag", &full, PreKind::Diag));
    } else {
        result_line(ui, env, Tone::Warn, &[Seg::Text(line)]);
    }
}

fn inline_diff(ui: &mut Ui, env: &mut Env<'_>, diff: Option<&Value>, max_lines: usize) {
    if let Some(d) = diff {
        result_block(ui, env, |ui, _| diff_view_ex(ui, d, "", max_lines, 560.0));
    }
}

/// Notes communes aux outils d'écriture, sous le diff (`AfterWrite`).
fn after_write(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock) {
    diagnostics(ui, env, b);
    if let Some(note) = dstr(b, "checkpointNote").filter(|n| !n.trim().is_empty()) {
        result_line(ui, env, Tone::Warn, &[Seg::text(note)]);
    }
}

// --- Read ---------------------------------------------------------------------

static DIRECTORY_OUT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r" is a directory\. Its entries:").expect("regex"));

/// Résumé d'une lecture (`ReadResult`) : texte et sortie montrée en détail.
pub(crate) fn read_summary(b: &ToolBlock) -> (String, bool) {
    let output = out(b);
    let kind = dstr(b, "kind").filter(|k| !k.is_empty()).map(str::to_owned).unwrap_or_else(|| {
        if DIRECTORY_OUT.is_match(output) {
            "directory".into()
        } else if output.starts_with("Image file ") {
            "image".into()
        } else {
            "text".into()
        }
    });
    let total = num(dget(b, "totalLines"));
    let text = match kind.as_str() {
        "image" => {
            let size = format_bytes(num(dget(b, "size")).unwrap_or(f64::NAN));
            format!("Image transmise au modèle{}", if size.is_empty() { String::new() } else { format!(" ({size})") })
        }
        "directory" => {
            let n = num(dget(b, "entries")).map(int).unwrap_or_else(|| count_directory_entries(output) as i64);
            format!("Dossier : {}", plural(n, "entrée", "entrées"))
        }
        "pdf" => pdf_summary(b),
        "audio" | "video" => media_summary(b, kind == "video"),
        "notebook" => match num(dget(b, "cells")).or(total) {
            Some(c) => format!("Notebook lu · {}", plural(int(c), "cellule", "cellules")),
            None => "Notebook lu".into(),
        },
        _ => {
            let start = num(dget(b, "startLine"));
            let end = num(dget(b, "endLine"));
            if total == Some(0.0) || output.contains("the contents are empty") {
                "Fichier vide".into()
            } else if let (Some(s), Some(e)) = (start, end).filter_both(|s, e| e >= s) {
                let n = e - s + 1.0;
                match total {
                    Some(t) if n < t => format!("Lignes {}–{} lues sur {}", fmt_int(int(s)), fmt_int(int(e)), fmt_int(int(t))),
                    _ => plural(int(n), "ligne lue", "lignes lues"),
                }
            } else if let (Some(s), Some(t)) = (start, total).filter_both(|s, t| s > t) {
                let _ = s;
                format!("Aucune ligne lue : le fichier n’a que {}", plural(int(t), "ligne", "lignes"))
            } else {
                plural(count_cat_lines(output) as i64, "ligne lue", "lignes lues")
            }
        }
    };
    (text, kind != "image")
}

/// Résumé d'un PDF lu : pages (suite ou liste), total, pages blanches.
fn pdf_summary(b: &ToolBlock) -> String {
    let pages: Vec<i64> = dget(b, "pages").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_f64).map(int).collect()).unwrap_or_default();
    let total = num(dget(b, "totalPages")).map(int);
    let shown = match pages.as_slice() {
        [] => String::new(),
        [one] => format!("page {}", fmt_int(*one)),
        [first, .., last] if pages.windows(2).all(|w| w[1] == w[0] + 1) => format!("pages {}–{}", fmt_int(*first), fmt_int(*last)),
        list => format!("pages {}", list.iter().map(|n| fmt_int(*n)).collect::<Vec<_>>().join(", ")),
    };
    let mut text = match (shown.is_empty(), total) {
        (true, Some(t)) => format!("PDF lu · {}", plural(t, "page", "pages")),
        (true, None) => "PDF lu".into(),
        (false, Some(t)) if pages.len() as i64 == t => format!("PDF lu · {}", plural(t, "page", "pages")),
        (false, Some(t)) => format!("PDF lu · {shown} sur {}", fmt_int(t)),
        (false, None) => format!("PDF lu · {shown}"),
    };
    let blank = dget(b, "blankPages").and_then(Value::as_array).map_or(0, Vec::len) as i64;
    if blank > 0 {
        text.push_str(&format!(" · {}", plural(blank, "page blanche", "pages blanches")));
    }
    text
}

/// Instant d'un enregistrement : 75 → « 1:15 », 3725 → « 1:02:05 ».
pub(super) fn clock(seconds: f64) -> String {
    let t = (seconds.max(0.0) + 1e-6) as i64;
    let (h, m, s) = (t / 3600, (t % 3600) / 60, t % 60);
    if h > 0 { format!("{h}:{m:02}:{s:02}") } else { format!("{m}:{s:02}") }
}

/// Résumé d'un audio ou d'une vidéo : durée (ou extrait lu), taille, transcription, images.
fn media_summary(b: &ToolBlock, video: bool) -> String {
    let length = num(dget(b, "durationMs")).map(format_duration);
    let part = dget(b, "part").and_then(|p| num(p.get("start")).zip(num(p.get("end"))));
    let read = match (part, length) {
        (Some((s, e)), Some(d)) => Some(format!("{}–{} sur {d}", clock(s), clock(e))),
        (Some((s, e)), None) => Some(format!("{}–{}", clock(s), clock(e))),
        (None, d) => d,
    };
    let size = num(dget(b, "width")).zip(num(dget(b, "height"))).filter(|(w, h)| video && *w > 0.0 && *h > 0.0);
    let speech = match dstr(b, "transcript") {
        Some("ok") => Some("transcription"),
        Some("silent") => Some("aucune parole reconnue"),
        Some("no_audio") => Some("sans son"),
        Some("failed") => Some("échec de la transcription"),
        Some(_) => Some("sans transcription"),
        None => None,
    };
    let images = num(dget(b, "images")).map(int).filter(|n| *n > 0);
    [
        Some(if video { "Vidéo lue" } else { "Audio lu" }.to_owned()),
        read,
        // Dimensions, pas des quantités : sans séparateur de milliers.
        size.map(|(w, h)| format!("{} × {}", int(w), int(h))),
        speech.map(str::to_owned),
        images.map(|n| plural(n, "image", "images")),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" · ")
}

/// Étape en cours de la lecture d'un audio ou d'une vidéo (progression de l'outil).
fn media_stage(b: &ToolBlock) -> Option<String> {
    match dstr(b, "stage")? {
        "extract" if dstr(b, "kind") == Some("video") => Some("Extraction du son et des images…".into()),
        "extract" => Some("Extraction du son…".into()),
        "transcribe" => {
            let done = num(dget(b, "progress")).map(|p| int(p.clamp(0.0, 1.0) * 100.0)).filter(|p| *p > 0);
            Some(done.map_or_else(|| "Transcription…".into(), |p| format!("Transcription… {p} %")))
        }
        _ => None,
    }
}

fn read_live(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock, _: Status<'_>) {
    result_line(ui, env, Tone::Muted, &[Seg::Text(media_stage(b).unwrap_or_else(|| "En cours…".into()))]);
}

trait FilterBoth<A, B> {
    fn filter_both(self, f: impl FnOnce(A, B) -> bool) -> (Option<A>, Option<B>);
}

impl<A: Copy, B: Copy> FilterBoth<A, B> for (Option<A>, Option<B>) {
    fn filter_both(self, f: impl FnOnce(A, B) -> bool) -> (Option<A>, Option<B>) {
        match self {
            (Some(a), Some(b)) if f(a, b) => (Some(a), Some(b)),
            _ => (None, None),
        }
    }
}

fn read_result(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock, _: Status<'_>) {
    let (text, details) = read_summary(b);
    let shown = strip_saved_output_hint(out(b));
    if details && !shown.trim().is_empty() {
        result_details(ui, env, "read", Tone::Normal, &text, |ui, _| output_box(ui, "read", &shown, OutputOpts::in_details()));
    } else {
        result_line(ui, env, Tone::Normal, &[Seg::Text(text)]);
    }
    if dstr(b, "transcript") == Some("not_installed") {
        result_line(ui, env, Tone::Muted, &[Seg::text("Pour lire les paroles, installez la reconnaissance vocale dans Réglages › Voix.")]);
    }
}

fn read_range(b: &ToolBlock, _: &Env<'_>) -> Option<String> {
    read_range_text(b)
}

/// Plage demandée à Read (`readRange`).
pub(crate) fn read_range_text(b: &ToolBlock) -> Option<String> {
    // Pages d'un PDF (« 1-5 », « 3 ») : chaîne ou nombre.
    if let Some(pages) = pick(&b.input, &["pages", "page", "page_range"]) {
        let text = match pages {
            Value::String(s) => s.trim().replace('-', "–"),
            Value::Number(n) => n.to_string(),
            _ => String::new(),
        };
        if !text.is_empty() {
            return Some(if text.chars().all(|c| c.is_ascii_digit()) { format!("page {text}") } else { format!("pages {text}") });
        }
    }
    // Extrait d'un audio ou d'une vidéo (« 1:00-3:30 », « 12:30- », « 0:45 »).
    if let Some(time) = pick(&b.input, &["time"]).and_then(Value::as_str).map(str::trim).filter(|t| !t.is_empty()) {
        return Some(match time.split_once(['-', '–']) {
            Some((from, "")) => format!("dès {}", from.trim()),
            Some(("", to)) => format!("jusqu’à {}", to.trim()),
            Some((from, to)) => truncate(&format!("{}–{}", from.trim(), to.trim()), 32),
            None => truncate(time, 32),
        });
    }
    let offset = num(pick(&b.input, &["offset", "start_line", "line"]));
    let limit = num(pick(&b.input, &["limit", "lines", "max_lines"]));
    match (offset, limit) {
        (Some(o), Some(l)) if o >= 1.0 && l >= 1.0 => Some(format!("lignes {}–{}", fmt_int(int(o)), fmt_int(int(o + l - 1.0)))),
        (Some(o), _) if o > 1.0 => Some(format!("dès la ligne {}", fmt_int(int(o)))),
        (_, Some(l)) if l >= 1.0 => Some(format!("{} premières lignes", fmt_int(int(l)))),
        _ => None,
    }
}

// --- Write --------------------------------------------------------------------

/// Ligne de résumé d'une écriture : (créé ?, segments).
pub(crate) fn write_summary(b: &ToolBlock) -> (bool, Vec<Seg>) {
    let diff = diff_of(b);
    let is_new = dget(b, "isNew")
        .and_then(Value::as_bool)
        .or_else(|| b.preview.as_ref().and_then(|p| p.get("isNew")).and_then(Value::as_bool))
        .unwrap_or_else(|| out(b).contains("File created successfully"));
    let content = pick_str(&b.input, &["content", "text", "contents", "file_text", "data"]);
    let lines = finite(dget(b, "lines")).map(int).or_else(|| content.map(|c| split_lines(c).len() as i64));
    let mut segs = vec![Seg::text(if is_new { "Fichier créé" } else { "Fichier réécrit" })];
    if let Some(n) = lines {
        segs.push(Seg::Text(format!(" · {}", plural(n, "ligne", "lignes"))));
    }
    if let (Some(d), false) = (diff, is_new) {
        let (added, removed) = diff_stats(d);
        segs.push(Seg::text(" · "));
        segs.push(Seg::Stat { added, removed });
    }
    (is_new, segs)
}

fn write_result(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock, _: Status<'_>) {
    let (is_new, segs) = write_summary(b);
    result_line(ui, env, Tone::Normal, &segs);
    inline_diff(ui, env, diff_of(b), if is_new { 12 } else { 60 });
    after_write(ui, env, b);
}

// --- Edit / MultiEdit -------------------------------------------------------
// Edit accepte une liste `edits` (ancien MultiEdit, devenu son alias) : il s'affiche alors
// comme MultiEdit, « N modifications ».

/// Edit avec old_string vide sur un fichier absent = création.
fn created_by(b: &ToolBlock) -> bool {
    dget(b, "isNew").and_then(Value::as_bool) == Some(true) || out(b).starts_with("File created successfully")
}

/// Edit avec une liste `edits` (plusieurs modifications d'un même fichier).
fn is_multi(b: &ToolBlock) -> bool {
    edits_count(b) > 0 || num(dget(b, "edits")).is_some()
}

fn edit_badge(b: &ToolBlock, env: &Env<'_>) -> Option<String> {
    if is_multi(b) {
        return multi_badge(b, env);
    }
    is_true(b.input.get("replace_all")).then(|| "toutes les occurrences".into())
}

pub(crate) fn edit_summary(b: &ToolBlock) -> Vec<Seg> {
    if is_multi(b) {
        return multi_edit_summary(b);
    }
    let diff = diff_of(b);
    let n = num(dget(b, "replacements"));
    let head = if created_by(b) {
        "Fichier créé".to_owned()
    } else {
        match n {
            Some(n) if n > 1.0 => format!("{} occurrences remplacées", fmt_int(int(n))),
            _ => "Modifié".to_owned(),
        }
    };
    let mut segs = vec![Seg::Text(head)];
    if let Some(d) = diff {
        segs.push(Seg::text(" · "));
        segs.push(changes(d));
    }
    segs
}

fn edit_result(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock, _: Status<'_>) {
    // edit_summary passe à l'affichage « N modifications » pour une liste `edits`.
    result_line(ui, env, Tone::Normal, &edit_summary(b));
    strategy_note(ui, env, b);
    inline_diff(ui, env, diff_of(b), if created_by(b) { 12 } else { 60 });
    after_write(ui, env, b);
}

fn edits_count(b: &ToolBlock) -> usize {
    pick(&b.input, &["edits", "changes"]).and_then(Value::as_array).map_or(0, Vec::len)
}

fn multi_badge(b: &ToolBlock, _: &Env<'_>) -> Option<String> {
    let n = edits_count(b);
    (n > 1).then(|| plural(n as i64, "modification", "modifications"))
}

pub(crate) fn multi_edit_summary(b: &ToolBlock) -> Vec<Seg> {
    let diff = diff_of(b);
    let count = num(dget(b, "edits")).map(int).unwrap_or(edits_count(b) as i64);
    let applied = if count != 0 { plural(count, "modification appliquée", "modifications appliquées") } else { "Modifié".into() };
    let head = if created_by(b) { format!("Fichier créé{}", if count > 1 { format!(" · {applied}") } else { String::new() }) } else { applied };
    let mut segs = vec![Seg::Text(head)];
    if let Some(d) = diff {
        segs.push(Seg::text(" · "));
        segs.push(changes(d));
    }
    segs
}

fn multi_edit_result(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock, _: Status<'_>) {
    result_line(ui, env, Tone::Normal, &multi_edit_summary(b));
    strategy_note(ui, env, b);
    inline_diff(ui, env, diff_of(b), if created_by(b) { 12 } else { 60 });
    after_write(ui, env, b);
}

// --- NotebookEdit -----------------------------------------------------------

fn notebook_badge(b: &ToolBlock, _: &Env<'_>) -> Option<String> {
    match pick(&b.input, &["cell_id", "cellId"])? {
        Value::Object(_) | Value::Array(_) => None,
        v => Some(format!("cellule {}", hector_code_model::format::as_text(v))),
    }
}

fn notebook_result(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock, _: Status<'_>) {
    let mode = b
        .display
        .as_ref()
        .and_then(|d| pick_text(d, &["editMode", "edit_mode"]))
        .or_else(|| pick_text(&b.input, &["edit_mode", "mode"]))
        .unwrap_or_else(|| "replace".into());
    let head = match mode.as_str() {
        "replace" => "Cellule remplacée",
        "insert" => "Cellule insérée",
        "delete" => "Cellule supprimée",
        _ => "Notebook modifié",
    };
    let diff = diff_of(b);
    let mut segs = vec![Seg::text(head)];
    if let Some(d) = diff {
        segs.push(Seg::text(" · "));
        segs.push(changes(d));
    }
    result_line(ui, env, Tone::Normal, &segs);
    inline_diff(ui, env, diff, 60);
    after_write(ui, env, b);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn block(input: Value, display: Value, output: &str) -> ToolBlock {
        ToolBlock { input, display: (!display.is_null()).then_some(display), output: Some(output.into()), ..Default::default() }
    }

    fn texts(segs: &[Seg]) -> String {
        segs.iter()
            .map(|s| match s {
                Seg::Text(t) | Seg::Colored(t, _) | Seg::Code(t) => t.clone(),
                Seg::Stat { added, removed } => format!("+{added} −{removed}"),
                Seg::Path(p) => p.text.clone(),
                Seg::Url { text, .. } | Seg::Browse { text, .. } => text.clone(),
            })
            .collect()
    }

    #[test]
    fn read_summaries() {
        let b = block(json!({}), json!({"kind":"text","startLine":1,"endLine":40,"totalLines":120}), "");
        assert_eq!(read_summary(&b).0, "Lignes 1–40 lues sur 120");
        let b = block(json!({}), json!({"kind":"text","startLine":1,"endLine":40,"totalLines":40}), "");
        assert_eq!(read_summary(&b).0, "40 lignes lues");
        let b = block(json!({}), json!({"kind":"text","startLine":0,"endLine":0,"totalLines":0}), "");
        assert_eq!(read_summary(&b).0, "Fichier vide");
        let b = block(json!({}), json!({"kind":"text","startLine":50,"endLine":49,"totalLines":12}), "");
        assert_eq!(read_summary(&b).0, "Aucune ligne lue : le fichier n’a que 12 lignes");
        let b = block(json!({}), json!({"kind":"image","size":2048}), "");
        assert_eq!(read_summary(&b), ("Image transmise au modèle (2 Ko)".into(), false));
        let b = block(json!({}), json!({"kind":"pdf","totalPages":26,"pages":[1,2,3],"blankPages":[]}), "");
        assert_eq!(read_summary(&b), ("PDF lu · pages 1–3 sur 26".into(), true));
        let b = block(json!({}), json!({"kind":"pdf","totalPages":3,"pages":[1,2,3],"blankPages":[2,3]}), "");
        assert_eq!(read_summary(&b).0, "PDF lu · 3 pages · 2 pages blanches");
        let b = block(json!({}), json!({"kind":"pdf","totalPages":9,"pages":[2,5]}), "");
        assert_eq!(read_summary(&b).0, "PDF lu · pages 2, 5 sur 9");
        let b = block(json!({}), Value::Null, "C:\\p\\src is a directory. Its entries:\na\nb\n");
        assert_eq!(read_summary(&b).0, "Dossier : 2 entrées");
        let b = block(json!({}), Value::Null, "     1\tfoo\n     2\tbar\n");
        assert_eq!(read_summary(&b).0, "2 lignes lues");
    }

    #[test]
    fn media_summaries() {
        let media = |display: Value| read_summary(&block(json!({}), display, "")).0;
        assert_eq!(media(json!({"kind":"audio","durationMs":192_000,"part":null,"width":null,"height":null,"images":0,"transcript":"ok","language":"fr"})), "Audio lu · 3 min 12 s · transcription");
        assert_eq!(
            media(json!({"kind":"video","durationMs":192_000,"width":1920,"height":1080,"images":8,"transcript":"ok"})),
            "Vidéo lue · 3 min 12 s · 1920 × 1080 · transcription · 8 images"
        );
        assert_eq!(
            media(json!({"kind":"video","durationMs":3_725_000,"part":{"start":60,"end":3725.0},"width":640,"height":360,"images":1,"transcript":"no_audio"})),
            "Vidéo lue · 1:00–1:02:05 sur 1 h 02 min · 640 × 360 · sans son · 1 image"
        );
        assert_eq!(media(json!({"kind":"audio","durationMs":null,"transcript":"not_installed"})), "Audio lu · sans transcription");
        assert_eq!(media(json!({"kind":"audio","durationMs":8_000,"transcript":"silent"})), "Audio lu · 8,0 s · aucune parole reconnue");
        assert_eq!(media(json!({"kind":"audio","durationMs":20_000,"transcript":"failed"})), "Audio lu · 20 s · échec de la transcription");

        let stage = |display: Value| media_stage(&block(json!({}), display, ""));
        assert_eq!(stage(json!({"kind":"video","stage":"extract","progress":null})).as_deref(), Some("Extraction du son et des images…"));
        assert_eq!(stage(json!({"kind":"audio","stage":"extract"})).as_deref(), Some("Extraction du son…"));
        assert_eq!(stage(json!({"kind":"audio","stage":"transcribe","progress":0})).as_deref(), Some("Transcription…"));
        assert_eq!(stage(json!({"kind":"audio","stage":"transcribe","progress":0.456})).as_deref(), Some("Transcription… 45 %"));
        assert_eq!(stage(Value::Null), None);

        let badge = |time: &str| read_range_text(&block(json!({ "time": time }), Value::Null, ""));
        assert_eq!(badge("1:00-3:30").as_deref(), Some("1:00–3:30"));
        assert_eq!(badge("12:30-").as_deref(), Some("dès 12:30"));
        assert_eq!(badge("-2:00").as_deref(), Some("jusqu’à 2:00"));
        assert_eq!(badge(" 0:45 ").as_deref(), Some("0:45"));
        assert_eq!(badge(""), None);
    }

    #[test]
    fn read_badges() {
        let b = block(json!({"offset": 10, "limit": 20}), Value::Null, "");
        assert_eq!(read_range_text(&b).as_deref(), Some("lignes 10–29"));
        let b = block(json!({"pages": "1-5"}), Value::Null, "");
        assert_eq!(read_range_text(&b).as_deref(), Some("pages 1–5"));
        let b = block(json!({"pages": 3}), Value::Null, "");
        assert_eq!(read_range_text(&b).as_deref(), Some("page 3"));
        let b = block(json!({"offset": "5"}), Value::Null, "");
        assert_eq!(read_range_text(&b).as_deref(), Some("dès la ligne 5"));
        let b = block(json!({"limit": 50}), Value::Null, "");
        assert_eq!(read_range_text(&b).as_deref(), Some("50 premières lignes"));
        assert_eq!(read_range_text(&block(json!({}), Value::Null, "")), None);
    }

    #[test]
    fn write_and_edit_summaries() {
        let diff = json!({"hunks":[{"oldStart":1,"oldLines":1,"newStart":1,"newLines":2,"lines":["-a","+b","+c"]}],"added":2,"removed":1});
        let b = block(json!({"content":"x\ny\n"}), json!({"isNew":false,"diff":diff,"lines":2}), "");
        assert_eq!(texts(&write_summary(&b).1), "Fichier réécrit · 2 lignes · +2 −1");
        let b = block(json!({"content":"x\ny\nz"}), Value::Null, "File created successfully at x");
        assert_eq!(texts(&write_summary(&b).1), "Fichier créé · 3 lignes");
        let b = block(json!({}), json!({"replacements":3,"diff":diff}), "");
        assert_eq!(texts(&edit_summary(&b)), "3 occurrences remplacées · +2 −1");
        let b = block(json!({}), json!({"diff":{"hunks":[],"added":0,"removed":0}}), "");
        assert_eq!(texts(&edit_summary(&b)), "Modifié · aucune ligne modifiée");
        let b = block(json!({"edits":[{},{}]}), json!({"isNew":true}), "");
        assert_eq!(texts(&multi_edit_summary(&b)), "Fichier créé · 2 modifications appliquées");
        // Edit avec une liste `edits` (ancien MultiEdit) : même affichage.
        let b = block(json!({"edits":[{},{},{}]}), json!({"edits":3,"diff":diff}), "");
        assert_eq!(texts(&edit_summary(&b)), "3 modifications appliquées · +2 −1");
        assert_eq!(edits_count(&b), 3);
    }

    #[test]
    fn diagnostics_summary() {
        let b = block(json!({}), json!({"diagnostics":[{"message":"Unexpected token","line":3,"column":7,"source":"esbuild"}]}), "");
        let (line, full, more) = diagnostics_texts(&b).unwrap();
        assert_eq!(line, "Erreur de syntaxe détectée (ligne 3, colonne 7) : Unexpected token");
        assert_eq!(full, "[esbuild] Unexpected token");
        assert!(more);
        assert!(diagnostics_texts(&block(json!({}), json!({}), "")).is_none());
    }
}
