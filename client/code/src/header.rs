//! En-tête d'une session (`CodeHeader.jsx`) : titre, dossier (révélable dans
//! l'explorateur), dossiers additionnels, branche git et fichiers modifiés (ouvre le
//! panneau Git), worktree isolé et dossier
//! courant du shell si connus ; état de la connexion, tâches en
//! arrière-plan, fichiers modifiés, mémoire du projet, navigateur et terminal intégrés.
//! Le mode de permission, le modèle, le raisonnement et la jauge de contexte sont sous la zone de saisie
//! (`bar.rs`).

use egui::{Align, CornerRadius, Layout, Rect, Response, Role, Sense, Stroke, StrokeKind, Ui, WidgetInfo, pos2, vec2};
use hector_code_model::git::GitStatus;
use hector_code_model::{Connection, SessionInfo, WorktreeInfo, path_key};
use hector_core::theme::*;
use hector_core::util::plural;
use hector_core::widgets::{IconBtn, focus_ring};
use hector_core::{icons, motion};

use crate::paint;
use crate::tasks;

/// Ce que l'utilisateur a demandé dans l'en-tête.
#[derive(Clone, Debug, PartialEq)]
pub enum HeaderAction {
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
    /// Ouvre ou ferme le panneau Git (« /git »).
    ToggleGit,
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
    /// Dépôt git du dossier de la session, s'il y en a un.
    pub git: Option<&'a GitStatus>,
    /// Panneau Git ouvert.
    pub git_open: bool,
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

/// Pastille de la branche : son texte (avec le nombre de fichiers modifiés) et son infobulle.
pub fn git_chip(s: &GitStatus) -> (String, String) {
    let place = s.place();
    let text = if s.total > 0 { format!("{place} · {}", s.total) } else { place.clone() };
    let mut lines = vec![match s.branch {
        Some(_) => format!("Branche {place}"),
        None => format!("Aucune branche ouverte ({place})"),
    }];
    lines.push(if s.total > 0 { format!("{} depuis le dernier commit", plural(s.total as i64, "fichier modifié", "fichiers modifiés")) } else { "Rien à commiter".into() });
    if s.ahead > 0 {
        lines.push(format!("{} à pousser", plural(s.ahead as i64, "commit", "commits")));
    }
    if s.behind > 0 {
        lines.push(format!("{} à récupérer", plural(s.behind as i64, "commit", "commits")));
    }
    (text, lines.join("\n"))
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
        let branch = v.git.map(git_chip);
        let cwd = (!s.cwd.is_empty() && path_key(&s.cwd) != path_key(&s.root)).then(|| relative_to(&s.cwd, &s.root));
        // Place des autres pastilles : le dossier se tronque pour leur laisser la leur.
        let others: f32 = [(dirs_text.as_deref(), 200.0), (branch.as_ref().map(|(t, _)| t.as_str()), 200.0), (v.worktree.map(WorktreeInfo::name), WORKTREE_CHIP_MAX), (cwd.as_deref(), 220.0)]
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
            if let Some((text, tip)) = &branch
                && branch_chip(ui, text, tip, v.git_open).clicked()
            {
                actions.push(HeaderAction::ToggleGit);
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
    ui.painter().rect(rect, CornerRadius::same(RADIUS_XS), BG, Stroke::new(1.0, BORDER), StrokeKind::Inside);
    icons::paint_centered(ui, pos2(rect.left() + 8.0 + 6.5, rect.center().y), 13.0, icon, TEXT_DIM);
    paint::galley_left_center(ui, rect.left() + 8.0 + 13.0 + 5.0, rect.center().y, g, TEXT_DIM);
    resp.on_hover_text(tip)
}

/// Pastille de la branche : un clic ouvre ou ferme le panneau Git.
fn branch_chip(ui: &mut Ui, text: &str, tip: &str, open: bool) -> Response {
    let g = paint::one_line(ui, text, mono(11.5), TEXT_DIM, 200.0 - 34.0);
    let size = vec2(8.0 + 13.0 + 5.0 + g.size().x + 8.0, 20.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let label = format!("Panneau Git, branche {text}");
    resp.widget_info(|| WidgetInfo::selected(Role::Button, true, open, &label));
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    let h = motion::hover(ui.ctx(), resp.id, open || resp.hovered());
    ui.painter().rect(rect, CornerRadius::same(RADIUS_XS), motion::mix(BG, BG_ELEV_2, h), Stroke::new(1.0, motion::mix(BORDER, MUTED, h)), StrokeKind::Inside);
    let color = motion::mix(TEXT_DIM, TEXT, h);
    icons::paint_centered(ui, pos2(rect.left() + 8.0 + 6.5, rect.center().y), 13.0, "git-branch", color);
    paint::galley_left_center(ui, rect.left() + 8.0 + 13.0 + 5.0, rect.center().y, g, color);
    focus_ring(ui, &resp, RADIUS_XS);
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
    ui.painter().rect(rect, CornerRadius::same(RADIUS_XS), ACCENT.gamma_multiply(0.22), Stroke::new(1.0, ACCENT), StrokeKind::Inside);
    icons::paint_centered(ui, pos2(rect.left() + 8.0 + 6.5, rect.center().y), 13.0, "split", ON_ACCENT_SOFT);
    paint::galley_left_center(ui, rect.left() + 8.0 + 13.0 + 5.0, rect.center().y, g, ON_ACCENT_SOFT);
    resp.on_hover_text(worktree_tooltip(w))
}

/// Côté d'un bouton de l'en-tête.
const HEAD_BTN: f32 = 28.0;

fn side_width(ui: &Ui, v: &HeaderView<'_>) -> f32 {
    let conn = if v.connection == Connection::Retrying { paint::text_width(ui, "Reconnexion…", body(12.0)) + 10.0 } else { 0.0 };
    let tasks_w = tasks::button_width(ui, v.tasks_running) + 6.0;
    conn + tasks_w + 7.0 * (HEAD_BTN + 6.0)
}

/// Contrôles de droite (dessinés de droite à gauche) ; renvoie le rectangle du bouton
/// des tâches.
fn side(ui: &mut Ui, v: &HeaderView<'_>, actions: &mut Vec<HeaderAction>) -> Rect {
    ui.spacing_mut().item_spacing.x = 6.0;
    let tip = if v.browser_busy { "Navigateur intégré\nHector Code agit dans une page" } else { "Navigateur intégré" };
    if panel_button(ui, "globe", "Navigateur", tip, v.browser_open, v.browser_busy).clicked() {
        actions.push(HeaderAction::ToggleBrowser);
    }
    // (Ctrl+² : la touche physique sous Échap.)
    let tip = if v.terminal_busy { "Terminal intégré (Ctrl+², touche sous Échap)\nHector Code exécute une commande" } else { "Terminal intégré (Ctrl+², touche sous Échap)" };
    if panel_button(ui, "square-terminal", "Terminal", tip, v.terminal_open, v.terminal_busy).clicked() {
        actions.push(HeaderAction::ToggleTerminal);
    }
    if panel_button(ui, "git-commit", "Git", "Git (Ctrl+Maj+G) : modifications, commits, branches", v.git_open, false).clicked() {
        actions.push(HeaderAction::ToggleGit);
    }
    let tip = if v.side_busy { "Questions à côté (/btw)\nUne réponse s’écrit" } else { "Questions à côté (/btw) : sans interrompre le tour ni l’ajouter à la conversation" };
    if panel_button(ui, "message-circle-question", "Questions à côté", tip, v.side_open, v.side_busy).clicked() {
        actions.push(HeaderAction::ToggleSide);
    }
    let tasks_resp = tasks::header_button(ui, v.tasks_running, v.tasks_open);
    if tasks_resp.clicked() {
        actions.push(HeaderAction::ToggleTasks);
    }
    if IconBtn::new("message-square", "Échanges entre agents").size(HEAD_BTN, 16.0).show(ui).clicked() {
        actions.push(HeaderAction::ShowAgents);
    }
    if IconBtn::new("file-diff", "Fichiers modifiés pendant la session").size(HEAD_BTN, 16.0).show(ui).clicked() {
        actions.push(HeaderAction::ShowChanges);
    }
    let mem_tip = format!("Mémoire du projet ({})", v.memory_file);
    if IconBtn::new("file-code", &mem_tip).size(HEAD_BTN, 16.0).show(ui).clicked() {
        actions.push(HeaderAction::ShowMemory);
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

/// Bouton de panneau de l'en-tête : allumé quand le panneau est ouvert, avec une pastille
/// qui bat quand le modèle y travaille (`busy`).
fn panel_button(ui: &mut Ui, icon: &str, name: &str, tip: &str, open: bool, busy: bool) -> Response {
    let dot = busy.then(|| ACCENT_HOVER.gamma_multiply(paint::pulse(ui)));
    IconBtn::new(icon, tip).label(name).size(HEAD_BTN, 16.0).active(open).dot(dot, BG_ELEV).show(ui)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_paths() {
        assert_eq!(relative_to("C:\\dev\\app\\src\\ui", "C:\\dev\\app"), "./src/ui");
        assert_eq!(relative_to("c:/dev/app", "C:\\dev\\app\\"), ".");
        assert_eq!(relative_to("D:\\autre", "C:\\dev\\app"), "D:\\autre");
        assert_eq!(relative_to("C:\\dev\\application", "C:\\dev\\app"), "C:\\dev\\application", "préfixe sans séparateur");
    }

    #[test]
    fn branch_and_worktree() {
        let mut s = GitStatus { branch: Some("main".into()), ..Default::default() };
        assert_eq!(git_chip(&s), ("main".into(), "Branche main\nRien à commiter".into()));
        (s.total, s.ahead) = (3, 1);
        assert_eq!(git_chip(&s), ("main · 3".into(), "Branche main\n3 fichiers modifiés depuis le dernier commit\n1 commit à pousser".into()));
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
