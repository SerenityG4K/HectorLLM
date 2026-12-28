//! Fenêtre des réglages (`SettingsModal.jsx`) : navigation latérale et panneaux
//! séparés (fournisseurs et modèle, confidentialité et mémoire, instructions
//! personnalisées, outils du chat, Hector Code, apparence). Modèle actif,
//! confidentialité, instructions, outils, inférence et Hector Code sont un
//! brouillon envoyé par « Enregistrer » (`shared.save_settings`) ;
//! les fournisseurs s'enregistrent aussitôt via `/api/providers`, et l'apparence
//! (préférence locale du client, pas un réglage du serveur) s'applique aussitôt.

use egui::{Align, CornerRadius, CursorIcon, Frame, Layout, Margin, Rect, Response, Role, ScrollArea, Sense, Stroke, Ui, UiBuilder, WidgetInfo, pos2, vec2};
use hector_core::buddy::{self, Wardrobe};
use hector_core::task::{self, Task};
use hector_core::motion::{self, MotionPref};
use hector_core::theme::{self, Appearance, *};
use hector_core::widgets::{self, Btn, Dialog};
use hector_core::{ApiError, JsonExt, Request, SettingsTab, Shared, icons};
use serde_json::{Value, json};

use crate::code_logic::{code_draft_from, code_from_draft};
use crate::code_tab::{CodeContext, CodeTab};
use crate::connectors_tab::ConnectorsTab;
use crate::draft::{Draft, SearchProvider, clamp_count, flag, refresh_code_fields, search_catalogue, search_incomplete, set};
use crate::inference::InferenceUi;
use crate::memory::MemoryModal;
use crate::providers_panel::{PanelEvent, ProvidersPanel};
use crate::ui;

const TABS: [(SettingsTab, &str, &str); 9] = [
    (SettingsTab::Providers, "bot", "Fournisseurs & modèle"),
    (SettingsTab::Privacy, "sparkles", "Confidentialité · Mémoire"),
    (SettingsTab::Instructions, "scroll-text", "Instructions"),
    (SettingsTab::Tools, "search", "Outils du chat"),
    (SettingsTab::Connectors, "plug", "Connecteurs"),
    (SettingsTab::Voice, "mic", "Voix"),
    (SettingsTab::Code, "code", "Hector Code"),
    (SettingsTab::Appearance, "eye", "Apparence"),
    (SettingsTab::Updates, "download", "Mises à jour"),
];

/// Choix du thème (contrôle segmenté de l'onglet « Apparence »).
/// Choix des animations (contrôle segmenté de l'onglet « Apparence »).
const MOTIONS: [(MotionPref, &str, Option<&str>); 3] = [(MotionPref::System, "Système", None), (MotionPref::Full, "Activées", None), (MotionPref::Reduced, "Réduites", None)];

const WARDROBES: [(Wardrobe, &str, Option<&str>); 4] = [(Wardrobe::Auto, "Automatique", None), (Wardrobe::Summer, "Été", None), (Wardrobe::Winter, "Hiver", None), (Wardrobe::Plain, "Aucune", None)];

const APPEARANCES: [(Appearance, &str, Option<&str>); 3] =
    [(Appearance::System, "Système", None), (Appearance::Light, "Clair", None), (Appearance::Dark, "Sombre", None)];

enum Saving {
    Idle,
    /// Relecture des champs de `code` modifiés côté serveur pendant que la fenêtre est ouverte.
    Fetching(Task<Option<Value>>, Value),
    /// Correctif envoyé ; on attend la réponse du serveur.
    Waiting,
}

/// Fenêtre des réglages.
pub struct SettingsWindow {
    tab: SettingsTab,
    draft: Draft,
    initial_providers: Vec<Value>,
    providers: Option<ProvidersPanel>,
    providers_dirty: bool,
    inference: InferenceUi,
    code_tab: CodeTab,
    connectors: ConnectorsTab,
    updates: crate::update_tab::UpdateTab,
    voice: crate::voice_tab::VoiceTab,
    catalogue: Vec<SearchProvider>,
    catalogue_task: Option<Task<Result<Value, ApiError>>>,
    fresh_task: Option<Task<Result<Value, ApiError>>>,
    saving: Saving,
    save_error: Option<String>,
    memory: Option<MemoryModal>,
    idle_secs: String,
    every_messages: String,
    /// Remonter en haut du panneau (erreur d'enregistrement affichée en tête).
    scroll_top: bool,
}

impl SettingsWindow {
    pub fn new(tab: SettingsTab, shared: &mut Shared) -> Self {
        let settings = shared.settings.get().cloned().unwrap_or_else(|| json!({}));
        let draft = Draft::from_settings(&settings);
        let initial_providers = settings.arr_of("providers").to_vec();
        let (api, ctx) = (shared.api.clone(), shared.ctx.clone());
        // Le serveur met aussi à jour `code` (dossiers récents, règles de projet) : on relit
        // la valeur courante pour ne pas renvoyer une copie périmée.
        let a = api.clone();
        let fresh_task = Some(Task::spawn(&ctx, move || a.get("/api/settings")));
        // Le catalogue des moteurs de recherche vient du serveur.
        let catalogue_task = Some(Task::spawn(&ctx, move || api.get("/api/settings/search-providers")));
        let idle_secs = draft.privacy.i64_of("autoMemoryIdleSeconds").unwrap_or(120).to_string();
        let every_messages = draft.privacy.i64_of("autoMemoryEveryMessages").unwrap_or(20).to_string();
        let mut w = SettingsWindow {
            tab,
            draft,
            initial_providers,
            providers: None,
            providers_dirty: false,
            inference: InferenceUi::default(),
            code_tab: CodeTab::default(),
            connectors: ConnectorsTab::default(),
            updates: Default::default(),
            voice: Default::default(),
            catalogue: Vec::new(),
            catalogue_task,
            fresh_task,
            saving: Saving::Idle,
            save_error: None,
            memory: None,
            idle_secs,
            every_messages,
            scroll_top: false,
        };
        w.open_tab(tab);
        w
    }

    /// Change d'onglet (fenêtre déjà ouverte).
    pub fn open_tab(&mut self, tab: SettingsTab) {
        self.tab = tab;
    }

    fn poll(&mut self) {
        if let Some(Ok(v)) = task::poll(&mut self.catalogue_task) {
            self.catalogue = search_catalogue(&v);
        }
        if let Some(Ok(fresh)) = task::poll(&mut self.fresh_task) {
            if !self.draft.code_dirty {
                if let Some(code) = fresh.get("code") {
                    self.draft.code = code_draft_from(Some(code));
                }
            }
        }
    }

    fn handle_save(&mut self, shared: &mut Shared) {
        if !matches!(self.saving, Saving::Idle) {
            return;
        }
        // `code` est envoyé COMPLET (fusion superficielle côté serveur), après validation locale.
        let mut code = None;
        if self.draft.code_dirty {
            match code_from_draft(&self.draft.code) {
                Ok(c) => code = Some(c),
                Err(e) => {
                    self.tab = SettingsTab::Code;
                    self.save_error = Some(e);
                    self.scroll_top = true;
                    return;
                }
            }
        }
        self.save_error = None;
        let untouched = self.draft.untouched_server_fields();
        match code {
            Some(c) if !untouched.is_empty() => {
                let api = shared.api.clone();
                self.saving = Saving::Fetching(Task::spawn(&shared.ctx, move || api.get("/api/settings").ok()), c);
            }
            other => self.send(shared, other),
        }
    }

    fn send(&mut self, shared: &mut Shared, code: Option<Value>) {
        shared.settings.error = None;
        shared.save_settings(self.draft.patch(code));
        self.saving = Saving::Waiting;
    }

    /// Fermeture sans « Enregistrer » : si un fournisseur a changé, on relit quand même
    /// les réglages (le serveur a pu désigner un autre fournisseur actif).
    fn close(&mut self, shared: &mut Shared) {
        if self.providers_dirty || self.connectors.dirty {
            shared.save_settings(json!({}));
        }
    }

    /// Dessine la fenêtre ; renvoie faux quand elle se ferme.
    pub fn show(&mut self, ctx: &egui::Context, shared: &mut Shared) -> bool {
        self.poll();
        // Enregistrement en cours.
        match std::mem::replace(&mut self.saving, Saving::Idle) {
            Saving::Fetching(mut t, mut code) => match t.take() {
                Some(fresh) => {
                    let fields = self.draft.untouched_server_fields();
                    refresh_code_fields(&mut code, fresh.as_ref(), &fields);
                    self.send(shared, Some(code));
                }
                None if t.is_pending() => self.saving = Saving::Fetching(t, code),
                None => self.send(shared, Some(code)),
            },
            Saving::Waiting => {
                if shared.settings.is_saving() {
                    self.saving = Saving::Waiting;
                } else if let Some(e) = shared.settings.error.clone() {
                    self.save_error = Some(e);
                    self.scroll_top = true;
                    // La valeur locale a été fusionnée d'avance : on relit celle du serveur.
                    let (api, c) = (shared.api.clone(), shared.ctx.clone());
                    shared.settings.load(&api, &c);
                } else {
                    return false;
                }
            }
            Saving::Idle => {}
        }
        let busy = !matches!(self.saving, Saving::Idle);

        let mut cancel = false;
        let mut save = false;
        let closed = Dialog::new("settings-window", "Réglages").width(980.0).show(ctx, |d| {
            d.raw(|ui, max_h| {
                let height = max_h.max(240.0);
                let width = ui.available_width();
                let (rect, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
                let nav = Rect::from_min_size(rect.min, vec2(232.0, height));
                let panel = Rect::from_min_max(pos2(nav.right() + 1.0, rect.top()), rect.max);
                ui.painter().vline(nav.right(), nav.y_range(), Stroke::new(1.0, BORDER));
                ui.scope_builder(UiBuilder::new().max_rect(nav.shrink2(vec2(10.0, 14.0))).layout(Layout::top_down(Align::Min)), |ui| {
                    ui.spacing_mut().item_spacing.y = 4.0;
                    // L'onglet choisi est marqué d'une pastille qui glisse d'un onglet à l'autre.
                    let mut glide = motion::Glide::begin(ui, egui::Id::unique("settings-nav-glide"));
                    for (tab, icon, label) in TABS {
                        let (resp, rect) = nav_item(ui, icon, label, self.tab == tab);
                        if resp.clicked() {
                            self.tab = tab;
                        }
                        if self.tab == tab {
                            glide.set_target(rect);
                        }
                    }
                    glide.finish(ui, |r, a| widgets::selection_shape(r, RADIUS_SM, a));
                });
                ui.scope_builder(UiBuilder::new().max_rect(panel).layout(Layout::top_down(Align::Min)), |ui| {
                    let mut area = ScrollArea::vertical().id_salt(("settings-panel", self.tab)).auto_shrink([false, false]).max_height(height);
                    if std::mem::take(&mut self.scroll_top) {
                        area = area.vertical_scroll_offset(0.0);
                    }
                    // Le panneau d'un onglet arrive en fondu, en glissant un peu vers le haut.
                    let t = motion::appear(ui.ctx(), egui::Id::unique(("settings-panel-in", self.tab)), 0.0, motion::BASE);
                    let enter = motion::Entrance::rise(motion::ease::emphasized(t), (t * 1.8).min(1.0), 6.0);
                    area.show(ui, |ui| {
                        enter.show(ui, |ui| {
                            Frame::new().inner_margin(Margin { left: 28, right: 28, top: 22, bottom: 24 }).show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.spacing_mut().item_spacing.y = 0.0;
                                if let Some(e) = self.save_error.clone() {
                                    ui::error_line(ui, &e, 14.0);
                                    ui.add_space(12.0);
                                }
                                self.panel(ui, shared);
                            });
                        });
                    });
                });
            });
            d.footer(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                let label = if busy { "Enregistrement…" } else { "Enregistrer" };
                if Btn::primary(label).enabled(!busy).show(ui).clicked() {
                    save = true;
                }
                if Btn::ghost("Annuler").show(ui).clicked() {
                    cancel = true;
                }
            });
        });

        if let Some(m) = self.memory.as_mut() {
            if !m.show(ctx, shared) {
                self.memory = None;
            }
        }
        self.connectors.dialogs(ctx, shared);
        self.voice.dialogs(ctx, &shared.speech);
        if save {
            self.handle_save(shared);
        }
        if closed || cancel {
            self.close(shared);
            return false;
        }
        true
    }

    fn panel(&mut self, ui: &mut Ui, shared: &mut Shared) {
        if self.tab != SettingsTab::Voice {
            self.voice.leave();
        }
        match self.tab {
            SettingsTab::Providers => {
                let panel = self.providers.get_or_insert_with(|| ProvidersPanel::new(std::mem::take(&mut self.initial_providers), shared));
                let events = panel.ui(ui, shared, self.draft.active_provider_id.as_deref(), self.draft.active_model.as_deref());
                for e in events {
                    match e {
                        PanelEvent::Select(p, m) => {
                            self.draft.active_provider_id = p;
                            self.draft.active_model = m;
                        }
                        PanelEvent::Changed => {
                            self.providers_dirty = true;
                            shared.request(Request::ProvidersChanged);
                        }
                    }
                }
                if self.inference.show(ui, &mut self.draft.generation) {
                    self.draft.generation_dirty = true;
                }
            }
            SettingsTab::Privacy => self.privacy(ui, shared),
            SettingsTab::Instructions => crate::instructions_tab::show(ui, &mut self.draft),
            SettingsTab::Tools => {
                if crate::tools_tab::show(ui, &mut self.draft, &self.catalogue) {
                    self.tab = SettingsTab::Connectors;
                }
            }
            SettingsTab::Connectors => self.connectors.show(ui, shared),
            SettingsTab::Code => {
                let by_app = self.draft.inference_by_app();
                let cx = CodeContext {
                    global_temperature: if by_app { self.draft.generation.f64_of("temperature") } else { None },
                    inference_by_server: !by_app,
                    search_incomplete: search_incomplete(&self.draft.tools, &self.catalogue),
                };
                self.code_tab.show(ui, &mut self.draft, &cx, shared);
                if std::mem::take(&mut self.code_tab.agent.open_connectors) {
                    self.tab = SettingsTab::Connectors;
                }
            }
            SettingsTab::Appearance => appearance(ui, shared),
            SettingsTab::Updates => self.updates.show(ui, shared),
            SettingsTab::Voice => self.voice.show(ui, shared),
        }
    }

    fn privacy(&mut self, ui: &mut Ui, shared: &mut Shared) {
        let p = &mut self.draft.privacy;
        ui::h3(ui, "Confidentialité · Mémoire", true);
        let mut search = flag(p, "searchConversations", true);
        if ui::switch_row(
            ui,
            &mut search,
            "Référencer la mémoire dans les conversations",
            "Injecter le document de mémoire (MEMORY.md) comme contexte dans vos discussions, pour que le modèle se souvienne de vous.",
        ) {
            set(p, "searchConversations", json!(search));
        }
        let mut auto = flag(p, "autoMemory", false);
        if ui::switch_row(
            ui,
            &mut auto,
            "Mettre à jour la mémoire automatiquement",
            "En arrière-plan, l’agent revoit vos messages récents et enregistre les faits durables (jamais pendant que vous discutez). Vous gardez la main : tout est listé et annulable dans le journal des modifications.",
        ) {
            set(p, "autoMemory", json!(auto));
        }
        if auto {
            let idle_secs = &mut self.idle_secs;
            let every = &mut self.every_messages;
            ui::sub_block(ui, |ui| {
                ui.add_space(6.0);
                let mut mode = p.opt_str("autoMemoryMode").unwrap_or("idle").to_owned();
                let options = vec![("idle".to_owned(), "Après une inactivité".to_owned()), ("messages".to_owned(), "Tous les N messages".to_owned())];
                if ui::setting_body(ui, "Quand mettre à jour", "Après une période d’inactivité, ou tous les N messages envoyés.", vec2(210.0, 34.0), true, |ui| {
                    widgets::select(ui, "privacy-auto-mode", &mut mode, &options, 210.0)
                }) {
                    set(p, "autoMemoryMode", json!(mode));
                }
                ui.add_space(14.0);
                let (key, title, desc, min, buf) = if mode == "messages" {
                    ("autoMemoryEveryMessages", "Nombre de messages", "Revue après ce nombre de messages envoyés.", 1, every)
                } else {
                    ("autoMemoryIdleSeconds", "Délai d’inactivité", "Temps sans activité avant la revue (secondes).", 30, idle_secs)
                };
                ui::setting_row(ui, title, desc, vec2(90.0, 30.0), true, |ui| {
                    let resp = ui::number_field(ui, buf, title, 90.0, "", true, false);
                    if resp.changed() {
                        if let Some(n) = clamp_count(buf, min) {
                            set(p, key, json!(n));
                        }
                    }
                    if resp.lost_focus() || (!resp.has_focus() && clamp_count(buf, min) != p.i64_of(key)) {
                        *buf = p.i64_of(key).unwrap_or(min).to_string();
                    }
                });
            });
        }
        if ui::link_row(ui, "Afficher et gérer la mémoire").clicked() {
            self.memory = Some(MemoryModal::new(shared));
        }
        ui::setting_row(
            ui,
            "Importer la mémoire depuis d’autres fournisseurs d’IA",
            "Apportez du contexte et des données pertinents d’un autre fournisseur d’IA vers HectorLLM.",
            vec2(190.0, 34.0),
            true,
            |ui| Btn::ghost("Démarrer l’importation").enabled(false).tooltip("Bientôt disponible").show(ui),
        );
        ui::muted_hint(
            ui,
            "La mémoire est un document MEMORY.md géré par un agent : ouvrez « Afficher et gérer la mémoire » et demandez-lui d’ajouter, corriger ou réorganiser vos souvenirs. L’import depuis d’autres fournisseurs d’IA arrivera plus tard.",
        );
    }
}

/// Onglet « Apparence » : thème appliqué tout de suite et gardé dans les préférences
/// locales (`theme` : « system », « light » ou « dark »).
fn appearance(ui: &mut Ui, shared: &mut Shared) {
    ui::h3(ui, "Apparence", true);
    let mut current = Appearance::from_pref(shared.prefs.str(Appearance::PREF_KEY));
    let width = segmented_width(ui, &APPEARANCES);
    let changed = ui::setting_row(
        ui,
        "Thème",
        "Clair (Parchment) ou sombre (noir, accent rose poudré). « Système » suit le réglage de Windows, y compris quand il change. Le choix s’applique tout de suite.",
        vec2(width, 32.0),
        true,
        |ui| widgets::segmented(ui, &mut current, &APPEARANCES),
    );
    if changed {
        shared.prefs.set(Appearance::PREF_KEY, current.as_pref());
        theme::set_appearance(&shared.ctx, current);
    }
    let mut chosen = motion::pref();
    let width = segmented_width(ui, &MOTIONS);
    // Portée à part : les deux contrôles segmentés ont un segment « Système ».
    let changed = ui
        .push_id("motion-pref", |ui| {
            ui::setting_row(
                ui,
                "Animations",
                "Transitions entre les écrans, entrée des messages, repères qui glissent, menus qui éclosent. « Système » suit Windows (Accessibilité › Effets visuels › Effets d’animation) ; « Réduites » pose chaque élément directement à sa place.",
                vec2(width, 32.0),
                true,
                |ui| widgets::segmented(ui, &mut chosen, &MOTIONS),
            )
        })
        .inner;
    if changed {
        shared.prefs.set(MotionPref::PREF_KEY, chosen.as_pref());
        motion::set_pref(&shared.ctx, chosen);
    }
    let mut snow = buddy::snow::on();
    if ui::switch_row(
        ui,
        &mut snow,
        "Chutes de neige",
        "De décembre à février, quelques petites averses de neige passent derrière les messages, et la neige se dépose sur la saisie. Passez la souris dedans pour rouler une boule, puis saisissez-la et lancez-la.",
    ) {
        shared.prefs.set(buddy::snow::PREF_KEY, snow);
        buddy::snow::set_on(&shared.ctx, snow);
    }
    let mut on = buddy::shown();
    if ui::switch_row(
        ui,
        &mut on,
        "Hector Buddy",
        "Une petite créature qui vous suit d’un écran à l’autre : elle réfléchit et travaille avec Hector, fait signe quand il attend votre réponse, et s’endort quand rien ne se passe. Un clic la caresse, deux la font tournoyer, un glissement la porte.",
    ) {
        shared.prefs.set(buddy::PREF_KEY, on);
        buddy::set_shown(&shared.ctx, on);
    }
    if !on {
        return;
    }
    let mut outfit = buddy::wardrobe();
    let width = segmented_width(ui, &WARDROBES);
    let changed = ui::setting_row(
        ui,
        "Tenue de saison",
        "L’hiver, un bonnet, une écharpe et des jeux dans la neige ; l’été, un chapeau de paille, des lunettes de soleil et des vagues. «\u{a0}Automatique\u{a0}» suit le calendrier : l’hiver de décembre à février, l’été de juin à août.",
        vec2(width, 32.0),
        true,
        |ui| widgets::segmented(ui, &mut outfit, &WARDROBES),
    );
    if changed {
        shared.prefs.set(Wardrobe::PREF_KEY, outfit.as_pref());
        buddy::set_wardrobe(&shared.ctx, outfit);
    }
    Frame::new().fill(*BG).stroke(Stroke::new(1.0, BORDER)).corner_radius(RADIUS).inner_margin(Margin { left: 12, right: 12, top: 6, bottom: 10 }).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.vertical_centered(|ui| buddy::preview(ui, egui::Id::unique("settings-buddy"), buddy::HERO));
    });
}

/// Largeur d'un contrôle segmenté (même calcul que `widgets::segmented`).
fn segmented_width<T>(ui: &mut Ui, options: &[(T, &str, Option<&str>)]) -> f32 {
    let font = body(13.5);
    let labels: f32 = options
        .iter()
        .map(|(_, l, icon)| ui.fonts_mut(|f| f.layout_no_wrap((*l).to_owned(), font.clone(), *TEXT).size().x) + if icon.is_some() { 20.0 } else { 0.0 } + 22.0)
        .sum();
    labels + 6.0
}

/// Élément de la navigation latérale (`.settings-nav-item`) ; le fond de l'onglet choisi
/// est la pastille glissante de la navigation. Renvoie la réponse et la place.
fn nav_item(ui: &mut Ui, icon: &str, label: &str, active: bool) -> (Response, Rect) {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 38.0), Sense::click());
    resp.widget_info(|| WidgetInfo::selected(Role::Tab, true, active, label));
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    let h = motion::hover(ui.ctx(), resp.id, resp.hovered() && !active);
    if h > 0.0 {
        ui.painter().rect_filled(rect, CornerRadius::same(RADIUS_SM), BG.gamma_multiply(h));
    }
    let on = motion::toward(ui.ctx(), resp.id.with("active"), active, motion::BASE);
    let color = motion::mix(TEXT_DIM, TEXT, h.max(on));
    icons::paint_centered(ui, pos2(rect.left() + 12.0 + 8.0, rect.center().y), 16.0, icon, color);
    let font = if active { strong(14.0) } else { body(14.0) };
    ui.painter().text(pos2(rect.left() + 12.0 + 16.0 + 10.0, rect.center().y), egui::Align2::LEFT_CENTER, label, font, color);
    widgets::focus_ring(ui, &resp, RADIUS_SM);
    (resp, rect)
}
