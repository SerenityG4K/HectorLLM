//! Boîtes de dialogue de l'espace de travail (`CodeWorkspace.jsx`) : retour en
//! arrière, fichiers modifiés pendant la session (avec diffs), confirmation du mode
//! « Sans permissions » et mémoire du projet (fichiers HECTOR.md / CLAUDE.md).

use std::collections::{HashMap, HashSet};

use egui::text::{LayoutJob, TextFormat};
use egui::{Align2, Color32, CornerRadius, CursorIcon, Frame, Key, Margin, Rect, RichText, Role, ScrollArea, Sense, Stroke, StrokeKind, Ui, WidgetInfo, pos2, vec2};
use hector_code_model::{Agent, FileChange, Loadable, MemoryFile, Message, MessageKind};
use hector_core::theme::*;
use hector_core::widgets::{self, Btn, Dialog, IconBtn, Input, focus_ring};
use hector_core::icons;

use crate::export::{self, fr_datetime};
use crate::paint;

/// Paragraphe à plusieurs styles (texte, gras coloré…).
fn paragraph(ui: &mut Ui, parts: &[(&str, Color32, bool)], size: f32) {
    let width = ui.available_width();
    let mut job = LayoutJob::default();
    for (text, color, bold) in parts {
        let font = if *bold { strong(size) } else { body(size) };
        let mut fmt = TextFormat::simple(font, *color);
        fmt.line_height = Some(size * 1.5);
        job.append(text, 0.0, fmt);
    }
    job.wrap.max_width = width;
    let g = ui.fonts_mut(|f| f.layout_job(job));
    let text: String = parts.iter().map(|p| p.0).collect();
    let (rect, resp) = ui.allocate_exact_size(g.size(), Sense::hover());
    resp.widget_info(|| WidgetInfo::labeled(Role::Label, true, &text));
    ui.painter().galley(rect.min, g, *TEXT);
}

// ---------------------------------------------------------------------------
// Retour en arrière

/// Options du retour en arrière : (code, conversation, libellé, description).
pub const REWIND_OPTIONS: [(bool, bool, &str, &str); 3] = [
    (true, true, "Restaurer le code et la conversation", "Annule les modifications de fichiers faites par {agent} depuis ce message et efface la suite de la conversation."),
    (false, true, "Restaurer la conversation seulement", "Efface la suite de la conversation ; les fichiers restent dans leur état actuel."),
    (true, false, "Restaurer le code seulement", "Annule les modifications de fichiers faites par {agent} depuis ce message ; la conversation est conservée."),
];

/// Demande du dialogue de retour en arrière.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RewindOut {
    Close,
    Run { message_id: String, code: bool, conversation: bool },
}

pub struct RewindDialog {
    selected: Option<String>,
    /// Ouvert depuis un message précis (« Revenir ici »).
    initial: bool,
    pub busy: bool,
    pub error: Option<String>,
    focus_first: bool,
}

impl RewindDialog {
    pub fn new(message_id: Option<String>) -> Self {
        RewindDialog { initial: message_id.is_some(), selected: message_id, busy: false, error: None, focus_first: true }
    }

    pub fn show(&mut self, ctx: &egui::Context, messages: &[Message], running: bool, agent: &Agent) -> Option<RewindOut> {
        let mut out = None;
        let candidates = export::rewind_candidates(messages);
        let target = self.selected.as_deref().and_then(|id| candidates.iter().find(|m| m.id == id)).copied();
        let busy = self.busy;
        // Raccourcis 1-3 sur les options (hors champ de texte).
        if let Some(t) = target {
            if !busy && !running && !ctx.text_edit_focused() {
                for (i, key) in [Key::Num1, Key::Num2, Key::Num3].into_iter().enumerate() {
                    if ctx.input_mut(|inp| inp.consume_key(egui::Modifiers::NONE, key)) {
                        let (code, conversation, ..) = REWIND_OPTIONS[i];
                        out = Some(RewindOut::Run { message_id: t.id.clone(), code, conversation });
                    }
                }
            }
        }
        let close = Dialog::new(("code-rewind", paint::layout_key((target.map(|t| &t.id), running, self.error.is_some()))), "Revenir en arrière").width(820.0).closable(!busy).show(ctx, |d| {
            d.body(|ui| {
                ui.spacing_mut().item_spacing.y = 14.0;
                if running {
                    paint::error_text(ui, &format!("{} travaille : interrompez le tour (Échap) avant de revenir en arrière.", agent.name));
                }
                match target {
                    None => {
                        widgets::hint(ui, "Choisissez le message auquel revenir (le plus récent en haut).");
                        if candidates.is_empty() {
                            paint::empty_hint(ui, "Aucun message dans cette session.");
                        } else {
                            let max = ctx.content_rect().height() * 0.46;
                            ScrollArea::vertical().id_salt("code-rewind-list").max_height(max).auto_shrink([false, true]).show(ui, |ui| {
                                ui.spacing_mut().item_spacing.y = 4.0;
                                for (i, m) in candidates.iter().enumerate() {
                                    let resp = pick_item(ui, m);
                                    if i == 0 && std::mem::take(&mut self.focus_first) {
                                        resp.request_focus();
                                    }
                                    if resp.clicked() {
                                        self.selected = Some(m.id.clone());
                                        self.focus_first = true;
                                    }
                                }
                            });
                        }
                    }
                    Some(t) => {
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 4.0;
                            widgets::field_label(ui, "Revenir juste avant");
                            quote(ui, &export::user_preview(t));
                        });
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 4.0;
                            for (i, (code, conversation, label, desc)) in REWIND_OPTIONS.iter().enumerate() {
                                let desc = desc.replace("{agent}", agent.name);
                                let resp = option_item(ui, i + 1, label, &desc, !busy && !running);
                                if i == 0 && std::mem::take(&mut self.focus_first) {
                                    resp.request_focus();
                                }
                                if resp.clicked() {
                                    out = Some(RewindOut::Run { message_id: t.id.clone(), code: *code, conversation: *conversation });
                                }
                            }
                        });
                        widgets::hint(
                            ui,
                            format!("Seules les modifications faites par les outils d’édition {} sont annulables ; celles des commandes shell ou faites en dehors {} ne sont pas suivies.", agent.of, agent.of),
                        );
                        if !self.initial && Btn::ghost("Choisir un autre message").icon("arrow-left").small().enabled(!busy).show(ui).clicked() {
                            self.selected = None;
                            self.focus_first = true;
                        }
                    }
                }
                if let Some(e) = &self.error {
                    paint::error_text(ui, e);
                }
            });
        });
        if let Some(RewindOut::Run { .. }) = &out {
            if busy || running {
                out = None;
            } else {
                self.busy = true;
                self.error = None;
            }
        }
        if close && !busy && out.is_none() {
            out = Some(RewindOut::Close);
        }
        out
    }
}

/// Message de la liste de choix (glyphe, aperçu, date).
fn pick_item(ui: &mut Ui, m: &Message) -> egui::Response {
    let width = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(vec2(width, 36.0), Sense::click());
    let preview = export::user_preview(m);
    resp.widget_info(|| WidgetInfo::labeled(Role::ListItem, true, &preview));
    let resp = resp.on_hover_text(m.shown_text()).on_hover_cursor(CursorIcon::PointingHand);
    let hot = resp.hovered() || resp.has_focus();
    ui.painter().rect(rect, CornerRadius::same(RADIUS_SM), if hot { BG } else { BG_ELEV }, Stroke::new(1.0, if hot { ACCENT } else { BORDER }), StrokeKind::Inside);
    let cy = rect.center().y;
    let glyph = if m.kind == MessageKind::Bash { "!" } else { "›" };
    ui.painter().text(pos2(rect.left() + 10.0, cy), Align2::LEFT_CENTER, glyph, mono(14.0), *ACCENT_HOVER);
    let time = m.created_at.map(|t| fr_datetime(t, false)).unwrap_or_default();
    let time_w = if time.is_empty() { 0.0 } else { paint::text_width(ui, &time, body(11.5)) + 10.0 };
    if !time.is_empty() {
        ui.painter().text(pos2(rect.right() - 10.0, cy), Align2::RIGHT_CENTER, &time, body(11.5), *MUTED);
    }
    let x = rect.left() + 10.0 + 10.0 + 10.0;
    let g = paint::one_line(ui, &preview, body(13.5), TEXT, rect.right() - 10.0 - time_w - x);
    paint::galley_left_center(ui, x, cy, g, TEXT);
    resp
}

/// Option numérotée (CSS `.code-option`).
fn option_item(ui: &mut Ui, num: usize, label: &str, desc: &str, enabled: bool) -> egui::Response {
    let width = ui.available_width();
    let text_w = width - 20.0 - 20.0 - 10.0;
    let dg = paint::wrapped(ui, desc, body(12.5), TEXT_DIM, text_w);
    let h = 8.0 + 19.0 + 2.0 + dg.size().y + 8.0;
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(vec2(width, h), sense);
    resp.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, label));
    let resp = if enabled { resp.on_hover_cursor(CursorIcon::PointingHand) } else { resp };
    let hot = enabled && (resp.hovered() || resp.has_focus());
    let alpha = if enabled { 1.0 } else { 0.5 };
    ui.painter().rect(rect, CornerRadius::same(RADIUS_SM), if hot { BG } else { BG_ELEV }, Stroke::new(1.0, if hot { ACCENT } else { BORDER }), StrokeKind::Inside);
    let c = pos2(rect.left() + 10.0 + 10.0, rect.top() + 8.0 + 10.0);
    ui.painter().circle_filled(c, 10.0, BG_ELEV_2);
    ui.painter().text(c, Align2::CENTER_CENTER, num.to_string(), heavy(11.5), TEXT_DIM.gamma_multiply(alpha));
    let x = rect.left() + 10.0 + 20.0 + 10.0;
    ui.painter().text(pos2(x, rect.top() + 8.0 + 9.5), Align2::LEFT_CENTER, label, strong(13.5), TEXT.gamma_multiply(alpha));
    ui.painter().galley(pos2(x, rect.top() + 8.0 + 19.0 + 2.0), dg, TEXT_DIM.gamma_multiply(alpha));
    resp
}

/// Citation (CSS `.code-rewind-quote` : filet d'accent à gauche).
fn quote(ui: &mut Ui, text: &str) {
    let width = ui.available_width();
    let g = paint::wrapped(ui, text, body(13.5), TEXT, width - 24.0 - 3.0);
    let (rect, resp) = ui.allocate_exact_size(vec2(width, g.size().y + 16.0), Sense::hover());
    resp.widget_info(|| WidgetInfo::labeled(Role::Label, true, text));
    ui.painter().rect_filled(rect, CornerRadius { nw: 0, sw: 0, ne: RADIUS_SM, se: RADIUS_SM }, BG_ELEV_2);
    ui.painter().rect_filled(Rect::from_min_size(rect.min, vec2(3.0, rect.height())), CornerRadius::ZERO, ACCENT);
    ui.painter().galley(pos2(rect.left() + 3.0 + 12.0, rect.top() + 8.0), g, *TEXT);
}

// ---------------------------------------------------------------------------
// Fichiers modifiés

/// Demande du dialogue des modifications.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChangesOut {
    Close,
    OpenPath(String),
}

#[derive(Default)]
pub struct ChangesDialog {
    open: HashSet<String>,
    initialized: bool,
}

/// Libellé et couleurs du statut d'un fichier.
pub fn change_status(status: &str) -> (&'static str, Color32, Color32) {
    match status {
        "added" => ("CRÉÉ", *ADD_BG, *ADD_TEXT),
        "deleted" => ("SUPPRIMÉ", *DEL_BG, *DEL_TEXT),
        _ => ("MODIFIÉ", *BG_ELEV_2, *TEXT_DIM),
    }
}

impl ChangesDialog {
    pub fn show(&mut self, ctx: &egui::Context, changes: &Loadable<Vec<FileChange>>, agent: &Agent) -> Option<ChangesOut> {
        let mut out = None;
        let items = changes.value.as_deref().filter(|_| !changes.loading);
        // Trois fichiers ou moins : diffs dépliés d'emblée.
        if let (false, Some(list)) = (self.initialized, items) {
            self.initialized = true;
            if list.len() <= 3 {
                self.open = list.iter().map(|c| c.path.clone()).collect();
            }
        }
        let mut open: Vec<&String> = self.open.iter().collect();
        open.sort();
        let key = paint::layout_key((changes.loading, changes.error.is_some(), items.map(<[FileChange]>::len), open));
        let close = Dialog::new(("code-changes", key), "Fichiers modifiés pendant la session").width(820.0).show(ctx, |d| {
            d.body(|ui| {
                ui.spacing_mut().item_spacing.y = 10.0;
                if changes.loading {
                    paint::empty_hint(ui, "Chargement…");
                } else if let Some(e) = &changes.error {
                    paint::error_text(ui, e);
                } else if items.is_none_or(|l| l.is_empty()) {
                    paint::empty_hint(ui, &format!("{} n’a modifié aucun fichier dans cette session.", agent.name));
                }
                for c in items.unwrap_or(&[]) {
                    let shown = if c.display_path.is_empty() { &c.path } else { &c.display_path };
                    let is_open = self.open.contains(&c.path);
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 6.0;
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 8.0;
                            let tip = format!("{} le diff de {shown}", if is_open { "Masquer" } else { "Afficher" });
                            if IconBtn::new(if is_open { "chevron-down" } else { "chevron-right" }, &tip).size(22.0, 14.0).active(is_open).show(ui).clicked() {
                                if !self.open.remove(&c.path) {
                                    self.open.insert(c.path.clone());
                                }
                            }
                            let (label, bg, fg) = change_status(&c.status);
                            status_pill(ui, label, fg, bg);
                            let binary = c.diff.get("binary").and_then(serde_json::Value::as_bool).unwrap_or(false);
                            let stat_w = if c.diff.is_object() && !binary { 80.0 } else { 0.0 };
                            if path_button(ui, shown, &c.path, ui.available_width() - stat_w).clicked() {
                                out = Some(ChangesOut::OpenPath(c.path.clone()));
                            }
                            if c.diff.is_object() && !binary {
                                let (a, r) = hector_code_model::format::diff_stats(&c.diff);
                                hector_code_transcript::diff_stat(ui, a.max(0) as u64, r.max(0) as u64);
                            }
                        });
                        if is_open {
                            let binary = c.diff.get("binary").and_then(serde_json::Value::as_bool).unwrap_or(false);
                            if binary || !c.diff.is_object() {
                                ui.horizontal(|ui| {
                                    ui.add_space(30.0);
                                    widgets::hint(ui, "Fichier binaire ou trop volumineux : diff non affiché.");
                                });
                            } else {
                                hector_code_transcript::diff_view(ui, &c.diff, shown, 200);
                            }
                        }
                    });
                }
            });
        });
        if close && out.is_none() {
            out = Some(ChangesOut::Close);
        }
        out
    }
}

/// Statut d'un fichier (CSS `.code-change-status` : petites capitales en pastille).
fn status_pill(ui: &mut Ui, label: &str, fg: impl Into<Color32>, bg: impl Into<Color32>) {
    let fg: Color32 = fg.into();
    let bg: Color32 = bg.into();
    let mut job = LayoutJob::default();
    let mut fmt = TextFormat::simple(heavy(11.0), fg);
    fmt.extra_letter_spacing = 0.3;
    job.append(label, 0.0, fmt);
    let g = ui.fonts_mut(|f| f.layout_job(job));
    let (rect, resp) = ui.allocate_exact_size(vec2(g.size().x + 14.0, 19.0), Sense::hover());
    resp.widget_info(|| WidgetInfo::labeled(Role::Label, true, label));
    ui.painter().rect_filled(rect, CornerRadius::same(255), bg);
    ui.painter().galley(rect.center() - g.size() / 2.0, g, fg);
}

/// Chemin cliquable (CSS `.code-change-path` : souligné au survol).
fn path_button(ui: &mut Ui, shown: &str, full: &str, width: f32) -> egui::Response {
    let g = paint::one_line(ui, shown, mono(12.5), TEXT, width.max(40.0));
    let (rect, resp) = ui.allocate_exact_size(vec2(g.size().x, 22.0), Sense::click());
    resp.widget_info(|| WidgetInfo::labeled(Role::Link, true, shown));
    let resp = resp.on_hover_text(format!("Ouvrir {full}")).on_hover_cursor(CursorIcon::PointingHand);
    let color = hector_core::motion::mix(TEXT, ACCENT_HOVER, hector_core::motion::hover(ui.ctx(), resp.id, resp.hovered()));
    let gy = rect.center().y - g.size().y / 2.0;
    let bottom = gy + g.size().y;
    ui.painter().galley(pos2(rect.left(), gy), g, color);
    if resp.hovered() {
        ui.painter().hline(rect.x_range(), bottom + 1.0, Stroke::new(1.0, ACCENT_HOVER));
    }
    focus_ring(ui, &resp, 4);
    resp
}

// ---------------------------------------------------------------------------
// Mode « Sans permissions »

/// Confirmation du passage en « Sans permissions » (annuler : rien ne change).
pub struct BypassConfirm {
    /// Annoncer le changement par un encart (`/mode bypass`).
    pub announce: bool,
    pub busy: bool,
}

impl BypassConfirm {
    /// `Some(true)` : confirmé ; `Some(false)` : annulé.
    pub fn show(&mut self, ctx: &egui::Context, agent: &Agent, pending_permission: bool) -> Option<bool> {
        let mut answer = None;
        let busy = self.busy;
        let close = Dialog::new("code-bypass", "Passer en mode « Sans permissions » ?").width(480.0).closable(!busy).show(ctx, |d| {
            d.body(|ui| {
                ui.spacing_mut().item_spacing.y = 14.0;
                paragraph(
                    ui,
                    &[
                        (&format!("{} exécutera les commandes, modifiera les fichiers et consultera le web ", agent.name), *TEXT, false),
                        ("sans rien vous demander", *DANGER, true),
                        (" ; seules les règles de refus s’appliqueront.", *TEXT, false),
                    ],
                    14.0,
                );
                ui.label(RichText::new("À réserver à un dossier jetable ou versionné (git), pour pouvoir revenir en arrière.").size(13.0).color(MUTED));
                if pending_permission {
                    Frame::new().fill(*BG_ELEV_2).corner_radius(RADIUS_SM).inner_margin(Margin::symmetric(10, 8)).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            icons::show(ui, "shield", 14.0, TEXT);
                            ui.label(RichText::new("La demande d’autorisation affichée sera acceptée automatiquement.").size(13.0).color(TEXT));
                        });
                    });
                }
            });
            d.footer(|ui| {
                if Btn::danger("Passer en « Sans permissions »").icon("alert").enabled(!busy).show(ui).clicked() {
                    answer = Some(true);
                }
                let cancel = Btn::ghost("Annuler").enabled(!busy).show(ui);
                if ui.memory(|m| m.focused().is_none()) {
                    cancel.request_focus();
                }
                if cancel.clicked() {
                    answer = Some(false);
                }
            });
        });
        if close && answer.is_none() && !busy {
            answer = Some(false);
        }
        if answer == Some(true) {
            self.busy = true;
        }
        answer
    }
}

// ---------------------------------------------------------------------------
// Mémoire du projet

/// Demande du dialogue de mémoire.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MemoryOut {
    Close,
    Save { path: String, content: String },
}

/// Portée d'un fichier mémoire, lisible.
pub fn scope_label(scope: &str) -> &'static str {
    match scope {
        "user" => "Personnel (tous les projets)",
        "project" => "Projet",
        "parent" => "Dossier parent",
        _ => "Autre",
    }
}

#[derive(Default)]
pub struct MemoryDialog {
    selected: Option<String>,
    drafts: HashMap<String, String>,
    pub busy: bool,
    pub error: Option<String>,
    /// Fichier enregistré (encart de confirmation).
    pub saved: Option<String>,
}

impl MemoryDialog {
    pub fn show(&mut self, ctx: &egui::Context, memory: &Loadable<Vec<MemoryFile>>, agent: &Agent) -> Option<MemoryOut> {
        let mut out = None;
        let files = memory.value.as_deref().unwrap_or(&[]);
        if self.selected.as_ref().is_none_or(|s| !files.iter().any(|f| &f.path == s)) {
            self.selected = files.iter().find(|f| f.scope == "project" && f.editable).or_else(|| files.first()).map(|f| f.path.clone());
        }
        let current = self.selected.as_ref().and_then(|s| files.iter().find(|f| &f.path == s));
        let busy = self.busy;
        let key = paint::layout_key((memory.loading && files.is_empty(), files.len(), &self.selected, self.saved.is_some(), self.error.is_some(), memory.error.is_some()));
        let close = Dialog::new(("code-memory", key), "Mémoire du projet").width(820.0).closable(!busy).show(ctx, |d| {
            d.body(|ui| {
                ui.spacing_mut().item_spacing.y = 12.0;
                widgets::hint(
                    ui,
                    format!("Fichiers {} lus par {} au début de chaque session. Les notes « # » de la zone de saisie s’ajoutent au fichier du projet.", agent.memory, agent.name),
                );
                if memory.loading && files.is_empty() {
                    paint::empty_hint(ui, "Chargement…");
                }
                if let Some(e) = &memory.error {
                    paint::error_text(ui, e);
                }
                if !memory.loading && files.is_empty() && memory.error.is_none() {
                    paint::empty_hint(ui, "Aucun fichier mémoire.");
                }
                // Liste des fichiers.
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    for f in files {
                        let selected = self.selected.as_ref() == Some(&f.path);
                        let mut tag = scope_label(&f.scope).to_owned();
                        if !f.exists {
                            tag.push_str(" · à créer");
                        } else if !f.editable || f.outside || f.too_large {
                            tag.push_str(" · lecture seule");
                        }
                        if memory_item(ui, &f.path, &tag, selected).clicked() {
                            self.selected = Some(f.path.clone());
                        }
                    }
                });
                if let Some(f) = current {
                    let readonly = !f.editable || f.outside || f.too_large;
                    if f.outside {
                        widgets::hint(ui, "Lien vers un fichier hors du projet : ni affiché ni modifiable.");
                    } else if f.too_large {
                        widgets::hint(ui, "Fichier trop volumineux pour être modifié ici.");
                    } else {
                        let draft = self.drafts.entry(f.path.clone()).or_insert_with(|| f.content.clone());
                        Input::new(draft).multiline(14).mono().enabled(!readonly && !busy).id_salt(("code-memory-edit", &f.path)).show(ui).accessible_name("Contenu du fichier mémoire");
                    }
                }
                if let Some(s) = &self.saved {
                    widgets::banner(ui, widgets::Tone::Ok, &format!("Enregistré : {s}"), false);
                }
                if let Some(e) = &self.error {
                    paint::error_text(ui, e);
                }
            });
            d.footer(|ui| {
                let dirty = current.is_some_and(|f| self.drafts.get(&f.path).is_some_and(|d| *d != f.content));
                let editable = current.is_some_and(|f| f.editable && !f.outside && !f.too_large);
                if Btn::primary(if busy { "Enregistrement…" } else { "Enregistrer" }).enabled(editable && dirty && !busy).show(ui).clicked() {
                    if let Some(f) = current {
                        out = Some(MemoryOut::Save { path: f.path.clone(), content: self.drafts.get(&f.path).cloned().unwrap_or_default() });
                    }
                }
                if Btn::ghost("Fermer").enabled(!busy).show(ui).clicked() {
                    out = Some(MemoryOut::Close);
                }
            });
        });
        if let Some(MemoryOut::Save { .. }) = &out {
            self.busy = true;
            self.error = None;
            self.saved = None;
        }
        if close && out.is_none() && !busy {
            out = Some(MemoryOut::Close);
        }
        out
    }

    /// Enregistrement terminé : le brouillon suit le contenu du serveur.
    pub fn saved(&mut self, file: &MemoryFile) {
        self.busy = false;
        self.drafts.insert(file.path.clone(), file.content.clone());
        self.saved = Some(file.path.clone());
    }
}

fn memory_item(ui: &mut Ui, path: &str, tag: &str, selected: bool) -> egui::Response {
    let width = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(vec2(width, 32.0), Sense::click());
    resp.widget_info(|| WidgetInfo::selected(Role::Button, true, selected, path));
    let resp = resp.on_hover_text(path).on_hover_cursor(CursorIcon::PointingHand);
    if selected || resp.hovered() {
        ui.painter().rect_filled(rect, CornerRadius::same(RADIUS_SM), BG_ELEV_2);
    }
    if selected {
        ui.painter().rect_stroke(rect, CornerRadius::same(RADIUS_SM), Stroke::new(1.0, ACCENT), StrokeKind::Inside);
    }
    focus_ring(ui, &resp, RADIUS_SM);
    let cy = rect.center().y;
    icons::paint_centered(ui, pos2(rect.left() + 9.0 + 7.0, cy), 14.0, "file-code", ACCENT_HOVER);
    let tag_w = paint::text_width(ui, tag, body(11.5));
    ui.painter().text(pos2(rect.right() - 9.0, cy), Align2::RIGHT_CENTER, tag, body(11.5), *MUTED);
    let g = paint::one_line(ui, path, mono(12.0), TEXT, rect.width() - 9.0 - 22.0 - tag_w - 20.0);
    paint::galley_left_center(ui, rect.left() + 9.0 + 22.0, cy, g, TEXT);
    resp
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn statuses_and_scopes() {
        assert_eq!(change_status("added").0, "CRÉÉ");
        assert_eq!(change_status("deleted").0, "SUPPRIMÉ");
        assert_eq!(change_status("renamed").0, "MODIFIÉ");
        assert_eq!(scope_label("project"), "Projet");
        assert_eq!(scope_label("user"), "Personnel (tous les projets)");
        assert!(REWIND_OPTIONS[0].3.contains("{agent}"));
    }

    #[test]
    fn rewind_dialog_targets() {
        let d = RewindDialog::new(Some("u1".into()));
        assert!(d.initial && d.selected.as_deref() == Some("u1"));
        let d = RewindDialog::new(None);
        assert!(!d.initial && d.selected.is_none());
    }

    #[test]
    fn memory_save_updates_the_draft() {
        let mut m = MemoryDialog { busy: true, ..Default::default() };
        let f = MemoryFile { path: "C:\\p\\HECTOR.md".into(), scope: "project".into(), content: "# Notes".into(), exists: true, editable: true, ..Default::default() };
        m.saved(&f);
        assert!(!m.busy);
        assert_eq!(m.drafts.get(&f.path).map(String::as_str), Some("# Notes"));
        assert_eq!(m.saved.as_deref(), Some("C:\\p\\HECTOR.md"));
    }
}
