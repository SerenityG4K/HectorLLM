//! Panneau « Git » (colonne de droite, bouton et pastille de l'en-tête, `/git`,
//! Ctrl+Maj+G) : ce qui a changé dans le dépôt de la session, le prochain commit, les
//! échanges avec le dépôt distant, les branches et l'historique. État et opérations :
//! `hector_code_model::git` ; ce module dessine et transmet ce que l'utilisateur demande.
//!
//! La liste des modifications EST le prochain commit : la case d'un fichier est l'index de
//! git, sans zone « indexés » à part. Rien de coché : le bouton commite tout, et le dit.
//! Ce qui se perd (abandonner des modifications) passe toujours par une confirmation.

use std::collections::HashSet;

use egui::{Align, Align2, Color32, CornerRadius, CursorIcon, Frame, Id, Key, Layout, Margin, Modifiers, Order, Pos2, Rect, Response, RichText, Role, ScrollArea, Sense, Stroke, StrokeKind, TextEdit, Ui, Vec2, WidgetInfo, pos2, vec2};
use hector_code_model::Agent;
use hector_code_model::git::{Branch, Commit, FileStatus, GitFail, GitFile, GitOp, GitStatus, GitStore, PullHow, Repo, Staged};
use hector_core::theme::*;
use hector_core::util::{plural, relative_time};
use hector_core::widgets::{self as w, Btn, Dialog, IconBtn, Input, Tone, focus_ring, hover_wash, popup_frame, selection_shape};
use hector_core::{buddy, icons, motion};
use serde_json::Value;

use crate::paint;

/// Largeur minimale de la colonne (et largeur par défaut).
pub const MIN_WIDTH: f32 = 320.0;
pub const DEFAULT_WIDTH: f32 = 420.0;

/// Marge des bords de la colonne.
const PAD: f32 = 12.0;
/// Hauteur d'un fichier dans la liste.
const ROW: f32 = 30.0;
/// Lignes d'un diff montrées d'abord.
const DIFF_LINES: usize = 200;

/// Identifiant de la zone du message de commit (tests, focus).
pub fn message_id() -> Id {
    Id::unique("code-git-message")
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Tab {
    #[default]
    Changes,
    History,
}

/// Ce que la vue parente doit faire (le reste passe par [`GitStore`]).
#[derive(Clone, Debug, PartialEq)]
pub enum GitOut {
    Close,
    /// Texte à mettre dans la saisie de la session.
    Ask(String),
    /// Ouvrir un fichier du dépôt (chemin absolu).
    OpenPath(String),
}

/// Demandes relevées pendant le dessin, appliquées ensuite.
enum Act {
    Run(GitOp),
    Refresh,
    Diff(String, Option<String>),
    Log(bool),
    Detail(String),
    Write,
    StopWriting,
    DismissFail,
    Menu,
    Confirm(Confirm),
    Remote,
    Out(GitOut),
}

/// Question posée avant une opération.
enum Confirm {
    Discard { op: GitOp, title: String, text: String, button: &'static str },
    /// Fichiers à secrets dans le commit.
    Secrets { op: GitOp, names: String },
    Abort { label: &'static str },
}

/// Panneau (ouverture, onglet, lignes dépliées, menu et fenêtres).
#[derive(Default)]
pub struct GitPanel {
    pub open: bool,
    session: Option<String>,
    tab: Tab,
    /// Fichiers dépliés : (commit, chemin).
    files: HashSet<(Option<String>, String)>,
    commits: HashSet<String>,
    menu: Option<BranchMenu>,
    /// Bouton de la branche (ancre du menu).
    menu_anchor: Option<Rect>,
    confirm: Option<Confirm>,
    /// Adresse en cours de saisie du dépôt distant.
    remote: Option<String>,
    name: String,
    email: String,
    /// Réponse de git dépliée sous un échec.
    detail: bool,
    want_focus: bool,
}

/// Ce que le panneau doit savoir de la session.
pub struct GitView<'a> {
    pub session: &'a str,
    pub agent: &'a Agent,
    /// Session Claude Code : pas de rédaction du message par le modèle.
    pub claude: bool,
    /// Un tour est en cours : les fichiers ne doivent pas changer sous le modèle.
    pub running: bool,
}

impl GitPanel {
    /// Une fenêtre ou un menu du panneau est au premier plan.
    pub fn modal(&self) -> bool {
        self.confirm.is_some() || self.remote.is_some() || self.menu.is_some()
    }

    pub fn show(&mut self, ui: &mut Ui, git: &mut GitStore, v: &GitView<'_>) -> Vec<GitOut> {
        if self.session.as_deref() != Some(v.session) {
            *self = GitPanel { open: self.open, tab: self.tab, session: Some(v.session.to_owned()), ..Default::default() };
        }
        // Le message se tape ici : sorti du dépôt le temps du dessin.
        let mut message = std::mem::take(&mut git.repo_mut(v.session).message);
        let mut acts = Vec::new();
        if let Some(repo) = git.repo(v.session) {
            self.draw(ui, repo, v, &mut message, &mut acts);
        }
        git.repo_mut(v.session).message = message;
        let mut out = Vec::new();
        for a in acts {
            match a {
                Act::Run(op) => {
                    self.detail = false;
                    git.run(v.session, op);
                }
                // « Actualiser » demande aussi au dépôt distant s'il a du nouveau.
                Act::Refresh => match git.repo(v.session).and_then(|r| r.status.as_ref()) {
                    Some(s) if !s.remotes.is_empty() => git.run(v.session, GitOp::Fetch),
                    _ => git.refresh(v.session, true),
                },
                Act::Diff(path, commit) => git.load_diff(v.session, &path, commit.as_deref()),
                Act::Log(more) => git.load_log(v.session, more),
                Act::Detail(hash) => git.load_detail(v.session, &hash),
                Act::Write => git.write_message(v.session),
                Act::StopWriting => git.stop_writing(v.session),
                Act::DismissFail => git.repo_mut(v.session).fail = None,
                Act::Menu => {
                    if self.menu.take().is_none() {
                        git.load_branches(v.session);
                        self.menu = Some(BranchMenu::default());
                    }
                }
                Act::Confirm(c) => self.confirm = Some(c),
                Act::Remote => self.remote = Some(String::new()),
                Act::Out(o) => out.push(o),
            }
        }
        self.overlays(&ui.ctx().clone(), git, v);
        out
    }

    fn draw(&mut self, ui: &mut Ui, repo: &Repo, v: &GitView<'_>, message: &mut String, acts: &mut Vec<Act>) {
        ui.spacing_mut().item_spacing = vec2(8.0, 0.0);
        let status = repo.status.as_ref().filter(|s| s.full || !s.is_repo);
        let in_repo = status.is_some_and(|s| s.is_repo);
        let area = ui.max_rect();
        egui::Panel::top("code-git-head").resizable(false).show_separator_line(true).frame(Frame::new().inner_margin(Margin { left: PAD as i8, right: PAD as i8, top: 10, bottom: 10 })).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 8.0;
            self.head(ui, repo, status.filter(|s| s.is_repo), acts);
            if let Some(s) = status.filter(|s| s.is_repo) {
                sync_row(ui, repo, s, acts);
            }
        });
        if let Some(s) = status.filter(|s| s.is_repo && self.tab == Tab::Changes && (s.total > 0 || s.operation.is_some())) {
            egui::Panel::bottom("code-git-commit").resizable(false).show_separator_line(true).frame(Frame::new().inner_margin(Margin { left: PAD as i8, right: PAD as i8, top: 10, bottom: 12 })).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 8.0;
                self.commit_box(ui, repo, s, v, area, message, acts);
            });
        }
        egui::CentralPanel::no_frame().show(ui, |ui| {
            let Some(s) = status else {
                if let Some(f) = &repo.fail {
                    padded(ui, |ui| self.fail_card(ui, f, None, v, acts));
                } else {
                    ui.add_space(18.0);
                    ui.vertical_centered(|ui| w::spinner(ui, 16.0));
                }
                return;
            };
            if !in_repo {
                padded(ui, |ui| {
                    if let Some(f) = &repo.fail {
                        self.fail_card(ui, f, None, v, acts);
                    }
                    no_repo(ui, s, repo.busy().is_some(), acts);
                });
                return;
            }
            egui::Panel::top("code-git-tabs").resizable(false).show_separator_line(false).frame(Frame::new().inner_margin(Margin { left: PAD as i8, right: PAD as i8, top: 10, bottom: 8 })).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 10.0;
                if let Some(f) = &repo.fail {
                    ui.scope(|ui| self.fail_card(ui, f, Some(s), v, acts));
                }
                if let Some(op) = &s.operation {
                    operation_card(ui, s, op, v, acts);
                }
                let changes = if s.total > 0 { format!("Modifications ({})", s.total) } else { "Modifications".to_owned() };
                w::segmented(ui, &mut self.tab, &[(Tab::Changes, &changes, None), (Tab::History, "Historique", None)]);
            });
            // Chaque onglet garde sa position de défilement.
            ScrollArea::vertical().id_salt(("code-git-scroll", self.tab == Tab::Changes)).auto_shrink([false, false]).show(ui, |ui| {
                Frame::new().inner_margin(Margin { left: PAD as i8 - 4, right: PAD as i8 - 4, top: 0, bottom: 12 }).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.spacing_mut().item_spacing.y = 2.0;
                    match self.tab {
                        Tab::Changes => self.changes(ui, repo, s, v, acts),
                        Tab::History => self.history(ui, repo, s, acts),
                    }
                });
            });
        });
    }

    // --- En-tête ------------------------------------------------------------------------

    /// Branche ouverte (menu des branches), puis actualiser, autres actions, fermer.
    fn head(&mut self, ui: &mut Ui, repo: &Repo, s: Option<&GitStatus>, acts: &mut Vec<Act>) {
        ui.allocate_ui_with_layout(vec2(ui.available_width(), 28.0), Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            if IconBtn::new("x", "Fermer le panneau Git").size(26.0, 15.0).show(ui).clicked() {
                acts.push(Act::Out(GitOut::Close));
            }
            if let Some(s) = s {
                self.more_menu(ui, repo, s, acts);
                let tip = if s.remotes.is_empty() { "Actualiser" } else { "Actualiser, et voir si le dépôt distant a de nouveaux commits" };
                if IconBtn::new("refresh", tip).label("Actualiser l’état du dépôt").size(26.0, 15.0).enabled(repo.busy().is_none()).show(ui).clicked() {
                    acts.push(Act::Refresh);
                }
            }
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                let Some(s) = s else {
                    icons::show(ui, "git-branch", 16.0, TEXT_DIM);
                    ui.label(RichText::new("Git").font(strong(14.0)).color(TEXT));
                    return;
                };
                let resp = branch_button(ui, &s.place(), self.menu.is_some());
                self.menu_anchor = Some(resp.rect);
                if resp.clicked() {
                    acts.push(Act::Menu);
                }
            });
        });
    }

    fn more_menu(&mut self, ui: &mut Ui, repo: &Repo, s: &GitStatus, acts: &mut Vec<Act>) {
        let resp = IconBtn::new("ellipsis", "Autres actions").label("Autres actions de Git").size(26.0, 15.0).show(ui);
        egui::Popup::menu(&resp).align(egui::RectAlign::BOTTOM_END).gap(6.0).width(250.0).frame(popup_frame()).show(|ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            if let Some(url) = &s.pull_request
                && w::menu_item(ui, Some("git-pull-request"), "Créer une pull request", false).clicked()
            {
                ui.ctx().open_url(egui::OpenUrl::new_tab(url));
            }
            if let Some(url) = &s.web
                && w::menu_item(ui, Some("external-link"), "Ouvrir la page du dépôt", false).clicked()
            {
                ui.ctx().open_url(egui::OpenUrl::new_tab(url));
            }
            if s.remotes.is_empty() && w::menu_item(ui, Some("cloud"), "Relier à un dépôt distant…", false).clicked() {
                acts.push(Act::Remote);
            }
            if s.total > 0 && s.conflicts == 0 && repo.busy().is_none() {
                if w::menu_item(ui, Some("undo"), "Abandonner toutes les modifications…", true).clicked() {
                    acts.push(Act::Confirm(discard_all(s)));
                }
            } else if s.web.is_none() && !s.remotes.is_empty() {
                w::hint(ui, "Rien d’autre à faire pour l’instant.");
            }
        });
    }

    // --- Échec ---------------------------------------------------------------------------

    fn fail_card(&mut self, ui: &mut Ui, f: &GitFail, s: Option<&GitStatus>, v: &GitView<'_>, acts: &mut Vec<Act>) {
        ui.spacing_mut().item_spacing.y = 6.0;
        if w::banner(ui, Tone::Error, &f.message, true) {
            acts.push(Act::DismissFail);
        }
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
            match f.code.as_str() {
                "behind" => {
                    if Btn::new("Récupérer").small().icon("arrow-down").show(ui).clicked() {
                        acts.push(Act::Run(GitOp::Pull { how: None }));
                    }
                }
                "diverged" => {
                    if Btn::new("Fusionner").small().icon("git-merge").tooltip("Réunit les deux séries de commits par un commit de fusion").show(ui).clicked() {
                        acts.push(Act::Run(GitOp::Pull { how: Some(PullHow::Merge) }));
                    }
                    // Git refuse de rebaser tant qu'un fichier suivi est modifié.
                    let clean = s.is_some_and(|s| s.files.iter().all(|f| f.status == FileStatus::New && f.staged == Staged::None));
                    let tip = if clean { "Replace vos commits après ceux du dépôt distant" } else { "Replace vos commits après ceux du dépôt distant. Commitez d’abord vos modifications : git les refuserait" };
                    if Btn::new("Rebaser").small().enabled(clean).tooltip(tip).show(ui).clicked() {
                        acts.push(Act::Run(GitOp::Pull { how: Some(PullHow::Rebase) }));
                    }
                }
                "failed" if !f.detail.is_empty() => {
                    let label = format!("Demander à {}", v.agent.name);
                    if Btn::new(&label).small().icon("sparkles").show(ui).clicked() {
                        acts.push(Act::Out(GitOut::Ask(format!("Git a refusé une opération que j’ai lancée depuis le panneau Git : {}\n\n```\n{}\n```\n\nTrouve la cause et corrige-la.", f.message, f.detail))));
                    }
                }
                _ => {}
            }
            if !f.detail.is_empty() && Btn::ghost(if self.detail { "Masquer la réponse de git" } else { "Voir la réponse de git" }).small().show(ui).clicked() {
                self.detail = !self.detail;
            }
        });
        if self.detail && !f.detail.is_empty() {
            Frame::new().fill(*CODE_BG).stroke(Stroke::new(1.0, BORDER)).corner_radius(RADIUS_SM).inner_margin(Margin::symmetric(10, 8)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ScrollArea::vertical().id_salt("code-git-detail").max_height(160.0).show(ui, |ui| {
                    ui.add(egui::Label::new(RichText::new(&f.detail).font(mono(12.0)).color(TEXT)).wrap().selectable(true));
                });
            });
        }
    }

    // --- Modifications -----------------------------------------------------------------------

    fn changes(&mut self, ui: &mut Ui, repo: &Repo, s: &GitStatus, v: &GitView<'_>, acts: &mut Vec<Act>) {
        if s.total == 0 {
            ui.add_space(20.0);
            let last = match &s.head {
                Some(h) => format!("Dernier commit : {} ({h})", s.head_subject),
                None => "Ce dépôt n’a pas encore de commit.".to_owned(),
            };
            w::empty_state(ui, "check-circle", "Rien à commiter", &last);
            if let Some(url) = &s.pull_request {
                ui.add_space(12.0);
                ui.vertical_centered(|ui| {
                    if Btn::new("Créer une pull request").icon("git-pull-request").show(ui).clicked() {
                        ui.ctx().open_url(egui::OpenUrl::new_tab(url));
                    }
                });
            }
            return;
        }
        let busy = repo.busy().is_some();
        self.all_row(ui, s, busy, acts);
        for f in &s.files {
            self.change_row(ui, repo, s, f, v, busy, acts);
        }
        if s.total > s.files.len() {
            w::hint(ui, format!("Et {} de plus. Un dossier généré manque peut-être dans .gitignore.", plural((s.total - s.files.len()) as i64, "fichier", "fichiers")));
        }
    }

    /// Case « tout » et bilan.
    fn all_row(&mut self, ui: &mut Ui, s: &GitStatus, busy: bool, acts: &mut Vec<Act>) {
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::hover());
        let state = s.staged_all();
        let label = if state == Staged::All { "Tout décocher" } else { "Tout cocher" };
        let hit = Rect::from_min_max(rect.min, pos2(rect.left() + 200.0, rect.bottom()));
        let resp = check(ui, hit, Id::unique("code-git-all"), state, label, "Inclure tous les fichiers dans le prochain commit", !busy && s.conflicts == 0);
        if resp.clicked() {
            acts.push(Act::Run(GitOp::Stage { paths: Vec::new(), on: state != Staged::All }));
        }
        let what = match s.staged_count {
            _ if s.conflicts > 0 => "Cochez les fichiers que vous avez corrigés".to_owned(),
            0 if s.operation.is_none() => "Rien de coché : tout sera commité".to_owned(),
            n => format!("{} sur {} dans le prochain commit", n, s.total),
        };
        let (added, removed) = s.files.iter().fold((0, 0), |(a, r), f| (a + f.added, r + f.removed));
        let right = stat(ui, rect.right() - 6.0, rect.center().y, added, removed);
        let g = paint::one_line(ui, &what, body(12.5), TEXT_DIM, (right - rect.left() - 34.0).max(40.0));
        let r = Rect::from_min_size(pos2(rect.left() + 28.0, rect.center().y - g.size().y / 2.0), g.size());
        ui.interact(r, Id::unique("code-git-all-note"), Sense::hover()).widget_info(|| WidgetInfo::labeled(Role::Label, true, &what));
        ui.painter().galley(r.min, g, *TEXT_DIM);
    }

    #[allow(clippy::too_many_arguments)]
    fn change_row(&mut self, ui: &mut Ui, repo: &Repo, s: &GitStatus, f: &GitFile, v: &GitView<'_>, busy: bool, acts: &mut Vec<Act>) {
        let key = (None, f.path.clone());
        let open = self.files.contains(&key);
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::hover());
        // Longue liste : rien n'est mis en page hors de l'écran.
        if !(w::may_cull(ui) && !ui.is_rect_visible(rect)) {
            let hovered = ui.rect_contains_pointer(rect);
            // Actions au survol, à la place du bilan.
            let mut tail = 0.0;
            if hovered || open {
                tail = 56.0;
            }
            if file_row(ui, rect, 28.0, f, open, tail, None).clicked() && !self.files.remove(&key) {
                self.files.insert(key.clone());
            }
            let conflict = f.status == FileStatus::Conflict;
            let label = if conflict { format!("Marquer {} comme corrigé", f.path) } else { format!("Inclure {} dans le commit", f.path) };
            let tip = match (conflict, f.staged) {
                (true, _) => "Marquer comme corrigé",
                (_, Staged::Partial) => "Modifié de nouveau depuis qu’il a été coché : seule la première version partirait. Cochez pour tout prendre.",
                (_, Staged::All) => "Retirer du prochain commit",
                _ => "Inclure dans le prochain commit",
            };
            let hit = Rect::from_min_size(rect.min, vec2(26.0, rect.height()));
            if check(ui, hit, Id::unique(("code-git-check", &f.path)), f.staged, &label, tip, !busy).clicked() {
                acts.push(Act::Run(GitOp::Stage { paths: vec![f.path.clone()], on: f.staged != Staged::All }));
            }
            let slot = |i: f32| Rect::from_center_size(pos2(rect.right() - 16.0 - 26.0 * i, rect.center().y), Vec2::splat(24.0));
            let discard = paint::Ghost {
                tip: Some(if v.running { "Le modèle travaille : attendez la fin de son tour" } else if f.status == FileStatus::New { "Supprimer ce nouveau fichier…" } else { "Abandonner les modifications…" }),
                visible: hovered || open,
                enabled: !busy && !conflict && !v.running && !f.submodule,
                hover_color: *DANGER,
                ..paint::Ghost::new("undo", &format!("Abandonner {}", f.path))
            }
            .show_at(ui, slot(0.0), Id::unique(("code-git-discard", &f.path)));
            if discard.clicked() {
                acts.push(Act::Confirm(discard_one(f)));
            }
            let open_file = paint::Ghost {
                tip: Some("Ouvrir le fichier"),
                visible: hovered || open,
                enabled: f.status != FileStatus::Deleted,
                hover_color: *TEXT,
                icon_size: 14.0,
                ..paint::Ghost::new("external-link", &format!("Ouvrir {}", f.path))
            }
            .show_at(ui, slot(1.0), Id::unique(("code-git-open", &f.path)));
            if open_file.clicked() {
                acts.push(Act::Out(GitOut::OpenPath(format!("{}/{}", s.root.trim_end_matches(['/', '\\']), f.path))));
            }
        }
        self.diff(ui, repo, f, None, open, acts);
    }

    /// Diff déplié sous un fichier.
    fn diff(&mut self, ui: &mut Ui, repo: &Repo, f: &GitFile, commit: Option<&str>, open: bool, acts: &mut Vec<Act>) {
        motion::unfold(ui, Id::unique(("code-git-diff", commit, &f.path)), open, |ui| {
            Frame::new().inner_margin(Margin { left: 4, right: 4, top: 2, bottom: 8 }).show(ui, |ui| {
                ui.set_width(ui.available_width());
                acts.push(Act::Diff(f.path.clone(), commit.map(str::to_owned)));
                if let Some(old) = &f.old_path {
                    w::hint(ui, format!("Renommé depuis {old}"));
                }
                let Some(d) = repo.diff(&f.path, commit) else { return };
                if let Some(e) = &d.error {
                    paint::error_text(ui, e);
                } else if let Some(v) = &d.value {
                    if v.get("binary").and_then(Value::as_bool) == Some(true) {
                        w::hint(ui, if f.folder { "Dossier nouveau." } else { "Fichier binaire ou trop volumineux : pas d’aperçu." });
                    } else if v.get("hunks").and_then(Value::as_array).is_none_or(Vec::is_empty) {
                        w::hint(ui, if f.status == FileStatus::New { "Fichier vide." } else { "Contenu inchangé." });
                    } else {
                        hector_code_transcript::diff_view(ui, v, "", DIFF_LINES);
                    }
                } else {
                    w::spinner(ui, 14.0);
                }
            });
        });
    }

    // --- Commit --------------------------------------------------------------------------------

    #[allow(clippy::too_many_arguments)]
    fn commit_box(&mut self, ui: &mut Ui, repo: &Repo, s: &GitStatus, v: &GitView<'_>, area: Rect, message: &mut String, acts: &mut Vec<Act>) {
        let busy = repo.busy().is_some();
        // Rebasage, report : git a déjà les messages, il ne reste qu'à reprendre.
        if let Some(op) = s.operation.as_ref().filter(|o| !o.is_merge()) {
            let label = format!("Continuer {}", op.label());
            if Btn::primary(&label).fill_width().enabled(!busy && s.conflicts == 0 && !v.running).show(ui).clicked() {
                acts.push(Act::Run(GitOp::Continue));
            }
            return;
        }
        if s.identity.is_none() {
            self.identity_form(ui, busy, acts);
            return;
        }
        let writing = repo.writing();
        let id = message_id();
        let focused = ui.memory(|m| m.has_focus(id));
        let send = focused && ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Enter));
        let full = ui.available_width();
        let buddy_id = Id::unique("code-git-buddy");
        buddy::reserve_panel(ui, buddy_id);
        let card = Frame::new().fill(*INPUT_BG).stroke(Stroke::new(1.0, if focused { *ACCENT_HOVER } else { *BORDER })).corner_radius(RADIUS).inner_margin(Margin { left: 10, right: 6, top: 7, bottom: 6 }).show(ui, |ui| {
            ui.set_width(full - 18.0);
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                let room = full - 18.0 - 34.0;
                ScrollArea::vertical().id_salt("code-git-message-scroll").max_width(room).max_height(170.0).auto_shrink([false, true]).show(ui, |ui| {
                    let edit = TextEdit::multiline(message)
                        .id(id)
                        .hint_text(RichText::new(if repo.thinking() { "Le modèle lit les modifications…" } else { "Message du commit" }).color(MUTED))
                        .desired_rows(3)
                        .desired_width(room - 4.0)
                        .font(body(13.5))
                        .text_color(*TEXT)
                        .interactive(!writing)
                        .margin(Margin::ZERO)
                        .frame(Frame::NONE);
                    let resp = ui.add(edit).accessible_name("Message du commit");
                    if std::mem::take(&mut self.want_focus) {
                        resp.request_focus();
                    }
                });
                if v.claude {
                    return;
                }
                if writing {
                    if IconBtn::new("stop", "Arrêter la rédaction").size(28.0, 15.0).show(ui).clicked() {
                        acts.push(Act::StopWriting);
                    }
                } else if IconBtn::new("sparkles", "Faire rédiger le message par le modèle de la session").label("Rédiger le message").size(28.0, 16.0).enabled(!busy && s.conflicts == 0).show(ui).clicked() {
                    acts.push(Act::Write);
                }
            });
        });
        // Hector Buddy vient voir quand on prépare un commit ; il réfléchit avec le modèle qui rédige.
        let mood = if writing { buddy::Mood::Thinking } else { buddy::Mood::Idle };
        buddy::on_panel(ui, buddy_id, area, card.response.rect, focused, &buddy::Scene::of(mood));
        let all = s.staged_count == 0 && s.operation.is_none();
        let label = match (&s.operation, all) {
            (Some(_), _) => "Terminer la fusion".to_owned(),
            (None, true) => format!("Commiter tout ({})", s.total),
            (None, false) => format!("Commiter ({})", s.staged_count),
        };
        let ready = !busy && !writing && s.conflicts == 0 && !message.trim().is_empty();
        let why = if s.conflicts > 0 {
            "Corrigez d’abord les fichiers en conflit"
        } else if message.trim().is_empty() {
            "Écrivez d’abord un message"
        } else {
            "Créer le commit (Ctrl+Entrée)"
        };
        let mut commit = send && ready;
        let mut push = false;
        let mut buttons = |ui: &mut Ui, wide: f32| {
            commit |= Btn::primary(&label).min_width(wide).enabled(ready).tooltip(why).show(ui).clicked() && ready;
            if !s.remotes.is_empty() && s.branch.is_some() && Btn::ghost("Commiter et pousser").min_width(wide).enabled(ready).tooltip("Créer le commit, puis l’envoyer au dépôt distant").show(ui).clicked() && ready {
                push = true;
            }
        };
        if full >= 372.0 && !s.remotes.is_empty() {
            ui.horizontal(|ui| buttons(ui, (full - 8.0) / 2.0));
        } else {
            buttons(ui, full);
        }
        if commit || push {
            let op = GitOp::Commit { message: message.clone(), all, push };
            let secrets: Vec<&str> = s.files.iter().filter(|f| f.secret && (all || f.staged != Staged::None)).map(|f| f.path.as_str()).collect();
            acts.push(if secrets.is_empty() { Act::Run(op) } else { Act::Confirm(Confirm::Secrets { op, names: secrets.join(", ") }) });
        }
    }

    /// Nom et adresse qui signent les commits, demandés une fois.
    fn identity_form(&mut self, ui: &mut Ui, busy: bool, acts: &mut Vec<Act>) {
        ui.label(RichText::new("Qui signe les commits ?").font(strong(13.5)).color(TEXT));
        w::hint(ui, "Git inscrit un nom et une adresse e-mail dans chaque commit. Ils seront enregistrés pour ce dépôt seulement.");
        Input::new(&mut self.name).hint("Votre nom").id_salt("code-git-name").show(ui).accessible_name("Nom du signataire");
        Input::new(&mut self.email).hint("Votre adresse e-mail").id_salt("code-git-email").show(ui).accessible_name("Adresse e-mail du signataire");
        let ready = !busy && !self.name.trim().is_empty() && self.email.contains('@');
        if Btn::primary("Enregistrer").fill_width().enabled(ready).show(ui).clicked() && ready {
            acts.push(Act::Run(GitOp::Identity { name: self.name.trim().to_owned(), email: self.email.trim().to_owned() }));
        }
    }

    // --- Historique -------------------------------------------------------------------------------

    fn history(&mut self, ui: &mut Ui, repo: &Repo, s: &GitStatus, acts: &mut Vec<Act>) {
        if !repo.log_loaded() {
            acts.push(Act::Log(false));
        }
        if let Some(e) = &repo.log_error {
            paint::error_text(ui, e);
        }
        if repo.commits.is_empty() {
            ui.add_space(20.0);
            if repo.log_loaded() && repo.log_error.is_none() {
                w::empty_state(ui, "git-commit", "Aucun commit", "Votre premier commit apparaîtra ici.");
            } else if repo.log_loading {
                ui.vertical_centered(|ui| w::spinner(ui, 16.0));
            }
            return;
        }
        let last = repo.commits.len() - 1;
        for (i, c) in repo.commits.iter().enumerate() {
            let top = ui.cursor().top();
            let open = self.commits.contains(&c.hash);
            let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 46.0), Sense::hover());
            if !(w::may_cull(ui) && !ui.is_rect_visible(rect)) && commit_row(ui, rect, c, open, !s.remotes.is_empty()).clicked() && !self.commits.remove(&c.hash) {
                self.commits.insert(c.hash.clone());
            }
            if open {
                acts.push(Act::Detail(c.hash.clone()));
                self.commit_detail(ui, repo, c, acts);
            }
            // Fil qui relie les commits (rien au-dessus du premier, ni sous le dernier).
            let x = rect.left() + 12.0;
            let bottom = ui.cursor().top();
            let stroke = Stroke::new(1.0, BORDER);
            if i > 0 {
                ui.painter().vline(x, top - 2.0..=rect.top() + 11.0, stroke);
            }
            if i < last || repo.more_commits {
                ui.painter().vline(x, rect.top() + 21.0..=bottom, stroke);
            }
        }
        if repo.more_commits {
            ui.add_space(6.0);
            ui.vertical_centered(|ui| {
                if Btn::ghost("Afficher la suite").small().enabled(!repo.log_loading).show(ui).clicked() {
                    acts.push(Act::Log(true));
                }
            });
        }
    }

    fn commit_detail(&mut self, ui: &mut Ui, repo: &Repo, c: &Commit, acts: &mut Vec<Act>) {
        Frame::new().inner_margin(Margin { left: 30, right: 0, top: 2, bottom: 8 }).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 4.0;
            let Some(d) = repo.details.get(&c.hash) else { return };
            if let Some(e) = &d.error {
                paint::error_text(ui, e);
            }
            let Some(detail) = &d.value else {
                if d.loading {
                    w::spinner(ui, 14.0);
                }
                return;
            };
            if !detail.body().is_empty() {
                ui.add(egui::Label::new(RichText::new(detail.body()).font(body(13.0)).color(TEXT_DIM)).wrap().selectable(true));
                ui.add_space(2.0);
            }
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                ui.label(RichText::new(plural(detail.total as i64, "fichier", "fichiers")).font(body(12.5)).color(TEXT_DIM));
                w::copy_button(ui, &c.hash, "Copier l’identifiant du commit");
                if let Some(url) = &detail.web
                    && IconBtn::new("external-link", "Voir ce commit sur le web").size(28.0, 14.0).show(ui).clicked()
                {
                    ui.ctx().open_url(egui::OpenUrl::new_tab(url));
                }
            });
            for f in &detail.files {
                let key = (Some(c.hash.clone()), f.path.clone());
                let open = self.files.contains(&key);
                let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::hover());
                if !(w::may_cull(ui) && !ui.is_rect_visible(rect)) && file_row(ui, rect, 0.0, f, open, 0.0, Some(&c.hash)).clicked() && !self.files.remove(&key) {
                    self.files.insert(key);
                }
                self.diff(ui, repo, f, Some(&c.hash), open, acts);
            }
        });
    }

    // --- Menu et fenêtres ---------------------------------------------------------------------------

    fn overlays(&mut self, ctx: &egui::Context, git: &mut GitStore, v: &GitView<'_>) {
        if let Some(menu) = self.menu.as_mut() {
            let out = git.repo(v.session).zip(self.menu_anchor).and_then(|(r, anchor)| menu.show(ctx, anchor, r, v.running));
            if let Some(op) = out {
                self.menu = None;
                if let Some(op) = op {
                    self.detail = false;
                    git.run(v.session, op);
                }
            }
        }
        if let Some(c) = &self.confirm {
            let answer = match c {
                Confirm::Discard { title, text, button, .. } => w::confirm(ctx, "code-git-discard", title, text, button, true),
                Confirm::Secrets { names, .. } => w::confirm(
                    ctx,
                    "code-git-secrets",
                    "Commiter un fichier de secrets ?",
                    &format!("{names} : ce genre de fichier contient d’ordinaire des mots de passe ou des clés. Une fois envoyé, un commit garde son contenu même si vous le supprimez ensuite."),
                    "Commiter quand même",
                    true,
                ),
                Confirm::Abort { label } => {
                    w::confirm(ctx, "code-git-abort", &format!("Abandonner {label} ?"), "Votre branche revient où elle était avant. Les conflits déjà corrigés seront à refaire.", "Abandonner", true)
                }
            };
            if let Some(yes) = answer
                && let Some(c) = self.confirm.take()
                && yes
            {
                self.detail = false;
                git.run(
                    v.session,
                    match c {
                        Confirm::Discard { op, .. } | Confirm::Secrets { op, .. } => op,
                        Confirm::Abort { .. } => GitOp::Abort,
                    },
                );
            }
        }
        if let Some(url) = self.remote.as_mut() {
            let mut save = false;
            let mut cancel = false;
            let close = Dialog::new("code-git-remote", "Relier à un dépôt distant").width(460.0).show(ctx, |d| {
                d.body(|ui| {
                    ui.spacing_mut().item_spacing.y = 10.0;
                    w::hint(ui, "Créez un dépôt vide sur GitHub, GitLab ou un autre service, puis collez son adresse ici. Rien n’est envoyé avant que vous ne poussiez.");
                    let resp = Input::new(url).hint("https://github.com/nom/projet.git").id_salt("code-git-url").show(ui).accessible_name("Adresse du dépôt distant");
                    if ui.memory(|m| m.focused().is_none()) {
                        resp.request_focus();
                    }
                    save = resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                });
                d.footer(|ui| {
                    save |= Btn::primary("Relier").enabled(!url.trim().is_empty()).show(ui).clicked();
                    cancel = Btn::ghost("Annuler").show(ui).clicked();
                });
            });
            if save && !url.trim().is_empty() {
                let url = url.trim().to_owned();
                self.remote = None;
                git.run(v.session, GitOp::Remote { url });
            } else if close || cancel {
                self.remote = None;
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Questions

fn discard_one(f: &GitFile) -> Confirm {
    let op = GitOp::Discard { paths: vec![f.path.clone()] };
    if f.status == FileStatus::New {
        let what = if f.folder { "Ce nouveau dossier" } else { "Ce nouveau fichier" };
        return Confirm::Discard { op, title: format!("Supprimer {} ?", f.name()), text: format!("{what} n’est dans aucun commit : le supprimer est définitif."), button: "Supprimer" };
    }
    Confirm::Discard {
        op,
        title: format!("Abandonner les modifications de {} ?", f.name()),
        text: "Le fichier reviendra à son dernier commit. Ce que vous ou le modèle y avez changé depuis sera perdu.".into(),
        button: "Abandonner",
    }
}

fn discard_all(s: &GitStatus) -> Confirm {
    let new = s.files.iter().filter(|f| f.status == FileStatus::New).count();
    let mut text = "Tous les fichiers reviendront au dernier commit. Ce que vous ou le modèle avez changé depuis sera perdu.".to_owned();
    if new > 0 {
        let gone = if new > 1 { format!(" {new} nouveaux fichiers seront supprimés.") } else { " 1 nouveau fichier sera supprimé.".to_owned() };
        text.push_str(&gone);
    }
    Confirm::Discard { op: GitOp::Discard { paths: Vec::new() }, title: format!("Abandonner {} ?", plural(s.total as i64, "modification", "modifications")), text, button: "Tout abandonner" }
}

/// Demande de résolution des conflits, à relire avant de l'envoyer.
fn resolve_request(s: &GitStatus, label: &str) -> String {
    let files: Vec<String> = s.files.iter().filter(|f| f.status == FileStatus::Conflict).map(|f| format!("- {}", f.path)).collect();
    format!(
        "Une opération git est arrêtée ({label}) parce que ces fichiers sont en conflit :\n{}\n\nRésous les conflits en gardant l’intention des deux côtés, et retire toutes les marques (<<<<<<<, =======, >>>>>>>). Vérifie ensuite que le projet fonctionne. Ne fais pas le commit : je le ferai depuis le panneau Git.",
        files.join("\n")
    )
}

// ---------------------------------------------------------------------------------------------
// Éléments

fn padded(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    Frame::new().inner_margin(Margin::same(PAD as i8)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        add(ui);
    });
}

/// Dossier sans dépôt, git absent ou dossier refusé.
fn no_repo(ui: &mut Ui, s: &GitStatus, busy: bool, acts: &mut Vec<Act>) {
    ui.add_space(20.0);
    if let Some(e) = &s.error {
        w::empty_state(ui, "git-branch", if s.available { "Dépôt illisible" } else { "Git n’est pas installé" }, &e.message);
        if !s.available {
            ui.add_space(12.0);
            ui.vertical_centered(|ui| {
                if Btn::new("Télécharger Git").icon("external-link").show(ui).clicked() {
                    ui.ctx().open_url(egui::OpenUrl::new_tab("https://git-scm.com/downloads"));
                }
            });
        }
        return;
    }
    w::empty_state(ui, "git-branch", "Ce dossier n’est pas suivi par Git", "Avec un dépôt, chaque commit garde une version du projet : vous voyez ce que le modèle a changé et vous pouvez revenir en arrière.");
    ui.add_space(12.0);
    ui.vertical_centered(|ui| {
        if Btn::primary("Créer un dépôt Git").enabled(!busy).show(ui).clicked() {
            acts.push(Act::Run(GitOp::Init));
        }
    });
}

/// Fusion ou rebasage commencé : ce qu'il reste à faire.
fn operation_card(ui: &mut Ui, s: &GitStatus, op: &hector_code_model::git::Operation, v: &GitView<'_>, acts: &mut Vec<Act>) {
    let label = op.label();
    let mut start = label.chars();
    let title: String = start.next().map(|c| c.to_uppercase().collect::<String>() + start.as_str()).unwrap_or_default();
    let text = match s.conflicts {
        0 => format!("{title} n’est pas terminée : plus aucun conflit, vous pouvez finir.").replace("Le rebasage n’est pas terminée", "Le rebasage n’est pas terminé").replace("Le report de commit n’est pas terminée", "Le report de commit n’est pas terminé"),
        1 => format!("{title} attend : 1 fichier est en conflit. Corrigez-le, puis cochez-le."),
        n => format!("{title} attend : {n} fichiers sont en conflit. Corrigez-les, puis cochez-les."),
    };
    w::banner(ui, Tone::Warn, &text, false);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
        if s.conflicts > 0 {
            let ask = format!("Demander à {} de résoudre", v.agent.name);
            if Btn::new(&ask).small().icon("sparkles").enabled(!v.running).show(ui).clicked() {
                acts.push(Act::Out(GitOut::Ask(resolve_request(s, label))));
            }
        }
        let abort = format!("Abandonner {label}");
        if Btn::ghost(&abort).small().enabled(!v.running).show(ui).clicked() {
            acts.push(Act::Confirm(Confirm::Abort { label }));
        }
    });
}

/// Échanges avec le dépôt distant : où en est la branche, récupérer, pousser. Pendant une
/// opération, la rangée dit ce qui se passe, à la même hauteur.
fn sync_row(ui: &mut Ui, repo: &Repo, s: &GitStatus, acts: &mut Vec<Act>) {
    ui.allocate_ui_with_layout(vec2(ui.available_width(), 28.0), Layout::right_to_left(Align::Center), |ui| {
        ui.set_min_height(28.0);
        ui.spacing_mut().item_spacing.x = 6.0;
        if let Some(op) = repo.busy() {
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                w::spinner(ui, 14.0);
                let r = ui.label(RichText::new(op.progress()).font(body(13.0)).color(TEXT_DIM));
                r.widget_info(|| WidgetInfo::labeled(Role::Status, true, op.progress()));
            });
            return;
        }
        let note = if s.remotes.is_empty() {
            "Dépôt local".to_owned()
        } else if let Some(u) = &s.upstream {
            u.clone()
        } else if s.branch.is_some() && s.head.is_some() {
            "Branche pas encore envoyée".to_owned()
        } else {
            String::new()
        };
        if s.remotes.is_empty() {
            if s.head.is_some() && Btn::ghost("Relier à un dépôt distant").small().icon("cloud").show(ui).clicked() {
                acts.push(Act::Remote);
            }
        } else if s.branch.is_some() && s.head.is_some() {
            let push = if s.ahead > 0 { format!("Pousser ({})", s.ahead) } else { "Pousser".to_owned() };
            let tip = match s.ahead {
                _ if s.upstream.is_none() => "Envoyer cette branche au dépôt distant".to_owned(),
                0 => "Le dépôt distant a déjà tous vos commits".to_owned(),
                n => format!("Envoyer {} au dépôt distant", plural(n as i64, "commit", "commits")),
            };
            if Btn::ghost(&push).small().icon("arrow-up").tooltip(&tip).enabled(s.ahead > 0 || s.upstream.is_none()).show(ui).clicked() {
                acts.push(Act::Run(GitOp::Push));
            }
            if s.upstream.is_some() {
                let pull = if s.behind > 0 { format!("Récupérer ({})", s.behind) } else { "Récupérer".to_owned() };
                let tip = match s.behind {
                    0 => "Récupérer les derniers commits du dépôt distant".to_owned(),
                    n => format!("{} à récupérer", plural(n as i64, "commit", "commits")),
                };
                if Btn::ghost(&pull).small().icon("arrow-down").tooltip(&tip).enabled(s.operation.is_none()).show(ui).clicked() {
                    acts.push(Act::Run(GitOp::Pull { how: None }));
                }
            }
        }
        if !note.is_empty() {
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                let g = paint::one_line(ui, &note, body(12.5), TEXT_DIM, ui.available_width());
                let elided = g.elided;
                let (r, resp) = ui.allocate_exact_size(g.size(), Sense::hover());
                resp.widget_info(|| WidgetInfo::labeled(Role::Label, true, &note));
                ui.painter().galley(r.min, g, *TEXT_DIM);
                if elided {
                    resp.on_hover_text(&note);
                }
            });
        }
    });
}

/// Branche ouverte ; un clic montre les autres.
fn branch_button(ui: &mut Ui, name: &str, open: bool) -> Response {
    let g = paint::one_line(ui, name, strong(14.0), TEXT, (ui.available_width() - 58.0).max(40.0));
    let elided = g.elided;
    let (rect, resp) = ui.allocate_exact_size(vec2(8.0 + 16.0 + 7.0 + g.size().x + 6.0 + 14.0 + 7.0, 28.0), Sense::click());
    let label = format!("Branche {name}");
    resp.widget_info(|| WidgetInfo::selected(Role::Button, true, open, &label));
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    let tip = if elided { format!("{name}\nChanger de branche ou en créer une") } else { "Changer de branche ou en créer une".to_owned() };
    let resp = resp.on_hover_text(tip);
    hover_wash(ui, &resp, rect, RADIUS_SM, open || resp.hovered());
    let cy = rect.center().y;
    icons::paint_centered(ui, pos2(rect.left() + 16.0, cy), 16.0, "git-branch", TEXT_DIM);
    let end = rect.left() + 31.0 + g.size().x;
    paint::galley_left_center(ui, rect.left() + 31.0, cy, g, TEXT);
    icons::chevron(ui, resp.id, pos2(end + 13.0, cy), 13.0, open, true, TEXT_DIM);
    focus_ring(ui, &resp, RADIUS_SM);
    resp
}

/// Case à trois états dans `rect` (la case à gauche).
fn check(ui: &mut Ui, rect: Rect, id: Id, state: Staged, label: &str, tip: &str, enabled: bool) -> Response {
    let resp = ui.interact(rect, id, if enabled { Sense::click() } else { Sense::hover() });
    resp.widget_info(|| WidgetInfo::selected(Role::CheckBox, enabled, state != Staged::None, label));
    let resp = if enabled { resp.on_hover_cursor(CursorIcon::PointingHand) } else { resp };
    let resp = resp.on_hover_text(tip);
    let bx = Rect::from_center_size(pos2(rect.left() + 14.0, rect.center().y), Vec2::splat(16.0));
    let h = motion::hover(ui.ctx(), id, enabled && resp.hovered());
    let k = motion::toward_eased(ui.ctx(), id.with("check"), state != Staged::None, motion::BASE, motion::firm);
    let dim = if enabled { 1.0 } else { 0.5 };
    if k < 1.0 {
        ui.painter().rect(bx, CornerRadius::same(4), SURFACE.gamma_multiply(dim), Stroke::new(1.0, motion::mix(BORDER, MUTED, h)), StrokeKind::Inside);
    }
    if k > 0.01 {
        let fb = Rect::from_center_size(bx.center(), Vec2::splat(16.0 * k));
        ui.painter().rect_filled(fb, CornerRadius::same((4.0 * k.min(1.0)) as u8), ACCENT_HOVER.gamma_multiply(dim));
        icons::paint(ui, fb.shrink(2.0 * k.min(1.0)), if state == Staged::Partial { "minus" } else { "check" }, CHECK_FG);
    }
    if resp.has_focus() {
        ui.painter().rect_stroke(bx.expand(1.5), CornerRadius::same(4), Stroke::new(2.0, ACCENT_HOVER), StrokeKind::Outside);
    }
    resp
}

/// Bilan « +N −M » aligné à droite sur `right` ; renvoie son bord gauche.
fn stat(ui: &Ui, right: f32, cy: f32, added: usize, removed: usize) -> f32 {
    let mut x = right;
    for (n, sign, color) in [(removed, "−", *DEL_TEXT), (added, "+", *ADD_TEXT)] {
        if n > 0 {
            let g = paint::one_line(ui, &format!("{sign}{n}"), mono(11.5), color, 80.0);
            x -= g.size().x;
            paint::galley_left_center(ui, x, cy, g, color);
            x -= 6.0;
        }
    }
    x
}

/// Lettre et couleur du statut d'un fichier (celles de `git status`).
fn letter(s: FileStatus) -> (&'static str, Color32) {
    match s {
        FileStatus::Modified => ("M", *WARN_TEXT),
        FileStatus::New => ("A", *OK_TEXT),
        FileStatus::Deleted => ("D", *DANGER_TEXT),
        FileStatus::Renamed => ("R", *TEXT_DIM),
        FileStatus::Conflict => ("!", *DANGER_TEXT),
    }
}

/// Ligne d'un fichier : chevron, statut, nom, dossier, bilan (`tail` : place gardée à droite
/// pour des actions, à la place du bilan). Un clic déplie son diff.
fn file_row(ui: &mut Ui, rect: Rect, indent: f32, f: &GitFile, open: bool, tail: f32, commit: Option<&str>) -> Response {
    let body_rect = Rect::from_min_max(pos2(rect.left() + indent - 2.0, rect.top()), rect.max);
    let resp = ui.interact(body_rect, Id::unique(("code-git-file", commit, &f.path)), Sense::click());
    let label = format!("{} : {}", f.status.label(), f.path);
    resp.widget_info(|| WidgetInfo::selected(Role::Button, true, open, &label));
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    hover_wash(ui, &resp, body_rect, RADIUS_XS, open || resp.hovered());
    let cy = rect.center().y;
    let mut x = rect.left() + indent + 6.0;
    icons::chevron(ui, resp.id, pos2(x, cy), 12.0, open, false, MUTED);
    x += 12.0;
    let (l, color) = letter(f.status);
    ui.painter().text(pos2(x + 5.0, cy), Align2::CENTER_CENTER, l, mono(12.0), color);
    x += 17.0;
    let right = if tail > 0.0 { rect.right() - tail } else { stat(ui, rect.right() - 6.0, cy, f.added, f.removed) };
    let room = (right - x - 4.0).max(30.0);
    let name = paint::one_line(ui, f.name(), body(13.5), if f.status == FileStatus::Deleted { TEXT_DIM } else { TEXT }, room);
    let used = name.size().x;
    let elided = name.elided;
    paint::galley_left_center(ui, x, cy, name, TEXT);
    let left = room - used - 8.0;
    if !f.dir().is_empty() && left > 30.0 {
        let dir = paint::one_line(ui, f.dir(), body(12.0), MUTED, left);
        paint::galley_left_center(ui, x + used + 8.0, cy, dir, MUTED);
    }
    focus_ring(ui, &resp, RADIUS_XS);
    if elided || !f.dir().is_empty() { resp.on_hover_text(&f.path) } else { resp }
}

/// Ligne d'un commit : point (plein : envoyé, creux : encore ici seulement), sujet, étiquettes,
/// auteur, date et identifiant.
fn commit_row(ui: &mut Ui, rect: Rect, c: &Commit, open: bool, remote: bool) -> Response {
    let resp = ui.interact(rect, Id::unique(("code-git-commit", &c.hash)), Sense::click());
    let label = format!("Commit {} : {}", c.short, c.subject);
    resp.widget_info(|| WidgetInfo::selected(Role::Button, true, open, &label));
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    let ground = Rect::from_min_max(pos2(rect.left() + 24.0, rect.top()), rect.max);
    hover_wash(ui, &resp, ground, RADIUS_SM, open || resp.hovered());
    let dot = pos2(rect.left() + 12.0, rect.top() + 16.0);
    if remote && !c.pushed {
        ui.painter().circle_stroke(dot, 4.0, Stroke::new(2.0, ACCENT_HOVER));
        let hit = Rect::from_center_size(dot, Vec2::splat(20.0));
        ui.interact(hit, resp.id.with("dot"), Sense::hover()).on_hover_text("Pas encore envoyé au dépôt distant");
    } else {
        ui.painter().circle_filled(dot, 4.0, MUTED);
    }
    let left = ground.left() + 6.0;
    let mut room = ground.width() - 12.0;
    // Étiquettes à droite de la première ligne : deux au plus.
    let mut x = ground.right() - 6.0;
    for r in c.refs.iter().take(2).rev() {
        let g = paint::one_line(ui, r.trim_start_matches("tag: "), body(11.5), ON_ACCENT_SOFT, 110.0);
        let chip = Rect::from_min_size(pos2(x - g.size().x - 10.0, dot.y - 8.5), vec2(g.size().x + 10.0, 17.0));
        ui.painter().rect_filled(chip, CornerRadius::same(RADIUS_XS), ACCENT.gamma_multiply(0.22));
        paint::galley_left_center(ui, chip.left() + 5.0, dot.y, g, ON_ACCENT_SOFT);
        x = chip.left() - 4.0;
        room = x - left - 2.0;
    }
    let subject = paint::one_line(ui, &c.subject, body(13.5), TEXT, room.max(40.0));
    let elided = subject.elided;
    paint::galley_left_center(ui, left, dot.y, subject, TEXT);
    let y = rect.top() + 34.0;
    let hash = paint::one_line(ui, &c.short, mono(11.0), MUTED, 90.0);
    let hx = ground.right() - 6.0 - hash.size().x;
    paint::galley_left_center(ui, hx, y, hash, MUTED);
    let who = paint::one_line(ui, &format!("{}, {}", c.author, relative_time(c.at)), body(12.0), TEXT_DIM, (hx - left - 8.0).max(40.0));
    paint::galley_left_center(ui, left, y, who, TEXT_DIM);
    focus_ring(ui, &resp, RADIUS_SM);
    if elided { resp.on_hover_text(&c.subject) } else { resp }
}

// ---------------------------------------------------------------------------------------------
// Menu des branches

/// Ligne du menu : une branche à ouvrir, ou celle à créer.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Pick {
    Open(usize),
    Create(String),
}

/// Menu des branches : chercher, ouvrir, ou créer celle qu'on vient de taper.
struct BranchMenu {
    query: String,
    active: usize,
    focus: bool,
    reveal: bool,
}

impl Default for BranchMenu {
    fn default() -> Self {
        BranchMenu { query: String::new(), active: 0, focus: true, reveal: true }
    }
}

/// Nom de branche tel que git l'accepte (espaces en tirets).
fn branch_name(query: &str) -> String {
    query.split_whitespace().collect::<Vec<_>>().join("-")
}

fn picks(branches: &[Branch], query: &str) -> Vec<Pick> {
    let q = query.trim().to_lowercase();
    let mut out: Vec<Pick> = branches.iter().enumerate().filter(|(_, b)| q.split_whitespace().all(|t| b.name.to_lowercase().contains(t))).map(|(i, _)| Pick::Open(i)).collect();
    let name = branch_name(query);
    if !name.is_empty() && !branches.iter().any(|b| b.name == name) {
        out.push(Pick::Create(name));
    }
    out
}

impl BranchMenu {
    /// `Some(None)` : fermer ; `Some(Some(op))` : fermer et lancer l'opération.
    fn show(&mut self, ctx: &egui::Context, anchor: Rect, repo: &Repo, running: bool) -> Option<Option<GitOp>> {
        let screen = ctx.content_rect();
        let width = 340.0_f32.min(screen.width() - 24.0);
        let pos: Pos2 = pos2(anchor.left().min(screen.right() - width - 12.0), anchor.bottom() + 6.0);
        let max_h = (screen.bottom() - pos.y - 16.0).clamp(160.0, 440.0);
        let mut out = None;
        let area = egui::Area::new(Id::unique("code-git-branches")).order(Order::Foreground).fixed_pos(pos).show(ctx, |ui| {
            popup_frame()
                .inner_margin(Margin::ZERO)
                .show(ui, |ui| {
                    ui.set_width(width);
                    ui.spacing_mut().item_spacing = Vec2::ZERO;
                    out = self.body(ui, repo, running, max_h);
                })
                .response
        });
        area.response.widget_info(|| WidgetInfo::labeled(Role::Dialog, true, "Changer de branche"));
        if out.is_none() && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
            out = Some(None);
        }
        if out.is_none() && ctx.input(|i| i.pointer.any_pressed()) && ctx.input(|i| i.pointer.interact_pos()).is_some_and(|p| !area.response.rect.contains(p) && !anchor.contains(p)) {
            out = Some(None);
        }
        out
    }

    fn body(&mut self, ui: &mut Ui, repo: &Repo, running: bool, max_h: f32) -> Option<Option<GitOp>> {
        let mut out = None;
        let branches = repo.branches.value.as_deref().unwrap_or(&[]);
        let list = picks(branches, &self.query);
        let n = list.len();
        let choose = |p: &Pick| match p {
            Pick::Open(i) if branches[*i].current => Some(None),
            Pick::Open(i) if branches[*i].elsewhere.is_some() => None,
            Pick::Open(i) => Some(Some(GitOp::Switch { branch: branches[*i].name.clone(), create: false })),
            Pick::Create(name) => Some(Some(GitOp::Switch { branch: name.clone(), create: true })),
        };
        Frame::new().inner_margin(Margin { left: 10, right: 10, top: 9, bottom: 9 }).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                icons::show(ui, "search", 14.0, MUTED);
                if n > 0 {
                    if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowDown)) {
                        self.active = (self.active + 1) % n;
                        self.reveal = true;
                    }
                    if ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowUp)) {
                        self.active = (self.active + n - 1) % n;
                        self.reveal = true;
                    }
                }
                ui.spacing_mut().interact_size.y = 0.0;
                let before = self.query.clone();
                let edit = TextEdit::singleline(&mut self.query)
                    .id(Id::unique("code-git-branch-query"))
                    .frame(Frame::NONE)
                    .margin(Margin::ZERO)
                    .font(body(13.5))
                    .text_color(*TEXT)
                    .hint_text(RichText::new("Chercher ou créer une branche…").color(MUTED))
                    .desired_width(ui.available_width());
                let resp = ui.add(edit).accessible_name("Chercher ou créer une branche");
                if std::mem::take(&mut self.focus) {
                    resp.request_focus();
                }
                if self.query != before {
                    self.active = 0;
                    self.reveal = true;
                }
                if resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) && !running {
                    out = list.get(self.active).and_then(choose);
                    resp.request_focus();
                }
            });
        });
        paint::rule(ui);
        if running {
            menu_note(ui, "Le modèle travaille dans ce dossier : changez de branche à la fin de son tour.");
        }
        if let Some(e) = &repo.branches.error {
            menu_note(ui, e);
        }
        if branches.is_empty() && repo.branches.loading {
            menu_note(ui, "Chargement…");
        } else if branches.is_empty() && repo.branches.error.is_none() && self.query.trim().is_empty() {
            menu_note(ui, "Aucune branche avant le premier commit.");
        }
        ScrollArea::vertical().id_salt("code-git-branch-list").max_height(max_h - 60.0).auto_shrink([false, true]).show(ui, |ui| {
            Frame::new().inner_margin(Margin::same(4)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                for (i, p) in list.iter().enumerate() {
                    let resp = pick_row(ui, p, branches, i == self.active, !running);
                    if i == self.active && std::mem::take(&mut self.reveal) {
                        resp.scroll_to_me(None);
                    }
                    if resp.hovered() && ui.input(|inp| inp.pointer.delta() != Vec2::ZERO) {
                        self.active = i;
                    }
                    if resp.clicked() && !running {
                        out = choose(p);
                    }
                }
            });
        });
        out
    }
}

fn menu_note(ui: &mut Ui, text: &str) {
    Frame::new().inner_margin(Margin::symmetric(12, 8)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.add(egui::Label::new(RichText::new(text).size(12.5).color(TEXT_DIM)).wrap());
    });
}

fn pick_row(ui: &mut Ui, p: &Pick, branches: &[Branch], active: bool, enabled: bool) -> Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 30.0), Sense::click());
    let branch = match p {
        Pick::Open(i) => Some(&branches[*i]),
        Pick::Create(_) => None,
    };
    let (text, icon) = match p {
        Pick::Open(i) => (branches[*i].name.clone(), if branches[*i].current { "check" } else if branches[*i].remote { "cloud" } else { "git-branch" }),
        Pick::Create(name) => (format!("Créer la branche « {name} »"), "plus"),
    };
    let current = branch.is_some_and(|b| b.current);
    let elsewhere = branch.and_then(|b| b.elsewhere.as_deref());
    let enabled = enabled && elsewhere.is_none();
    resp.widget_info(|| WidgetInfo::selected(Role::ListBoxOption, enabled, current, &text));
    let resp = if enabled { resp.on_hover_cursor(CursorIcon::PointingHand) } else { resp };
    if active {
        ui.painter().add(selection_shape(rect, RADIUS_XS, 1.0));
    }
    let color = if enabled { *TEXT } else { *MUTED };
    let cy = rect.center().y;
    icons::paint_centered(ui, pos2(rect.left() + 15.0, cy), 14.0, icon, if current { *ACCENT_HOVER } else { *TEXT_DIM });
    let mut right = rect.right() - 8.0;
    if let Some(b) = branch {
        let g = paint::one_line(ui, &relative_time(b.at), body(11.5), MUTED, 90.0);
        right -= g.size().x;
        paint::galley_left_center(ui, right, cy, g, MUTED);
        right -= 8.0;
    }
    let g = paint::one_line(ui, &text, body(13.5), color, (right - rect.left() - 30.0).max(40.0));
    paint::galley_left_center(ui, rect.left() + 30.0, cy, g, color);
    focus_ring(ui, &resp, RADIUS_XS);
    match (elsewhere, branch) {
        (Some(dir), _) => resp.on_hover_text(format!("Déjà ouverte dans un autre dossier : {dir}")),
        (None, Some(b)) if !b.subject.is_empty() => resp.on_hover_text(format!("{}\n{}", b.name, b.subject)),
        _ => resp,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn branch(name: &str) -> Branch {
        Branch { name: name.into(), remote: false, current: name == "main", at: 0, subject: String::new(), elsewhere: None }
    }

    #[test]
    fn typing_a_new_name_offers_to_create_it() {
        let list = [branch("main"), branch("feat/panneau-git")];
        assert_eq!(picks(&list, ""), [Pick::Open(0), Pick::Open(1)]);
        assert_eq!(picks(&list, "main"), [Pick::Open(0)], "nom exact : rien à créer");
        assert_eq!(picks(&list, "panneau"), [Pick::Open(1), Pick::Create("panneau".into())]);
        assert_eq!(picks(&list, " ma nouvelle idée "), [Pick::Create("ma-nouvelle-idée".into())]);
    }

    #[test]
    fn questions_say_what_is_lost() {
        let new = GitFile { path: "a/n.txt".into(), status: FileStatus::New, ..Default::default() };
        let Confirm::Discard { title, text, button, .. } = discard_one(&new) else { panic!("confirmation") };
        assert_eq!((title.as_str(), button), ("Supprimer n.txt ?", "Supprimer"));
        assert!(text.contains("définitif"));
        let changed = GitFile { path: "m.txt".into(), ..Default::default() };
        let s = GitStatus { total: 2, files: vec![new, changed], ..Default::default() };
        let Confirm::Discard { title, text, op, .. } = discard_all(&s) else { panic!("confirmation") };
        assert_eq!(title, "Abandonner 2 modifications ?");
        assert!(text.ends_with("1 nouveau fichier sera supprimé."));
        assert_eq!(op, GitOp::Discard { paths: vec![] });
    }

    #[test]
    fn the_request_names_the_files_in_conflict() {
        let s = GitStatus { files: vec![GitFile { path: "a.rs".into(), status: FileStatus::Conflict, ..Default::default() }, GitFile { path: "b.rs".into(), ..Default::default() }], ..Default::default() };
        let t = resolve_request(&s, "la fusion");
        assert!(t.contains("- a.rs") && !t.contains("b.rs"));
    }
}
