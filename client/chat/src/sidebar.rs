//! Barre latérale « à la Claude Desktop » (`Sidebar.jsx`) : sélecteur Chat | Code,
//! nouvelle discussion, tâches planifiées (et notifications de leurs exécutions),
//! recherche (`search.rs`, ses résultats prennent la place des listes), section Projets
//! (dossiers repliables partageant un contexte), section Discussions (libres), zone
//! utilisateur qui ouvre les réglages.
//!
//! Mouvement : la discussion ouverte est marquée d'une pastille qui glisse d'une ligne à
//! l'autre ; les lignes entrent en cascade, les projets se déplient en douceur.

use std::collections::HashSet;

use egui::{Align2, CornerRadius, CursorIcon, Frame, Id, Margin, Rect, Response, Role, ScrollArea, Sense, Stroke, TextEdit, Ui, WidgetInfo, pos2, vec2};
use hector_core::theme::*;
use hector_core::util::ellipsize;
use hector_core::motion::{self, Glide};
use hector_core::widgets::{Btn, Tone, focus_ring, may_cull, selection_shape};
use hector_core::{Shared, icons, update_card};

use crate::model::{Conversation, Project};
use crate::paint::{self, Ghost};
use crate::schedules::Run;
use crate::search::Search;

/// Ce que l'utilisateur a demandé dans la barre latérale.
#[derive(Clone, Debug, PartialEq)]
pub enum SideAction {
    Select(String),
    NewDiscussion,
    NewInProject(String),
    Rename(String, String),
    Delete(String),
    TogglePin(String),
    NewProject,
    EditProject(String),
    OpenSettings,
    /// Fenêtre des tâches planifiées.
    OpenSchedules,
    /// Conversation écrite par une tâche planifiée (notification).
    OpenRun { run: i64, conversation: String },
    /// Masquer la notification d'une exécution.
    DismissRun(i64),
    /// Résultat de recherche : la discussion, et le message trouvé.
    OpenFound { conversation: String, message: Option<String> },
}

/// Groupe « projet » de la barre latérale.
#[derive(Debug)]
pub struct ProjectGroup<'a> {
    pub project: &'a Project,
    pub open: bool,
    pub conversations: Vec<&'a Conversation>,
}

/// Contenu de la barre latérale, prêt à dessiner.
#[derive(Debug)]
pub struct Grouped<'a> {
    pub projects: Vec<ProjectGroup<'a>>,
    pub standalone: Vec<&'a Conversation>,
}

/// Regroupe les discussions par projet (ordre des projets : création ; ordre des
/// discussions : celui de la liste, épinglées puis récentes). Le projet de la
/// discussion active est toujours déplié. Une discussion dont le projet est
/// inconnu reste visible parmi les discussions libres.
pub fn group<'a>(projects: &'a [Project], conversations: &'a [Conversation], active: Option<&str>, expanded: &HashSet<String>) -> Grouped<'a> {
    let known: HashSet<&str> = projects.iter().map(|p| p.id.as_str()).collect();
    let active_project = active.and_then(|a| conversations.iter().find(|c| c.id == a)).and_then(Conversation::project);
    let projects = projects
        .iter()
        .map(|p| ProjectGroup {
            project: p,
            open: expanded.contains(&p.id) || active_project == Some(p.id.as_str()),
            conversations: conversations.iter().filter(|c| c.project() == Some(p.id.as_str())).collect(),
        })
        .collect();
    let standalone = conversations.iter().filter(|c| c.project().is_none_or(|p| !known.contains(p))).collect();
    Grouped { projects, standalone }
}

/// État local : projets dépliés, renommage en cours.
#[derive(Default)]
pub struct SidebarState {
    pub expanded: HashSet<String>,
    search: Search,
    renaming: Option<Renaming>,
    /// Rang de la ligne dessinée (cascade d'entrée), remis à zéro à chaque image.
    row: usize,
}

struct Renaming {
    id: String,
    draft: String,
    focus: bool,
}

pub struct SidebarView<'a> {
    pub projects: &'a [Project],
    pub conversations: &'a [Conversation],
    pub active: Option<&'a str>,
    pub user_name: &'a str,
    /// Discussions qui écrivent une réponse en ce moment (pastille) : elles répondent
    /// en parallèle, celle qui est ouverte comme les autres.
    pub streaming: &'a HashSet<&'a str>,
    /// Exécutions de tâches planifiées à signaler (les plus récentes d'abord).
    pub runs: &'a [Run],
    /// Un menu est ouvert par-dessus la fenêtre : Échap et Ctrl+F ne sont pas pour la recherche.
    pub covered: bool,
}

const ROW_H: f32 = 38.0;
const USER_AREA_H: f32 = 49.0;

impl SidebarState {
    /// Dessine la barre latérale dans `ui` (déjà dans le panneau de gauche).
    pub fn show(&mut self, ui: &mut Ui, shared: &mut Shared, view: &SidebarView<'_>) -> Vec<SideAction> {
        let mut actions = Vec::new();
        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
        // En-tête : marque + sélecteur Chat | Code.
        Frame::new().inner_margin(Margin::same(14)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                brand(ui);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    hector_core::shared::mode_switch(ui, shared);
                });
            });
        });
        rule(ui);
        // Nouvelle discussion.
        Frame::new().inner_margin(Margin { left: 12, right: 12, top: 10, bottom: 6 }).show(ui, |ui| {
            if Btn::primary("Nouvelle discussion").icon("plus").fill_width().show(ui).clicked() {
                actions.push(SideAction::NewDiscussion);
            }
        });
        // Tâches planifiées et notifications de leurs exécutions.
        Frame::new().inner_margin(Margin { left: 8, right: 8, top: 0, bottom: 4 }).show(ui, |ui| {
            ui.set_width(ui.available_width());
            if nav_row(ui, "clock", "Tâches planifiées").clicked() {
                actions.push(SideAction::OpenSchedules);
            }
            for r in view.runs {
                run_notice(ui, r, &mut actions);
            }
        });
        Frame::new().inner_margin(Margin { left: 12, right: 12, top: 2, bottom: 6 }).show(ui, |ui| {
            self.search.field(ui, &shared.api, view.covered, &mut actions);
        });
        for text in self.search.new_texts() {
            shared.fonts.ensure(ui.ctx(), text);
        }
        // Liste défilante.
        let scroll_h = (ui.available_height() - USER_AREA_H - update_card::reserved(ui)).max(40.0);
        // Les listes gardent leur défilement pendant une recherche.
        let salt = if self.search.is_open() { "chat-search-scroll" } else { "chat-sidebar-scroll" };
        ScrollArea::vertical().id_salt(salt).max_height(scroll_h).auto_shrink([false, false]).show(ui, |ui| {
            Frame::new().inner_margin(Margin { left: 8, right: 8, top: 4, bottom: 8 }).show(ui, |ui| {
                ui.set_width(ui.available_width());
                if self.search.is_open() {
                    self.search.list(ui, &mut actions);
                } else {
                    self.lists(ui, view, &mut actions);
                }
            });
        });
        update_card::show(ui, shared);
        user_area(ui, view.user_name, &mut actions);
        actions
    }

    fn lists(&mut self, ui: &mut Ui, view: &SidebarView<'_>, actions: &mut Vec<SideAction>) {
        let grouped = group(view.projects, view.conversations, view.active, &self.expanded);
        self.row = 0;
        let mut glide = Glide::begin(ui, Id::unique("chat-sidebar-active"));
        // --- Projets ---
        if section_head(ui, "Projets", Some(("Nouveau projet", "plus"))) {
            actions.push(SideAction::NewProject);
        }
        if grouped.projects.is_empty() {
            empty_hint(ui, "Aucun projet", false);
        }
        for g in &grouped.projects {
            let (toggle, edit) = project_head(ui, g.project, g.open);
            if toggle {
                if !self.expanded.remove(&g.project.id) {
                    self.expanded.insert(g.project.id.clone());
                }
            }
            if edit {
                actions.push(SideAction::EditProject(g.project.id.clone()));
            }
            // Contenu du projet : il se déplie et se replie en douceur.
            motion::reveal(ui, Id::unique(("chat-project-body", &g.project.id)), g.open, |ui| {
                let top = ui.cursor().top();
                let left = ui.cursor().left();
                ui.add_space(2.0);
                ui.horizontal_top(|ui| {
                    ui.add_space(21.0);
                    ui.vertical(|ui| {
                        ui.set_width(ui.available_width());
                        if new_in_project(ui, &g.project.name).clicked() {
                            actions.push(SideAction::NewInProject(g.project.id.clone()));
                        }
                        if g.conversations.is_empty() {
                            empty_hint(ui, "Projet vide", true);
                        }
                        for c in &g.conversations {
                            self.conv_item(ui, c, view.active == Some(c.id.as_str()), view.streaming.contains(c.id.as_str()), &mut glide, actions);
                        }
                    });
                });
                let bottom = ui.cursor().top();
                ui.painter().vline(left + 12.5, (top + 2.0)..=bottom, Stroke::new(1.0, BORDER));
                ui.add_space(6.0);
            });
        }
        // --- Discussions libres ---
        section_head(ui, "Discussions", None);
        if grouped.standalone.is_empty() {
            empty_hint(ui, "Aucune discussion", false);
        }
        for c in &grouped.standalone {
            self.conv_item(ui, c, view.active == Some(c.id.as_str()), view.streaming.contains(c.id.as_str()), &mut glide, actions);
        }
        glide.finish(ui, |rect, a| selection_shape(rect, RADIUS_SM, a));
    }

    #[allow(clippy::too_many_arguments)]
    fn conv_item(&mut self, ui: &mut Ui, c: &Conversation, active: bool, streaming: bool, glide: &mut Glide, actions: &mut Vec<SideAction>) {
        let width = ui.available_width();
        let (rect, resp) = ui.allocate_exact_size(vec2(width, ROW_H), Sense::click());
        if active {
            glide.set_target(rect);
        }
        // Entrée de la ligne : elle glisse depuis la gauche, en cascade avec ses voisines.
        let rank = self.row;
        self.row += 1;
        let (opacity, slide) = motion::row_in(ui.ctx(), Id::unique(("chat-row-in", &c.id)), rank);
        // Loin de la zone visible, la ligne garde sa place mais n'est pas dessinée : la liste entière
        // l'était à chaque image. Un peu de marge, pour le passage au clavier d'une ligne à l'autre.
        if may_cull(ui) && !ui.is_rect_visible(rect.expand(4.0 * ROW_H)) && !resp.has_focus() && self.renaming.as_ref().is_none_or(|r| r.id != c.id) {
            return;
        }
        let ((), painted) = motion::record(ui, opacity, |ui| self.conv_row(ui, c, rect, resp, active, streaming, actions));
        painted.transform(ui.ctx(), motion::offset(slide));
    }

    #[allow(clippy::too_many_arguments)]
    fn conv_row(&mut self, ui: &mut Ui, c: &Conversation, rect: Rect, resp: Response, active: bool, streaming: bool, actions: &mut Vec<SideAction>) {
        let title = c.title.clone();
        resp.widget_info(|| WidgetInfo::selected(Role::Button, true, active, &title));
        let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
        let row_hover = ui.rect_contains_pointer(rect);
        let renaming = self.renaming.as_ref().is_some_and(|r| r.id == c.id);
        // La discussion ouverte est marquée par la pastille glissante ; les autres
        // s'éclairent en fondu au survol.
        let h = motion::hover(ui.ctx(), resp.id, row_hover && !active);
        if h > 0.0 && ui.is_rect_visible(rect) {
            ui.painter().rect_filled(rect, CornerRadius::same(RADIUS_SM), BG_ELEV_2.gamma_multiply(h));
        }
        focus_ring(ui, &resp, RADIUS_SM);
        // Épingle (à gauche), corbeille (à droite).
        let pin_rect = Rect::from_center_size(pos2(rect.left() + 10.0 + 9.0, rect.center().y), vec2(18.0, 24.0));
        let del_rect = Rect::from_center_size(pos2(rect.right() - 10.0 - 11.5, rect.center().y), vec2(23.0, 24.0));
        let pin_label = if c.pinned { format!("Désépingler « {} »", c.title) } else { format!("Épingler « {} »", c.title) };
        let pin = Ghost {
            tip: Some(if c.pinned { "Désépingler" } else { "Épingler" }),
            icon_size: 14.0,
            visible: c.pinned || row_hover,
            color: if c.pinned { *ACCENT } else { MUTED.gamma_multiply(0.7) },
            hover_color: *ACCENT,
            hover_fill: None,
            radius: RADIUS_XS,
            ..Ghost::new("pin", &pin_label)
        }
        .show_at(ui, pin_rect, Id::unique(("conv-pin", &c.id)));
        if pin.clicked() {
            actions.push(SideAction::TogglePin(c.id.clone()));
        }
        let del_label = format!("Supprimer « {} »", c.title);
        let del = Ghost {
            tip: Some("Supprimer"),
            visible: row_hover && !renaming,
            hover_color: *DANGER,
            hover_fill: None,
            radius: RADIUS_XS,
            ..Ghost::new("trash", &del_label)
        }
        .show_at(ui, del_rect, Id::unique(("conv-del", &c.id)));
        if del.clicked() {
            actions.push(SideAction::Delete(c.id.clone()));
        }
        // Pastille « réponse en cours » : la discussion répond même si elle n'est pas ouverte.
        let dot_w = if streaming { 16.0 } else { 0.0 };
        if streaming {
            let center = pos2(del_rect.left() - 6.0 - 8.0, rect.center().y);
            busy_dot(ui, center, &c.id, &c.title);
        }
        let text_rect = Rect::from_min_max(pos2(pin_rect.right() + 6.0, rect.top()), pos2(del_rect.left() - 6.0 - dot_w, rect.bottom()));
        if renaming {
            self.rename_field(ui, text_rect, actions);
        } else {
            let lit = motion::toward(ui.ctx(), resp.id.with("lit"), active || row_hover, motion::FAST);
            let color = motion::mix(TEXT_DIM, TEXT, lit);
            let galley = paint::one_line(ui, &c.title, body(14.0), color, text_rect.width());
            let elided = galley.elided;
            paint::galley_left_center(ui, text_rect.left(), text_rect.center().y, galley, color);
            if elided {
                ui.interact(text_rect, Id::unique(("conv-title", &c.id)), Sense::hover()).on_hover_text(&c.title);
            }
            if resp.double_clicked() {
                self.renaming = Some(Renaming { id: c.id.clone(), draft: c.title.clone(), focus: true });
            } else if resp.clicked() {
                actions.push(SideAction::Select(c.id.clone()));
            }
        }
    }

    /// Champ de renommage : Entrée ou perte du focus valide, Échap annule.
    fn rename_field(&mut self, ui: &mut Ui, rect: Rect, actions: &mut Vec<SideAction>) {
        let Some(r) = self.renaming.as_mut() else { return };
        let field = Rect::from_min_max(pos2(rect.left() - 2.0, rect.center().y - 13.0), pos2(rect.right() + 26.0, rect.center().y + 13.0));
        ui.painter().rect(field, CornerRadius::same(RADIUS_XS), BG, Stroke::new(1.0, ACCENT), egui::StrokeKind::Inside);
        let id = Id::unique(("conv-rename", &r.id));
        let edit = TextEdit::singleline(&mut r.draft).id(id).frame(Frame::NONE).font(body(14.0)).text_color(*TEXT).desired_width(field.width() - 12.0).margin(Margin::ZERO);
        let mut child = paint::child(ui, field.shrink2(vec2(6.0, 3.0)), egui::Layout::left_to_right(egui::Align::Center));
        child.spacing_mut().interact_size.y = 0.0;
        let resp = child.add(edit);
        if r.focus {
            resp.request_focus();
            r.focus = false;
            return;
        }
        if resp.lost_focus() {
            let cancel = ui.input(|i| i.key_pressed(egui::Key::Escape));
            let draft = r.draft.trim().to_owned();
            let id = r.id.clone();
            self.renaming = None;
            if !cancel && !draft.is_empty() {
                actions.push(SideAction::Rename(id, draft));
            }
        }
    }
}

/// « HectorLLM » en dégradé (CSS : linear-gradient #c17b65 → taupe).
fn brand(ui: &mut Ui) {
    let font = heavy(16.0);
    let text = "HectorLLM";
    let n = text.chars().count().max(2) as f32 - 1.0;
    let mut job = egui::text::LayoutJob::default();
    for (i, ch) in text.chars().enumerate() {
        let color = ACCENT_HOVER.lerp_to_gamma(*TEXT, i as f32 / n);
        let mut fmt = egui::text::TextFormat::simple(font.clone(), color);
        fmt.extra_letter_spacing = 0.3;
        job.append(&ch.to_string(), 0.0, fmt);
    }
    let galley = ui.fonts_mut(|f| f.layout_job(job));
    let (rect, resp) = ui.allocate_exact_size(galley.size(), Sense::hover());
    resp.widget_info(|| WidgetInfo::labeled(Role::Label, true, "HectorLLM"));
    ui.painter().galley(rect.min, galley, *TEXT);
}

fn rule(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().hline(rect.x_range(), rect.center().y, Stroke::new(1.0, BORDER));
}

/// Pastille d'accent qui bat pendant qu'une discussion écrit sa réponse.
fn busy_dot(ui: &mut Ui, center: egui::Pos2, id: &str, title: &str) {
    let rect = Rect::from_center_size(center, vec2(16.0, 16.0));
    let t = ui.input(|i| i.time);
    // Battement et onde qui s'élargit, toutes les 1,6 s.
    motion::ripple_dot(ui.painter(), center, 4.0, *ACCENT, t);
    let label = format!("Réponse en cours — {title}");
    let resp = ui.interact(rect, Id::unique(("conv-busy", id)), Sense::hover());
    resp.widget_info(|| WidgetInfo::labeled(Role::Label, true, &label));
    resp.on_hover_text("Réponse en cours");
    motion::ambient(ui.ctx());
}

/// En-tête de section (« Projets ») ; renvoie vrai si son bouton est cliqué.
fn section_head(ui: &mut Ui, title: &str, button: Option<(&str, &str)>) -> bool {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(width, 12.0 + 17.0 + 4.0), Sense::hover());
    let galley = paint::one_line(ui, title, strong(12.5), TEXT_DIM, width - 40.0);
    let cy = rect.top() + 12.0 + 8.5;
    paint::galley_left_center(ui, rect.left() + 8.0, cy, galley, TEXT_DIM);
    let Some((label, icon)) = button else { return false };
    let b = Rect::from_center_size(pos2(rect.right() - 6.0 - 10.5, cy), vec2(21.0, 21.0));
    Ghost { icon_size: 15.0, hover_color: *ACCENT, radius: RADIUS_XS, ..Ghost::new(icon, label) }.show_at(ui, b, Id::unique(("section", title))).clicked()
}

fn empty_hint(ui: &mut Ui, text: &str, small: bool) {
    let width = ui.available_width();
    if small {
        let galley = paint::one_line(ui, text, body(12.0), MUTED, width - 16.0);
        let (rect, _) = ui.allocate_exact_size(vec2(width, galley.size().y + 8.0), Sense::hover());
        ui.painter().galley(pos2(rect.left() + 8.0, rect.top() + 4.0), galley, *MUTED);
    } else {
        let galley = paint::one_line(ui, text, body(13.0), MUTED, width - 24.0);
        let (rect, resp) = ui.allocate_exact_size(vec2(width, galley.size().y + 24.0), Sense::hover());
        resp.widget_info(|| WidgetInfo::labeled(Role::Label, true, text));
        ui.painter().galley(pos2(rect.center().x - galley.size().x / 2.0, rect.top() + 12.0), galley, *MUTED);
    }
}

/// Ligne d'un projet ; renvoie (déplier/replier, modifier).
fn project_head(ui: &mut Ui, p: &Project, open: bool) -> (bool, bool) {
    let width = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(vec2(width, 34.0), Sense::click());
    let name = p.name.clone();
    resp.widget_info(|| WidgetInfo::selected(Role::Button, true, open, &name));
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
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
    icons::paint_centered(ui, pos2(x + 7.5, cy), 15.0, "folder", ACCENT);
    x += 15.0 + 6.0;
    let edit_rect = Rect::from_center_size(pos2(rect.right() - 8.0 - 10.5, cy), vec2(21.0, 21.0));
    let galley = paint::one_line(ui, &p.name, strong(14.0), TEXT, edit_rect.left() - 6.0 - x);
    let elided = galley.elided;
    paint::galley_left_center(ui, x, cy, galley, TEXT);
    let mut resp = resp;
    if elided {
        resp = resp.on_hover_text(&p.name);
    }
    let label = format!("Modifier le projet « {} »", p.name);
    let edit = Ghost { tip: Some("Modifier le projet (nom, contexte)"), visible: hover, icon_size: 15.0, hover_color: *ACCENT, radius: RADIUS_XS, ..Ghost::new("ellipsis", &label) }
        .show_at(ui, edit_rect, Id::unique(("proj-edit", &p.id)));
    (resp.clicked(), edit.clicked())
}

/// Bouton « Nouvelle discussion » d'un projet.
fn new_in_project(ui: &mut Ui, project: &str) -> Response {
    let width = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(vec2(width, 30.0), Sense::click());
    let label = format!("Nouvelle discussion dans « {project} »");
    resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, &label));
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    let h = motion::hover(ui.ctx(), resp.id, resp.hovered());
    if h > 0.0 {
        ui.painter().rect_filled(rect, CornerRadius::same(RADIUS_SM), BG_ELEV_2.gamma_multiply(h));
    }
    let color = motion::mix(TEXT_DIM, TEXT, h);
    icons::paint_centered(ui, pos2(rect.left() + 8.0 + 6.5, rect.center().y), 13.0, "plus", color);
    ui.painter().text(pos2(rect.left() + 8.0 + 13.0 + 6.0, rect.center().y), Align2::LEFT_CENTER, "Nouvelle discussion", body(13.0), color);
    focus_ring(ui, &resp, RADIUS_SM);
    resp
}

/// Ligne de navigation (icône + libellé), comme « Nouvelle discussion » d'un projet.
fn nav_row(ui: &mut Ui, icon: &str, label: &str) -> Response {
    let width = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(vec2(width, 34.0), Sense::click());
    resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, label));
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    let h = motion::hover(ui.ctx(), resp.id, resp.hovered());
    if h > 0.0 {
        ui.painter().rect_filled(rect, CornerRadius::same(RADIUS_SM), BG_ELEV_2.gamma_multiply(h));
    }
    let color = motion::mix(TEXT_DIM, TEXT, h);
    icons::paint_centered(ui, pos2(rect.left() + 8.0 + 8.0, rect.center().y), 15.0, icon, color);
    ui.painter().text(pos2(rect.left() + 8.0 + 16.0 + 10.0, rect.center().y), Align2::LEFT_CENTER, label, body(14.0), color);
    focus_ring(ui, &resp, RADIUS_SM);
    resp
}

/// Encart d'une exécution terminée : titre, erreur éventuelle, lien vers sa
/// conversation, bouton pour le masquer.
fn run_notice(ui: &mut Ui, r: &Run, actions: &mut Vec<SideAction>) {
    ui.add_space(4.0);
    let (bg, border, fg) = if r.ok { Tone::Ok.colors() } else { Tone::Error.colors() };
    let width = ui.available_width();
    Frame::new().fill(bg).stroke(Stroke::new(1.0, border)).corner_radius(RADIUS_SM).inner_margin(Margin { left: 10, right: 4, top: 8, bottom: 8 }).show(ui, |ui| {
        ui.set_width(width - 14.0);
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            icons::show(ui, if r.ok { "check-circle" } else { "alert" }, 14.0, fg);
            let text_w = ui.available_width() - 22.0 - 6.0;
            ui.allocate_ui_with_layout(vec2(text_w, 0.0), egui::Layout::top_down(egui::Align::Min), |ui| {
                ui.spacing_mut().item_spacing.y = 3.0;
                let title = if r.ok { format!("Tâche « {} » terminée", r.title) } else { format!("Tâche « {} » en échec", r.title) };
                ui.add(egui::Label::new(egui::RichText::new(title).font(strong(13.0)).color(fg)).wrap());
                if let Some(e) = r.error.as_deref().filter(|_| !r.ok) {
                    ui.add(egui::Label::new(egui::RichText::new(ellipsize(e, 140)).size(12.0).color(fg)).wrap());
                }
                if let Some(c) = &r.conversation_id {
                    let link = paint::text_button(ui, "Ouvrir la conversation", 12.5, fg, true).accessible_name(format!("Ouvrir la conversation de la tâche « {} »", r.title));
                    if link.clicked() {
                        actions.push(SideAction::OpenRun { run: r.id, conversation: c.clone() });
                    }
                }
            });
            let label = format!("Masquer la notification « {} »", r.title);
            let (rect, _) = ui.allocate_exact_size(vec2(22.0, 22.0), Sense::hover());
            let close = Ghost { tip: Some("Masquer"), icon_size: 13.0, color: fg, hover_color: fg, radius: RADIUS_XS, ..Ghost::new("x", &label) }.show_at(ui, rect, Id::unique(("run-notice", r.id)));
            if close.clicked() {
                actions.push(SideAction::DismissRun(r.id));
            }
        });
    });
}

/// Zone utilisateur (bas de la barre) : ouvre les réglages.
fn user_area(ui: &mut Ui, user_name: &str, actions: &mut Vec<SideAction>) {
    rule(ui);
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

    fn conv(id: &str, project: Option<&str>) -> Conversation {
        Conversation { id: id.into(), title: id.into(), project_id: project.map(str::to_owned), ..Default::default() }
    }

    fn project(id: &str) -> Project {
        Project { id: id.into(), name: id.to_uppercase(), context: String::new() }
    }

    #[test]
    fn groups_by_project_and_keeps_order() {
        let projects = [project("p1"), project("p2")];
        let convs = [conv("a", None), conv("b", Some("p1")), conv("c", Some("p2")), conv("d", Some("p1")), conv("e", None)];
        let g = group(&projects, &convs, None, &HashSet::new());
        assert_eq!(g.projects.len(), 2);
        let ids = |v: &[&Conversation]| v.iter().map(|c| c.id.clone()).collect::<Vec<_>>();
        assert_eq!(ids(&g.projects[0].conversations), ["b", "d"]);
        assert_eq!(ids(&g.projects[1].conversations), ["c"]);
        assert_eq!(ids(&g.standalone), ["a", "e"]);
        assert!(g.projects.iter().all(|p| !p.open), "repliés par défaut");
    }

    #[test]
    fn active_conversation_opens_its_project() {
        let projects = [project("p1"), project("p2")];
        let convs = [conv("b", Some("p1")), conv("c", Some("p2"))];
        let mut expanded = HashSet::new();
        expanded.insert("p2".to_owned());
        let g = group(&projects, &convs, Some("b"), &expanded);
        assert!(g.projects[0].open, "projet de la discussion active");
        assert!(g.projects[1].open, "déplié à la main");
    }

    #[test]
    fn orphans_stay_visible() {
        let projects = [project("p1")];
        let convs = [conv("x", Some("disparu")), conv("y", Some(""))];
        let g = group(&projects, &convs, None, &HashSet::new());
        assert_eq!(g.standalone.len(), 2);
        assert!(g.projects[0].conversations.is_empty());
    }
}
