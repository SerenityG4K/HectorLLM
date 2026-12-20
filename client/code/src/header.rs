//! En-tête d'une session (`CodeHeader.jsx`) : titre, dossier (révélable dans
//! l'explorateur), dossiers additionnels, branche git, worktree isolé et dossier
//! courant du shell si connus ; état de la connexion, mode de permission, tâches en
//! arrière-plan, fichiers modifiés, mémoire du projet, navigateur et terminal intégrés.
//! Le modèle, le raisonnement et la jauge de contexte sont sous la zone de saisie
//! (`bar.rs`).

use egui::{Align, Align2, CornerRadius, CursorIcon, Layout, Rect, Response, Role, Sense, Stroke, StrokeKind, Ui, WidgetInfo, pos2, vec2};
use hector_code_model::{CODE_MODES, Connection, PermissionMode, SessionInfo, WorktreeInfo, path_key};
use hector_core::theme::*;
use hector_core::widgets::{IconBtn, focus_ring, menu_item_checked, popup_frame};
use hector_core::icons;
use serde_json::Value;

use crate::composer::mode_colors;
use crate::paint;
use crate::tasks;

/// Ce que l'utilisateur a demandé dans l'en-tête.
#[derive(Clone, Debug, PartialEq)]
pub enum HeaderAction {
    Mode(PermissionMode),
    ShowChanges,
    ShowMemory,
    /// Ouvre la fenêtre des échanges entre agents.
    ShowAgents,
    /// Ouvre ou ferme le panneau des tâches en arrière-plan.
    ToggleTasks,
    /// Ouvre ou ferme le panneau du navigateur intégré.
    ToggleBrowser,
    /// Ouvre ou ferme le panneau du terminal intégré.
    ToggleTerminal,
    /// Ouvre ou ferme le panneau des questions à côté (« /btw »).
    ToggleSide,
    Reveal(String),
}

/// Ce que l'en-tête doit dessiner.
pub struct HeaderView<'a> {
    pub session: &'a SessionInfo,
    pub connection: Connection,
    pub memory_file: &'a str,
    /// Tâches en arrière-plan en cours.
    pub tasks_running: usize,
    /// Panneau des tâches ouvert.
    pub tasks_open: bool,
    /// Worktree isolé où travaille la session.
    pub worktree: Option<&'a WorktreeInfo>,
    /// Panneau du navigateur ouvert.
    pub browser_open: bool,
    /// Le modèle agit dans le navigateur (pastille sur le bouton).
    pub browser_busy: bool,
    /// Panneau du terminal ouvert.
    pub terminal_open: bool,
    /// Le modèle agit dans le terminal (pastille sur le bouton).
    pub terminal_busy: bool,
    /// Panneau des questions à côté ouvert.
    pub side_open: bool,
    /// Une question à côté attend sa réponse (pastille sur le bouton).
    pub side_busy: bool,
}

/// Résultat du dessin de l'en-tête.
pub struct HeaderOut {
    pub actions: Vec<HeaderAction>,
    /// Bouton des tâches (ancre du panneau des tâches).
    pub tasks_rect: Rect,
}

/// Infobulle de la pastille du worktree.
pub fn worktree_tooltip(w: &WorktreeInfo) -> String {
    let mut lines = vec![match &w.branch {
        Some(b) => format!("Worktree isolé sur la branche {b}"),
        None => "Worktree isolé".to_owned(),
    }];
    lines.push(w.root().to_owned());
    if let Some(base) = w.base_label() {
        lines.push(format!("Créé à partir de {base}"));
    }
    lines.join("\n")
}

/// Chemin affiché relatif au dossier de la session quand il est dedans.
pub fn relative_to(p: &str, root: &str) -> String {
    let (a, b) = (path_key(p), path_key(root));
    if a.is_empty() || b.is_empty() {
        return p.to_owned();
    }
    if a == b {
        return ".".into();
    }
    if a.starts_with(&format!("{b}/")) {
        let base = root.trim_end_matches(['/', '\\']);
        let rest: String = p.chars().skip(base.chars().count() + 1).collect();
        return format!("./{}", rest.replace('\\', "/"));
    }
    p.to_owned()
}

/// Branche git de la session, si le serveur la donne.
pub fn git_branch(s: &SessionInfo) -> Option<String> {
    ["gitBranch", "branch"].iter().find_map(|k| s.extra.get(*k).and_then(Value::as_str).filter(|b| !b.is_empty()).map(str::to_owned))
}

/// Dessine l'en-tête ; renvoie les actions et les rectangles des boutons à menu.
pub fn show(ui: &mut Ui, v: &HeaderView<'_>) -> HeaderOut {
    let mut actions = Vec::new();
    let width = ui.available_width();
    let side_w = side_width(ui, v);
    // CSS flex-wrap : sous 280 px de place pour le titre, les contrôles passent à la ligne.
    let wrap = width - side_w - 12.0 < 280.0;
    let mut tasks_rect = Rect::NOTHING;
    if wrap {
        main_column(ui, v, width, &mut actions);
        ui.add_space(8.0);
        ui.allocate_ui_with_layout(vec2(width, 30.0), Layout::right_to_left(Align::Center), |ui| {
            tasks_rect = side(ui, v, &mut actions);
        });
    } else {
        ui.allocate_ui_with_layout(vec2(width, 40.0), Layout::left_to_right(Align::Center), |ui| {
            main_column(ui, v, width - side_w - 12.0, &mut actions);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                tasks_rect = side(ui, v, &mut actions);
            });
        });
    }
    HeaderOut { actions, tasks_rect }
}

fn main_column(ui: &mut Ui, v: &HeaderView<'_>, width: f32, actions: &mut Vec<HeaderAction>) {
    let s = v.session;
    ui.allocate_ui_with_layout(vec2(width, 40.0), Layout::top_down(Align::Min), |ui| {
        ui.set_width(width);
        ui.spacing_mut().item_spacing = vec2(6.0, 3.0);
        let title = if s.title.is_empty() { "Nouvelle session" } else { s.title.as_str() };
        let g = paint::one_line(ui, title, heavy(15.0), TEXT, width);
        let elided = g.elided;
        let (r, resp) = ui.allocate_exact_size(g.size(), Sense::hover());
        resp.widget_info(|| WidgetInfo::labeled(Role::Heading, true, title));
        ui.painter().galley(r.min, g, *TEXT);
        if elided {
            resp.on_hover_text(title);
        }
        let dirs: Vec<&String> = s.dirs.iter().filter(|d| path_key(d) != path_key(&s.root)).collect();
        let dirs_text = (!dirs.is_empty()).then(|| format!("+{} dossier{}", dirs.len(), if dirs.len() > 1 { "s" } else { "" }));
        let branch = git_branch(s);
        let cwd = (!s.cwd.is_empty() && path_key(&s.cwd) != path_key(&s.root)).then(|| relative_to(&s.cwd, &s.root));
        // Place des autres pastilles : le dossier se tronque pour leur laisser la leur.
        let others: f32 = [(dirs_text.as_deref(), 200.0), (branch.as_deref(), 180.0), (v.worktree.map(WorktreeInfo::name), WORKTREE_CHIP_MAX), (cwd.as_deref(), 220.0)]
            .iter()
            .filter_map(|(t, max)| t.map(|t| chip_width(ui, t, *max) + 6.0))
            .sum();
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            // Rien ne déborde sous les contrôles de droite.
            let clip = ui.clip_rect().intersect(egui::Rect::everything_left_of(ui.max_rect().right()));
            ui.set_clip_rect(clip);
            let room = ui.available_width();
            if s.scratch {
                // Session sans dossier : son espace (vide au départ, effacé avec elle).
                let tip = format!("Session sans dossier : elle travaille dans un espace qui n’est qu’à elle, effacé avec elle.\n{}", s.root);
                chip_in(ui, "folder-dashed", "Sans dossier", body(12.0), 160.0, &tip);
                if IconBtn::new("external-link", "Afficher l’espace de travail dans l’explorateur").size(22.0, 13.0).show(ui).clicked() {
                    actions.push(HeaderAction::Reveal(s.root.clone()));
                }
            } else {
                chip(ui, "folder", &s.root, (room - 28.0 - others).clamp(80.0, 520.0), &s.root);
                if IconBtn::new("external-link", "Afficher le dossier dans l’explorateur").size(22.0, 13.0).show(ui).clicked() {
                    actions.push(HeaderAction::Reveal(s.root.clone()));
                }
            }
            if let Some(text) = &dirs_text {
                let tip = format!("Dossiers de travail additionnels :\n{}", dirs.iter().map(|d| d.as_str()).collect::<Vec<_>>().join("\n"));
                chip(ui, "folder-open", text, 200.0, &tip);
            }
            if let Some(b) = &branch {
                chip(ui, "git-branch", b, 180.0, "Branche git");
            }
            if let Some(w) = v.worktree {
                worktree_chip(ui, w);
            }
            if let Some(rel) = &cwd {
                chip(ui, "terminal", rel, 220.0, &format!("Dossier courant du shell : {}", s.cwd));
            }
        });
    });
}

/// Largeur maximale de la pastille du worktree.
const WORKTREE_CHIP_MAX: f32 = 200.0;

/// Largeur d'une pastille (texte tronqué à `max_w`).
fn chip_width(ui: &Ui, text: &str, max_w: f32) -> f32 {
    (8.0 + 13.0 + 5.0 + paint::text_width(ui, text, mono(11.5)) + 8.0).min(max_w)
}

/// Pastille (CSS `.code-chip` : chasse fixe, bordure arrondie).
fn chip(ui: &mut Ui, icon: &str, text: &str, max_w: f32, tip: &str) -> Response {
    chip_in(ui, icon, text, mono(11.5), max_w, tip)
}

/// Pastille dans une police donnée (texte ordinaire, et non un chemin : « Sans dossier »).
fn chip_in(ui: &mut Ui, icon: &str, text: &str, font: egui::FontId, max_w: f32, tip: &str) -> Response {
    let g = paint::one_line(ui, text, font, TEXT_DIM, (max_w - 34.0).max(20.0));
    let size = vec2(8.0 + 13.0 + 5.0 + g.size().x + 8.0, 20.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::hover());
    resp.widget_info(|| WidgetInfo::labeled(Role::Label, true, text));
    ui.painter().rect(rect, CornerRadius::same(255), BG, Stroke::new(1.0, BORDER), StrokeKind::Inside);
    icons::paint_centered(ui, pos2(rect.left() + 8.0 + 6.5, rect.center().y), 13.0, icon, TEXT_DIM);
    paint::galley_left_center(ui, rect.left() + 8.0 + 13.0 + 5.0, rect.center().y, g, TEXT_DIM);
    resp.on_hover_text(tip)
}

/// Pastille du worktree (teinte d'accent : la session ne travaille pas dans le dossier du projet).
fn worktree_chip(ui: &mut Ui, w: &WorktreeInfo) -> Response {
    let name = w.name();
    let g = paint::one_line(ui, name, mono(11.5), ON_ACCENT_SOFT, WORKTREE_CHIP_MAX - 34.0);
    let size = vec2(8.0 + 13.0 + 5.0 + g.size().x + 8.0, 20.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::hover());
    let label = format!("Worktree : {name}");
    resp.widget_info(|| WidgetInfo::labeled(Role::Label, true, &label));
    ui.painter().rect(rect, CornerRadius::same(255), ACCENT.gamma_multiply(0.22), Stroke::new(1.0, ACCENT), StrokeKind::Inside);
    icons::paint_centered(ui, pos2(rect.left() + 8.0 + 6.5, rect.center().y), 13.0, "split", ON_ACCENT_SOFT);
    paint::galley_left_center(ui, rect.left() + 8.0 + 13.0 + 5.0, rect.center().y, g, ON_ACCENT_SOFT);
    resp.on_hover_text(worktree_tooltip(w))
}

fn mode_select_width(ui: &Ui, mode: PermissionMode) -> f32 {
    9.0 + 14.0 + 6.0 + paint::text_width(ui, mode.label(), strong(13.0)) + 6.0 + 13.0 + 6.0
}

fn side_width(ui: &Ui, v: &HeaderView<'_>) -> f32 {
    let conn = if v.connection == Connection::Retrying { paint::text_width(ui, "Reconnexion…", body(12.0)) + 10.0 } else { 0.0 };
    let tasks_w = tasks::button_width(ui, v.tasks_running) + 6.0;
    conn + mode_select_width(ui, v.session.mode) + 10.0 + tasks_w + 26.0 + 6.0 + 26.0 + 6.0 + 26.0 + 6.0 + 26.0 + 6.0 + 26.0 + 6.0 + 26.0
}

/// Contrôles de droite (dessinés de droite à gauche) ; renvoie le rectangle du bouton
/// des tâches.
fn side(ui: &mut Ui, v: &HeaderView<'_>, actions: &mut Vec<HeaderAction>) -> Rect {
    ui.spacing_mut().item_spacing.x = 6.0;
    if browser_button(ui, v.browser_open, v.browser_busy).clicked() {
        actions.push(HeaderAction::ToggleBrowser);
    }
    if terminal_button(ui, v.terminal_open, v.terminal_busy).clicked() {
        actions.push(HeaderAction::ToggleTerminal);
    }
    if side_button(ui, v.side_open, v.side_busy).clicked() {
        actions.push(HeaderAction::ToggleSide);
    }
    let tasks_resp = tasks::header_button(ui, v.tasks_running, v.tasks_open);
    if tasks_resp.clicked() {
        actions.push(HeaderAction::ToggleTasks);
    }
    if IconBtn::new("message-square", "Échanges entre agents").size(26.0, 16.0).show(ui).clicked() {
        actions.push(HeaderAction::ShowAgents);
    }
    if IconBtn::new("file-diff", "Fichiers modifiés pendant la session").size(26.0, 16.0).show(ui).clicked() {
        actions.push(HeaderAction::ShowChanges);
    }
    let mem_tip = format!("Mémoire du projet ({})", v.memory_file);
    if IconBtn::new("file-code", &mem_tip).size(26.0, 16.0).show(ui).clicked() {
        actions.push(HeaderAction::ShowMemory);
    }
    ui.add_space(4.0);
    if let Some(m) = mode_select(ui, v.session.mode) {
        actions.push(HeaderAction::Mode(m));
    }
    if v.connection == Connection::Retrying {
        let a = paint::pulse(ui);
        let g = ui.fonts_mut(|f| f.layout_no_wrap("Reconnexion…".into(), body(12.0), *DANGER));
        let (r, conn) = ui.allocate_exact_size(g.size(), Sense::hover());
        conn.widget_info(|| WidgetInfo::labeled(Role::Status, true, "Reconnexion…"));
        conn.on_hover_text("Le flux d’événements est coupé ; reconnexion automatique en cours.");
        ui.painter().galley(r.min, g, DANGER.gamma_multiply(a));
    }
    tasks_resp.rect
}

/// Bouton « Navigateur » (globe) : ouvre ou ferme le panneau du navigateur intégré ;
/// pastille qui pulse quand le modèle agit dans une page.
fn browser_button(ui: &mut Ui, open: bool, busy: bool) -> Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(26.0, 26.0), Sense::click());
    resp.widget_info(|| WidgetInfo::selected(Role::Button, true, open, "Navigateur"));
    let tip = if busy { "Navigateur intégré
Hector Code agit dans une page" } else { "Navigateur intégré" };
    let resp = resp.on_hover_text(tip).on_hover_cursor(CursorIcon::PointingHand);
    let hot = resp.hovered() || open;
    if hot {
        ui.painter().rect_filled(rect, CornerRadius::same(RADIUS_SM), BG_ELEV_2);
    }
    icons::paint_centered(ui, rect.center(), 15.0, "globe", if hot { TEXT } else { TEXT_DIM });
    if busy {
        let c = pos2(rect.right() - 5.0, rect.top() + 5.0);
        ui.painter().circle_filled(c, 4.5, BG_ELEV);
        ui.painter().circle_filled(c, 3.5, ACCENT_HOVER.gamma_multiply(paint::pulse(ui)));
    }
    focus_ring(ui, &resp, RADIUS_SM);
    resp
}

/// Bouton « Terminal » : ouvre ou ferme le panneau du terminal intégré (Ctrl+`, touche
/// physique sous Échap) ;
/// pastille qui pulse quand le modèle agit dans un onglet.
fn terminal_button(ui: &mut Ui, open: bool, busy: bool) -> Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(26.0, 26.0), Sense::click());
    resp.widget_info(|| WidgetInfo::selected(Role::Button, true, open, "Terminal"));
    let tip = if busy { "Terminal intégré (Ctrl+², touche sous Échap)\nHector Code exécute une commande" } else { "Terminal intégré (Ctrl+², touche sous Échap)" };
    let resp = resp.on_hover_text(tip).on_hover_cursor(CursorIcon::PointingHand);
    let hot = resp.hovered() || open;
    if hot {
        ui.painter().rect_filled(rect, CornerRadius::same(RADIUS_SM), BG_ELEV_2);
    }
    icons::paint_centered(ui, rect.center(), 15.0, "square-terminal", if hot { TEXT } else { TEXT_DIM });
    if busy {
        let c = pos2(rect.right() - 5.0, rect.top() + 5.0);
        ui.painter().circle_filled(c, 4.5, BG_ELEV);
        ui.painter().circle_filled(c, 3.5, ACCENT_HOVER.gamma_multiply(paint::pulse(ui)));
    }
    focus_ring(ui, &resp, RADIUS_SM);
    resp
}

/// Bouton « Questions à côté » (« /btw ») : ouvre ou ferme leur panneau ; pastille qui
/// pulse pendant qu'une réponse s'écrit.
fn side_button(ui: &mut Ui, open: bool, busy: bool) -> Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(26.0, 26.0), Sense::click());
    resp.widget_info(|| WidgetInfo::selected(Role::Button, true, open, "Questions à côté"));
    let tip = if busy { "Questions à côté (/btw)\nUne réponse s’écrit" } else { "Questions à côté (/btw) : sans interrompre le tour ni l’ajouter à la conversation" };
    let resp = resp.on_hover_text(tip).on_hover_cursor(CursorIcon::PointingHand);
    let hot = resp.hovered() || open;
    if hot {
        ui.painter().rect_filled(rect, CornerRadius::same(RADIUS_SM), BG_ELEV_2);
    }
    icons::paint_centered(ui, rect.center(), 15.0, "message-circle-question", if hot { TEXT } else { TEXT_DIM });
    if busy {
        let c = pos2(rect.right() - 5.0, rect.top() + 5.0);
        ui.painter().circle_filled(c, 4.5, BG_ELEV);
        ui.painter().circle_filled(c, 3.5, ACCENT_HOVER.gamma_multiply(paint::pulse(ui)));
    }
    focus_ring(ui, &resp, RADIUS_SM);
    resp
}

/// Sélecteur du mode de permission ; « Sans permissions » passe par une confirmation
/// (le choix est seulement renvoyé : la sélection affichée ne change pas).
fn mode_select(ui: &mut Ui, mode: PermissionMode) -> Option<PermissionMode> {
    let info = mode.info();
    let w = mode_select_width(ui, mode);
    let (rect, resp) = ui.allocate_exact_size(vec2(w, 28.0), Sense::click());
    resp.widget_info(|| {
        let mut wi = WidgetInfo::labeled(Role::ComboBox, true, "Mode de permission");
        wi.current_text_value = Some(info.label.to_owned());
        wi
    });
    let resp = resp.on_hover_text(format!("{}\nMaj+Tab : mode suivant", info.hint)).on_hover_cursor(CursorIcon::PointingHand);
    let (fill, border, fg) = mode_colors(mode);
    let (fill, fg) = if mode == PermissionMode::Default { (*BG_ELEV, *TEXT) } else { (fill, fg) };
    let border = if resp.has_focus() { *ACCENT_HOVER } else { border };
    ui.painter().rect(rect, CornerRadius::same(RADIUS_SM), fill, Stroke::new(1.0, border), StrokeKind::Inside);
    let cy = rect.center().y;
    icons::paint_centered(ui, pos2(rect.left() + 9.0 + 7.0, cy), 14.0, info.icon, fg);
    ui.painter().text(pos2(rect.left() + 9.0 + 14.0 + 6.0, cy), Align2::LEFT_CENTER, info.label, strong(13.0), fg);
    icons::paint_centered(ui, pos2(rect.right() - 6.0 - 6.5, cy), 13.0, "chevron-down", fg.gamma_multiply(0.7));
    focus_ring(ui, &resp, RADIUS_SM);
    let mut chosen = None;
    egui::Popup::menu(&resp).width(200.0).frame(popup_frame()).show(|ui| {
        for m in CODE_MODES {
            if menu_item_checked(ui, m.label, m.mode == mode).clicked() {
                if m.mode != mode {
                    chosen = Some(m.mode);
                }
                ui.close();
            }
        }
    });
    chosen
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn relative_paths() {
        assert_eq!(relative_to("C:\\dev\\app\\src\\ui", "C:\\dev\\app"), "./src/ui");
        assert_eq!(relative_to("c:/dev/app", "C:\\dev\\app\\"), ".");
        assert_eq!(relative_to("D:\\autre", "C:\\dev\\app"), "D:\\autre");
        assert_eq!(relative_to("C:\\dev\\application", "C:\\dev\\app"), "C:\\dev\\application", "préfixe sans séparateur");
    }

    #[test]
    fn branch_and_worktree() {
        let mut s = SessionInfo { id: "s".into(), ..Default::default() };
        assert_eq!(git_branch(&s), None);
        s.extra.insert("gitBranch".into(), json!("main"));
        assert_eq!(git_branch(&s).as_deref(), Some("main"));
        let w = WorktreeInfo {
            path: "C:/p/.hector/worktrees/essai/src".into(),
            worktree_path: Some("C:/p/.hector/worktrees/essai".into()),
            branch: Some("hector/essai".into()),
            base: Some("0123456789abcdef0123456789abcdef01234567".into()),
            ..Default::default()
        };
        assert_eq!(worktree_tooltip(&w), "Worktree isolé sur la branche hector/essai\nC:/p/.hector/worktrees/essai\nCréé à partir de 0123456");
        let w = WorktreeInfo { base_branch: Some("main".into()), ..w };
        assert!(worktree_tooltip(&w).ends_with("Créé à partir de main"), "branche de départ préférée au commit");
    }
}
