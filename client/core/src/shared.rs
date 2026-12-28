//! État partagé entre les domaines (chat, Code, réglages) et demandes de l'un à
//! l'autre. Chaque domaine possède son propre état ; ce qui est commun (réglages du
//! serveur, fournisseurs, notifications) vit ici, et les actions transverses
//! (ouvrir les réglages, changer de mode…) passent par [`Request`].

use std::time::{Duration, Instant};

use serde_json::Value;

use crate::api::{Api, ApiError, merge};
use crate::task::{self, Task};

/// Mode global de l'application.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum Mode {
    #[default]
    Chat,
    Code,
}

/// Onglets de la fenêtre des réglages.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum SettingsTab {
    #[default]
    Providers,
    Privacy,
    /// Instructions personnalisées (réglage `customInstructions`, chat et Hector Code).
    Instructions,
    Tools,
    /// Connecteurs (serveurs MCP du chat et d'Hector Code, `/api/connectors`).
    Connectors,
    /// Saisie vocale : modèle, langue, micro (`/api/speech`, appliqué aussitôt).
    Voice,
    Code,
    /// Thème clair, sombre ou celui de Windows (préférence locale, appliquée aussitôt).
    Appearance,
    /// Version de l'application et mises à jour (versions publiées sur GitHub).
    Updates,
}

/// Demande transverse, traitée par la coquille de l'application à la fin de l'image.
#[derive(Clone, Debug, PartialEq)]
pub enum Request {
    OpenSettings(SettingsTab),
    CloseSettings,
    SwitchMode(Mode),
    /// La liste des fournisseurs a changé (création, modification, suppression).
    ProvidersChanged,
}

/// Notification éphémère en bas de fenêtre.
#[derive(Clone, Debug)]
pub struct Toast {
    pub text: String,
    pub error: bool,
    /// Apparition (entrée animée).
    pub born: Instant,
    pub until: Instant,
}

/// Réglages du serveur (`GET/POST /api/settings`), gardés en JSON : le serveur en
/// est la source de vérité et chaque domaine lit les clés qui le concernent.
#[derive(Default)]
pub struct SettingsStore {
    value: Option<Value>,
    loading: Option<Task<Result<Value, ApiError>>>,
    saving: Vec<Task<Result<Value, ApiError>>>,
    /// Révision : augmente à chaque changement (les domaines s'y synchronisent).
    pub revision: u64,
    pub error: Option<String>,
}

impl SettingsStore {
    pub fn get(&self) -> Option<&Value> {
        self.value.as_ref()
    }

    pub fn is_loaded(&self) -> bool {
        self.value.is_some()
    }

    pub fn is_loading(&self) -> bool {
        self.loading.is_some()
    }

    /// Valeur à un chemin (`"privacy.autoMemory"`).
    pub fn at(&self, path: &str) -> Option<&Value> {
        let mut v = self.value.as_ref()?;
        for key in path.split('.') {
            v = v.get(key)?;
        }
        Some(v)
    }

    pub fn str_at(&self, path: &str) -> &str {
        self.at(path).and_then(Value::as_str).unwrap_or("")
    }

    pub fn bool_at(&self, path: &str) -> bool {
        self.at(path).and_then(Value::as_bool).unwrap_or(false)
    }

    pub fn load(&mut self, api: &Api, ctx: &egui::Context) {
        if self.loading.is_none() {
            let api = api.clone();
            self.loading = Some(Task::spawn(ctx, move || api.get("/api/settings")));
        }
    }

    /// Enregistre un correctif : appliqué tout de suite ici, puis envoyé au serveur
    /// dont la réponse (réglages complets) fait foi.
    pub fn update(&mut self, api: &Api, ctx: &egui::Context, patch: Value) {
        if let Some(v) = self.value.as_mut() {
            merge(v, &patch);
            self.revision += 1;
        }
        let api = api.clone();
        self.saving.push(Task::spawn(ctx, move || api.post("/api/settings", &patch)));
    }

    /// Remplace par une valeur reçue du serveur.
    pub fn set(&mut self, value: Value) {
        self.value = Some(value);
        self.revision += 1;
    }

    /// Relève les réponses arrivées. Renvoie vrai si la valeur a changé.
    pub fn poll(&mut self) -> bool {
        let mut changed = false;
        if let Some(res) = task::poll(&mut self.loading) {
            match res {
                Ok(v) if v.is_object() => {
                    self.set(v);
                    self.error = None;
                    changed = true;
                }
                Ok(_) => self.error = Some("Réglages illisibles.".into()),
                Err(e) => self.error = Some(e.message),
            }
        }
        let mut still = Vec::new();
        for mut t in self.saving.drain(..) {
            match t.take() {
                Some(Ok(v)) if v.is_object() => {
                    self.value = Some(v);
                    self.revision += 1;
                    self.error = None;
                    changed = true;
                }
                Some(Ok(_)) => {}
                Some(Err(e)) => self.error = Some(e.message),
                None => {
                    if t.is_pending() {
                        still.push(t);
                    }
                }
            }
        }
        self.saving = still;
        changed
    }

    pub fn is_saving(&self) -> bool {
        !self.saving.is_empty()
    }
}

/// Liste des fournisseurs (`GET /api/providers`), relue après chaque changement.
#[derive(Default)]
pub struct ProvidersStore {
    list: Vec<Value>,
    loaded: bool,
    loading: Option<Task<Result<Value, ApiError>>>,
    /// Augmente à chaque relecture : les domaines qui en dépendent se mettent à jour.
    pub revision: u64,
    pub error: Option<String>,
}

impl ProvidersStore {
    pub fn list(&self) -> &[Value] {
        &self.list
    }

    pub fn is_loaded(&self) -> bool {
        self.loaded
    }

    pub fn find(&self, id: &str) -> Option<&Value> {
        self.list.iter().find(|p| p.get("id").and_then(Value::as_str) == Some(id))
    }

    pub fn reload(&mut self, api: &Api, ctx: &egui::Context) {
        let api = api.clone();
        self.loading = Some(Task::spawn(ctx, move || api.get("/api/providers")));
    }

    pub fn poll(&mut self) -> bool {
        let Some(res) = task::poll(&mut self.loading) else { return false };
        match res {
            Ok(v) => {
                let list = match v {
                    Value::Array(a) => a,
                    Value::Object(mut m) => match m.remove("providers") {
                        Some(Value::Array(a)) => a,
                        _ => Vec::new(),
                    },
                    _ => Vec::new(),
                };
                self.list = list;
                self.loaded = true;
                self.error = None;
                self.revision += 1;
                true
            }
            Err(e) => {
                self.error = Some(e.message);
                self.loaded = true;
                false
            }
        }
    }
}

/// Ce que chaque domaine reçoit à chaque image.
pub struct Shared {
    pub api: Api,
    pub ctx: egui::Context,
    pub settings: SettingsStore,
    pub providers: ProvidersStore,
    pub mode: Mode,
    pub requests: Vec<Request>,
    pub toasts: Vec<Toast>,
    /// Polices chargées à la demande (écritures non latines).
    pub fonts: crate::fonts::LazyFonts,
    /// Préférences locales de l'interface.
    pub prefs: crate::prefs::Prefs,
    /// Passerelle MCP de l'orchestrateur (état tenu par la coquille, lu par les réglages).
    pub gateway: crate::gateway::SharedGateway,
    /// Mises à jour (recherche au démarrage, carte des barres latérales, onglet des réglages).
    pub update: crate::update::UpdateStore,
    /// Reconnaissance vocale (les deux saisies et l'onglet « Voix »).
    pub speech: crate::speech::Store,
}

impl Shared {
    pub fn new(api: Api, ctx: &egui::Context, prefs: crate::prefs::Prefs) -> Self {
        let mode = if prefs.str("hector.mode") == Some("code") { Mode::Code } else { Mode::Chat };
        let speech = crate::speech::Store::new(api.clone(), &prefs);
        Shared {
            api,
            ctx: ctx.clone(),
            settings: SettingsStore::default(),
            providers: ProvidersStore::default(),
            mode,
            requests: Vec::new(),
            toasts: Vec::new(),
            fonts: Default::default(),
            prefs,
            gateway: Default::default(),
            update: Default::default(),
            speech,
        }
    }

    pub fn request(&mut self, r: Request) {
        if !self.requests.contains(&r) {
            self.requests.push(r);
        }
    }

    pub fn toast(&mut self, text: impl Into<String>) {
        self.push_toast(text.into(), false);
    }

    pub fn toast_error(&mut self, text: impl Into<String>) {
        self.push_toast(text.into(), true);
    }

    /// Message qui demande quelque chose à l'utilisateur : il reste plus longtemps.
    pub fn toast_request(&mut self, text: impl Into<String>) {
        self.push_toast_for(text.into(), false, 10);
    }

    fn push_toast(&mut self, text: String, error: bool) {
        self.push_toast_for(text, error, if error { 6 } else { 3 });
    }

    fn push_toast_for(&mut self, text: String, error: bool, secs: u64) {
        self.toasts.retain(|t| t.text != text);
        let born = Instant::now();
        self.toasts.push(Toast { text, error, born, until: born + Duration::from_secs(secs) });
        self.ctx.request_repaint();
    }

    /// Enregistre un correctif de réglages.
    pub fn save_settings(&mut self, patch: Value) {
        let (api, ctx) = (self.api.clone(), self.ctx.clone());
        self.settings.update(&api, &ctx, patch);
    }

    /// Fournisseur et modèle actifs du chat (`activeProviderId`, `activeModel`).
    pub fn active_model(&self) -> (Option<String>, Option<String>) {
        let p = self.settings.at("activeProviderId").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned);
        let m = self.settings.at("activeModel").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned);
        (p, m)
    }

    /// Prénom de l'utilisateur.
    pub fn user_name(&self) -> String {
        self.settings.str_at("userName").trim().to_owned()
    }

    /// Relève les tâches communes (réglages, fournisseurs).
    pub fn poll(&mut self) {
        self.settings.poll();
        self.providers.poll();
        let now = Instant::now();
        self.toasts.retain(|t| t.until > now);
        if let Some(next) = self.toasts.iter().map(|t| t.until).min() {
            self.ctx.request_repaint_after(next.saturating_duration_since(now));
        }
    }
}

/// Sélecteur « Chat | Code » en haut des barres latérales (les deux modes).
pub fn mode_switch(ui: &mut egui::Ui, shared: &mut Shared) {
    use crate::theme::*;
    use egui::{CornerRadius, CursorIcon, FontId, Role, Sense, Stroke, StrokeKind, WidgetInfo, pos2, vec2};
    const MODES: [(Mode, &str, &str, &str); 2] = [
        (Mode::Chat, "Chat", "message-square", "Discussions avec le modèle"),
        (Mode::Code, "Code", "code", "Hector Code : agent de programmation dans vos dossiers"),
    ];
    let font = FontId::new(12.5, semibold());
    let widths: Vec<f32> = MODES
        .iter()
        .map(|(_, label, _, _)| ui.fonts_mut(|f| f.layout_no_wrap((*label).to_owned(), font.clone(), *TEXT).size().x) + 13.0 + 4.0 + 18.0)
        .collect();
    let total = widths.iter().sum::<f32>() + 2.0 * 2.0 + 2.0;
    let (outer, _) = ui.allocate_exact_size(vec2(total, 26.0), Sense::hover());
    ui.painter().rect(outer, CornerRadius::same(RADIUS_SM), BG_ELEV_2, Stroke::new(1.0, BORDER), StrokeKind::Inside);
    // Pastille du mode actif : la même dans les deux barres latérales, elle glisse vers
    // le mode choisi quand l'interface bascule.
    let mut glide = crate::motion::Glide::begin(ui, egui::Id::unique("mode-switch-glide")).origin(outer.min);
    let mut x = outer.left() + 2.0;
    for ((mode, label, icon, tip), w) in MODES.iter().zip(widths) {
        let rect = egui::Rect::from_min_size(pos2(x, outer.top() + 2.0), vec2(w, outer.height() - 4.0));
        x += w + 2.0;
        let active = shared.mode == *mode;
        let resp = ui.interact(rect, ui.scope_id().with(("mode-switch", *label)), Sense::click());
        resp.widget_info(|| WidgetInfo::selected(Role::Tab, true, active, *label));
        let resp = resp.on_hover_text(*tip);
        let resp = if active { resp } else { resp.on_hover_cursor(CursorIcon::PointingHand) };
        if resp.clicked() && !active {
            shared.request(Request::SwitchMode(*mode));
        }
        // Flèches gauche/droite : bascule au clavier.
        if resp.has_focus() && ui.input(|i| i.key_pressed(egui::Key::ArrowLeft) || i.key_pressed(egui::Key::ArrowRight)) {
            let other = if shared.mode == Mode::Chat { Mode::Code } else { Mode::Chat };
            shared.request(Request::SwitchMode(other));
        }
        if active {
            glide.set_target(rect);
        }
        let on = crate::motion::toward(ui.ctx(), egui::Id::unique(("mode-switch-on", *label)), active, crate::motion::BASE);
        let h = crate::motion::hover(ui.ctx(), resp.id, resp.hovered());
        let color = crate::motion::mix(TEXT_DIM, TEXT, on.max(h));
        let icon_color = crate::motion::mix(color, ACCENT_HOVER, on);
        crate::icons::paint_centered(ui, pos2(rect.left() + 9.0 + 6.5, rect.center().y), 13.0, icon, icon_color);
        ui.painter().text(pos2(rect.left() + 9.0 + 13.0 + 4.0, rect.center().y), egui::Align2::LEFT_CENTER, *label, font.clone(), color);
        crate::widgets::focus_ring(ui, &resp, RADIUS_XS);
    }
    glide.finish(ui, |r, a| crate::widgets::raised_shape(r, RADIUS_XS, *RAISED, Elevation::Resting, a));
}
