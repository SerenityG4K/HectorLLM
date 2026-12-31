//! Barre latérale du mode Code (`CodeSidebar.jsx`) : sélecteur Chat | Code,
//! « Nouvelle session », recherche, sessions regroupées par dossier de travail
//! (repli mémorisé, clé `hector.code.collapsed`), épingle, renommage, suppression
//! confirmée sur place (d'une session, ou d'un dossier avec toutes ses sessions), zone
//! utilisateur qui ouvre les réglages. Pastilles d'état : grise quand une session
//! travaille, orange quand une action de l'utilisateur l'attend, bleue quand elle a fini
//! pendant qu'il était ailleurs (jusqu'à ce qu'il l'ouvre).

use std::borrow::{Borrow, Cow};
use std::collections::HashSet;

use egui::{Align2, CornerRadius, CursorIcon, Frame, Id, Key, Margin, Rect, Role, ScrollArea, Sense, Stroke, TextEdit, Ui, WidgetInfo, pos2, vec2};
use hector_code_model::{PendingKind, SessionInfo, path_key};
use hector_core::motion::{self, Glide};
use hector_core::theme::*;
use hector_core::widgets::{Btn, focus_ring, may_cull, selection_shape};
use hector_core::{Shared, icons, update_card};
use serde_json::{Value, json};

use crate::paint::{self, Ghost, Status};

/// Clé des préférences : dossiers repliés.
pub const COLLAPSED_KEY: &str = "hector.code.collapsed";

/// Ce que l'utilisateur a demandé dans la barre latérale.
#[derive(Clone, Debug, PartialEq)]
pub enum SideAction {
    Select(String),
    New,
    NewInFolder(String),
    /// Nouvelle session sans dossier (« + » du groupe « Sans dossier »).
    NewScratch,
    Rename(String, String),
    Delete(String),
    /// Toutes les sessions d'un dossier (les fichiers du dossier ne sont pas touchés).
    DeleteFolder(Vec<String>),
    TogglePin(String),
    OpenSettings,
}

/// Dernier segment d'un chemin (« C:\dev\app » → « app », « C:\ » → « C: »).
pub fn base_name(p: &str) -> String {
    let s = p.trim_end_matches(['/', '\\']);
    let last = s.rsplit(['/', '\\']).next().unwrap_or("");
    if !last.is_empty() {
        last.to_owned()
    } else if !s.is_empty() {
        s.to_owned()
    } else {
        p.to_owned()
    }
}

/// Clé du groupe des sessions sans dossier (aucun chemin absolu ne commence par « :: »).
pub const SCRATCH_KEY: &str = "::sans-dossier";

/// Clé de groupe d'une session : son dossier, ou le groupe « Sans dossier ».
pub fn group_key(s: &SessionInfo) -> String {
    if s.scratch { SCRATCH_KEY.to_owned() } else { path_key(&s.root) }
}

/// Sessions d'un même dossier (ou toutes les sessions sans dossier).
#[derive(Debug)]
pub struct Group<'a> {
    pub key: String,
    /// Groupe des sessions sans dossier (chacune son espace : `root` n'est pas partagé).
    pub scratch: bool,
    pub root: String,
    pub sessions: Vec<&'a SessionInfo>,
    pub updated_at: i64,
    pub pinned: bool,
    pub busy: bool,
}

/// Regroupe les sessions par dossier (filtre sur le titre ou le chemin) : dossiers
/// contenant une session épinglée d'abord, puis activité la plus récente.
pub fn group_sessions<'a, S: Borrow<SessionInfo>>(sessions: &'a [S], filter: &str) -> Vec<Group<'a>> {
    let q = filter.trim().to_lowercase();
    let mut groups: Vec<Group<'a>> = Vec::new();
    for s in sessions.iter().map(S::borrow) {
        let haystack = if s.scratch { "sans dossier" } else { s.root.as_str() };
        if !q.is_empty() && !s.title.to_lowercase().contains(&q) && !haystack.to_lowercase().contains(&q) {
            continue;
        }
        let key = group_key(s);
        let g = match groups.iter().position(|g| g.key == key) {
            Some(i) => &mut groups[i],
            None => {
                groups.push(Group { key, scratch: s.scratch, root: if s.scratch { String::new() } else { s.root.clone() }, sessions: Vec::new(), updated_at: 0, pinned: false, busy: false });
                groups.last_mut().expect("groupe ajouté")
            }
        };
        g.sessions.push(s);
        g.updated_at = g.updated_at.max(s.updated_at);
        g.pinned |= s.pinned;
        g.busy |= s.busy;
    }
    // Tri stable : à égalité, l'ordre de la liste (épinglées puis récentes) est gardé.
    groups.sort_by(|a, b| b.pinned.cmp(&a.pinned).then(b.updated_at.cmp(&a.updated_at)));
    groups
}

/// Sessions d'un dossier (clé `path_key`), recherche ignorée : supprimer un dossier
/// supprime toutes ses sessions, même celles qu'un filtre cache.
pub fn folder_sessions<'a, S: Borrow<SessionInfo>>(sessions: &'a [S], key: &str) -> Vec<&'a SessionInfo> {
    sessions.iter().map(S::borrow).filter(|s| group_key(s) == key).collect()
}

/// Nom affiché d'un groupe.
pub fn group_name(g: &Group<'_>) -> String {
    if g.scratch { "Sans dossier".to_owned() } else { base_name(&g.root) }
}

/// État d'une session pour sa pastille : une demande qui attend l'emporte sur le travail
/// en cours, qui l'emporte sur « a fini ».
pub fn session_status(s: &SessionInfo, finished: &HashSet<String>) -> Option<Status> {
    if s.waiting.is_some() {
        Some(Status::Waiting)
    } else if s.busy {
        Some(Status::Working)
    } else if finished.contains(&s.id) {
        Some(Status::Finished)
    } else {
        None
    }
}

/// Pastille d'un dossier replié : l'état le plus pressant de ses sessions.
pub fn group_status(sessions: &[&SessionInfo], finished: &HashSet<String>) -> Option<Status> {
    sessions.iter().filter_map(|s| session_status(s, finished)).max()
}

/// Infobulle de la pastille d'une session.
pub fn status_tip(status: Status, waiting: Option<PendingKind>, agent: &str) -> String {
    match (status, waiting) {
        (Status::Waiting, Some(PendingKind::Question)) => format!("{agent} attend votre réponse à sa question"),
        (Status::Waiting, Some(PendingKind::Plan)) => format!("{agent} attend la validation de son plan"),
        (Status::Waiting, _) => format!("{agent} attend votre autorisation"),
        (Status::Working, _) => format!("{agent} travaille dans cette session"),
        (Status::Finished, _) => format!("{agent} a terminé : ouvrez la session pour voir le résultat"),
    }
}

/// Message annonçant une demande d'une session qui n'est pas à l'écran.
pub fn wait_text(title: &str, kind: PendingKind, agent: &str) -> String {
    let tip = status_tip(Status::Waiting, Some(kind), agent);
    let title = title.trim();
    match title.chars().count() {
        0 => format!("Hector Code : {tip}."),
        n if n > 60 => format!("«\u{a0}{}…\u{a0}» : {tip}.", title.chars().take(58).collect::<String>().trim_end()),
        _ => format!("«\u{a0}{title}\u{a0}» : {tip}."),
    }
}

/// Texte de la confirmation de suppression d'un dossier (`scratch` : groupe des sessions
/// sans dossier, dont les espaces de travail partent avec elles).
pub fn folder_confirm_text(name: &str, count: usize, busy: usize, scratch: bool) -> String {
    let mut text = match (scratch, count) {
        (true, 1) => "Supprimer la session sans dossier ?".to_owned(),
        (true, n) => format!("Supprimer les {n} sessions sans dossier ?"),
        (false, 1) => format!("Supprimer le dossier « {name} » de la liste, avec sa session ?"),
        (false, n) => format!("Supprimer le dossier « {name} » de la liste, avec ses {n} sessions ?"),
    };
    match busy {
        0 => {}
        1 => text.push_str(" La tâche en cours sera interrompue."),
        n => text.push_str(&format!(" Les {n} tâches en cours seront interrompues.")),
    }
    text.push_str(match (scratch, count) {
        (true, 1) => " Son espace de travail est effacé avec elle.",
        (true, _) => " Leurs espaces de travail sont effacés avec elles.",
        (false, _) => " Les fichiers du dossier ne sont pas touchés.",
    });
    text
}

/// Dossiers repliés lus dans les préférences.
pub fn read_collapsed(v: Option<&Value>) -> HashSet<String> {
    v.and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default()
}

struct Renaming {
    id: String,
    draft: String,
    focus: bool,
}

/// État local : recherche, dossiers repliés, renommage et suppression en cours.
#[derive(Default)]
pub struct SidebarState {
    pub filter: String,
    collapsed: Option<HashSet<String>>,
    renaming: Option<Renaming>,
    confirm: Option<String>,
    /// Dossier (clé) dont la suppression attend confirmation.
    confirm_folder: Option<String>,
    /// `/resume` : focus sur la recherche.
    pub focus_search: bool,
}

/// Ce que la barre doit dessiner.
pub struct SidebarView<'a> {
    pub sessions: &'a [Cow<'a, SessionInfo>],
    /// Sessions qui ont fini pendant que l'utilisateur était ailleurs (pastille bleue).
    pub finished: &'a HashSet<String>,
    pub active: Option<&'a str>,
    pub loaded: bool,
    pub user_name: &'a str,
    pub agent_name: &'a str,
}

const ROW_H: f32 = 34.0;
const HEAD_H: f32 = 34.0;
const USER_AREA_H: f32 = 49.0;

impl SidebarState {
    pub fn show(&mut self, ui: &mut Ui, shared: &mut Shared, view: &SidebarView<'_>) -> Vec<SideAction> {
        let mut actions = Vec::new();
        if self.collapsed.is_none() {
            self.collapsed = Some(read_collapsed(shared.prefs.get(COLLAPSED_KEY)));
        }
        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
        // En-tête : marque + sélecteur Chat | Code.
        Frame::new().inner_margin(Margin::same(14)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                paint::gradient_title(ui, "HectorLLM", heavy(16.0));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    hector_core::shared::mode_switch(ui, shared);
                });
            });
        });
        paint::rule(ui);
        Frame::new().inner_margin(Margin { left: 12, right: 12, top: 10, bottom: 6 }).show(ui, |ui| {
            if Btn::primary("Nouvelle session").icon("plus").fill_width().show(ui).clicked() {
                actions.push(SideAction::New);
            }
        });
        if !view.sessions.is_empty() {
            self.search(ui, view, &mut actions);
        }
        let scroll_h = (ui.available_height() - USER_AREA_H - update_card::reserved(ui)).max(40.0);
        ScrollArea::vertical().id_salt("code-sidebar-scroll").max_height(scroll_h).auto_shrink([false, false]).show(ui, |ui| {
            Frame::new().inner_margin(Margin { left: 8, right: 8, top: 4, bottom: 8 }).show(ui, |ui| {
                ui.set_width(ui.available_width());
                self.groups(ui, shared, view, &mut actions);
            });
        });
        update_card::show(ui, shared);
        user_area(ui, view.user_name, &mut actions);
        actions
    }

    fn search(&mut self, ui: &mut Ui, view: &SidebarView<'_>, actions: &mut Vec<SideAction>) {
        Frame::new().inner_margin(Margin { left: 12, right: 12, top: 2, bottom: 4 }).show(ui, |ui| {
            let id = Id::unique("code-session-search");
            let focused = ui.memory(|m| m.has_focus(id));
            let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 30.0), Sense::hover());
            ui.painter().rect(rect, CornerRadius::same(RADIUS_SM), BG, Stroke::new(1.0, BORDER), egui::StrokeKind::Inside);
            hector_core::widgets::focus_glow(ui, rect, RADIUS_SM, id, focused);
            icons::paint_centered(ui, pos2(rect.left() + 9.0 + 7.0, rect.center().y), 14.0, "search", MUTED);
            let field = Rect::from_min_max(pos2(rect.left() + 9.0 + 14.0 + 6.0, rect.top() + 1.0), pos2(rect.right() - 9.0, rect.bottom() - 1.0));
            let mut child = paint::child(ui, field, egui::Layout::left_to_right(egui::Align::Center));
            // Le thème impose 30 px aux widgets : le champ prend la hauteur de sa ligne, centrée.
            child.spacing_mut().interact_size.y = 0.0;
            let edit = TextEdit::singleline(&mut self.filter)
                .id(id)
                .frame(Frame::NONE)
                .margin(Margin::ZERO)
                .font(body(13.0))
                .text_color(*TEXT)
                .hint_text(egui::RichText::new("Rechercher une session…").size(13.0).color(MUTED))
                .desired_width(field.width());
            let resp = child.add(edit).accessible_name("Rechercher une session");
            if self.focus_search {
                resp.request_focus();
                self.focus_search = false;
            }
            if resp.has_focus() && ui.input(|i| i.key_pressed(Key::Escape)) {
                self.filter.clear();
            }
            if resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                if let Some(first) = group_sessions(view.sessions, &self.filter).first().and_then(|g| g.sessions.first()) {
                    actions.push(SideAction::Select(first.id.clone()));
                }
            }
        });
    }

    fn groups(&mut self, ui: &mut Ui, shared: &mut Shared, view: &SidebarView<'_>, actions: &mut Vec<SideAction>) {
        if !view.loaded {
            paint::empty_hint(ui, "Chargement…");
            return;
        }
        if view.sessions.is_empty() {
            paint::empty_hint(ui, "Aucune session. Ouvrez un dossier pour commencer.");
            return;
        }
        let groups = group_sessions(view.sessions, &self.filter);
        if groups.is_empty() {
            paint::empty_hint(ui, "Aucune session ne correspond.");
            return;
        }
        let active_key = view.active.and_then(|a| view.sessions.iter().find(|s| s.id == a)).map(|s| group_key(s));
        let filtering = !self.filter.trim().is_empty();
        // La session ouverte est marquée d'une pastille qui glisse d'une ligne à l'autre.
        let mut glide = Glide::begin(ui, Id::unique("code-sidebar-active"));
        let mut rank = 0usize;
        for (gi, g) in groups.iter().enumerate() {
            if gi > 0 {
                ui.add_space(2.0);
            }
            // Le dossier de la session active et les résultats d'une recherche restent dépliés.
            let forced = active_key.as_deref() == Some(g.key.as_str()) || filtering;
            let collapsed = self.collapsed.as_ref().is_some_and(|c| c.contains(&g.key));
            let open = !collapsed || forced;
            let head = group_head(ui, g, open, group_status(&g.sessions, view.finished));
            let (toggle, new_here) = (head.toggle, head.new_here);
            if head.delete {
                self.renaming = None;
                self.confirm = None;
                self.confirm_folder = Some(g.key.clone());
            }
            if self.confirm_folder.as_deref() == Some(g.key.as_str()) {
                self.folder_confirm(ui, shared, g, view, actions);
            }
            if toggle && !forced {
                let set = self.collapsed.get_or_insert_with(HashSet::new);
                if !set.remove(&g.key) {
                    set.insert(g.key.clone());
                }
                let mut list: Vec<&String> = set.iter().collect();
                list.sort();
                shared.prefs.set(COLLAPSED_KEY, json!(list));
            }
            if new_here {
                actions.push(if g.scratch { SideAction::NewScratch } else { SideAction::NewInFolder(g.root.clone()) });
            }
            // Sessions du dossier : elles se déplient en douceur.
            motion::reveal(ui, Id::unique(("code-group-body", &g.key)), open, |ui| {
                let top = ui.cursor().top();
                let left = ui.cursor().left();
                ui.add_space(2.0);
                ui.horizontal_top(|ui| {
                    ui.add_space(20.0);
                    ui.vertical(|ui| {
                        ui.set_width(ui.available_width());
                        for s in &g.sessions {
                            // Entrée de la ligne : glissement depuis la gauche, en cascade.
                            let (opacity, slide) = motion::row_in(ui.ctx(), Id::unique(("code-row-in", &s.id)), rank);
                            rank += 1;
                            let ((), painted) = motion::record(ui, opacity, |ui| self.session_row(ui, s, view, &mut glide, actions));
                            painted.transform(ui.ctx(), motion::offset(slide));
                        }
                    });
                });
                let bottom = ui.cursor().top();
                ui.painter().vline(left + 12.5, (top + 2.0)..=bottom, Stroke::new(1.0, BORDER));
                ui.add_space(6.0);
            });
        }
        glide.finish(ui, |rect, a| selection_shape(rect, RADIUS_SM, a));
    }

    fn session_row(&mut self, ui: &mut Ui, s: &SessionInfo, view: &SidebarView<'_>, glide: &mut Glide, actions: &mut Vec<SideAction>) {
        if self.confirm.as_deref() == Some(s.id.as_str()) {
            self.confirm_box(ui, s, actions);
            return;
        }
        let active = view.active == Some(s.id.as_str());
        let title = if s.title.is_empty() { "Nouvelle session" } else { s.title.as_str() };
        let width = ui.available_width();
        let (rect, resp) = ui.allocate_exact_size(vec2(width, ROW_H), Sense::click());
        resp.widget_info(|| WidgetInfo::selected(Role::Button, true, active, title));
        let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
        let hover = ui.rect_contains_pointer(rect);
        let renaming = self.renaming.as_ref().is_some_and(|r| r.id == s.id);
        // Session ouverte : pastille glissante (repère d'accent à gauche) ; les autres
        // s'éclairent en fondu au survol.
        if active {
            glide.set_target(rect);
        }
        // Loin de la zone visible, la ligne garde sa place mais n'est pas dessinée (comme dans le
        // Chat) ; un peu de marge, pour le passage au clavier d'une ligne à l'autre.
        if may_cull(ui) && !ui.is_rect_visible(rect.expand(4.0 * ROW_H)) && !resp.has_focus() && !renaming {
            return;
        }
        let h = motion::hover(ui.ctx(), resp.id, hover && !active);
        if h > 0.0 && ui.is_rect_visible(rect) {
            ui.painter().rect_filled(rect, CornerRadius::same(RADIUS_SM), BG_ELEV_2.gamma_multiply(h));
        }
        focus_ring(ui, &resp, RADIUS_SM);
        // Clavier : Entrée ouvre, F2 renomme, Suppr demande confirmation.
        if resp.has_focus() && !renaming {
            if ui.input(|i| i.key_pressed(Key::F2)) {
                self.start_rename(s);
            } else if ui.input(|i| i.key_pressed(Key::Delete)) {
                self.renaming = None;
                self.confirm_folder = None;
                self.confirm = Some(s.id.clone());
            }
        }
        let cy = rect.center().y;
        // Épingle à gauche ; à droite : renommer, supprimer (révélés au survol).
        let pin_rect = Rect::from_center_size(pos2(rect.left() + 8.0 + 9.0, cy), vec2(18.0, 24.0));
        let del_rect = Rect::from_center_size(pos2(rect.right() - 8.0 - 11.5, cy), vec2(23.0, 24.0));
        let ren_rect = Rect::from_center_size(pos2(del_rect.left() - 6.0 - 9.0, cy), vec2(18.0, 24.0));
        let pin_label = if s.pinned { format!("Désépingler « {title} »") } else { format!("Épingler « {title} »") };
        let pin = Ghost {
            tip: Some(if s.pinned { "Désépingler" } else { "Épingler" }),
            icon_size: 14.0,
            visible: s.pinned || hover,
            color: if s.pinned { *ACCENT } else { MUTED.gamma_multiply(0.7) },
            hover_color: *ACCENT,
            hover_fill: None,
            radius: RADIUS_XS,
            ..Ghost::new("pin", &pin_label)
        }
        .show_at(ui, pin_rect, Id::unique(("code-pin", &s.id)));
        if pin.clicked() {
            actions.push(SideAction::TogglePin(s.id.clone()));
        }
        let ren_label = format!("Renommer « {title} »");
        let ren = Ghost { tip: Some("Renommer"), icon_size: 14.0, visible: hover && !renaming, hover_color: *ACCENT, hover_fill: None, radius: RADIUS_XS, ..Ghost::new("pencil", &ren_label) }
            .show_at(ui, ren_rect, Id::unique(("code-rename", &s.id)));
        if ren.clicked() {
            self.start_rename(s);
        }
        let del_label = format!("Supprimer « {title} »");
        let del = Ghost { tip: Some("Supprimer"), visible: hover && !renaming, hover_color: *DANGER, hover_fill: None, radius: RADIUS_XS, ..Ghost::new("trash", &del_label) }
            .show_at(ui, del_rect, Id::unique(("code-delete", &s.id)));
        if del.clicked() {
            self.renaming = None;
            self.confirm_folder = None;
            self.confirm = Some(s.id.clone());
        }
        // Pastille d'état : travaille, attend une action, a fini (le mode de permission,
        // lui, se lit dans l'en-tête de la session).
        let mut right = if hover && !renaming { ren_rect.left() - 6.0 } else { rect.right() - 8.0 };
        if let Some(status) = session_status(s, view.finished) {
            let c = pos2(right - 4.0, cy);
            paint::status_dot(ui, c, status, Id::unique(("code-status", &s.id)));
            let dot = ui.interact(Rect::from_center_size(c, vec2(12.0, 12.0)), Id::unique(("code-busy", &s.id)), Sense::hover());
            dot.widget_info(|| WidgetInfo::labeled(Role::Image, true, status.label()));
            dot.on_hover_text(status_tip(status, s.waiting, view.agent_name));
            right -= 8.0 + 6.0;
        }
        let text_rect = Rect::from_min_max(pos2(pin_rect.right() + 6.0, rect.top()), pos2(right, rect.bottom()));
        if renaming {
            self.rename_field(ui, Rect::from_min_max(text_rect.min, pos2(rect.right() - 6.0, rect.bottom())), actions);
        } else {
            let lit = motion::toward(ui.ctx(), resp.id.with("lit"), active || hover, motion::FAST);
            let color = motion::mix(TEXT_DIM, TEXT, lit);
            let galley = paint::one_line(ui, title, body(13.5), color, text_rect.width());
            let elided = galley.elided;
            paint::galley_left_center(ui, text_rect.left(), cy, galley, color);
            if elided {
                ui.interact(text_rect, Id::unique(("code-title", &s.id)), Sense::hover()).on_hover_text(title);
            }
            if resp.double_clicked() {
                self.start_rename(s);
            } else if resp.clicked() || (resp.has_focus() && ui.input(|i| i.key_pressed(Key::Enter))) {
                actions.push(SideAction::Select(s.id.clone()));
            }
        }
    }

    fn start_rename(&mut self, s: &SessionInfo) {
        self.confirm = None;
        self.confirm_folder = None;
        self.renaming = Some(Renaming { id: s.id.clone(), draft: s.title.clone(), focus: true });
    }

    /// Champ de renommage : Entrée ou perte du focus valide, Échap annule.
    fn rename_field(&mut self, ui: &mut Ui, rect: Rect, actions: &mut Vec<SideAction>) {
        let Some(r) = self.renaming.as_mut() else { return };
        let field = Rect::from_min_max(pos2(rect.left() - 2.0, rect.center().y - 13.0), pos2(rect.right(), rect.center().y + 13.0));
        ui.painter().rect(field, CornerRadius::same(RADIUS_XS), BG, Stroke::new(1.0, ACCENT), egui::StrokeKind::Inside);
        let id = Id::unique(("code-rename-field", &r.id));
        let edit = TextEdit::singleline(&mut r.draft).id(id).frame(Frame::NONE).font(body(13.5)).text_color(*TEXT).desired_width(field.width() - 12.0).margin(Margin::ZERO).char_limit(200);
        let mut child = paint::child(ui, field.shrink2(vec2(6.0, 3.0)), egui::Layout::left_to_right(egui::Align::Center));
        child.spacing_mut().interact_size.y = 0.0;
        let resp = child.add(edit).accessible_name("Nouveau titre de la session");
        if r.focus {
            resp.request_focus();
            r.focus = false;
            return;
        }
        if resp.lost_focus() {
            let cancel = ui.input(|i| i.key_pressed(Key::Escape));
            let draft = r.draft.trim().to_owned();
            let id = r.id.clone();
            self.renaming = None;
            if !cancel && !draft.is_empty() {
                actions.push(SideAction::Rename(id, draft));
            }
        }
    }

    /// Confirmation sur place de la suppression d'une session.
    fn confirm_box(&mut self, ui: &mut Ui, s: &SessionInfo, actions: &mut Vec<SideAction>) {
        let width = ui.available_width();
        ui.add_space(2.0);
        let inner = Frame::new()
            .fill(ui.visuals().panel_fill.blend(DANGER.gamma_multiply(0.07)))
            .stroke(Stroke::new(1.0, DANGER))
            .corner_radius(RADIUS_SM)
            .inner_margin(Margin::symmetric(10, 9))
            .show(ui, |ui| {
                ui.set_width(width - 22.0);
                ui.spacing_mut().item_spacing = vec2(6.0, 8.0);
                let mut text = format!("Supprimer « {} » ?", s.title);
                if s.busy {
                    text.push_str(" La tâche en cours sera interrompue.");
                }
                // Une session sans dossier emporte son espace de travail, qui n'était qu'à elle.
                text.push_str(if s.scratch { " Son espace de travail est effacé avec elle." } else { " Les fichiers du dossier ne sont pas touchés." });
                let g = paint::wrapped(ui, &text, body(12.5), TEXT, width - 22.0);
                let (r, resp) = ui.allocate_exact_size(g.size(), Sense::hover());
                resp.widget_info(|| WidgetInfo::labeled(Role::Label, true, &text));
                ui.painter().galley(r.min, g, *TEXT);
                ui.horizontal(|ui| {
                    let del = Btn::danger("Supprimer").small().show(ui);
                    if del.clicked() {
                        self.confirm = None;
                        actions.push(SideAction::Delete(s.id.clone()));
                    }
                    if Btn::ghost("Annuler").small().show(ui).clicked() || ui.input(|i| i.key_pressed(Key::Escape)) {
                        self.confirm = None;
                    }
                });
            });
        inner.response.widget_info(|| WidgetInfo::labeled(Role::AlertDialog, true, "Confirmer la suppression"));
        ui.add_space(2.0);
    }

    /// Confirmation sur place de la suppression d'un dossier : toutes ses sessions (même
    /// celles qu'une recherche cache), pas ses fichiers.
    fn folder_confirm(&mut self, ui: &mut Ui, shared: &mut Shared, g: &Group<'_>, view: &SidebarView<'_>, actions: &mut Vec<SideAction>) {
        let all = folder_sessions(view.sessions, &g.key);
        if all.is_empty() {
            self.confirm_folder = None;
            return;
        }
        let busy = all.iter().filter(|s| s.busy).count();
        let text = folder_confirm_text(&group_name(g), all.len(), busy, g.scratch);
        let width = ui.available_width();
        ui.add_space(2.0);
        let inner = Frame::new()
            .fill(ui.visuals().panel_fill.blend(DANGER.gamma_multiply(0.07)))
            .stroke(Stroke::new(1.0, DANGER))
            .corner_radius(RADIUS_SM)
            .inner_margin(Margin::symmetric(10, 9))
            .show(ui, |ui| {
                ui.set_width(width - 22.0);
                ui.spacing_mut().item_spacing = vec2(6.0, 8.0);
                let gal = paint::wrapped(ui, &text, body(12.5), TEXT, width - 22.0);
                let (r, resp) = ui.allocate_exact_size(gal.size(), Sense::hover());
                resp.widget_info(|| WidgetInfo::labeled(Role::Label, true, &text));
                ui.painter().galley(r.min, gal, *TEXT);
                ui.horizontal(|ui| {
                    if Btn::danger(if g.scratch { "Supprimer les sessions" } else { "Supprimer le dossier" }).small().show(ui).clicked() {
                        self.confirm_folder = None;
                        actions.push(SideAction::DeleteFolder(all.iter().map(|s| s.id.clone()).collect()));
                        // Le dossier quitte la liste : son repli mémorisé aussi.
                        if let Some(set) = self.collapsed.as_mut() {
                            if set.remove(&g.key) {
                                let mut list: Vec<&String> = set.iter().collect();
                                list.sort();
                                shared.prefs.set(COLLAPSED_KEY, json!(list));
                            }
                        }
                    }
                    if Btn::ghost("Annuler").small().show(ui).clicked() || ui.input(|i| i.key_pressed(Key::Escape)) {
                        self.confirm_folder = None;
                    }
                });
            });
        inner.response.widget_info(|| WidgetInfo::labeled(Role::AlertDialog, true, "Confirmer la suppression du dossier"));
        ui.add_space(4.0);
    }
}

/// Ce que l'utilisateur a demandé sur l'en-tête d'un dossier.
struct HeadOut {
    /// Déplier ou replier.
    toggle: bool,
    /// Nouvelle session dans ce dossier.
    new_here: bool,
    /// Supprimer le dossier (demande la confirmation).
    delete: bool,
}

/// En-tête d'un dossier : déplier ou replier ; au survol, nouvelle session ici et
/// suppression du dossier (aussi par la touche Suppr).
fn group_head(ui: &mut Ui, g: &Group<'_>, open: bool, status: Option<Status>) -> HeadOut {
    let width = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(vec2(width, HEAD_H), Sense::click());
    let name = group_name(g);
    let label = if g.scratch { "Sessions sans dossier".to_owned() } else { format!("Dossier {name} ({})", g.root) };
    resp.widget_info(|| WidgetInfo::selected(Role::Button, true, open, &label));
    let tip = if g.scratch { "Sessions sans dossier : chacune travaille dans un espace vide qui n’est qu’à elle" } else { g.root.as_str() };
    let resp = resp.on_hover_text(tip).on_hover_cursor(CursorIcon::PointingHand);
    let hover = ui.rect_contains_pointer(rect);
    let h = motion::hover(ui.ctx(), resp.id, hover);
    if h > 0.0 {
        ui.painter().rect_filled(rect, CornerRadius::same(RADIUS_SM), BG_ELEV_2.gamma_multiply(h));
    }
    focus_ring(ui, &resp, RADIUS_SM);
    let cy = rect.center().y;
    let mut x = rect.left() + 8.0;
    let turn = motion::toward(ui.ctx(), resp.id.with("chevron"), open, motion::BASE);
    icons::paint_rotated(ui, pos2(x + 7.0, cy), 14.0, "chevron-right", TEXT, std::f32::consts::FRAC_PI_2 * turn);
    x += 14.0 + 6.0;
    let icon = if g.scratch { "folder-dashed" } else if open { "folder-open" } else { "folder" };
    icons::paint_centered(ui, pos2(x + 7.5, cy), 15.0, icon, ACCENT);
    x += 15.0 + 6.0;
    let plus_rect = Rect::from_center_size(pos2(rect.right() - 8.0 - 10.5, cy), vec2(21.0, 21.0));
    let del_rect = plus_rect.translate(vec2(-21.0 - 2.0, 0.0));
    let mut right = if hover { del_rect.left() - 6.0 } else { plus_rect.left() - 6.0 };
    // Replié : l'état le plus pressant de ses sessions.
    if let Some(status) = status.filter(|_| !open) {
        paint::status_dot(ui, pos2(right - 4.0, cy), status, Id::unique(("code-group-status", &g.key)));
        right -= 8.0 + 6.0;
    }
    let galley = paint::one_line(ui, &name, strong(13.5), TEXT, right - x);
    paint::galley_left_center(ui, x, cy, galley, TEXT);
    let plus_label = if g.scratch { "Nouvelle session sans dossier".to_owned() } else { format!("Nouvelle session dans {}", g.root) };
    let plus = Ghost { visible: hover, ..Ghost::new("plus", &plus_label) }.show_at(ui, plus_rect, Id::unique(("code-new-in", &g.key)));
    let del_label = if g.scratch { "Supprimer les sessions sans dossier".to_owned() } else { format!("Supprimer le dossier « {name} » et ses sessions") };
    let del_tip = if g.scratch { "Supprimer les sessions sans dossier" } else { "Supprimer le dossier et ses sessions" };
    let del = Ghost { tip: Some(del_tip), visible: hover, hover_color: *DANGER, hover_fill: None, ..Ghost::new("trash", &del_label) }
        .show_at(ui, del_rect, Id::unique(("code-delete-folder", &g.key)));
    let keyboard = resp.has_focus() && ui.input(|i| i.key_pressed(Key::Enter) || i.key_pressed(Key::Space));
    let delete_key = resp.has_focus() && ui.input(|i| i.key_pressed(Key::Delete));
    HeadOut { toggle: resp.clicked() || keyboard, new_here: plus.clicked(), delete: del.clicked() || delete_key }
}

/// Zone utilisateur (bas de la barre) : ouvre les réglages.
fn user_area(ui: &mut Ui, user_name: &str, actions: &mut Vec<SideAction>) {
    paint::rule(ui);
    let width = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(vec2(width, USER_AREA_H - 1.0), Sense::click());
    resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, "Réglages"));
    let resp = resp.on_hover_text("Réglages").on_hover_cursor(CursorIcon::PointingHand);
    let h = motion::hover(ui.ctx(), resp.id, resp.hovered());
    if h > 0.0 {
        ui.painter().rect_filled(rect, CornerRadius::ZERO, BG_ELEV_2.gamma_multiply(h));
    }
    let cy = rect.center().y;
    let avatar = pos2(rect.left() + 12.0 + 14.0, cy);
    ui.painter().circle_filled(avatar, 14.0, ACCENT);
    let initial = user_name.chars().next().map(|c| c.to_uppercase().collect::<String>()).unwrap_or_else(|| "?".into());
    ui.painter().text(avatar, Align2::CENTER_CENTER, initial, heavy(13.0), *ON_ACCENT);
    let name = if user_name.is_empty() { "Utilisateur" } else { user_name };
    let x = rect.left() + 12.0 + 28.0 + 10.0;
    let gear_x = rect.right() - 12.0 - 8.0;
    let galley = paint::one_line(ui, name, strong(14.0), TEXT, gear_x - 8.0 - 10.0 - x);
    paint::galley_left_center(ui, x, cy, galley, TEXT);
    // L'engrenage fait un sixième de tour au survol.
    let spin = motion::toward_eased(ui.ctx(), resp.id.with("gear"), resp.hovered(), motion::ENTER, motion::firm);
    icons::paint_rotated(ui, pos2(gear_x, cy), 16.0, "settings", motion::mix(MUTED, TEXT, h), std::f32::consts::FRAC_PI_3 * spin);
    focus_ring(ui, &resp, RADIUS_SM);
    if resp.clicked() {
        actions.push(SideAction::OpenSettings);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(id: &str, root: &str, updated: i64, pinned: bool) -> SessionInfo {
        SessionInfo { id: id.into(), title: format!("Titre {id}"), root: root.into(), updated_at: updated, pinned, ..Default::default() }
    }

    #[test]
    fn base_names() {
        assert_eq!(base_name("C:\\dev\\app"), "app");
        assert_eq!(base_name("C:\\dev\\app\\"), "app");
        assert_eq!(base_name("/home/alex/projet/"), "projet");
        assert_eq!(base_name("C:\\"), "C:");
        assert_eq!(base_name(""), "");
    }

    #[test]
    fn groups_by_folder_pinned_first() {
        let list = vec![s("a", "C:\\dev\\app", 5, false), s("b", "c:/DEV/app/", 9, false), s("c", "C:\\autre", 7, true), s("d", "D:\\x", 20, false)];
        let g = group_sessions(&list, "");
        let keys: Vec<&str> = g.iter().map(|g| g.key.as_str()).collect();
        assert_eq!(keys, ["c:/autre", "d:/x", "c:/dev/app"], "épinglé d'abord, puis le plus récent");
        assert_eq!(g[2].sessions.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["a", "b"], "même dossier malgré la casse et les séparateurs");
        assert_eq!(g[2].root, "C:\\dev\\app", "chemin de la première session");
        assert_eq!(g[2].updated_at, 9);
    }

    #[test]
    fn filter_on_title_or_path() {
        let list = vec![s("a", "C:\\dev\\app", 5, false), s("b", "C:\\autre", 9, false)];
        assert_eq!(group_sessions(&list, "titre a").len(), 1);
        assert_eq!(group_sessions(&list, "AUTRE")[0].sessions[0].id, "b");
        assert!(group_sessions(&list, "rien").is_empty());
        let busy = vec![SessionInfo { busy: true, ..s("x", "C:\\p", 1, false) }];
        assert!(group_sessions(&busy, "")[0].busy);
    }

    #[test]
    fn folder_sessions_ignore_the_filter() {
        let list = vec![s("a", "C:\\dev\\app", 5, false), s("b", "c:/DEV/app/", 9, false), s("c", "C:\\autre", 7, true)];
        let key = path_key("C:\\dev\\app");
        let ids: Vec<&str> = folder_sessions(&list, &key).iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, ["a", "b"], "même dossier malgré la casse et les séparateurs");
        assert!(folder_sessions(&list, "d:/rien").is_empty());
    }

    #[test]
    fn folder_confirmation_counts_sessions_and_running_tasks() {
        assert_eq!(folder_confirm_text("app", 1, 0, false), "Supprimer le dossier « app » de la liste, avec sa session ? Les fichiers du dossier ne sont pas touchés.");
        assert_eq!(
            folder_confirm_text("app", 3, 2, false),
            "Supprimer le dossier « app » de la liste, avec ses 3 sessions ? Les 2 tâches en cours seront interrompues. Les fichiers du dossier ne sont pas touchés."
        );
        assert!(folder_confirm_text("app", 2, 1, false).contains(" La tâche en cours sera interrompue."));
        assert_eq!(folder_confirm_text("Sans dossier", 2, 0, true), "Supprimer les 2 sessions sans dossier ? Leurs espaces de travail sont effacés avec elles.");
    }

    #[test]
    fn sessions_without_folder_share_one_group() {
        let free = |id: &str, at: i64| SessionInfo { scratch: true, ..s(id, &format!("C:\\data\\code-scratch\\{id}"), at, false) };
        let list = vec![free("x", 3), s("a", "C:\\dev\\app", 5, false), free("y", 9)];
        let g = group_sessions(&list, "");
        assert_eq!(g.len(), 2);
        let scratch = g.iter().find(|g| g.scratch).expect("groupe sans dossier");
        assert_eq!(scratch.sessions.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["x", "y"], "un seul groupe, pas un par espace");
        assert_eq!(group_name(scratch), "Sans dossier");
        assert_eq!(folder_sessions(&list, SCRATCH_KEY).len(), 2);
        assert_eq!(group_sessions(&list, "sans dossier").len(), 1, "la recherche trouve le groupe");
        assert!(group_sessions(&list, "code-scratch").is_empty(), "le chemin interne n'est pas cherché");
    }

    #[test]
    fn status_dots_follow_the_most_pressing_state() {
        let mut finished = HashSet::new();
        finished.insert("fini".to_owned());
        let idle = s("calme", "C:\\p", 1, false);
        let done = s("fini", "C:\\p", 1, false);
        let busy = SessionInfo { busy: true, ..s("occupee", "C:\\p", 1, false) };
        let wait = SessionInfo { busy: true, waiting: Some(PendingKind::Plan), ..s("attente", "C:\\p", 1, false) };
        assert_eq!(session_status(&idle, &finished), None);
        assert_eq!(session_status(&done, &finished), Some(Status::Finished));
        assert_eq!(session_status(&busy, &finished), Some(Status::Working));
        assert_eq!(session_status(&wait, &finished), Some(Status::Waiting), "l'attente l'emporte sur le travail");
        assert_eq!(group_status(&[&idle, &done], &finished), Some(Status::Finished));
        assert_eq!(group_status(&[&done, &busy], &finished), Some(Status::Working));
        assert_eq!(group_status(&[&done, &busy, &wait], &finished), Some(Status::Waiting));
        assert_eq!(group_status(&[&idle], &finished), None);
        assert_eq!(status_tip(Status::Waiting, Some(PendingKind::Plan), "Hector"), "Hector attend la validation de son plan");
        assert_eq!(status_tip(Status::Waiting, Some(PendingKind::Permission), "Hector"), "Hector attend votre autorisation");
        assert_eq!(wait_text("Installer ComfyUI", PendingKind::Permission, "Hector"), "«\u{a0}Installer ComfyUI\u{a0}» : Hector attend votre autorisation.");
        assert_eq!(wait_text(" ", PendingKind::Question, "Hector"), "Hector Code : Hector attend votre réponse à sa question.");
        assert!(wait_text(&"é".repeat(90), PendingKind::Plan, "Hector").starts_with(&format!("«\u{a0}{}…\u{a0}» : ", "é".repeat(58))));
    }

    #[test]
    fn collapsed_list_from_prefs() {
        let set = read_collapsed(Some(&json!(["c:/a", 3, "c:/b"])));
        assert!(set.contains("c:/a") && set.contains("c:/b") && set.len() == 2);
        assert!(read_collapsed(None).is_empty());
        assert!(read_collapsed(Some(&json!("x"))).is_empty());
    }
}
