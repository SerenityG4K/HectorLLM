//! Ce que l'agent remet à l'utilisateur : SendUserFile (vignettes des images et des vidéos,
//! ouvertes dans la visionneuse ; cartes de fichiers avec « Ouvrir » et « Afficher dans
//! l’explorateur ») et ReportFindings (constats d'une
//! revue, par gravité, chacun repliable sur son scénario d'échec).

use egui::text::{LayoutJob, TextFormat};
use egui::{Align, CursorIcon, FontId, Frame, Label, Layout, Margin, Rect, RichText, Role, Sense, Stroke, Ui, UiBuilder, Vec2, WidgetInfo, pos2, vec2};
use hector_code_model::ToolBlock;
use hector_code_model::format::{PathAction, as_text, path_action, plural, rel_path, resolve_path, truncate};
use hector_core::icons;
use hector_core::markdown::MdStyle;
use hector_core::media::Item;
use hector_core::theme::*;
use hector_core::widgets::focus_ring;
use serde_json::Value;

use super::*;
use crate::TranscriptAction;
use crate::common::*;
use crate::env::Env;
use crate::rich::{Seg, range_rects};
use crate::style::*;
use crate::tool::{Arg, GENERIC, Renderer, Status};

pub(crate) fn renderer(name: &str) -> Option<&'static Renderer> {
    Some(match name {
        "SendUserFile" => &SEND_FILE,
        "ReportFindings" => &FINDINGS,
        _ => return None,
    })
}

const SEND_FILE: Renderer = Renderer { arg: Some(files_arg), title: Some(caption_title), result: files_result, ..GENERIC };
const FINDINGS: Renderer = Renderer { arg: None, result: findings_result, ..GENERIC };

// --- SendUserFile -------------------------------------------------------------

/// Fichier remis à l'utilisateur.
#[derive(Clone, Debug, PartialEq, Default)]
pub(crate) struct SharedFile {
    pub path: String,
    pub name: String,
    pub size: Option<u64>,
    pub is_dir: bool,
    pub exists: bool,
}

/// Fichiers remis (`display.files`, sinon les chemins de l'entrée, existence inconnue).
pub(crate) fn files_of(b: &ToolBlock) -> Vec<SharedFile> {
    let base = |p: &str| p.trim_end_matches(['\\', '/']).rsplit(['\\', '/']).next().unwrap_or(p).to_owned();
    if let Some(a) = dget(b, "files").and_then(Value::as_array) {
        return a
            .iter()
            .filter_map(|f| match f {
                Value::String(p) => Some(SharedFile { path: p.clone(), name: base(p), exists: true, ..Default::default() }),
                Value::Object(o) => {
                    let path = o.get("path").map(as_text).unwrap_or_default();
                    let name = o.get("name").map(as_text).filter(|n| !n.is_empty()).unwrap_or_else(|| base(&path));
                    Some(SharedFile {
                        size: finite(o.get("size")).filter(|s| *s >= 0.0).map(|s| s as u64),
                        is_dir: truthy(o.get("isDir")),
                        exists: o.get("exists").and_then(Value::as_bool) != Some(false),
                        path,
                        name,
                    })
                }
                _ => None,
            })
            .filter(|f| !f.path.is_empty())
            .collect();
    }
    let paths: Vec<String> = match hector_code_model::format::pick(&b.input, &["files", "paths", "file_paths", "path", "file_path", "file"]) {
        Some(Value::Array(a)) => a.iter().map(as_text).collect(),
        Some(v) => vec![as_text(v)],
        None => Vec::new(),
    };
    paths.into_iter().filter(|p| !p.trim().is_empty()).map(|p| SharedFile { name: base(&p), path: p, exists: true, ..Default::default() }).collect()
}

fn files_arg(b: &ToolBlock, _: &Env<'_>) -> Option<Arg> {
    let files = files_of(b);
    match files.as_slice() {
        [] => None,
        [one] => Some(Arg::Text(truncate(&one.name, 100))),
        many => Some(Arg::Text(plural(many.len() as i64, "fichier", "fichiers"))),
    }
}

fn caption(b: &ToolBlock) -> Option<String> {
    dstr(b, "caption").map(str::to_owned).or_else(|| pick_text(&b.input, &["caption", "message", "description"])).map(|c| c.trim().to_owned()).filter(|c| !c.is_empty())
}

fn caption_title(b: &ToolBlock, _: &Env<'_>) -> Option<String> {
    caption(b)
}

/// Détail sous le nom : taille et chemin relatif.
pub(crate) fn file_detail(f: &SharedFile, root: &str) -> String {
    let rel = rel_path(&resolve_path(&f.path, root), root);
    let what = if !f.exists {
        "Introuvable".to_owned()
    } else if f.is_dir {
        "Dossier".to_owned()
    } else {
        f.size.map(hector_core::util::format_bytes).unwrap_or_default()
    };
    [what, rel].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ")
}

fn file_card(ui: &mut Ui, env: &mut Env<'_>, f: &SharedFile, key: usize) {
    let abs = resolve_path(&f.path, env.root);
    // Un fichier exécutable par Windows (.js, .bat…) n'est jamais « ouvert » : seulement montré.
    let action = path_action(&abs, true, true);
    let can_open = !env.compact && f.exists && action == Some(PathAction::Open);
    // Tout chemin absolu peut être montré dans l'explorateur.
    let can_reveal = !env.compact && f.exists && action.is_some();
    let w = ui.available_width();
    let id = ui.make_persistent_id(("ct-file-card", key, &f.path));
    Frame::new().fill(*BG_ELEV).stroke(Stroke::new(1.0, BORDER)).corner_radius(RADIUS_SM).inner_margin(Margin::symmetric(10, 7)).show(ui, |ui| {
        let inner_w = w - 22.0;
        ui.set_width(inner_w);
        let top = ui.cursor().min;
        // Boutons à droite (largeur mesurée).
        let label_w = |t: &str| ui.fonts_mut(|fo| fo.layout_no_wrap(t.to_owned(), FontId::proportional(SMALL), *TEXT_DIM).size().x) + 6.0 + 14.0 + 5.0 + 6.0;
        let open_label = "Ouvrir";
        let reveal_label = "Afficher dans l’explorateur";
        let buttons_w = if can_open { label_w(open_label) + 4.0 } else { 0.0 } + if can_reveal { label_w(reveal_label) } else { 0.0 };
        let text_left = 16.0 + 10.0;
        let text_w = (inner_w - text_left - buttons_w - 8.0).max(80.0);
        let text_rect = Rect::from_min_size(top + vec2(text_left, 0.0), vec2(text_w, f32::INFINITY));
        let mut text_ui = ui.new_child(UiBuilder::new().max_rect(text_rect).layout(Layout::top_down(Align::Min)));
        text_ui.spacing_mut().item_spacing = vec2(0.0, 1.0);
        let name_color = if f.exists { TEXT } else { TEXT_DIM };
        let name = text_ui.add(Label::new(RichText::new(&f.name).font(strong(HEAD)).color(name_color)).truncate());
        let detail = file_detail(f, env.root);
        let detail_color = if f.exists { TEXT_DIM } else { DANGER_TEXT };
        text_ui.add(Label::new(RichText::new(&detail).size(SMALL).color(detail_color)).truncate());
        let a11y = format!("{} ({detail})", f.name);
        name.widget_info(|| WidgetInfo::labeled(Role::Label, true, &a11y));
        let h = (text_ui.min_rect().height()).max(24.0);
        icons::paint(ui, Rect::from_center_size(pos2(top.x + 8.0, top.y + h / 2.0), Vec2::splat(16.0)), if f.is_dir { "folder" } else { "file-code" }, if f.exists { TEXT_DIM } else { MUTED });
        let btn_rect = Rect::from_min_size(pos2(top.x + inner_w - buttons_w, top.y + (h - 24.0) / 2.0), vec2(buttons_w, 24.0));
        let mut btn_ui = ui.new_child(UiBuilder::new().max_rect(btn_rect).layout(Layout::left_to_right(Align::Center)));
        btn_ui.spacing_mut().item_spacing = vec2(4.0, 0.0);
        if can_open {
            let tip = format!("Ouvrir {abs}");
            if action_button_named(&mut btn_ui, id.with("open"), "external-link", Some(open_label), &tip, &format!("Ouvrir {}", f.name), true, true).clicked() {
                env.actions.push(TranscriptAction::OpenPath { path: abs.clone(), line: None });
            }
        }
        if can_reveal {
            let tip = format!("Afficher dans l’explorateur : {abs}");
            if action_button_named(&mut btn_ui, id.with("reveal"), "folder-open", Some(reveal_label), &tip, &format!("Afficher {} dans l’explorateur", f.name), true, true).clicked() {
                env.actions.push(TranscriptAction::RevealPath { path: abs.clone() });
            }
        }
        ui.allocate_rect(Rect::from_min_size(top, vec2(inner_w, h)), Sense::hover());
    });
}

/// Images et vidéos remises, avec leur rang parmi les fichiers.
pub(crate) fn media_of(files: &[SharedFile], root: &str) -> Vec<(usize, Item)> {
    files.iter().enumerate().filter(|(_, f)| f.exists && !f.is_dir).filter_map(|(i, f)| Some((i, Item::file(resolve_path(&f.path, root), f.size)?))).collect()
}

fn files_result(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock, _: Status<'_>) {
    let files = files_of(b);
    let missing = files.iter().filter(|f| !f.exists).count();
    let mut head = match files.len() {
        0 => "Aucun fichier remis".to_owned(),
        n => format!("{} remis", plural(n as i64, "fichier", "fichiers")),
    };
    if missing > 0 {
        head.push_str(&format!(" · {}", plural(missing as i64, "introuvable", "introuvables")));
    }
    let tone = if files.is_empty() { Tone::Muted } else { Tone::Normal };
    match caption(b) {
        Some(c) => result_line(ui, env, tone, &[Seg::Text(format!("{head} : {}", truncate(&c, 400)))]),
        None => result_line(ui, env, tone, &[Seg::Text(head)]),
    }
    if files.is_empty() {
        return;
    }
    let media = media_of(&files, env.root);
    // Une image ou une vidéo seule garde sa carte (ouvrir, montrer) ; un groupe se contente
    // de la grille, dont chaque vignette porte son nom.
    let grid = media.len() > 1;
    result_block(ui, env, |ui, env| {
        stack(ui, 6.0, |ui| {
            if !media.is_empty() {
                let items: Vec<Item> = media.iter().map(|(_, m)| m.clone()).collect();
                hector_core::media::gallery(ui, ("ct-files", &b.id), &items, false);
            }
            for (i, f) in files.iter().enumerate() {
                if !(grid && media.iter().any(|(k, _)| *k == i)) {
                    file_card(ui, env, f, i);
                }
            }
        });
    });
}

// --- ReportFindings -------------------------------------------------------------

/// Gravité d'un constat, dans l'ordre d'affichage.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Severity {
    Important,
    /// Gravité inconnue.
    Normal,
    PreExisting,
    Nit,
}

impl Severity {
    /// Gravité absente = « important » (convention de ReportFindings).
    pub(crate) fn parse(s: &str) -> Severity {
        match s.trim().to_lowercase().replace(['-', ' '], "_").as_str() {
            "" | "important" | "high" | "critical" | "major" | "bug" => Severity::Important,
            "pre_existing" | "preexisting" => Severity::PreExisting,
            "nit" | "minor" | "low" | "nitpick" => Severity::Nit,
            _ => Severity::Normal,
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Severity::Important => "Important",
            Severity::Normal => "Constat",
            Severity::PreExisting => "Préexistant",
            Severity::Nit => "Mineur",
        }
    }
}

/// Constat d'une revue.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Finding {
    pub file: String,
    pub line: Option<u32>,
    pub summary: String,
    pub short_summary: String,
    pub failure_scenario: String,
    pub severity: Severity,
    pub category: String,
    pub verdict: String,
}

/// Constats (`display.findings`, sinon l'entrée), triés par gravité (ordre stable).
pub(crate) fn findings_of(b: &ToolBlock) -> Vec<Finding> {
    let list = dget(b, "findings").filter(|v| v.is_array()).or_else(|| hector_code_model::format::pick(&b.input, &["findings"]));
    let Some(Value::Array(a)) = list else { return Vec::new() };
    let mut out: Vec<Finding> = a
        .iter()
        .filter_map(Value::as_object)
        .map(|o| {
            let s = |k: &str| o.get(k).map(as_text).unwrap_or_default().trim().to_owned();
            Finding {
                file: s("file"),
                line: num(o.get("line")).filter(|l| *l >= 1.0).map(|l| l as u32),
                summary: s("summary"),
                short_summary: s("short_summary"),
                failure_scenario: s("failure_scenario"),
                severity: Severity::parse(&s("severity")),
                category: s("category"),
                verdict: s("verdict"),
            }
        })
        .filter(|f| !f.summary.is_empty() || !f.short_summary.is_empty())
        .collect();
    out.sort_by_key(|f| f.severity);
    out
}

/// « 3 constats · 1 important · 2 mineurs » ; « 2 constats mineurs » si tous ont la
/// même gravité.
pub(crate) fn findings_summary(list: &[Finding]) -> String {
    if list.is_empty() {
        return "Aucun problème relevé".into();
    }
    let n = list.len() as i64;
    let count = |sev: Severity| list.iter().filter(|f| f.severity == sev).count() as i64;
    let words = [(Severity::Important, "important", "importants"), (Severity::PreExisting, "préexistant", "préexistants"), (Severity::Nit, "mineur", "mineurs")];
    if let Some((_, one, many)) = words.iter().find(|(s, _, _)| count(*s) == n) {
        return format!("{} {}", plural(n, "constat", "constats"), if n < 2 { one } else { many });
    }
    let parts: Vec<String> = words.iter().filter(|(s, _, _)| count(*s) > 0).map(|(s, one, many)| plural(count(*s), one, many)).collect();
    let mut s = plural(n, "constat", "constats");
    if !parts.is_empty() {
        s.push_str(&format!(" · {}", parts.join(" · ")));
    }
    s
}

/// Constat repliable : puce de gravité, résumé, emplacement cliquable.
fn finding_row(ui: &mut Ui, env: &mut Env<'_>, f: &Finding, key: usize) {
    let id = ui.make_persistent_id(("ct-finding", key));
    let mut open = ui.data(|d| d.get_temp::<bool>(id)).unwrap_or(false);
    let (color, size, dot, hollow) = match f.severity {
        Severity::Important => (DANGER_TEXT, RESULT, DANGER, false),
        Severity::Normal => (TEXT, RESULT, TEXT_DIM, false),
        Severity::PreExisting => (TEXT_DIM, RESULT, MUTED, false),
        Severity::Nit => (TEXT_DIM, NOTE, MUTED, true),
    };
    let head = if f.short_summary.is_empty() { f.summary.clone() } else { f.short_summary.clone() };
    let loc = (!f.file.is_empty()).then(|| {
        let rel = rel_path(&resolve_path(&f.file, env.root), env.root);
        match f.line {
            Some(l) => format!("{rel}:{l}"),
            None => rel,
        }
    });
    let link = loc.as_ref().and_then(|l| env.link(&f.file, Some(l), f.line));
    let text_left = 34.0;
    let avail = ui.available_width();
    let mut job = LayoutJob::default();
    job.wrap.max_width = (avail - text_left).max(40.0);
    let fmt = |font: FontId, c| {
        let mut t = TextFormat::simple(font, c);
        t.line_height = Some(LINE);
        t
    };
    job.append(&head, 0.0, fmt(FontId::proportional(size), *color));
    let mut loc_range = None;
    if let Some(l) = &loc {
        job.append("  ", 0.0, fmt(FontId::proportional(size), *color));
        let start = head.chars().count() + 2;
        job.append(l, 0.0, fmt(mono(SMALL), *TEXT_DIM));
        loc_range = Some(start..start + l.chars().count());
    }
    let galley = ui.fonts_mut(|fo| fo.layout_job(job));
    let (rect, _) = ui.allocate_exact_size(vec2(avail, galley.size().y.max(LINE)), Sense::hover());
    let has_details = !f.failure_scenario.is_empty() || !f.short_summary.is_empty() || !f.category.is_empty() || !f.verdict.is_empty();
    // Bascule : toute la rangée ; le lien (déclaré après) a la priorité sur sa zone.
    let toggle = ui.interact(rect, id.with("toggle"), if has_details { Sense::click() } else { Sense::hover() });
    let a11y = format!("{} : {head}", f.severity.label());
    if has_details {
        toggle.widget_info(|| WidgetInfo::selected(Role::Button, true, open, &a11y));
    } else {
        toggle.widget_info(|| WidgetInfo::labeled(Role::Label, true, &a11y));
    }
    let text_pos = rect.min + vec2(text_left, 0.0);
    let mut link_hovered = false;
    let mut link_clicked = false;
    if let (Some(range), Some(l)) = (&loc_range, &link) {
        for (k, r) in range_rects(&galley, range).into_iter().enumerate() {
            let lr = ui.interact(r.translate(text_pos.to_vec2()), id.with(("link", k)), Sense::click());
            if k == 0 {
                let t = l.text.clone();
                lr.widget_info(|| WidgetInfo::labeled(Role::Link, true, &t));
            }
            let lr = lr.on_hover_cursor(CursorIcon::PointingHand).on_hover_text(l.tip());
            focus_ring(ui, &lr, 3);
            link_hovered |= lr.hovered();
            link_clicked |= lr.clicked();
        }
    }
    let toggle = if has_details { toggle.on_hover_cursor(CursorIcon::PointingHand) } else { toggle };
    if link_clicked {
        if let Some(l) = link.clone() {
            env.emit(l);
        }
    } else if has_details && toggle.clicked() {
        open = !open;
        ui.data_mut(|d| d.insert_temp(id, open));
    }
    if has_details && toggle.hovered() && !link_hovered {
        ui.painter().rect_filled(rect.expand2(vec2(4.0, 1.0)), egui::CornerRadius::same(RADIUS_XS), BG_ELEV_2);
    }
    ui.painter().galley(text_pos, galley.clone(), *color);
    if link_hovered {
        if let Some(range) = &loc_range {
            for r in range_rects(&galley, range) {
                let r = r.translate(text_pos.to_vec2());
                ui.painter().hline(r.x_range(), r.bottom() - 2.0, Stroke::new(1.0, ACCENT_HOVER));
            }
        }
    }
    if has_details {
        icons::chevron(ui, toggle.id, pos2(rect.left() + 7.0, rect.top() + LINE / 2.0), 13.0, open, false, MUTED);
        focus_ring(ui, &toggle, RADIUS_XS);
    }
    let c = pos2(rect.left() + 23.0, rect.top() + LINE / 2.0);
    if hollow {
        ui.painter().circle_stroke(c, 3.25, Stroke::new(1.5, dot));
    } else {
        ui.painter().circle_filled(c, 3.5, dot);
    }
    if open && has_details {
        ui.add_space(2.0);
        indented(ui, text_left, |ui| {
            stack(ui, 4.0, |ui| {
                if !f.short_summary.is_empty() && f.short_summary != f.summary && !f.summary.is_empty() {
                    ui.add(Label::new(RichText::new(&f.summary).size(RESULT).color(TEXT).line_height(Some((RESULT * 1.5).round()))).wrap().selectable(true));
                }
                if !f.failure_scenario.is_empty() {
                    crate::message::code_markdown(ui, env, &f.failure_scenario, &MdStyle { size: RESULT, color: *TEXT_DIM, line_height: 1.55, block_gap: 6.0, code_size: 12.0 });
                }
                let mut meta = Vec::new();
                if !f.category.is_empty() {
                    meta.push(format!("Catégorie : {}", f.category));
                }
                if !f.verdict.is_empty() {
                    meta.push(format!("Verdict : {}", f.verdict));
                }
                if !meta.is_empty() {
                    ui.label(RichText::new(meta.join(" · ")).size(SMALL).color(MUTED));
                }
            });
        });
        ui.add_space(4.0);
    }
}

fn findings_result(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock, _: Status<'_>) {
    let list = findings_of(b);
    let tone = if list.iter().any(|f| f.severity == Severity::Important) {
        Tone::Danger
    } else if list.is_empty() {
        Tone::Ok
    } else {
        Tone::Normal
    };
    result_line(ui, env, tone, &[Seg::Text(findings_summary(&list))]);
    if list.is_empty() {
        return;
    }
    result_block(ui, env, |ui, env| {
        stack(ui, 4.0, |ui| {
            for (i, f) in list.iter().enumerate() {
                finding_row(ui, env, f, i);
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn shared_files() {
        let b = ToolBlock {
            display: Some(json!({"files":[
                {"path":"C:\\p\\docs\\rapport.md","name":"rapport.md","size":12_700,"isDir":false,"exists":true},
                {"path":"C:\\p\\dist","name":"dist","size":null,"isDir":true,"exists":true},
                {"path":"C:\\p\\absent.txt","exists":false}
            ],"caption":"Le rapport"})),
            ..Default::default()
        };
        let f = files_of(&b);
        assert_eq!(f.len(), 3);
        assert_eq!(f[2].name, "absent.txt");
        assert_eq!(file_detail(&f[0], "C:\\p"), "12,4 Ko · docs/rapport.md");
        assert_eq!(file_detail(&f[1], "C:\\p"), "Dossier · dist");
        assert_eq!(file_detail(&f[2], "C:\\p"), "Introuvable · absent.txt");
        let b = ToolBlock { input: json!({"files":["a/b.txt"]}), ..Default::default() };
        assert_eq!(files_of(&b)[0].name, "b.txt");
    }

    #[test]
    fn media_among_shared_files() {
        let f = |path: &str, is_dir, exists| SharedFile { path: path.into(), name: path.into(), size: Some(9), is_dir, exists };
        let files = [f("C:\\p\\rapport.md", false, true), f("rendu\\scene.png", false, true), f("C:\\p\\clip.mp4", false, true), f("C:\\p\\images.png", true, true), f("C:\\p\\absente.png", false, false)];
        let m = media_of(&files, "C:\\p");
        assert_eq!(m.iter().map(|(i, m)| (*i, m.name.as_str())).collect::<Vec<_>>(), [(1, "scene.png"), (2, "clip.mp4")]);
        assert!(m[0].1.path().is_some_and(|p| p.is_absolute()));
    }

    #[test]
    fn findings_sorted_and_summed() {
        let b = ToolBlock {
            display: Some(json!({"findings":[
                {"file":"a.js","line":3,"summary":"Détail de style","failure_scenario":"","severity":"nit"},
                {"file":"b.js","line":"12","summary":"Jeton jamais expiré","failure_scenario":"Un jeton volé reste valide","severity":"important","category":"sécurité"},
                {"file":"c.js","summary":"Ancien bug","severity":"pre_existing"},
                {"file":"d.js","summary":""}
            ]})),
            ..Default::default()
        };
        let f = findings_of(&b);
        assert_eq!(f.len(), 3);
        assert_eq!(f[0].summary, "Jeton jamais expiré");
        assert_eq!(f[0].line, Some(12));
        assert_eq!(f[2].severity, Severity::Nit);
        assert_eq!(findings_summary(&f), "3 constats · 1 important · 1 préexistant · 1 mineur");
        assert_eq!(findings_summary(&[]), "Aucun problème relevé");
        let nits = vec![f[2].clone(), f[2].clone()];
        assert_eq!(findings_summary(&nits), "2 constats mineurs");
        assert_eq!(Severity::parse("Pre-existing"), Severity::PreExisting);
        assert_eq!(Severity::parse(""), Severity::Important, "gravité absente = important");
        assert_eq!(Severity::parse("autre"), Severity::Normal);
    }
}
