//! Menu des modèles de l'en-tête (`ModelMenu` et `ClaudeModelMenu` de
//! `CodeHeader.jsx`) : modèles de TOUS les fournisseurs activés, filtre, groupes
//! par fournisseur (nuage pour un fournisseur distant, erreur limitée à son
//! groupe), navigation au clavier ; pour une session Claude Code, les alias de
//! Claude Code. Recherche de `/model <texte>` (`findModels`). Sous la liste, le
//! raisonnement de la session (niveau, conservation : `hector_core::reasoning`), sur
//! lequel `/effort` ouvre le menu.

use std::collections::HashMap;

use egui::{Align2, Color32, CornerRadius, CursorIcon, Frame, Id, Key, Margin, Order, Rect, Response, RichText, Role, ScrollArea, Sense, Stroke, TextEdit, Ui, WidgetInfo, pos2, vec2};
use hector_code_model::{ClaudeModel, ModelsEntry, ModelsStatus, ProviderInfo};
use hector_core::icons;
use hector_core::reasoning::{self, Options, Pick, PickerView, Setting};
use hector_core::theme::*;
use hector_core::widgets::{IconBtn, focus_ring};

use crate::paint;

/// Option du menu (modèle d'un fournisseur).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MenuOption {
    pub provider_id: String,
    pub provider_label: String,
    pub id: String,
    pub label: String,
    pub context_length: Option<i64>,
}

/// Groupe d'un fournisseur.
#[derive(Clone, Debug, PartialEq)]
pub struct MenuGroup {
    pub provider_id: String,
    pub label: String,
    pub status: ModelsStatus,
    pub error: Option<String>,
    /// Indices dans la liste plate des options.
    pub options: Vec<usize>,
    pub remote: bool,
}

/// Modèle réellement utilisé par la session.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct EffectiveModel {
    pub provider_id: Option<String>,
    pub model: Option<String>,
    /// Modèle actif par défaut (la session n'en fixe pas).
    pub is_default: bool,
    pub claude: bool,
}

fn tokens_of(query: &str) -> Vec<String> {
    query.trim().to_lowercase().split_whitespace().map(str::to_owned).collect()
}

/// Tous les mots de la recherche figurent dans les champs (insensible à la casse).
fn matches(tokens: &[String], fields: &[&str]) -> bool {
    if tokens.is_empty() {
        return true;
    }
    let hay = fields.iter().filter(|f| !f.is_empty()).copied().collect::<Vec<_>>().join(" ").to_lowercase();
    tokens.iter().all(|t| hay.contains(t.as_str()))
}

fn provider_label(p: &ProviderInfo) -> String {
    if p.label.is_empty() { p.id.clone() } else { p.label.clone() }
}

/// Groupes filtrés et liste plate des options (navigation au clavier).
pub fn menu_groups(providers: &[ProviderInfo], models: &HashMap<String, ModelsEntry>, query: &str) -> (Vec<MenuGroup>, Vec<MenuOption>) {
    let tokens = tokens_of(query);
    let mut groups = Vec::new();
    let mut flat: Vec<MenuOption> = Vec::new();
    for p in providers.iter().filter(|p| p.enabled) {
        let label = provider_label(p);
        let (status, items, error) = match models.get(&p.id) {
            Some(e) => (e.status, e.items.as_slice(), e.error.clone()),
            None => (ModelsStatus::Loading, &[][..], None),
        };
        let provider_hit = matches(&tokens, &[&label, &p.id, &p.kind]);
        let mut options = Vec::new();
        for m in items {
            if provider_hit || matches(&tokens, &[&label, &p.id, &m.id, &m.label]) {
                options.push(flat.len());
                flat.push(MenuOption { provider_id: p.id.clone(), provider_label: label.clone(), id: m.id.clone(), label: m.label.clone(), context_length: m.context_length });
            }
        }
        // Groupe masqué par la recherche s'il n'a rien à montrer (ni option ni état utile).
        if !tokens.is_empty() && options.is_empty() && !provider_hit && status == ModelsStatus::Ready {
            continue;
        }
        groups.push(MenuGroup { provider_id: p.id.clone(), label, status, error, options, remote: p.is_remote() });
    }
    (groups, flat)
}

/// `/model <texte>` : modèles correspondants parmi les listes prêtes ; un seul du
/// fournisseur préféré l'emporte quand plusieurs fournisseurs proposent le même.
pub fn find_models(query: &str, providers: &[ProviderInfo], models: &HashMap<String, ModelsEntry>, preferred: Option<&str>) -> Vec<MenuOption> {
    let q = query.trim().to_lowercase();
    let tokens = tokens_of(query);
    let mut all = Vec::new();
    for p in providers.iter().filter(|p| p.enabled) {
        let Some(e) = models.get(&p.id).filter(|e| e.status == ModelsStatus::Ready) else { continue };
        for m in &e.items {
            all.push(MenuOption { provider_id: p.id.clone(), provider_label: provider_label(p), id: m.id.clone(), label: m.label.clone(), context_length: m.context_length });
        }
    }
    let prefer = |list: Vec<MenuOption>| -> Vec<MenuOption> {
        if list.len() <= 1 {
            return list;
        }
        let own: Vec<MenuOption> = list.iter().filter(|c| Some(c.provider_id.as_str()) == preferred).cloned().collect();
        if own.len() == 1 { own } else { list }
    };
    let exact: Vec<MenuOption> = all.iter().filter(|c| c.id.to_lowercase() == q || format!("{}/{}", c.provider_id, c.id).to_lowercase() == q).cloned().collect();
    if !exact.is_empty() {
        return prefer(exact);
    }
    prefer(all.into_iter().filter(|c| matches(&tokens, &[&c.provider_label, &c.provider_id, &c.id, &c.label])).collect())
}

/// Taille de contexte abrégée (« 33k »).
pub fn fmt_context(n: i64) -> String {
    if n >= 1000 { format!("{}k", (n as f64 / 1000.0).round() as i64) } else { n.to_string() }
}

/// Fournisseurs injoignables (liste en erreur).
pub fn failed_providers(providers: &[ProviderInfo], models: &HashMap<String, ModelsEntry>) -> usize {
    providers.iter().filter(|p| p.enabled && models.get(&p.id).is_some_and(|e| e.status == ModelsStatus::Error)).count()
}

/// Ce que l'utilisateur a demandé dans le menu.
#[derive(Clone, Debug, PartialEq)]
pub enum MenuOut {
    /// Fermer (`true` : rendre le focus au bouton).
    Close,
    Select { provider_id: String, model: String },
    SelectClaude(Option<String>),
    Refresh,
    Retry(String),
    OpenSettings,
    /// Niveau ou conservation du raisonnement (le menu reste ouvert).
    Reasoning(Pick),
}

/// Raisonnement de la session (absent pour une session Claude Code).
pub struct ReasoningView<'a> {
    /// None : lecture des niveaux du modèle en cours.
    pub options: Option<&'a Options>,
    pub current: &'a Setting,
}

/// Ce que le menu doit savoir.
pub struct MenuView<'a> {
    pub providers: &'a [ProviderInfo],
    pub providers_loaded: bool,
    pub providers_error: Option<&'a str>,
    pub models: &'a HashMap<String, ModelsEntry>,
    pub current: &'a EffectiveModel,
    pub claude_models: &'a [ClaudeModel],
    pub running: bool,
    pub reasoning: Option<ReasoningView<'a>>,
}

/// État du menu ouvert.
pub struct ModelMenu {
    pub query: String,
    active: Option<usize>,
    focus: bool,
    /// Enregistrement en cours (le menu se ferme quand il a abouti).
    pub busy: bool,
    reveal: bool,
    /// Focus clavier sur le niveau de raisonnement choisi (ouverture par `/effort`).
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

    /// Menu ouvert sur la section du raisonnement (`/effort` sans argument).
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
        let wanted = if self.height > 0.0 { self.height } else { (screen.height() * 0.64).min(560.0) };
        let up = below < wanted && above > below;
        let max_h = (screen.height() * 0.64).min(560.0).min(if up { above } else { below }).max(160.0);
        let x = anchor.left().clamp(screen.left() + 8.0, (screen.right() - width - 8.0).max(screen.left() + 8.0));
        let (pos, pivot) = if up { (pos2(x, anchor.top() - 6.0), Align2::LEFT_BOTTOM) } else { (pos2(x, anchor.bottom() + 6.0), Align2::LEFT_TOP) };
        let mut out = None;
        let area = egui::Area::new(Id::unique("code-model-menu"))
            .order(Order::Foreground)
            .fixed_pos(pos)
            .pivot(pivot)
            .show(ctx, |ui| {
                Frame::new()
                    .fill(*BG_ELEV)
                    .stroke(Stroke::new(1.0, BORDER))
                    .corner_radius(RADIUS_SM)
                    .shadow(egui::epaint::Shadow { offset: [0, 10], blur: 28, spread: 0, color: warm_shadow(46) })
                    .show(ui, |ui| {
                        ui.set_width(width);
                        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                        out = if view.current.claude { self.claude_body(ui, view, max_h) } else { self.body(ui, view, max_h) };
                    })
                    .response
            });
        self.height = area.response.rect.height();
        let label = if view.current.claude { "Choisir le modèle de Claude Code" } else { "Choisir le modèle de la session" };
        area.response.widget_info(|| WidgetInfo::labeled(Role::Dialog, true, label));
        // Échap : fermeture (sans interrompre le tour ni refuser une demande).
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
        let (groups, options) = menu_groups(view.providers, view.models, &self.query);
        if options.is_empty() {
            self.active = None;
        } else if self.active.is_none_or(|a| a >= options.len()) {
            let cur = options.iter().position(|o| Some(o.provider_id.as_str()) == view.current.provider_id.as_deref() && Some(o.id.as_str()) == view.current.model.as_deref());
            self.active = Some(cur.unwrap_or(0));
        }
        let loading_any = view.providers.iter().filter(|p| p.enabled).any(|p| view.models.get(&p.id).is_none_or(|e| e.status == ModelsStatus::Loading));
        // Recherche.
        Frame::new().inner_margin(Margin { left: 10, right: 8, top: 8, bottom: 8 }).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                icons::show(ui, "search", 14.0, MUTED);
                let id = Id::unique("code-model-filter");
                let w = ui.available_width() - 30.0;
                let before = self.query.clone();
                // Flèches, Entrée : gérées par le menu avant la zone de texte.
                let n = options.len();
                if n > 0 {
                    if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::ArrowDown)) {
                        self.active = Some(self.active.map_or(0, |a| (a + 1) % n));
                        self.reveal = true;
                    }
                    if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::ArrowUp)) {
                        self.active = Some(self.active.map_or(0, |a| (a + n - 1) % n));
                        self.reveal = true;
                    }
                }
                let resp = ui
                    .add(
                        TextEdit::singleline(&mut self.query)
                            .id(id)
                            .frame(Frame::NONE)
                            .margin(Margin::ZERO)
                            .font(body(13.5))
                            .text_color(*TEXT)
                            .hint_text(RichText::new("Filtrer les modèles…").color(MUTED))
                            .desired_width(w),
                    )
                    .accessible_name("Filtrer les modèles");
                if self.focus {
                    resp.request_focus();
                    self.focus = false;
                }
                if self.query != before {
                    self.active = None;
                }
                if resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                    if let Some(o) = self.active.and_then(|a| options.get(a)) {
                        out = Some(self.choose(o, view));
                    }
                    resp.request_focus();
                }
                if IconBtn::new("refresh", "Actualiser les listes de modèles").size(24.0, 14.0).enabled(!loading_any).show(ui).clicked() {
                    out = Some(MenuOut::Refresh);
                }
            });
        });
        paint::rule(ui);
        // Liste (la section du raisonnement, dessous, garde sa place).
        let room = max_h - 90.0 - if view.reasoning.is_some() { self.reasoning_h } else { 0.0 };
        ScrollArea::vertical().id_salt("code-model-list").max_height(room.max(120.0)).auto_shrink([false, true]).show(ui, |ui| {
            Frame::new().inner_margin(Margin::same(4)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                let enabled = view.providers.iter().filter(|p| p.enabled).count();
                if !view.providers_loaded && view.providers_error.is_none() {
                    note(ui, "Chargement des fournisseurs…", TEXT_DIM);
                }
                if let Some(e) = view.providers_error {
                    note(ui, &format!("Fournisseurs illisibles : {e}"), DANGER);
                }
                if view.providers_loaded && enabled == 0 {
                    ui.horizontal(|ui| {
                        ui.add_space(8.0);
                        ui.label(RichText::new("Aucun fournisseur activé.").size(12.5).color(TEXT_DIM));
                        ui.add_space(4.0);
                        if paint::link_like(ui, "Ajoutez-en un dans les Réglages", 12.5, TEXT_DIM).clicked() {
                            out = Some(MenuOut::OpenSettings);
                        }
                    });
                    ui.add_space(6.0);
                }
                for (gi, g) in groups.iter().enumerate() {
                    if gi > 0 {
                        ui.add_space(4.0);
                        paint::rule(ui);
                        ui.add_space(4.0);
                    }
                    group_head(ui, &g.label, g.remote, g.status == ModelsStatus::Loading);
                    if g.status == ModelsStatus::Error {
                        let err = g.error.clone().unwrap_or_default();
                        ui.horizontal(|ui| {
                            ui.add_space(8.0);
                            ui.spacing_mut().item_spacing.x = 6.0;
                            icons::show(ui, "alert", 13.0, DANGER);
                            let w = ui.available_width() - 80.0;
                            let g2 = paint::one_line(ui, &format!("Indisponible : {err}"), body(12.5), DANGER, w);
                            let (r, resp) = ui.allocate_exact_size(g2.size(), Sense::hover());
                            ui.painter().galley(r.min, g2, *DANGER);
                            resp.on_hover_text(&err);
                            if paint::link_like(ui, "Réessayer", 12.5, TEXT).clicked() {
                                out = Some(MenuOut::Retry(g.provider_id.clone()));
                            }
                        });
                        ui.add_space(4.0);
                    }
                    if g.status == ModelsStatus::Ready && g.options.is_empty() {
                        note(ui, if self.query.trim().is_empty() { "Aucun modèle disponible." } else { "Aucun modèle ne correspond." }, TEXT_DIM);
                    }
                    for &i in &g.options {
                        let o = &options[i];
                        let selected = Some(o.provider_id.as_str()) == view.current.provider_id.as_deref() && Some(o.id.as_str()) == view.current.model.as_deref();
                        let active = self.active == Some(i);
                        let resp = option_row(ui, &o.label, &o.id, o.context_length, selected, active, selected && view.current.is_default);
                        if active && std::mem::take(&mut self.reveal) {
                            resp.scroll_to_me(None);
                        }
                        if resp.hovered() && ui.input(|inp| inp.pointer.delta() != egui::Vec2::ZERO) {
                            self.active = Some(i);
                        }
                        if resp.clicked() {
                            out = Some(self.choose(o, view));
                        }
                    }
                }
            });
        });
        if let Some(r) = &view.reasoning {
            paint::rule(ui);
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
        paint::rule(ui);
        let foot = if self.busy {
            "Enregistrement…"
        } else if view.running {
            "Le nouveau modèle sera utilisé à partir du prochain message ; le raisonnement, dès le prochain appel du modèle."
        } else {
            "Pour le code, préférez un modèle entraîné aux appels d’outils (Qwen3-Coder, GLM, Devstral, Claude, GPT…)."
        };
        foot_note(ui, foot);
        out
    }

    fn choose(&mut self, o: &MenuOption, view: &MenuView<'_>) -> MenuOut {
        if Some(o.provider_id.as_str()) == view.current.provider_id.as_deref() && Some(o.id.as_str()) == view.current.model.as_deref() {
            return MenuOut::Close;
        }
        self.busy = true;
        MenuOut::Select { provider_id: o.provider_id.clone(), model: o.id.clone() }
    }

    fn claude_body(&mut self, ui: &mut Ui, view: &MenuView<'_>, max_h: f32) -> Option<MenuOut> {
        let mut out = None;
        let list = view.claude_models;
        let current = view.current.model.as_deref();
        let n = list.len();
        if self.active.is_none() {
            self.active = Some(list.iter().position(|m| m.id.as_deref() == current).unwrap_or(0));
        }
        if n > 0 {
            if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::ArrowDown)) {
                self.active = Some(self.active.map_or(0, |a| (a + 1) % n));
            }
            if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::ArrowUp)) {
                self.active = Some(self.active.map_or(0, |a| (a + n - 1) % n));
            }
            if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Enter) || i.consume_key(egui::Modifiers::NONE, Key::Space)) {
                if let Some(m) = self.active.and_then(|a| list.get(a)) {
                    out = Some(self.choose_claude(m, current));
                }
            }
        }
        ScrollArea::vertical().id_salt("code-claude-model-list").max_height(max_h - 50.0).auto_shrink([false, true]).show(ui, |ui| {
            Frame::new().inner_margin(Margin::same(4)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                group_head(ui, "Claude Code · abonnement", false, false);
                for (i, m) in list.iter().enumerate() {
                    let selected = m.id.as_deref() == current;
                    let resp = option_row(ui, &m.label, m.id.as_deref().unwrap_or(""), None, selected, self.active == Some(i), false);
                    if resp.hovered() && ui.input(|inp| inp.pointer.delta() != egui::Vec2::ZERO) {
                        self.active = Some(i);
                    }
                    if resp.clicked() {
                        out = Some(self.choose_claude(m, current));
                    }
                }
            });
        });
        paint::rule(ui);
        let foot = if self.busy {
            "Enregistrement…"
        } else if view.running {
            "Le nouveau modèle sera utilisé à partir du prochain message."
        } else {
            "Selon votre abonnement Claude ; « Modèle du compte » laisse Claude Code choisir."
        };
        foot_note(ui, foot);
        out
    }

    fn choose_claude(&mut self, m: &ClaudeModel, current: Option<&str>) -> MenuOut {
        if m.id.as_deref() == current {
            return MenuOut::Close;
        }
        self.busy = true;
        MenuOut::SelectClaude(m.id.clone())
    }
}

fn note(ui: &mut Ui, text: &str, color: impl Into<Color32>) {
    let color: Color32 = color.into();
    Frame::new().inner_margin(Margin { left: 8, right: 8, top: 4, bottom: 6 }).show(ui, |ui| {
        ui.add(egui::Label::new(RichText::new(text).size(12.5).color(color)).wrap());
    });
}

fn foot_note(ui: &mut Ui, text: &str) {
    Frame::new().inner_margin(Margin::symmetric(10, 7)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.add(egui::Label::new(RichText::new(text).size(11.5).color(MUTED)).wrap());
    });
}

/// En-tête d'un groupe (CSS `.code-mm-group-head` : petites capitales).
fn group_head(ui: &mut Ui, label: &str, remote: bool, loading: bool) {
    let width = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(vec2(width, 24.0), Sense::hover());
    resp.widget_info(|| WidgetInfo::labeled(Role::Group, true, label));
    let mut job = egui::text::LayoutJob::default();
    let mut fmt = egui::text::TextFormat::simple(heavy(11.5), *TEXT_DIM);
    fmt.extra_letter_spacing = 0.35;
    job.append(&label.to_uppercase(), 0.0, fmt);
    job.wrap = egui::text::TextWrapping::truncate_at_width(width - 140.0);
    let g = ui.fonts_mut(|f| f.layout_job(job));
    let gw = g.size().x;
    let cy = rect.top() + 5.0 + 8.0;
    paint::galley_left_center(ui, rect.left() + 8.0, cy, g, TEXT_DIM);
    if remote {
        let tg = paint::one_line(ui, "cloud", strong(10.5), TEXT_DIM, 60.0);
        let w = 6.0 + 12.0 + 3.0 + tg.size().x + 6.0;
        let r = Rect::from_min_size(pos2(rect.left() + 8.0 + gw + 6.0, cy - 8.0), vec2(w, 16.0));
        ui.painter().rect_filled(r, CornerRadius::same(255), BG_ELEV_2);
        icons::paint_centered(ui, pos2(r.left() + 6.0 + 6.0, cy), 12.0, "cloud", TEXT_DIM);
        paint::galley_left_center(ui, r.left() + 6.0 + 12.0 + 3.0, cy, tg, TEXT_DIM);
        ui.interact(r, Id::unique(("code-mm-cloud", label)), Sense::hover()).on_hover_text("Fournisseur distant : le contenu de la session quitte la machine.");
    }
    if loading {
        let a = paint::pulse(ui);
        ui.painter().text(pos2(rect.right() - 8.0, cy), Align2::RIGHT_CENTER, "Chargement…", body(11.5), MUTED.gamma_multiply(a));
    }
}

/// Ligne d'un modèle : coche, nom, identifiant, contexte, « par défaut ».
fn option_row(ui: &mut Ui, label: &str, id: &str, ctx_len: Option<i64>, selected: bool, active: bool, is_default: bool) -> Response {
    let name = if label.is_empty() { id } else { label };
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 29.0), Sense::click());
    resp.widget_info(|| WidgetInfo::selected(Role::ListBoxOption, true, selected, name));
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    if active {
        ui.painter().rect_filled(rect, CornerRadius::same(6), BG_ELEV_2);
        ui.painter().rect_filled(Rect::from_min_size(rect.min, vec2(2.0, rect.height())), CornerRadius { nw: 6, sw: 6, ne: 0, se: 0 }, ACCENT);
    }
    focus_ring(ui, &resp, 6);
    let cy = rect.center().y;
    let mut x = rect.left() + 8.0;
    if selected {
        icons::paint_centered(ui, pos2(x + 7.0, cy), 13.0, "check", ACCENT_HOVER);
    }
    x += 14.0 + 8.0;
    // Éléments de droite : contexte, « par défaut ».
    let mut right = rect.right() - 8.0;
    if is_default {
        let g = paint::one_line(ui, "par défaut", body(11.0), MUTED, 80.0);
        let w = g.size().x + 12.0;
        let r = Rect::from_center_size(pos2(right - w / 2.0, cy), vec2(w, 16.0));
        ui.painter().rect_filled(r, CornerRadius::same(255), BG_ELEV_2);
        ui.painter().galley(r.center() - g.size() / 2.0, g, *MUTED);
        right -= w + 8.0;
    }
    if let Some(c) = ctx_len {
        let t = fmt_context(c);
        let g = paint::one_line(ui, &t, body(11.0), MUTED, 60.0);
        let w = g.size().x;
        ui.painter().galley(pos2(right - w, cy - g.size().y / 2.0), g, *MUTED);
        ui.interact(Rect::from_min_max(pos2(right - w, rect.top()), pos2(right, rect.bottom())), Id::unique(("code-mm-ctx", id, label)), Sense::hover()).on_hover_text("Taille de contexte");
        right -= w + 8.0;
    }
    let name_font = if selected { heavy(13.0) } else { body(13.0) };
    let room = (right - x).max(20.0);
    let g = paint::one_line(ui, name, name_font, TEXT, if label.is_empty() { room } else { room * 0.6 });
    let nw = g.size().x;
    paint::galley_left_center(ui, x, cy, g, TEXT);
    if !label.is_empty() && !id.is_empty() {
        let g = paint::one_line(ui, id, mono(11.5), MUTED, (right - x - nw - 8.0).max(10.0));
        paint::galley_left_center(ui, x + nw + 8.0, cy, g, MUTED);
    }
    resp
}

#[cfg(test)]
mod tests {
    use super::*;
    use hector_code_model::ModelEntry;

    fn provider(id: &str, label: &str, kind: &str, url: &str) -> ProviderInfo {
        ProviderInfo { id: id.into(), label: label.into(), kind: kind.into(), base_url: url.into(), enabled: true, ..Default::default() }
    }

    fn ready(ids: &[(&str, &str)]) -> ModelsEntry {
        ModelsEntry { status: ModelsStatus::Ready, items: ids.iter().map(|(i, l)| ModelEntry { id: (*i).into(), label: (*l).into(), context_length: Some(32768) }).collect(), error: None, at: None }
    }

    fn catalog() -> (Vec<ProviderInfo>, HashMap<String, ModelsEntry>) {
        let providers = vec![
            provider("lm", "LM Studio", "lmstudio", "http://127.0.0.1:1234/v1"),
            provider("oa", "OpenAI", "openai", ""),
            ProviderInfo { enabled: false, ..provider("off", "Éteint", "ollama", "") },
            provider("ol", "Ollama", "ollama", "http://localhost:11434"),
        ];
        let mut models = HashMap::new();
        models.insert("lm".into(), ready(&[("qwen3-coder", "Qwen3 Coder"), ("gemma", "")]));
        models.insert("oa".into(), ready(&[("gpt-5", ""), ("qwen3-coder", "")]));
        models.insert("ol".into(), ModelsEntry { status: ModelsStatus::Error, items: vec![], error: Some("injoignable".into()), at: None });
        (providers, models)
    }

    #[test]
    fn groups_filter_models_and_providers() {
        let (p, m) = catalog();
        let (groups, flat) = menu_groups(&p, &m, "");
        assert_eq!(groups.iter().map(|g| g.provider_id.as_str()).collect::<Vec<_>>(), ["lm", "oa", "ol"], "fournisseur désactivé exclu");
        assert_eq!(flat.len(), 4);
        assert!(groups[1].remote && !groups[0].remote);
        assert_eq!(groups[2].status, ModelsStatus::Error);
        // Recherche sur le modèle : le groupe sans résultat (prêt) disparaît, l'erreur reste.
        let (groups, flat) = menu_groups(&p, &m, "gemma");
        assert_eq!(groups.iter().map(|g| g.provider_id.as_str()).collect::<Vec<_>>(), ["lm", "ol"]);
        assert_eq!(flat.iter().map(|o| o.id.as_str()).collect::<Vec<_>>(), ["gemma"]);
        // Recherche sur le fournisseur : tous ses modèles.
        let (_, flat) = menu_groups(&p, &m, "openai");
        assert_eq!(flat.iter().map(|o| o.id.as_str()).collect::<Vec<_>>(), ["gpt-5", "qwen3-coder"]);
        // Plusieurs mots : tous requis, sur le libellé aussi.
        let (_, flat) = menu_groups(&p, &m, "studio coder");
        assert_eq!(flat.len(), 1);
        assert_eq!(flat[0].provider_id, "lm");
    }

    #[test]
    fn model_command_search() {
        let (p, m) = catalog();
        let ids = |v: Vec<MenuOption>| v.into_iter().map(|o| format!("{}/{}", o.provider_id, o.id)).collect::<Vec<_>>();
        assert_eq!(ids(find_models("gpt-5", &p, &m, None)), ["oa/gpt-5"]);
        assert_eq!(ids(find_models("qwen3-coder", &p, &m, None)), ["lm/qwen3-coder", "oa/qwen3-coder"], "ambigu");
        assert_eq!(ids(find_models("qwen3-coder", &p, &m, Some("oa"))), ["oa/qwen3-coder"], "fournisseur de la session préféré");
        assert_eq!(ids(find_models("LM/QWEN3-CODER", &p, &m, None)), ["lm/qwen3-coder"], "fournisseur/modèle");
        assert_eq!(ids(find_models("gem", &p, &m, None)), ["lm/gemma"], "recherche par mots");
        assert!(find_models("inconnu", &p, &m, None).is_empty());
        assert_eq!(failed_providers(&p, &m), 1);
    }

    #[test]
    fn context_sizes() {
        assert_eq!(fmt_context(32768), "33k");
        assert_eq!(fmt_context(512), "512");
    }
}
