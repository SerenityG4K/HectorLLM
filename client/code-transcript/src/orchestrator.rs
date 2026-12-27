//! Messages d'un orchestrateur : agent extérieur (Claude Code, Codex…) qui pilote la
//! session par MCP (`kind: orchestrator`, nom de l'agent dans `author`). Ils jouent le
//! rôle d'une demande de l'utilisateur, mais ne doivent pas s'y confondre : bulle teintée
//! d'accent et bordée, en-tête « Claude Code · orchestrateur » avec une icône de robot,
//! texte en Markdown (un agent écrit volontiers des listes et du `code`). « Copier » et
//! « Revenir ici » restent proposés au survol, comme pour une demande.

use egui::text::{LayoutJob, TextFormat, TextWrapping};
use egui::{Align, FontId, Frame, Layout, Margin, Rect, RichText, Role, Sense, Stroke, Ui, UiBuilder, WidgetInfo, pos2, vec2};
use hector_code_model::Message;
use hector_core::icons;
use hector_core::markdown::MdStyle;
use hector_core::theme::*;

use crate::common::action_button;
use crate::env::Env;
use crate::message::{code_markdown, copy_action, full_date_time, user_images, user_texts};
use crate::style::*;

/// Nom affiché quand l'orchestrateur ne s'est pas présenté.
pub(crate) const DEFAULT_AUTHOR: &str = "Orchestrateur";
/// Opacité du voile d'accent de la bulle (contraste vérifié dans les tests).
const VEIL: f32 = 0.14;
/// Opacité de sa bordure.
const EDGE: f32 = 0.55;
/// Hauteur de la ligne d'en-tête.
const HEAD_H: f32 = 22.0;

/// Auteur d'un message de l'orchestrateur (« Orchestrateur » s'il est absent ou vide).
pub(crate) fn author(m: &Message) -> &str {
    m.author.as_deref().map(str::trim).filter(|a| !a.is_empty()).unwrap_or(DEFAULT_AUTHOR)
}

/// En-tête de la bulle : (auteur, rôle affiché à sa suite). Le rôle est omis quand
/// l'auteur s'appelle déjà « Orchestrateur » (pas de « Orchestrateur · orchestrateur »).
pub(crate) fn header(m: &Message) -> (&str, Option<&'static str>) {
    let a = author(m);
    (a, (!a.eq_ignore_ascii_case(DEFAULT_AUTHOR)).then_some("orchestrateur"))
}

/// Libellé accessible de l'en-tête (« Claude Code · orchestrateur »).
pub(crate) fn header_label(m: &Message) -> String {
    match header(m) {
        (a, Some(role)) => format!("{a} · {role}"),
        (a, None) => a.to_owned(),
    }
}

/// Style du texte de la bulle : celui de la transcription, couleur du texte sur voile.
fn bubble_md() -> MdStyle {
    MdStyle { color: *ON_ACCENT_SOFT, ..crate::message::transcript_md() }
}

pub(crate) fn orchestrator_message(ui: &mut Ui, env: &mut Env<'_>, m: &Message, running: bool) {
    let (name, role) = header(m);
    let label = header_label(m);
    let (text, copy) = user_texts(m);
    let can_rewind = !m.optimistic && !m.id.is_empty() && !env.compact;
    let base = ui.make_persistent_id(("ct-orchestrator", &m.id));
    let frame = Frame::new()
        .fill(ACCENT.gamma_multiply(VEIL))
        .stroke(Stroke::new(1.0, ACCENT.gamma_multiply(EDGE)))
        .corner_radius(RADIUS_SM)
        .inner_margin(Margin { left: 6, right: 10, top: 7, bottom: 9 })
        .outer_margin(Margin { left: -6, right: 0, top: 0, bottom: 0 });
    let resp = frame.show(ui, |ui| {
        let w = ui.available_width();
        let top = ui.cursor().min;
        // Actions (droite de l'en-tête) : largeur fixe.
        let rewind_w = ui.fonts_mut(|f| f.layout_no_wrap("Revenir ici".into(), FontId::proportional(SMALL), *TEXT_DIM).size().x) + 6.0 + 14.0 + 5.0 + 6.0;
        let actions_w = if env.compact { 0.0 } else { 8.0 + 26.0 + if can_rewind { 2.0 + rewind_w } else { 0.0 } };

        // En-tête : robot, auteur (tronqué s'il le faut), rôle.
        let role_g = role.map(|r| ui.fonts_mut(|f| f.layout_no_wrap(format!(" · {r}"), FontId::proportional(NOTE), *TEXT_DIM)));
        let role_w = role_g.as_ref().map_or(0.0, |g| g.size().x);
        let name_max = (w - COL - 4.0 - actions_w - role_w).max(40.0);
        let name_g = ui.fonts_mut(|f| {
            let mut job = LayoutJob::single_section(name.to_owned(), TextFormat::simple(strong(13.5), *ON_ACCENT_SOFT));
            job.wrap = TextWrapping::truncate_at_width(name_max);
            f.layout_job(job)
        });
        let head = Rect::from_min_size(pos2(top.x + COL + 4.0, top.y), vec2(name_g.size().x + role_w, HEAD_H));
        let hr = ui.interact(head, base.with("head"), Sense::hover());
        hr.widget_info(|| WidgetInfo::labeled(Role::Label, true, &label));
        if name_g.elided {
            hr.on_hover_text(name);
        }
        icons::paint_centered(ui, pos2(top.x + COL / 2.0, top.y + HEAD_H / 2.0), 15.0, "bot", WAIT_TEXT);
        // Auteur et rôle alignés sur la même ligne de base.
        let base_y = top.y + HEAD_H / 2.0 - name_g.size().y / 2.0 + baseline(&name_g);
        ui.painter().galley(pos2(head.left(), base_y - baseline(&name_g)), name_g.clone(), *ON_ACCENT_SOFT);
        if let Some(g) = role_g {
            ui.painter().galley(pos2(head.left() + name_g.size().x, base_y - baseline(&g)), g, *TEXT_DIM);
        }

        // Corps : Markdown, puis images jointes.
        let body_rect = Rect::from_min_size(pos2(top.x + COL + 4.0, top.y + HEAD_H + 2.0), vec2((w - COL - 4.0).max(40.0), f32::INFINITY));
        let mut body = ui.new_child(UiBuilder::new().max_rect(body_rect).layout(Layout::top_down(Align::Min)));
        body.spacing_mut().item_spacing = vec2(8.0, 6.0);
        if !text.trim().is_empty() {
            code_markdown(&mut body, env, text.trim(), &bubble_md());
        } else if m.attachments.is_empty() {
            body.label(RichText::new("Message vide.").size(NOTE).color(TEXT_DIM));
        }
        user_images(&mut body, env, m);
        let bottom = body.min_rect().bottom().max(top.y + HEAD_H);

        // Actions au survol de la bulle.
        let row = Rect::from_min_max(top, pos2(top.x + w, bottom));
        let hovered = ui.rect_contains_pointer(row.expand2(vec2(10.0, 7.0)));
        if !env.compact {
            let actions_rect = Rect::from_min_size(pos2(top.x + w - actions_w + 8.0, top.y - 1.0), vec2(actions_w - 8.0, 24.0));
            let mut actions = ui.new_child(UiBuilder::new().max_rect(actions_rect).layout(Layout::left_to_right(Align::Min)));
            actions.spacing_mut().item_spacing = vec2(2.0, 0.0);
            copy_action(&mut actions, base.with("copy"), "Copier le message", hovered, move || copy);
            if can_rewind {
                let tip = if running { "Disponible une fois le tour terminé" } else { "Revenir à ce message (conversation et/ou fichiers)" };
                if action_button(&mut actions, base.with("rewind"), "rotate-ccw", Some("Revenir ici"), tip, !running, hovered).clicked() {
                    env.actions.push(crate::TranscriptAction::Rewind { message_id: m.id.clone() });
                }
            }
        }
        ui.allocate_rect(row, Sense::hover());
    });
    if let Some(t) = m.created_at.and_then(full_date_time) {
        resp.response.on_hover_text(t);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::Color32;
    use serde_json::json;

    fn msg(v: serde_json::Value) -> Message {
        Message::from_value(&v).unwrap()
    }

    #[test]
    fn header_names_the_agent() {
        let m = msg(json!({"id":"o","role":"user","kind":"orchestrator","content":"Lance les tests","author":"Claude Code"}));
        assert_eq!(header(&m), ("Claude Code", Some("orchestrateur")));
        assert_eq!(header_label(&m), "Claude Code · orchestrateur");
        // Auteur absent ou vide : « Orchestrateur », sans redite.
        for v in [json!(null), json!("  ")] {
            let m = msg(json!({"id":"o","role":"user","kind":"orchestrator","content":"x","author":v}));
            assert_eq!(author(&m), "Orchestrateur");
            assert_eq!(header_label(&m), "Orchestrateur");
        }
        let m = msg(json!({"id":"o","role":"user","kind":"orchestrator","content":"x","author":"orchestrateur"}));
        assert_eq!(header(&m).1, None);
        // Texte affiché et copié : celui d'une demande ordinaire.
        let m = msg(json!({"id":"o","role":"user","kind":"orchestrator","content":"**Corrige** le test","author":"Codex"}));
        assert_eq!(user_texts(&m), ("**Corrige** le test".into(), "**Corrige** le test".into()));
    }

    // Contraste WCAG, comme les tests de `theme.rs`.
    fn luminance(c: Color32) -> f32 {
        let ch = |v: u8| {
            let s = v as f32 / 255.0;
            if s <= 0.03928 { s / 12.92 } else { ((s + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * ch(c.r()) + 0.7152 * ch(c.g()) + 0.0722 * ch(c.b())
    }

    fn contrast(a: Color32, b: Color32) -> f32 {
        let (la, lb) = (luminance(a), luminance(b));
        (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
    }

    /// `fg` d'opacité `a` posé sur `bg`.
    fn over(fg: Color32, a: f32, bg: Color32) -> Color32 {
        let mix = |f: u8, b: u8| (f as f32 * a + b as f32 * (1.0 - a)).round() as u8;
        Color32::from_rgb(mix(fg.r(), bg.r()), mix(fg.g(), bg.g()), mix(fg.b(), bg.b()))
    }

    #[test]
    fn bubble_stays_readable_in_both_themes() {
        for dark in [false, true] {
            let c = |t: Tok| t.of(dark);
            let veil = over(c(ACCENT), VEIL, c(BG));
            assert!(contrast(c(ON_ACCENT_SOFT), veil) >= 7.0, "auteur et texte (sombre : {dark})");
            // Icône du robot : seuil des éléments graphiques.
            assert!(contrast(c(WAIT_TEXT), veil) >= 3.0, "icône (sombre : {dark})");
            assert!(contrast(c(TEXT_DIM), veil) >= 4.5, "rôle et actions (sombre : {dark})");
            // `code` en ligne : fond BG_ELEV_2 posé sur le voile.
            assert!(contrast(c(ON_ACCENT_SOFT), c(BG_ELEV_2)) >= 7.0, "code (sombre : {dark})");
            // La bulle se détache du fond de la transcription.
            assert!(contrast(over(c(ACCENT), EDGE, c(BG)), c(BG)) >= 1.3, "bordure (sombre : {dark})");
        }
    }
}
