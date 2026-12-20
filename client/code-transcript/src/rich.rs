//! Texte enrichi des lignes de résultat : segments colorés, code en ligne, bilan
//! « +N −M », liens de chemins (ouvrir / montrer) et d'adresses web. Le texte reste
//! sélectionnable et passe à la ligne ; chaque lien est un nœud cliquable et
//! accessible (rôle lien), atteignable au clavier.

use std::ops::Range;
use std::sync::Arc;

use egui::epaint::text::CharIndex;
use egui::text::{LayoutJob, TextFormat};
use egui::{Color32, CursorIcon, FontFamily, FontId, Galley, Label, Rect, Response, Role, Sense, Stroke, Ui, WidgetInfo};
use hector_code_model::format::PathAction;
use hector_core::theme::*;

use hector_core::theme::mono;

/// Lien vers un fichier ou un dossier (`PathLink`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PathLink {
    /// Texte affiché (chemin relatif, nom…).
    pub text: String,
    /// Chemin absolu.
    pub abs: String,
    pub action: PathAction,
    pub line: Option<u32>,
}

impl PathLink {
    /// Infobulle (`title` du composant React).
    pub fn tip(&self) -> String {
        match self.action {
            PathAction::Reveal => format!("Afficher dans l’explorateur : {}", self.abs),
            PathAction::Open => format!("Ouvrir {}", self.abs),
        }
    }
}

/// Segment d'un texte enrichi.
#[derive(Clone, Debug)]
pub(crate) enum Seg {
    Text(String),
    Colored(String, Color32),
    /// Code en ligne (`.ct-inline-code`).
    Code(String),
    /// Bilan « +N −M » (`DiffStat`).
    Stat { added: i64, removed: i64 },
    /// Chemin cliquable.
    Path(PathLink),
    /// Adresse web (`.ct-link`), ouverte dans le navigateur de l'utilisateur.
    Url { text: String, href: String },
    /// Adresse d'une page du navigateur intégré : ouverte dans un nouvel onglet du panneau
    /// (`TranscriptAction::OpenUrl`, remontée par [`show_hits`]).
    Browse { text: String, href: String },
}

/// Lien cliqué dans un texte enrichi.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Hit {
    Path(PathLink),
    /// Adresse à ouvrir dans le panneau du navigateur.
    Browse(String),
}

impl Seg {
    pub fn text(s: impl Into<String>) -> Seg {
        Seg::Text(s.into())
    }
}

/// Apparence d'un texte enrichi.
#[derive(Clone, Copy, Debug)]
pub(crate) struct RichStyle {
    pub size: f32,
    pub color: Color32,
    pub line_height: f32,
    pub italic: bool,
    /// Texte de base en police mono (listes de fichiers).
    pub mono: bool,
}

impl RichStyle {
    pub fn new(size: f32, color: impl Into<Color32>, line_height: f32) -> Self {
        let color: Color32 = color.into();
        RichStyle { size, color, line_height, italic: false, mono: false }
    }

    pub fn mono(mut self) -> Self {
        self.mono = true;
        self
    }
}

enum Target {
    Path(PathLink),
    Url(String),
    Browse(String),
}

struct LinkRange {
    chars: Range<usize>,
    target: Target,
    label: String,
}

fn fmt(font: FontId, color: impl Into<Color32>, line_height: f32, italic: bool) -> TextFormat {
    let color: Color32 = color.into();
    let mut f = TextFormat::simple(font, color);
    f.line_height = Some(line_height);
    f.italics = italic;
    f
}

/// Affiche le texte ; renvoie la réponse du texte et le chemin cliqué éventuel
/// (les adresses web s'ouvrent directement dans le navigateur ; les adresses du
/// navigateur intégré ne sont remontées que par [`show_hits`]).
pub(crate) fn show(ui: &mut Ui, segs: &[Seg], st: RichStyle) -> (Response, Option<PathLink>) {
    let (resp, hit) = show_hits(ui, segs, st);
    let path = match hit {
        Some(Hit::Path(p)) => Some(p),
        _ => None,
    };
    (resp, path)
}

/// Comme [`show`], en remontant aussi les adresses du navigateur intégré.
pub(crate) fn show_hits(ui: &mut Ui, segs: &[Seg], st: RichStyle) -> (Response, Option<Hit>) {
    let hover_id = ui.auto_id_with("ct-rich-hover");
    let hovered: Option<usize> = ui.data(|d| d.get_temp(hover_id));
    let width = ui.available_width().max(24.0);
    let mut job = LayoutJob::default();
    job.wrap.max_width = width;
    let mut links: Vec<LinkRange> = Vec::new();
    let mut chars = 0usize;
    let base = if st.mono { mono(st.size) } else { FontId::new(st.size, FontFamily::Proportional) };
    let mut push = |job: &mut LayoutJob, text: &str, f: TextFormat| {
        job.append(text, 0.0, f);
        let n = text.chars().count();
        chars += n;
        chars - n..chars
    };
    for seg in segs {
        match seg {
            Seg::Text(t) => {
                push(&mut job, t, fmt(base.clone(), st.color, st.line_height, st.italic));
            }
            Seg::Colored(t, c) => {
                push(&mut job, t, fmt(base.clone(), *c, st.line_height, st.italic));
            }
            Seg::Code(t) => {
                let mut f = fmt(mono(12.0), st.color, st.line_height, false);
                f.background = *BG_ELEV_2;
                push(&mut job, &format!("\u{2009}{t}\u{2009}"), f);
            }
            Seg::Stat { added, removed } => {
                push(&mut job, &format!("+{added}"), fmt(mono(12.0), ADD_TEXT, st.line_height, false));
                push(&mut job, " ", fmt(mono(12.0), st.color, st.line_height, false));
                push(&mut job, &format!("−{removed}"), fmt(mono(12.0), DEL_TEXT, st.line_height, false));
            }
            Seg::Path(link) => {
                let i = links.len();
                let on = hovered == Some(i);
                let mut f = fmt(base.clone(), if on { *WAIT_TEXT } else { st.color }, st.line_height, st.italic);
                if on {
                    f.underline = Stroke::new(1.0, ACCENT_HOVER);
                }
                let r = push(&mut job, &link.text, f);
                links.push(LinkRange { chars: r, target: Target::Path(link.clone()), label: link.text.clone() });
            }
            Seg::Url { text, href } | Seg::Browse { text, href } => {
                let i = links.len();
                let on = hovered == Some(i);
                let mut f = fmt(base.clone(), if on { WAIT_TEXT } else { TEXT }, st.line_height, st.italic);
                f.underline = Stroke::new(1.0, ACCENT);
                let r = push(&mut job, text, f);
                let target = if matches!(seg, Seg::Browse { .. }) { Target::Browse(href.clone()) } else { Target::Url(href.clone()) };
                links.push(LinkRange { chars: r, target, label: text.clone() });
            }
        }
    }
    let galley: Arc<Galley> = ui.fonts_mut(|f| f.layout_job(job));
    let resp = ui.add(Label::new(galley.clone()).selectable(true));
    let mut clicked = None;
    let mut now_hovered = None;
    for (i, link) in links.iter().enumerate() {
        for (k, r) in range_rects(&galley, &link.chars).into_iter().enumerate() {
            let rect = r.translate(resp.rect.min.to_vec2());
            let lr = ui.interact(rect, hover_id.with((i, k)), Sense::click());
            if k == 0 {
                let label = link.label.clone();
                lr.widget_info(|| WidgetInfo::labeled(Role::Link, true, &label));
            }
            let lr = lr.on_hover_cursor(CursorIcon::PointingHand);
            let tip = match &link.target {
                Target::Path(p) => p.tip(),
                Target::Url(h) => h.clone(),
                Target::Browse(h) => format!("Ouvrir dans le navigateur intégré : {h}"),
            };
            let lr = lr.on_hover_text(tip);
            if lr.hovered() {
                now_hovered = Some(i);
            }
            hector_core::widgets::focus_ring(ui, &lr, 3);
            if lr.clicked() {
                match &link.target {
                    Target::Path(p) => clicked = Some(Hit::Path(p.clone())),
                    Target::Url(h) => ui.ctx().open_url(egui::OpenUrl::new_tab(h)),
                    Target::Browse(h) => clicked = Some(Hit::Browse(h.clone())),
                }
            }
        }
    }
    if now_hovered != hovered {
        ui.data_mut(|d| d.insert_temp(hover_id, now_hovered));
        ui.ctx().request_repaint();
    }
    (resp, clicked)
}

/// Rectangles (relatifs au texte) couverts par une plage de caractères.
pub(crate) fn range_rects(galley: &Galley, range: &Range<usize>) -> Vec<Rect> {
    let mut out = Vec::new();
    let mut start = 0usize;
    for row in &galley.rows {
        let n = row.char_count_excluding_newline().0;
        let (a, b) = (range.start.max(start), range.end.min(start + n));
        if a < b {
            let x0 = row.pos.x + row.x_offset(CharIndex(a - start));
            let x1 = row.pos.x + row.x_offset(CharIndex(b - start));
            out.push(Rect::from_x_y_ranges(x0..=x1, row.min_y()..=row.max_y()));
        }
        start += row.char_count_including_newline().0;
    }
    out
}
