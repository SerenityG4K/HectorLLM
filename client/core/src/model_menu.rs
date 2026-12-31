//! Menu des modèles, commun au Chat et à Hector Code : modèles de TOUS les fournisseurs
//! activés, filtre, groupes par fournisseur (nuage pour un fournisseur distant, erreur limitée
//! à son groupe), navigation au clavier. Sous la liste, le raisonnement (niveau, conservation :
//! [`crate::reasoning`]).
//!
//! Le menu ne lit rien lui-même : chaque mode lui donne ses fournisseurs ([`Source`]) et fait
//! ce que [`MenuOut`] demande.

use std::sync::Arc;

use egui::text::{LayoutJob, TextFormat, TextWrapping};
use egui::{Align2, Color32, CornerRadius, CursorIcon, FontId, Frame, Galley, Id, Key, Margin, Order, Rect, Response, RichText, Role, ScrollArea, Sense, Stroke, TextEdit, Ui, WidgetInfo, pos2, vec2};

use crate::icons;
use crate::motion;
use crate::reasoning::{self, Options, Pick, PickerView, Setting};
use crate::theme::*;
use crate::widgets::{IconBtn, divider, focus_ring, popup_frame, selection_shape};

/// État de la liste des modèles d'un fournisseur.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Loading,
    Ready,
    Error,
}

/// Modèle proposé.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Model<'a> {
    pub id: &'a str,
    /// Nom distinct de l'identifiant (vide sinon).
    pub label: &'a str,
    pub context: Option<i64>,
}

/// Fournisseur activé et ses modèles.
#[derive(Clone, Debug, PartialEq)]
pub struct Source<'a> {
    pub id: &'a str,
    pub label: &'a str,
    /// Type (`lmstudio`, `openai`…), pour la recherche.
    pub kind: &'a str,
    /// Les messages quittent la machine.
    pub remote: bool,
    pub status: Status,
    pub error: Option<&'a str>,
    pub models: Vec<Model<'a>>,
}

/// Groupe à dessiner : un fournisseur et ceux de ses modèles que la recherche garde.
struct Group<'a> {
    source: &'a Source<'a>,
    models: Vec<&'a Model<'a>>,
}

/// Mots d'une recherche.
pub fn words(query: &str) -> Vec<String> {
    query.to_lowercase().split_whitespace().map(str::to_owned).collect()
}

/// Tous les mots de la recherche figurent dans les champs (insensible à la casse).
pub fn matches(words: &[String], fields: &[&str]) -> bool {
    if words.is_empty() {
        return true;
    }
    let hay = fields.iter().filter(|f| !f.is_empty()).copied().collect::<Vec<_>>().join(" ").to_lowercase();
    words.iter().all(|w| hay.contains(w.as_str()))
}

/// Groupes que garde la recherche. Un fournisseur prêt sans rien à montrer disparaît ; en
/// erreur ou en lecture, il reste (son modèle s'y trouve peut-être).
fn groups<'a>(sources: &'a [Source<'a>], query: &str) -> Vec<Group<'a>> {
    let words = words(query);
    sources
        .iter()
        .filter_map(|s| {
            let whole = matches(&words, &[s.label, s.id, s.kind]);
            let models: Vec<&Model<'_>> = s.models.iter().filter(|m| whole || matches(&words, &[s.label, s.id, m.id, m.label])).collect();
            (whole || !models.is_empty() || s.status != Status::Ready).then_some(Group { source: s, models })
        })
        .collect()
}

/// Taille de contexte abrégée (« 33k »).
pub fn fmt_context(n: i64) -> String {
    if n >= 1000 { format!("{}k", (n as f64 / 1000.0).round() as i64) } else { n.to_string() }
}

/// Nom court d'un modèle : sans son éditeur ni son dossier, ni l'extension du fichier
/// (« qwen/qwen3-coder » : « qwen3-coder »).
pub fn short_name(id: &str) -> &str {
    let name = id.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next().unwrap_or(id);
    let name = name.strip_suffix(".gguf").unwrap_or(name);
    if name.is_empty() { id } else { name }
}

/// Ce que l'utilisateur a demandé dans le menu.
#[derive(Clone, Debug, PartialEq)]
pub enum MenuOut {
    Close,
    Select { provider_id: String, model: String },
    Refresh,
    Retry(String),
    OpenSettings,
    /// Niveau ou conservation du raisonnement (le menu reste ouvert).
    Reasoning(Pick),
}

/// Modèle en service.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Current<'a> {
    pub provider_id: Option<&'a str>,
    pub model: Option<&'a str>,
    /// Modèle actif par défaut (rien de choisi ici).
    pub is_default: bool,
}

impl Current<'_> {
    fn is(&self, provider_id: &str, model: &str) -> bool {
        self.provider_id == Some(provider_id) && self.model == Some(model)
    }
}

/// Raisonnement réglé sous la liste.
pub struct ReasoningView<'a> {
    /// None : lecture des niveaux du modèle en cours.
    pub options: Option<&'a Options>,
    pub current: &'a Setting,
}

/// Ce que le menu doit savoir.
pub struct MenuView<'a> {
    /// Nom de la fenêtre pour les lecteurs d'écran.
    pub title: &'a str,
    pub sources: &'a [Source<'a>],
    /// La liste des fournisseurs est lue.
    pub loaded: bool,
    pub error: Option<&'a str>,
    pub current: Current<'a>,
    /// Recherche et actualisation (inutiles pour une courte liste fixe).
    pub filter: bool,
    pub reasoning: Option<ReasoningView<'a>>,
    /// Infobulle du nuage d'un fournisseur distant.
    pub cloud_tip: &'a str,
    /// Note sous la liste.
    pub foot: &'a str,
}

/// État du menu ouvert.
pub struct ModelMenu {
    query: String,
    active: Option<usize>,
    focus: bool,
    /// Enregistrement en cours (le menu se ferme quand il a abouti).
    pub busy: bool,
    reveal: bool,
    /// Focus clavier sur le niveau de raisonnement choisi.
    focus_reasoning: bool,
    /// Hauteur de la section du raisonnement à l'image précédente (la liste lui fait place).
    reasoning_h: f32,
    /// Hauteur du menu à l'image précédente (ouverture vers le haut ou le bas).
    height: f32,
}

impl ModelMenu {
    pub fn new(query: &str) -> Self {
        ModelMenu { query: query.to_owned(), active: None, focus: true, busy: false, reveal: true, focus_reasoning: false, reasoning_h: 170.0, height: 0.0 }
    }

    /// Menu ouvert sur la section du raisonnement.
    pub fn reasoning() -> Self {
        ModelMenu { focus: false, focus_reasoning: true, ..ModelMenu::new("") }
    }

    /// Dessine le menu contre le bouton `anchor` (aligné sur sa gauche) : dessous s'il y
    /// a la place, sinon dessus (bouton sous la zone de saisie).
    pub fn show(&mut self, ctx: &egui::Context, anchor: Rect, view: &MenuView<'_>) -> Option<MenuOut> {
        let screen = ctx.content_rect();
        let width = 420.0_f32.min(screen.width() - 32.0);
        let below = screen.bottom() - anchor.bottom() - 16.0;
        let above = anchor.top() - screen.top() - 16.0;
        // Dans une petite fenêtre, quelques modèles restent visibles au-dessus du raisonnement.
        let least = 290.0 + if view.reasoning.is_some() { self.reasoning_h } else { 0.0 };
        let most = (screen.height() * 0.64).min(560.0).max(least);
        let wanted = if self.height > 0.0 { self.height } else { most };
        let up = below < wanted && above > below;
        let max_h = most.min(if up { above } else { below }).max(160.0);
        let x = anchor.left().clamp(screen.left() + 8.0, (screen.right() - width - 8.0).max(screen.left() + 8.0));
        let (pos, pivot) = if up { (pos2(x, anchor.top() - 6.0), Align2::LEFT_BOTTOM) } else { (pos2(x, anchor.bottom() + 6.0), Align2::LEFT_TOP) };
        let mut out = None;
        let area = egui::Area::new(Id::unique("model-menu"))
            .order(Order::Foreground)
            .fixed_pos(pos)
            .pivot(pivot)
            .show(ctx, |ui| {
                popup_frame()
                    .inner_margin(Margin::ZERO)
                    .show(ui, |ui| {
                        ui.set_width(width);
                        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                        out = self.body(ui, view, max_h);
                    })
                    .response
            });
        self.height = area.response.rect.height();
        area.response.widget_info(|| WidgetInfo::labeled(Role::Dialog, true, view.title));
        // Échap : fermeture, sans rien interrompre d'autre.
        if out.is_none() && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape)) {
            out = Some(MenuOut::Close);
        }
        // Clic en dehors du menu et du bouton : fermeture.
        if out.is_none() && ctx.input(|i| i.pointer.any_pressed()) {
            let pos = ctx.input(|i| i.pointer.interact_pos());
            if pos.is_some_and(|p| !area.response.rect.contains(p) && !anchor.contains(p)) {
                out = Some(MenuOut::Close);
            }
        }
        out
    }

    fn body(&mut self, ui: &mut Ui, view: &MenuView<'_>, max_h: f32) -> Option<MenuOut> {
        let mut out = None;
        let groups = groups(view.sources, if view.filter { &self.query } else { "" });
        // Liste plate des modèles : c'est elle que parcourt le clavier.
        let flat: Vec<(&str, &str)> = groups.iter().flat_map(|g| g.models.iter().map(|m| (g.source.id, m.id))).collect();
        if flat.is_empty() {
            self.active = None;
        } else if self.active.is_none_or(|a| a >= flat.len()) {
            self.active = Some(flat.iter().position(|(p, m)| view.current.is(p, m)).unwrap_or(0));
        }
        // Flèches : gérées par le menu, avant la zone de texte.
        let n = flat.len();
        if n > 0 {
            for (key, by) in [(Key::ArrowDown, 1), (Key::ArrowUp, n - 1)] {
                if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, key)) {
                    self.active = Some(self.active.map_or(0, |a| (a + by) % n));
                    self.reveal = true;
                }
            }
        }
        let pick = if view.filter {
            let loading = view.sources.iter().any(|s| s.status == Status::Loading);
            let (enter, refresh) = self.filter_row(ui, loading);
            divider(ui);
            if refresh {
                out = Some(MenuOut::Refresh);
            }
            enter
        } else {
            ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Enter) || i.consume_key(egui::Modifiers::NONE, Key::Space))
        };
        if pick && let Some((p, m)) = self.active.and_then(|a| flat.get(a)) {
            out = Some(self.choose(p, m, view));
        }
        // Liste (la section du raisonnement, dessous, garde sa place).
        let room = max_h - if view.filter { 90.0 } else { 50.0 } - if view.reasoning.is_some() { self.reasoning_h } else { 0.0 };
        ScrollArea::vertical().id_salt("model-menu-list").max_height(room.max(120.0)).auto_shrink([false, true]).show(ui, |ui| {
            Frame::new().inner_margin(Margin::same(4)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                if !view.loaded && view.error.is_none() {
                    note(ui, "Chargement des fournisseurs…", TEXT_DIM);
                }
                if let Some(e) = view.error {
                    note(ui, &format!("Fournisseurs illisibles : {e}"), DANGER);
                }
                if view.loaded && view.sources.is_empty() {
                    ui.horizontal(|ui| {
                        ui.add_space(8.0);
                        ui.label(RichText::new("Aucun fournisseur activé.").size(12.5).color(TEXT_DIM));
                        ui.add_space(4.0);
                        if link(ui, "Ajoutez-en un dans les Réglages", TEXT_DIM).clicked() {
                            out = Some(MenuOut::OpenSettings);
                        }
                    });
                    ui.add_space(6.0);
                }
                let mut at = 0;
                for (gi, g) in groups.iter().enumerate() {
                    let s = g.source;
                    if gi > 0 {
                        ui.add_space(4.0);
                        divider(ui);
                        ui.add_space(4.0);
                    }
                    group_head(ui, s, view.cloud_tip);
                    if s.status == Status::Error && failed(ui, s.error.unwrap_or_default()) {
                        out = Some(MenuOut::Retry(s.id.to_owned()));
                    }
                    if s.status == Status::Ready && g.models.is_empty() {
                        note(ui, if self.query.trim().is_empty() { "Aucun modèle disponible." } else { "Aucun modèle ne correspond." }, TEXT_DIM);
                    }
                    for m in &g.models {
                        let selected = view.current.is(s.id, m.id);
                        let active = self.active == Some(at);
                        let resp = option_row(ui, m, selected, active, selected && view.current.is_default);
                        if active && std::mem::take(&mut self.reveal) {
                            resp.scroll_to_me(None);
                        }
                        if resp.hovered() && ui.input(|inp| inp.pointer.delta() != egui::Vec2::ZERO) {
                            self.active = Some(at);
                        }
                        if resp.clicked() {
                            out = Some(self.choose(s.id, m.id, view));
                        }
                        at += 1;
                    }
                }
            });
        });
        if let Some(r) = &view.reasoning {
            divider(ui);
            let top = ui.cursor().top();
            Frame::new().inner_margin(Margin { left: 10, right: 10, top: 9, bottom: 10 }).show(ui, |ui| {
                ui.set_width(ui.available_width());
                let pv = PickerView { options: r.options, current: r.current, focus_level: self.focus_reasoning };
                if let Some(p) = reasoning::picker(ui, &pv) {
                    out = Some(MenuOut::Reasoning(p));
                }
            });
            if r.options.is_some() {
                self.focus_reasoning = false;
            }
            self.reasoning_h = ui.cursor().top() - top;
        }
        divider(ui);
        Frame::new().inner_margin(Margin::symmetric(10, 7)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            let foot = if self.busy { "Enregistrement…" } else { view.foot };
            ui.add(egui::Label::new(RichText::new(foot).size(11.5).color(MUTED)).wrap());
        });
        out
    }

    /// Recherche et bouton « Actualiser ». Renvoie (Entrée, actualiser).
    fn filter_row(&mut self, ui: &mut Ui, loading: bool) -> (bool, bool) {
        let (mut enter, mut refresh) = (false, false);
        Frame::new().inner_margin(Margin { left: 10, right: 8, top: 8, bottom: 8 }).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                icons::show(ui, "search", 14.0, MUTED);
                let w = ui.available_width() - 30.0;
                // Le thème impose 30 px aux widgets : le champ prend la hauteur de sa ligne, centrée.
                ui.spacing_mut().interact_size.y = 0.0;
                let resp = ui
                    .add(
                        TextEdit::singleline(&mut self.query)
                            .id(Id::unique("model-menu-filter"))
                            .frame(Frame::NONE)
                            .margin(Margin::ZERO)
                            .font(body(13.5))
                            .text_color(*TEXT)
                            .hint_text(RichText::new("Filtrer les modèles…").color(MUTED))
                            .desired_width(w),
                    )
                    .accessible_name("Filtrer les modèles");
                if std::mem::take(&mut self.focus) {
                    resp.request_focus();
                }
                if resp.changed() {
                    self.active = None;
                }
                if resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                    enter = true;
                    resp.request_focus();
                }
                refresh = IconBtn::new("refresh", "Actualiser les listes de modèles").size(24.0, 14.0).enabled(!loading).show(ui).clicked();
            });
        });
        (enter, refresh)
    }

    fn choose(&mut self, provider_id: &str, model: &str, view: &MenuView<'_>) -> MenuOut {
        if view.current.is(provider_id, model) {
            return MenuOut::Close;
        }
        self.busy = true;
        MenuOut::Select { provider_id: provider_id.to_owned(), model: model.to_owned() }
    }
}

/// Mise en page d'une ligne tronquée à `max_width` (avec « … »).
fn one_line(ui: &Ui, text: &str, font: FontId, color: impl Into<Color32>, max_width: f32) -> Arc<Galley> {
    let mut job = LayoutJob::single_section(text.to_owned(), TextFormat::simple(font, color.into()));
    job.wrap = TextWrapping::truncate_at_width(max_width.max(1.0));
    ui.fonts_mut(|f| f.layout_job(job))
}

/// Dessine une ligne centrée verticalement à partir de `left` ; renvoie sa largeur.
fn paint_line(ui: &Ui, left: f32, center_y: f32, galley: Arc<Galley>) -> f32 {
    let size = galley.size();
    ui.painter().galley(pos2(left, center_y - size.y / 2.0), galley, *TEXT);
    size.x
}

fn note(ui: &mut Ui, text: &str, color: impl Into<Color32>) {
    let color: Color32 = color.into();
    Frame::new().inner_margin(Margin { left: 8, right: 8, top: 4, bottom: 6 }).show(ui, |ui| {
        ui.add(egui::Label::new(RichText::new(text).size(12.5).color(color)).wrap());
    });
}

/// Texte cliquable souligné.
fn link(ui: &mut Ui, text: &str, color: impl Into<Color32>) -> Response {
    let galley = ui.fonts_mut(|f| f.layout_no_wrap(text.to_owned(), body(12.5), Color32::PLACEHOLDER));
    let (rect, resp) = ui.allocate_exact_size(galley.size(), Sense::click());
    resp.widget_info(|| WidgetInfo::labeled(Role::Link, true, text));
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    let c = motion::mix(color, TEXT, motion::hover(ui.ctx(), resp.id, resp.hovered()));
    ui.painter().hline(rect.x_range(), rect.bottom() - 1.0, Stroke::new(1.0, c.gamma_multiply(0.7)));
    ui.painter().galley(rect.min, galley, c);
    focus_ring(ui, &resp, RADIUS_XS);
    resp
}

/// Fournisseur injoignable ; vrai si l'utilisateur veut réessayer.
fn failed(ui: &mut Ui, error: &str) -> bool {
    let mut retry = false;
    ui.horizontal(|ui| {
        ui.add_space(8.0);
        ui.spacing_mut().item_spacing.x = 6.0;
        icons::show(ui, "alert", 13.0, DANGER);
        let g = one_line(ui, &format!("Indisponible : {error}"), body(12.5), DANGER, ui.available_width() - 80.0);
        let (r, resp) = ui.allocate_exact_size(g.size(), Sense::hover());
        ui.painter().galley(r.min, g, *DANGER);
        resp.on_hover_text(error);
        retry = link(ui, "Réessayer", TEXT).clicked();
    });
    ui.add_space(4.0);
    retry
}

/// En-tête d'un groupe : le fournisseur.
fn group_head(ui: &mut Ui, s: &Source<'_>, cloud_tip: &str) {
    let width = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(vec2(width, 24.0), Sense::hover());
    resp.widget_info(|| WidgetInfo::labeled(Role::Group, true, s.label));
    let cy = rect.top() + 5.0 + 8.0;
    let name = one_line(ui, s.label, strong(12.5), TEXT_DIM, width - 140.0);
    let name_w = paint_line(ui, rect.left() + 8.0, cy, name);
    if s.remote {
        let tag = one_line(ui, "cloud", strong(10.5), TEXT_DIM, 60.0);
        let w = 6.0 + 12.0 + 3.0 + tag.size().x + 6.0;
        let r = Rect::from_min_size(pos2(rect.left() + 8.0 + name_w + 6.0, cy - 8.0), vec2(w, 16.0));
        ui.painter().rect_filled(r, CornerRadius::same(RADIUS_XS), BG_ELEV_2);
        icons::paint_centered(ui, pos2(r.left() + 6.0 + 6.0, cy), 12.0, "cloud", TEXT_DIM);
        paint_line(ui, r.left() + 6.0 + 12.0 + 3.0, cy, tag);
        ui.interact(r, Id::unique(("model-menu-cloud", s.id)), Sense::hover()).on_hover_text(cloud_tip);
    }
    if s.status == Status::Loading {
        let t = ui.input(|i| i.time) as f32;
        let a = 0.55 + 0.45 * (0.5 + 0.5 * (t / 1.4 * std::f32::consts::TAU).cos());
        ui.painter().text(pos2(rect.right() - 8.0, cy), Align2::RIGHT_CENTER, "Chargement…", body(11.5), MUTED.gamma_multiply(a));
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(50));
    }
}

/// Ligne d'un modèle : coche, nom, identifiant, contexte, « par défaut ».
fn option_row(ui: &mut Ui, m: &Model<'_>, selected: bool, active: bool, is_default: bool) -> Response {
    let name = if m.label.is_empty() { m.id } else { m.label };
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 29.0), Sense::click());
    resp.widget_info(|| WidgetInfo::selected(Role::ListBoxOption, true, selected, name));
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    if active {
        ui.painter().add(selection_shape(rect, RADIUS_XS, 1.0));
    }
    focus_ring(ui, &resp, RADIUS_XS);
    let cy = rect.center().y;
    let mut x = rect.left() + 8.0;
    if selected {
        icons::paint_centered(ui, pos2(x + 7.0, cy), 13.0, "check", ACCENT_HOVER);
    }
    x += 14.0 + 8.0;
    // Éléments de droite : contexte, « par défaut ».
    let mut right = rect.right() - 8.0;
    if is_default {
        let g = one_line(ui, "par défaut", body(11.0), MUTED, 80.0);
        let w = g.size().x + 12.0;
        let r = Rect::from_center_size(pos2(right - w / 2.0, cy), vec2(w, 16.0));
        ui.painter().rect_filled(r, CornerRadius::same(RADIUS_XS), BG_ELEV_2);
        paint_line(ui, r.left() + 6.0, cy, g);
        right -= w + 8.0;
    }
    if let Some(c) = m.context {
        let g = one_line(ui, &fmt_context(c), body(11.0), MUTED, 60.0);
        let w = g.size().x;
        paint_line(ui, right - w, cy, g);
        let zone = Rect::from_min_max(pos2(right - w, rect.top()), pos2(right, rect.bottom()));
        ui.interact(zone, Id::unique(("model-menu-context", m.id, m.label)), Sense::hover()).on_hover_text("Taille de contexte");
        right -= w + 8.0;
    }
    let font = if selected { heavy(13.0) } else { body(13.0) };
    let room = (right - x).max(20.0);
    let g = one_line(ui, name, font, TEXT, if m.label.is_empty() { room } else { room * 0.6 });
    x += paint_line(ui, x, cy, g) + 8.0;
    if !m.label.is_empty() && !m.id.is_empty() {
        let g = one_line(ui, m.id, mono(11.5), MUTED, (right - x).max(10.0));
        paint_line(ui, x, cy, g);
    }
    resp
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source<'a>(id: &'a str, label: &'a str, status: Status, models: &[(&'a str, &'a str)]) -> Source<'a> {
        let models = models.iter().map(|&(id, label)| Model { id, label, context: Some(32768) }).collect();
        Source { id, label, kind: id, remote: false, status, error: None, models }
    }

    #[test]
    fn the_filter_keeps_matching_models_and_providers() {
        let all = [
            source("lm", "LM Studio", Status::Ready, &[("qwen3-coder", "Qwen3 Coder"), ("gemma", "")]),
            source("oa", "OpenAI", Status::Ready, &[("gpt-5", ""), ("qwen3-coder", "")]),
            source("ol", "Ollama", Status::Error, &[]),
        ];
        let shown = |q: &str| groups(&all, q).iter().map(|g| (g.source.id, g.models.iter().map(|m| m.id).collect::<Vec<_>>())).collect::<Vec<_>>();
        assert_eq!(shown(""), [("lm", vec!["qwen3-coder", "gemma"]), ("oa", vec!["gpt-5", "qwen3-coder"]), ("ol", vec![])]);
        // Recherche sur le modèle : le groupe sans résultat (prêt) disparaît, l'erreur reste.
        assert_eq!(shown("gemma"), [("lm", vec!["gemma"]), ("ol", vec![])]);
        // Recherche sur le fournisseur : tous ses modèles.
        assert_eq!(shown("openai"), [("oa", vec!["gpt-5", "qwen3-coder"]), ("ol", vec![])]);
        // Plusieurs mots : tous requis, sur le libellé aussi.
        assert_eq!(shown("studio coder"), [("lm", vec!["qwen3-coder"]), ("ol", vec![])]);
    }

    #[test]
    fn context_sizes() {
        assert_eq!(fmt_context(32768), "33k");
        assert_eq!(fmt_context(512), "512");
    }

    #[test]
    fn short_names_drop_the_publisher_and_the_extension() {
        assert_eq!(short_name("qwen/qwen3-coder-30b"), "qwen3-coder-30b");
        assert_eq!(short_name("C:\\modeles\\bonsai-27b-Q4.gguf"), "bonsai-27b-Q4");
        assert_eq!(short_name("llama3:8b"), "llama3:8b");
        assert_eq!(short_name("/"), "/");
    }
}
