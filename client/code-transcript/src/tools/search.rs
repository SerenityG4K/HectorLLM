//! Outils de recherche (`SearchTools.jsx`) : Glob, Grep, LS — nombre de résultats,
//! liste repliable, chemins cliquables. Données : `display` du moteur (comptes
//! exacts, liste des fichiers), sinon analyse de la sortie texte.

use egui::{Frame, Margin, Role, ScrollArea, Stroke, Ui, WidgetInfo};
use hector_code_model::ToolBlock;
use hector_code_model::format::{count_tree_entries, fmt_int, parse_file_list, parse_grep_output, plural, rel_path, strip_root_prefix, strip_saved_output_hint, truncate};
use hector_core::theme::*;
use regex::Regex;
use std::sync::LazyLock;

use super::*;
use crate::common::*;
use crate::env::Env;
use crate::rich::{self, RichStyle, Seg};
use crate::style::*;
use crate::tool::{Arg, GENERIC, Renderer, Status};

pub(crate) fn renderer(name: &str) -> Option<&'static Renderer> {
    Some(match name {
        "Glob" => &GLOB,
        "Grep" => &GREP,
        "LS" => &LS,
        _ => return None,
    })
}

const GLOB: Renderer = Renderer { arg: Some(glob_arg), mono: true, badge: Some(in_badge), result: glob_result, ..GENERIC };
const GREP: Renderer = Renderer { arg: Some(grep_arg), mono: true, badge: Some(grep_badge), result: grep_result, ..GENERIC };
const LS: Renderer = Renderer { arg: Some(ls_arg), badge: None, result: ls_result, ..GENERIC };

const LIST_MAX: usize = 500;

/// Liste de fichiers (`FileList`) ; `total` : nombre réel quand la liste est bornée.
pub(crate) fn file_list(ui: &mut Ui, env: &mut Env<'_>, files: &[String], total: usize) {
    let shown = &files[..files.len().min(LIST_MAX)];
    let rest = files.len().max(total).saturating_sub(shown.len());
    let w = ui.available_width();
    let mut clicked = None;
    Frame::new().fill(*BG_ELEV).stroke(Stroke::new(1.0, BORDER)).corner_radius(RADIUS_SM).inner_margin(Margin::symmetric(10, 6)).show(ui, |ui| {
        ui.set_width(w - 22.0);
        ScrollArea::vertical().id_salt("ct-filelist").max_height(320.0 - 12.0).auto_shrink([false, true]).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for f in shown {
                let seg = env.path_seg(f, None);
                let (_, hit) = rich::show(ui, &[seg], RichStyle::new(MONO, TEXT, (MONO * 1.6).round()).mono());
                if hit.is_some() {
                    clicked = hit;
                }
            }
        });
    });
    if let Some(l) = clicked {
        env.emit(l);
    }
    if rest > 0 {
        let t = format!("… et {}", plural(rest as i64, "autre", "autres"));
        let r = ui.label(egui::RichText::new(&t).size(NOTE).color(TEXT_DIM));
        r.widget_info(|| WidgetInfo::labeled(Role::Label, true, &t));
    }
}

fn search_path(b: &ToolBlock) -> Option<&str> {
    pick_str(&b.input, &["path", "dir", "directory"])
}

/// « dans src » (`inBadge`) : rien pour la racine.
pub(crate) fn in_badge(b: &ToolBlock, env: &Env<'_>) -> Option<String> {
    let p = search_path(b)?;
    let rel = rel_path(p, env.root);
    (rel != ".").then(|| format!("dans {}", truncate(&rel, 60)))
}

// --- Glob ---------------------------------------------------------------------

fn glob_arg(b: &ToolBlock, _: &Env<'_>) -> Option<Arg> {
    pick_str(&b.input, &["pattern", "glob"]).map(|p| Arg::Text(truncate(p, 120)))
}

/// Résumé d'un Glob : (texte, fichiers, total) ; None = aucun fichier.
pub(crate) fn glob_summary(b: &ToolBlock) -> Option<(String, Vec<String>, usize)> {
    let output = out(b);
    let (files, truncated) = match string_list(dget(b, "files")) {
        Some(files) => (files, truthy(dget(b, "truncated"))),
        None => {
            let l = parse_file_list(output);
            (l.files, l.truncated)
        }
    };
    let total = finite(dget(b, "count")).map_or(files.len(), |c| c as usize);
    if total == 0 {
        return None;
    }
    let mut text = plural(total as i64, "fichier trouvé", "fichiers trouvés");
    if truncated && total <= files.len() {
        text.push_str(" (liste tronquée)");
    }
    if output.contains("excluded by .gitignore") {
        text.push_str(" · ignorés par .gitignore");
    }
    if output.contains("stopped early") {
        text.push_str(" · recherche incomplète");
    }
    Some((text, files, total))
}

fn glob_result(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock, _: Status<'_>) {
    match glob_summary(b) {
        None => result_line(ui, env, Tone::Muted, &[Seg::text("Aucun fichier trouvé")]),
        Some((text, files, total)) if !files.is_empty() => result_details(ui, env, "glob", Tone::Normal, &text, |ui, env| file_list(ui, env, &files, total)),
        Some((text, _, _)) => result_line(ui, env, Tone::Normal, &[Seg::Text(text)]),
    }
}

// --- Grep ---------------------------------------------------------------------

fn grep_arg(b: &ToolBlock, _: &Env<'_>) -> Option<Arg> {
    pick_text(&b.input, &["pattern", "query", "regex"]).map(|p| Arg::Text(truncate(&p, 120)))
}

fn grep_mode(b: &ToolBlock) -> &'static str {
    let m = dstr(b, "mode").map(str::to_owned).or_else(|| pick_text(&b.input, &["output_mode", "outputMode", "mode"]));
    match m.as_deref() {
        Some("content") => "content",
        Some("count") => "count",
        _ => "files_with_matches",
    }
}

/// Résultat d'un Grep, pour le rendu et les tests.
#[derive(Debug, PartialEq)]
pub(crate) enum GrepView {
    /// Ligne discrète (aucun résultat…).
    Muted(String),
    Files { text: String, files: Vec<String>, total: usize },
    Lines { text: String, lines: Vec<String> },
}

pub(crate) fn grep_view(b: &ToolBlock) -> GrepView {
    let mode = grep_mode(b);
    let output = out(b);
    let trimmed = output.trim();
    if trimmed.starts_with("No more results") {
        return GrepView::Muted("Aucun résultat au-delà de la position demandée".into());
    }
    let g = parse_grep_output(output, mode);
    let num_files = finite(dget(b, "numFiles")).map(|n| n as usize);
    let count = finite(dget(b, "count")).map(|n| n as usize);
    let truncated = truthy(dget(b, "truncated")) || g.truncated;
    let incomplete = if truncated { " (liste tronquée)" } else { "" };
    if trimmed.starts_with("No matches found") || num_files == Some(0) || (g.lines.is_empty() && num_files.is_none()) {
        return GrepView::Muted("Aucune correspondance".into());
    }
    if mode == "files_with_matches" {
        let files = string_list(dget(b, "files")).unwrap_or_else(|| g.lines.clone());
        let total = num_files.unwrap_or(files.len());
        return GrepView::Files { text: format!("{}{incomplete}", plural(total as i64, "fichier correspondant", "fichiers correspondants")), files, total };
    }
    let lines: Vec<String> = g.lines.iter().filter(|l| !l.trim().starts_with('(')).cloned().collect();
    let file_count = num_files.unwrap_or(g.files);
    let where_ = if file_count > 1 { format!(" dans {}", plural(file_count as i64, "fichier", "fichiers")) } else { String::new() };
    let total = count.unwrap_or(g.total) as i64;
    let label = if mode == "count" {
        format!("{}{where_}", plural(total, "occurrence", "occurrences"))
    } else {
        format!("{}{where_}", plural(total, "ligne correspondante", "lignes correspondantes"))
    };
    GrepView::Lines { text: format!("{label}{incomplete}"), lines }
}

fn grep_result(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock, _: Status<'_>) {
    match grep_view(b) {
        GrepView::Muted(t) => result_line(ui, env, Tone::Muted, &[Seg::Text(t)]),
        GrepView::Files { text, files, total } if !files.is_empty() => result_details(ui, env, "grep", Tone::Normal, &text, |ui, env| file_list(ui, env, &files, total)),
        GrepView::Files { text, .. } => result_line(ui, env, Tone::Normal, &[Seg::Text(text)]),
        GrepView::Lines { text, lines } if !lines.is_empty() => {
            let shown = strip_root_prefix(&lines.join("\n"), env.root);
            result_details(ui, env, "grep", Tone::Normal, &text, |ui, _| output_box(ui, "grep", &shown, OutputOpts::in_details()));
        }
        GrepView::Lines { text, .. } => result_line(ui, env, Tone::Normal, &[Seg::Text(text)]),
    }
}

fn grep_badge(b: &ToolBlock, env: &Env<'_>) -> Option<String> {
    let i = &b.input;
    let mut parts = Vec::new();
    if let Some(g) = pick_str(i, &["glob", "include"]) {
        parts.push(truncate(g, 40));
    }
    if let Some(t) = i.get("type").and_then(Value::as_str).filter(|t| !t.is_empty()) {
        parts.push(format!("type {t}"));
    }
    if let Some(w) = in_badge(b, env) {
        parts.push(w);
    }
    if i.get("-i").and_then(Value::as_bool) == Some(true) || i.get("case_insensitive").and_then(Value::as_bool) == Some(true) {
        parts.push("sans casse".into());
    }
    (!parts.is_empty()).then(|| parts.join(" · "))
}

// --- LS -------------------------------------------------------------------------

fn ls_arg(b: &ToolBlock, env: &Env<'_>) -> Option<Arg> {
    Some(match search_path(b) {
        Some(p) => Arg::Path(env.path_seg(p, None)),
        None => Arg::Text(".".into()),
    })
}

static MORE_ENTRIES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"There are more than [\d\s,.]+ entries").expect("regex"));

/// (texte, nombre d'éléments).
pub(crate) fn ls_summary(b: &ToolBlock) -> (String, usize) {
    let output = out(b);
    let n = finite(dget(b, "entries")).map_or_else(|| count_tree_entries(output), |n| n as usize);
    let truncated = truthy(dget(b, "truncated")) || MORE_ENTRIES.is_match(output);
    let label = if truncated {
        format!("Plus de {} éléments", fmt_int(n as i64))
    } else if n > 0 {
        plural(n as i64, "élément", "éléments")
    } else {
        "Dossier vide".into()
    };
    (label, n)
}

fn ls_result(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock, _: Status<'_>) {
    let (label, n) = ls_summary(b);
    if n > 0 {
        let text = strip_saved_output_hint(out(b));
        result_details(ui, env, "ls", Tone::Normal, &label, |ui, _| output_box(ui, "ls", &text, OutputOpts::in_details()));
    } else {
        result_line(ui, env, Tone::Muted, &[Seg::Text(label)]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn block(input: Value, display: Value, output: &str) -> ToolBlock {
        ToolBlock { input, display: (!display.is_null()).then_some(display), output: Some(output.into()), ..Default::default() }
    }

    #[test]
    fn glob_counts_and_notes() {
        let b = block(json!({"pattern":"**/*.rs"}), json!({"count":120,"truncated":true,"files":["a.rs","b.rs"]}), "a.rs\nb.rs");
        let (t, files, total) = glob_summary(&b).unwrap();
        assert_eq!(t, "120 fichiers trouvés");
        assert_eq!((files.len(), total), (2, 120));
        let b = block(json!({}), Value::Null, "a.rs\n(Results are truncated. Consider a narrower pattern.)\n");
        assert_eq!(glob_summary(&b).unwrap().0, "1 fichier trouvé (liste tronquée)");
        assert!(glob_summary(&block(json!({}), json!({"count":0,"files":[]}), "No files found")).is_none());
    }

    #[test]
    fn grep_views() {
        let b = block(json!({"pattern":"todo","output_mode":"content"}), Value::Null, "C:\\p\\a.js:3:// todo\nC:\\p\\b.js:9:// todo again\n");
        let GrepView::Lines { text, lines } = grep_view(&b) else { panic!() };
        assert_eq!(text, "2 lignes correspondantes dans 2 fichiers");
        assert_eq!(lines.len(), 2);
        let b = block(json!({"pattern":"x"}), json!({"numFiles":3,"files":["a","b","c"],"mode":"files_with_matches"}), "a\nb\nc");
        assert!(matches!(grep_view(&b), GrepView::Files { ref text, total: 3, .. } if text == "3 fichiers correspondants"));
        let b = block(json!({"pattern":"x","output_mode":"count"}), Value::Null, "a.js:4\nb.js:1\n");
        assert!(matches!(grep_view(&b), GrepView::Lines { ref text, .. } if text == "5 occurrences dans 2 fichiers"));
        assert_eq!(grep_view(&block(json!({}), Value::Null, "No matches found")), GrepView::Muted("Aucune correspondance".into()));
    }

    #[test]
    fn ls_labels() {
        let b = block(json!({}), Value::Null, "- C:\\p/\n  - a.txt\n  - src/\n    - main.rs\n");
        assert_eq!(ls_summary(&b), ("3 éléments".into(), 3));
        let b = block(json!({}), json!({"entries":1000,"truncated":true}), "");
        assert_eq!(ls_summary(&b).0, "Plus de 1\u{202F}000 éléments");
        assert_eq!(ls_summary(&block(json!({}), Value::Null, "")).0, "Dossier vide");
    }
}
