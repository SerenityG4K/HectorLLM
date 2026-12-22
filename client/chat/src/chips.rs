//! Puces des fichiers joints (et non des images, montrées en miniature) : dans la saisie, avec
//! « Retirer », l'envoi en cours ou l'erreur ; dans la bulle d'un message, cliquables pour
//! télécharger le fichier rangé dans la discussion.

use egui::{CornerRadius, CursorIcon, Id, Rect, Role, Sense, Stroke, StrokeKind, Ui, WidgetInfo, pos2, vec2};
use hector_core::icons;
use hector_core::theme::*;
use hector_core::widgets::focus_ring;

use crate::model::Attachment;
use crate::paint;

/// Largeur maximale du nom et du résumé d'une puce.
const TEXT_MAX: f32 = 220.0;
const TEXT_MAX_FAILED: f32 = 320.0;
const HEIGHT: f32 = 44.0;

/// État d'une puce de la saisie.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum State<'a> {
    /// Prête : le serveur a reçu le fichier et dit ce qu'il en a tiré.
    Ready,
    /// Envoi et lecture du fichier en cours.
    Sending,
    /// Échec (message lisible), le fichier ne partira pas.
    Failed(&'a str),
}

/// Ce que l'utilisateur a fait de la puce.
#[derive(Default, Debug, PartialEq)]
pub struct Clicked {
    pub open: bool,
    pub remove: bool,
}

/// Icône d'un fichier selon le format reconnu par le serveur.
pub fn icon_for(a: &Attachment) -> &'static str {
    match a.format.as_str() {
        "pdf" | "docx" | "doc" | "odt" | "rtf" | "text" => "file-text",
        "xlsx" | "xls" | "ods" => "file-spreadsheet",
        "pptx" | "ppt" | "odp" | "odg" => "presentation",
        "code" | "ipynb" | "html" => "file-code",
        "zip" => "file-archive",
        "eml" | "msg" => "mail",
        "epub" => "book-open",
        _ if a.mime.starts_with("audio/") => "music",
        _ if a.mime.starts_with("video/") => "video",
        _ => "file",
    }
}

/// Dessine une puce. `remove` : bouton « Retirer » ; `open` : la puce se clique (téléchargement, ou
/// visionneuse pour une image ou une vidéo).
#[allow(clippy::too_many_arguments)]
pub fn show(ui: &mut Ui, salt: impl std::hash::Hash + std::fmt::Debug, icon: &str, name: &str, meta: &str, state: State<'_>, remove: bool, open: bool) -> Clicked {
    let failed = matches!(state, State::Failed(_));
    let meta = match state {
        State::Ready => meta.to_owned(),
        State::Sending => "Envoi et lecture…".to_owned(),
        State::Failed(err) => err.to_owned(),
    };
    // Une erreur a besoin de place pour se lire (elle reste entière au survol).
    let max = if failed { TEXT_MAX_FAILED } else { TEXT_MAX };
    let ng = paint::one_line(ui, name, body(13.0), TEXT, max);
    let mg = paint::one_line(ui, &meta, body(11.0), if failed { DANGER } else { TEXT_DIM }, max);
    let text_w = ng.size().x.max(mg.size().x);
    let close_w = if remove { 6.0 + 18.0 } else { 0.0 };
    let w = 10.0 + 18.0 + 9.0 + text_w + close_w + 10.0;
    let sense = if open { Sense::click() } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(vec2(w, HEIGHT), sense);
    let label = match hector_core::media::kind_of(name) {
        Some(_) if open => format!("Voir {name}"),
        _ if open => format!("Télécharger {name}"),
        _ => name.to_owned(),
    };
    resp.widget_info(|| WidgetInfo::labeled(if open { Role::Link } else { Role::ListItem }, true, &label));
    let resp = if failed { resp.on_hover_text(&meta) } else { resp.on_hover_text(name) };
    let resp = if open { resp.on_hover_cursor(CursorIcon::PointingHand) } else { resp };
    let fill = if open && resp.hovered() { BG_ELEV_2 } else { BG_ELEV };
    ui.painter().rect(rect, CornerRadius::same(10), fill, Stroke::new(1.0, if failed { DANGER } else { BORDER }), StrokeKind::Inside);
    let icon_center = pos2(rect.left() + 10.0 + 9.0, rect.center().y);
    if state == State::Sending {
        egui::Spinner::new().size(16.0).color(MUTED).paint_at(ui, Rect::from_center_size(icon_center, vec2(16.0, 16.0)));
    } else {
        icons::paint_centered(ui, icon_center, 18.0, if failed { "alert" } else { icon }, if failed { DANGER } else { TEXT_DIM });
    }
    let x = rect.left() + 10.0 + 18.0 + 9.0;
    let ny = rect.center().y - (ng.size().y + 2.0 + mg.size().y) / 2.0;
    let my = ny + ng.size().y + 2.0;
    ui.painter().galley(pos2(x, ny), ng, *TEXT);
    ui.painter().galley(pos2(x, my), mg, if failed { *DANGER } else { *TEXT_DIM });
    if open {
        focus_ring(ui, &resp, 10);
    }
    let mut out = Clicked { open: open && resp.clicked(), remove: false };
    if remove {
        let x_rect = Rect::from_center_size(pos2(rect.right() - 10.0 - 9.0, rect.center().y), vec2(18.0, 18.0));
        let x = ui.interact(x_rect, Id::unique(("file-chip-remove", salt)), Sense::click());
        let tip = format!("Retirer {name}");
        x.widget_info(|| WidgetInfo::labeled(Role::Button, true, &tip));
        let x = x.on_hover_cursor(CursorIcon::PointingHand).on_hover_text(&tip);
        if x.hovered() {
            ui.painter().circle_filled(x_rect.center(), 9.0, BG_ELEV_2);
        }
        icons::paint_centered(ui, x_rect.center(), 12.0, "x", hector_core::motion::mix(MUTED, TEXT, hector_core::motion::hover(ui.ctx(), x.id, x.hovered())));
        focus_ring(ui, &x, 9);
        out.remove = x.clicked();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icons_follow_the_format_and_exist() {
        let a = |format: &str, mime: &str| Attachment { format: format.into(), mime: mime.into(), kind: "file".into(), ..Default::default() };
        assert_eq!(icon_for(&a("xls", "")), "file-spreadsheet");
        assert_eq!(icon_for(&a("pptx", "")), "presentation");
        assert_eq!(icon_for(&a("code", "text/plain")), "file-code");
        assert_eq!(icon_for(&a("binary", "audio/mp3")), "music");
        assert_eq!(icon_for(&a("binary", "application/octet-stream")), "file");
        for format in ["pdf", "xlsx", "odp", "code", "zip", "eml", "epub", "binary"] {
            let name = icon_for(&a(format, "video/mp4"));
            assert!(icons::names().any(|n| n == name), "{name}");
        }
    }
}
