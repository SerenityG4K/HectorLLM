//! Espace de travail : EnterWorktree / ExitWorktree (branche, dossier cliquable) et
//! LSP (définitions, références, survol, symboles, hiérarchie d'appels ; chaque
//! emplacement `chemin:ligne` s'ouvre à la bonne ligne).

use egui::{Frame, Margin, ScrollArea, Stroke, Ui};
use hector_code_model::ToolBlock;
use hector_code_model::format::{as_text, plural, rel_path, truncate};
use hector_core::theme::*;
use serde_json::Value;

use super::*;
use crate::common::*;
use crate::env::Env;
use crate::rich::{self, RichStyle, Seg};
use crate::style::*;
use crate::tool::{Arg, GENERIC, Renderer, Status};

pub(crate) fn renderer(name: &str) -> Option<&'static Renderer> {
    Some(match name {
        "EnterWorktree" => &ENTER,
        "ExitWorktree" => &EXIT,
        "LSP" => &LSP,
        _ => return None,
    })
}

const ENTER: Renderer = Renderer { arg: Some(enter_arg), mono: true, result: enter_result, ..GENERIC };
const EXIT: Renderer = Renderer { arg: Some(exit_arg), result: exit_result, ..GENERIC };
const LSP: Renderer = Renderer { arg: Some(lsp_arg), badge: Some(lsp_badge), result: lsp_result, ..GENERIC };

// --- Worktrees ----------------------------------------------------------------

fn enter_arg(b: &ToolBlock, _: &Env<'_>) -> Option<Arg> {
    dstr(b, "branch").map(str::to_owned).or_else(|| pick_text(&b.input, &["name", "branch"])).filter(|s| !s.trim().is_empty()).map(|s| Arg::Text(truncate(s.trim(), 100)))
}

fn enter_result(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock, _: Status<'_>) {
    let created = dget(b, "created").and_then(Value::as_bool) != Some(false);
    let mut segs = vec![Seg::text(if created { "Worktree créé : " } else { "Worktree rejoint : " })];
    match dstr(b, "path").filter(|p| !p.is_empty()) {
        Some(p) => segs.push(env.path_seg(p, None)),
        None => segs.push(Seg::text("dossier inconnu")),
    }
    if let Some(base) = dstr(b, "base").filter(|s| !s.is_empty()) {
        segs.push(Seg::Colored(" · depuis ".into(), *TEXT_DIM));
        segs.push(Seg::Code(base.to_owned()));
    }
    result_line(ui, env, Tone::Normal, &segs);
    result_line(ui, env, Tone::Muted, &[Seg::text("Les commandes et modifications de la session s’y font désormais")]);
}

/// Action demandée à ExitWorktree : `keep` ou `remove`.
fn exit_action(b: &ToolBlock) -> String {
    dstr(b, "action").map(str::to_owned).or_else(|| pick_text(&b.input, &["action"])).unwrap_or_default()
}

fn exit_arg(b: &ToolBlock, _: &Env<'_>) -> Option<Arg> {
    Some(Arg::Text(
        match exit_action(b).as_str() {
            "keep" => "garder",
            "remove" => "supprimer",
            _ => return None,
        }
        .into(),
    ))
}

fn exit_result(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock, _: Status<'_>) {
    // Aucun worktree actif : le serveur renvoie des champs nuls.
    if super::disp(b).is_some() && dstr(b, "path").is_none_or(str::is_empty) && dstr(b, "returnedTo").is_none_or(str::is_empty) {
        return result_line(ui, env, Tone::Muted, &[Seg::text("Aucun worktree actif : rien à quitter")]);
    }
    let branch = dstr(b, "branch").filter(|s| !s.is_empty()).map(str::to_owned);
    let path = dstr(b, "path").filter(|s| !s.is_empty()).map(str::to_owned);
    let removed = truthy(dget(b, "removed"));
    let mut segs = Vec::new();
    let tone;
    if exit_action(b) == "remove" && removed {
        segs.push(Seg::text("Worktree supprimé"));
        tone = Tone::Normal;
    } else {
        segs.push(Seg::text(if exit_action(b) == "remove" { "Worktree conservé (suppression impossible) : " } else { "Worktree conservé : " }));
        tone = if exit_action(b) == "remove" { Tone::Warn } else { Tone::Normal };
        if let Some(p) = &path {
            segs.push(env.path_seg(p, None));
        }
    }
    if let Some(br) = branch {
        segs.push(Seg::text(" · branche "));
        segs.push(Seg::Code(br));
    }
    result_line(ui, env, tone, &segs);
    if let Some(r) = dstr(b, "returnedTo").filter(|s| !s.is_empty()) {
        let label = (rel_path(r, env.root) == ".").then_some("la racine du projet");
        let seg = env.path_seg(r, label);
        result_line(ui, env, Tone::Muted, &[Seg::text("Retour à "), seg]);
    }
}

// --- LSP ------------------------------------------------------------------------

/// Opération LSP en clair.
pub(crate) fn lsp_operation(op: &str) -> String {
    match op {
        "goToDefinition" => "définition",
        "goToTypeDefinition" => "définition du type",
        "goToImplementation" => "implémentations",
        "findReferences" => "références",
        "hover" => "survol",
        "documentSymbol" => "symboles du fichier",
        "workspaceSymbol" => "symboles du projet",
        "prepareCallHierarchy" => "hiérarchie d’appels",
        "incomingCalls" => "appels entrants",
        "outgoingCalls" => "appels sortants",
        other => return other.to_owned(),
    }
    .into()
}

/// Genre d'un symbole (nombre LSP ou nom anglais) en clair.
pub(crate) fn symbol_kind(v: Option<&Value>) -> String {
    let name = match v {
        Some(Value::Number(n)) => match n.as_u64().unwrap_or(0) {
            1 => "file",
            2 => "module",
            3 => "namespace",
            4 => "package",
            5 => "class",
            6 => "method",
            7 => "property",
            8 => "field",
            9 => "constructor",
            10 => "enum",
            11 => "interface",
            12 => "function",
            13 => "variable",
            14 => "constant",
            15 => "string",
            16 => "number",
            17 => "boolean",
            18 => "array",
            19 => "object",
            20 => "key",
            21 => "null",
            22 => "enummember",
            23 => "struct",
            24 => "event",
            25 => "operator",
            26 => "typeparameter",
            _ => return String::new(),
        }
        .to_owned(),
        Some(Value::String(s)) => s.to_lowercase().replace([' ', '_', '-'], ""),
        _ => return String::new(),
    };
    match name.as_str() {
        "file" => "fichier",
        "module" => "module",
        "namespace" => "espace de noms",
        "package" => "paquet",
        "class" => "classe",
        "method" => "méthode",
        "property" => "propriété",
        "field" => "champ",
        "constructor" => "constructeur",
        "enum" => "énumération",
        "interface" => "interface",
        "function" => "fonction",
        "variable" => "variable",
        "constant" => "constante",
        "string" => "chaîne",
        "number" => "nombre",
        "boolean" => "booléen",
        "array" => "tableau",
        "object" => "objet",
        "key" => "clé",
        "null" => "null",
        "enummember" => "membre d’énumération",
        "struct" => "structure",
        "event" => "événement",
        "operator" => "opérateur",
        "typeparameter" => "paramètre de type",
        _ => return name,
    }
    .to_owned()
}

/// Emplacement d'un résultat LSP.
#[derive(Clone, Debug, PartialEq, Default)]
pub(crate) struct LspItem {
    pub name: String,
    pub kind: String,
    pub container: String,
    pub path: String,
    pub line: Option<u32>,
    pub preview: String,
    /// `incoming` / `outgoing` (hiérarchie d'appels).
    pub direction: String,
}

fn items(b: &ToolBlock, key: &str) -> Vec<LspItem> {
    let Some(a) = dget(b, key).and_then(Value::as_array) else { return Vec::new() };
    a.iter()
        .filter_map(Value::as_object)
        .map(|o| {
            let s = |k: &str| o.get(k).map(as_text).unwrap_or_default();
            LspItem {
                name: s("name"),
                kind: symbol_kind(o.get("kind")),
                container: s("container"),
                path: o.get("path").or_else(|| o.get("filePath")).map(as_text).unwrap_or_default(),
                line: num(o.get("line")).filter(|l| *l >= 1.0).map(|l| l as u32),
                preview: s("preview").trim().to_owned(),
                direction: s("direction"),
            }
        })
        .collect()
}

fn lsp_path(b: &ToolBlock) -> Option<String> {
    dstr(b, "filePath").map(str::to_owned).or_else(|| pick_text(&b.input, &["filePath", "file_path", "path"])).filter(|p| !p.is_empty())
}

fn lsp_line(b: &ToolBlock) -> Option<u32> {
    num(dget(b, "line")).or_else(|| num(hector_code_model::format::pick(&b.input, &["line"]))).filter(|l| *l >= 1.0).map(|l| l as u32)
}

/// Texte d'un emplacement : « src/a.ts:12 ».
pub(crate) fn location_label(path: &str, line: Option<u32>, root: &str) -> String {
    let rel = rel_path(path, root);
    match line {
        Some(l) => format!("{rel}:{l}"),
        None => rel,
    }
}

/// Lien vers un emplacement (ouvert à la ligne), sinon texte.
fn location_seg(env: &Env<'_>, path: &str, line: Option<u32>) -> Seg {
    let label = location_label(path, line, env.root);
    match env.link(path, Some(&label), line) {
        Some(l) => Seg::Path(l),
        None => Seg::Text(label),
    }
}

fn lsp_arg(b: &ToolBlock, env: &Env<'_>) -> Option<Arg> {
    match lsp_path(b) {
        Some(p) => Some(Arg::Path(location_seg(env, &p, lsp_line(b)))),
        None => pick_text(&b.input, &["query", "symbol"]).filter(|q| !q.is_empty()).map(|q| Arg::Text(format!("\"{}\"", truncate(&q, 80)))),
    }
}

fn lsp_op(b: &ToolBlock) -> String {
    dstr(b, "operation").map(str::to_owned).or_else(|| pick_text(&b.input, &["operation", "op", "method"])).unwrap_or_default()
}

fn lsp_badge(b: &ToolBlock, _: &Env<'_>) -> Option<String> {
    let op = lsp_op(b);
    if op.is_empty() {
        return None;
    }
    let mut s = lsp_operation(&op);
    if let Some(server) = dstr(b, "server").filter(|s| !s.is_empty()) {
        s.push_str(&format!(" · {server}"));
    }
    Some(s)
}

/// Rien trouvé : message selon l'opération.
pub(crate) fn lsp_empty(op: &str) -> &'static str {
    match op {
        "goToDefinition" | "goToTypeDefinition" => "Aucune définition trouvée",
        "goToImplementation" => "Aucune implémentation trouvée",
        "findReferences" => "Aucune référence trouvée",
        "hover" => "Aucune information à cet endroit",
        "documentSymbol" | "workspaceSymbol" => "Aucun symbole",
        "prepareCallHierarchy" | "incomingCalls" | "outgoingCalls" => "Aucun appel",
        _ => "Aucun résultat",
    }
}

/// Résumé d'une liste d'emplacements selon l'opération.
pub(crate) fn locations_label(op: &str, n: usize) -> String {
    let n = n as i64;
    match op {
        "goToDefinition" | "goToTypeDefinition" => plural(n, "définition", "définitions"),
        "goToImplementation" => plural(n, "implémentation", "implémentations"),
        "findReferences" => plural(n, "référence", "références"),
        _ => plural(n, "emplacement", "emplacements"),
    }
}

/// Liste de résultats encadrée (comme les listes de fichiers), en police mono pour
/// les emplacements et extraits de code.
fn rows(ui: &mut Ui, env: &mut Env<'_>, list: &[Vec<Seg>], code: bool) {
    let mut clicked = None;
    let w = ui.available_width();
    Frame::new().fill(*BG_ELEV).stroke(Stroke::new(1.0, BORDER)).corner_radius(RADIUS_SM).inner_margin(Margin::symmetric(10, 6)).show(ui, |ui| {
        ui.set_width(w - 22.0);
        ScrollArea::vertical().id_salt("ct-lsp-rows").max_height(320.0 - 12.0).auto_shrink([false, true]).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for segs in list {
                let style = if code { RichStyle::new(MONO, TEXT, (MONO * 1.6).round()).mono() } else { RichStyle::new(RESULT, TEXT, (RESULT * 1.6).round()) };
                let (_, hit) = rich::show(ui, segs, style);
                if hit.is_some() {
                    clicked = hit;
                }
            }
        });
    });
    if let Some(l) = clicked {
        env.emit(l);
    }
}

fn lsp_result(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock, st: Status<'_>) {
    let op = lsp_op(b);
    if super::disp(b).is_none() {
        return (GENERIC.result)(ui, env, b, st);
    }
    // Survol.
    if let Some(h) = dget(b, "hover").map(as_text).filter(|h| !h.trim().is_empty()) {
        return result_block(ui, env, |ui, env| boxed_markdown(ui, env, "hover", h.trim(), 240.0));
    }
    let file = lsp_path(b).unwrap_or_default();
    // Symboles.
    let symbols = items(b, "symbols");
    if !symbols.is_empty() {
        let label = plural(symbols.len() as i64, "symbole", "symboles");
        let list: Vec<Vec<Seg>> = symbols
            .iter()
            .map(|s| {
                let mut segs = vec![Seg::Text(s.name.clone())];
                if !s.kind.is_empty() {
                    segs.push(Seg::Colored(format!("  {}", s.kind), *TEXT_DIM));
                }
                if !s.container.is_empty() {
                    segs.push(Seg::Colored(format!(" dans {}", s.container), *TEXT_DIM));
                }
                if !s.path.is_empty() || s.line.is_some() {
                    segs.push(Seg::text("  "));
                    // Symboles du fichier interrogé : la ligne suffit.
                    if s.path.is_empty() || (s.path == file && op == "documentSymbol") {
                        let p = if s.path.is_empty() { file.clone() } else { s.path.clone() };
                        let text = s.line.map(|l| format!("ligne {l}")).unwrap_or_default();
                        segs.push(match env.link(&p, Some(&text), s.line) {
                            Some(l) if !text.is_empty() => Seg::Path(l),
                            _ => Seg::Colored(text, *TEXT_DIM),
                        });
                    } else {
                        segs.push(location_seg(env, &s.path, s.line));
                    }
                }
                segs
            })
            .collect();
        return result_details(ui, env, "symbols", Tone::Normal, &label, |ui, env| rows(ui, env, &list, false));
    }
    // Hiérarchie d'appels.
    let calls = items(b, "calls");
    if !calls.is_empty() {
        let incoming = calls.iter().all(|c| c.direction == "incoming");
        let outgoing = calls.iter().all(|c| c.direction == "outgoing");
        let label = match (incoming, outgoing) {
            (true, _) => plural(calls.len() as i64, "appel entrant", "appels entrants"),
            (_, true) => plural(calls.len() as i64, "appel sortant", "appels sortants"),
            _ => plural(calls.len() as i64, "appel", "appels"),
        };
        let list: Vec<Vec<Seg>> = calls
            .iter()
            .map(|c| {
                let arrow = match c.direction.as_str() {
                    "incoming" => "← ",
                    "outgoing" => "→ ",
                    _ => "",
                };
                let mut segs = vec![Seg::Colored(arrow.into(), *TEXT_DIM), Seg::Text(c.name.clone())];
                if !c.kind.is_empty() {
                    segs.push(Seg::Colored(format!("  {}", c.kind), *TEXT_DIM));
                }
                if !c.path.is_empty() {
                    segs.push(Seg::text("  "));
                    segs.push(location_seg(env, &c.path, c.line));
                }
                segs
            })
            .collect();
        return result_details(ui, env, "calls", Tone::Normal, &label, |ui, env| rows(ui, env, &list, true));
    }
    // Emplacements (définition, références, implémentations).
    let locations = items(b, "locations");
    match locations.as_slice() {
        [] => result_line(ui, env, Tone::Muted, &[Seg::text(lsp_empty(&op))]),
        [one] => {
            let what = match op.as_str() {
                "goToDefinition" | "goToTypeDefinition" => "Définition : ",
                "goToImplementation" => "Implémentation : ",
                "findReferences" => "1 référence : ",
                _ => "Emplacement : ",
            };
            let seg = location_seg(env, &one.path, one.line);
            result_line(ui, env, Tone::Normal, &[Seg::text(what), seg]);
            if !one.preview.is_empty() {
                result_block(ui, env, |ui, _| output_box(ui, "preview", &one.preview, OutputOpts::preview(3)));
            }
        }
        many => {
            let label = locations_label(&op, many.len());
            let list: Vec<Vec<Seg>> = many
                .iter()
                .map(|l| {
                    let mut segs = vec![location_seg(env, &l.path, l.line)];
                    if !l.preview.is_empty() {
                        segs.push(Seg::Colored(format!("  {}", truncate(l.preview.lines().next().unwrap_or_default().trim(), 140)), *TEXT_DIM));
                    }
                    segs
                })
                .collect();
            result_details(ui, env, "locations", Tone::Normal, &label, |ui, env| rows(ui, env, &list, true));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn lsp_labels() {
        assert_eq!(lsp_operation("findReferences"), "références");
        assert_eq!(lsp_operation("autre"), "autre");
        assert_eq!(symbol_kind(Some(&json!(12))), "fonction");
        assert_eq!(symbol_kind(Some(&json!("TypeParameter"))), "paramètre de type");
        assert_eq!(symbol_kind(Some(&json!("Inconnu"))), "inconnu");
        assert_eq!(symbol_kind(None), "");
        assert_eq!(location_label(r"C:\p\src\a.ts", Some(12), r"C:\p"), "src/a.ts:12");
        assert_eq!(locations_label("findReferences", 3), "3 références");
        assert_eq!(lsp_empty("hover"), "Aucune information à cet endroit");
    }

    #[test]
    fn lsp_items_from_display() {
        let b = ToolBlock {
            display: Some(json!({"operation":"findReferences","filePath":"C:\\p\\a.ts","line":3,"character":5,"server":"typescript","count":2,
                "locations":[{"path":"C:\\p\\a.ts","line":3,"character":5,"preview":"  const x = 1\n"},{"path":"C:\\p\\b.ts","line":0}]})),
            ..Default::default()
        };
        let l = items(&b, "locations");
        assert_eq!(l.len(), 2);
        assert_eq!(l[0].preview, "const x = 1");
        assert_eq!(l[1].line, None, "ligne 0 ignorée (1-based)");
        assert_eq!(lsp_badge(&b, &crate::env::test_env()).as_deref(), Some("références · typescript"));
    }
}
