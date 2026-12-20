//! Raisonnement du modèle : niveau d'effort et conservation du raisonnement entre les
//! appels, réglés par session Hector Code et par conversation du chat.
//!
//! - Choix proposés pour un modèle : `GET /api/reasoning?providerId=&model=` ([`fetch`],
//!   [`Cache`]). Le serveur ne liste que les niveaux que ce modèle peut respecter,
//!   « Par défaut » toujours en premier ; ses libellés et notes s'affichent tels quels.
//!   Route absente ou en erreur (serveur plus ancien) : liste complète de secours
//!   ([`Options::fallback`]).
//! - LM Studio règle lui-même la conservation (Preserve Thinking du modèle) : le serveur
//!   envoie alors `preserve: []` et `preserveFixed { label, note }`, montré sans choix
//!   ([`Options::preserve_fixed`]) ; ses niveaux peuvent comprendre `on` (« Activé »).
//! - « Par défaut » n'envoie rien : le modèle décide. Rien ne change sur l'inférence
//!   sans un choix de l'utilisateur.
//! - Dernier choix de l'utilisateur ([`Setting`], préférences locales [`CODE_PREF`] et
//!   [`CHAT_PREF`]) : repris par les nouvelles sessions et conversations.
//! - Sélecteur partagé ([`picker`]) : menu du modèle d'Hector Code, en-tête du chat ;
//!   `/effort <niveau>` ([`parse_level`]).

use std::collections::HashMap;

use egui::{Color32, CornerRadius, CursorIcon, Id, Response, RichText, Role, Sense, Stroke, StrokeKind, Ui, WidgetInfo, pos2, vec2};
use serde_json::{Map, Value, json};

use crate::api::{Api, enc};
use crate::prefs::Prefs;
use crate::task::Task;
use crate::theme::*;
use crate::widgets::focus_ring;

/// Niveau « Par défaut » : rien n'est envoyé, le modèle décide.
pub const DEFAULT_LEVEL: &str = "default";
/// Conservation par défaut : le raisonnement du tour en cours.
pub const DEFAULT_PRESERVE: &str = "turn";

/// Niveaux connus, dans l'ordre du sélecteur, avec leur libellé de secours.
pub const LEVELS: [(&str, &str); 7] = [
    ("default", "Par défaut"),
    ("none", "Sans"),
    ("low", "Faible"),
    ("medium", "Moyen"),
    ("high", "Élevé"),
    ("xhigh", "Très élevé"),
    ("max", "Max"),
];

/// Niveaux connus hors de la liste de secours : « on » de LM Studio (modèles off/on).
pub const EXTRA_LEVELS: [(&str, &str); 1] = [("on", "Activé")];

/// Conservations connues, avec leur libellé de secours (Hector Code ; le chat dit
/// « Toute la conversation »).
pub const PRESERVE: [(&str, &str); 3] = [("turn", "Tour en cours"), ("session", "Toute la session"), ("off", "Jamais")];

/// Préférence : dernier choix fait dans Hector Code (nouvelles sessions).
pub const CODE_PREF: &str = "hector.code.reasoning";
/// Préférence : dernier choix fait dans le chat (nouvelles conversations).
pub const CHAT_PREF: &str = "hector.chat.reasoning";

/// Domaine du réglage : libellés de secours et préférence.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Scope {
    Code,
    Chat,
}

impl Scope {
    /// Clé de la préférence du dernier choix.
    pub fn pref_key(self) -> &'static str {
        match self {
            Scope::Code => CODE_PREF,
            Scope::Chat => CHAT_PREF,
        }
    }

    /// Libellé de secours d'une conservation.
    fn preserve_label(self, id: &str) -> Option<&'static str> {
        match (self, id) {
            (Scope::Chat, "session") => Some("Toute la conversation"),
            _ => PRESERVE.iter().find(|(i, _)| *i == id).map(|(_, l)| *l),
        }
    }
}

/// Libellé de secours d'un niveau connu.
pub fn level_label(id: &str) -> Option<&'static str> {
    LEVELS.iter().chain(EXTRA_LEVELS.iter()).find(|(i, _)| *i == id).map(|(_, l)| *l)
}

fn is_known_level(id: &str) -> bool {
    level_label(id).is_some()
}

fn is_known_preserve(id: &str) -> bool {
    PRESERVE.iter().any(|(i, _)| *i == id)
}

// ---------------------------------------------------------------------------
// Choix proposés

/// Un choix du sélecteur (niveau ou conservation).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choice {
    pub id: String,
    pub label: String,
    /// Précision du serveur (sous-texte, infobulle).
    pub note: Option<String>,
}

impl Choice {
    fn new(id: &str, label: &str) -> Choice {
        Choice { id: id.to_owned(), label: label.to_owned(), note: None }
    }
}

/// Choix proposés pour un modèle.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Options {
    /// Niveaux que le modèle peut respecter, « Par défaut » en premier.
    pub levels: Vec<Choice>,
    pub preserve: Vec<Choice>,
    /// Conservation réglée par le serveur du modèle (LM Studio) : montrée sans choix ;
    /// `preserve` est alors vide.
    pub preserve_fixed: Option<Choice>,
    /// Liste de secours (route absente ou en erreur, aucun modèle choisi).
    pub fallback: bool,
    pub scope: Scope,
}

/// Liste tolérante : objets `{ id, label, note }` (ou simples identifiants), sans doublon.
fn choices(list: &[Value], fallback_label: impl Fn(&str) -> Option<&'static str>) -> Vec<Choice> {
    let mut out: Vec<Choice> = Vec::new();
    for v in list {
        let (id, label, note) = match v {
            Value::String(s) => (s.trim().to_owned(), String::new(), None),
            Value::Object(o) => {
                let text = |k: &str| o.get(k).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
                (text("id").unwrap_or_default(), text("label").unwrap_or_default(), text("note"))
            }
            _ => continue,
        };
        if id.is_empty() || out.iter().any(|c| c.id == id) {
            continue;
        }
        let label = if label.is_empty() { fallback_label(&id).map(str::to_owned).unwrap_or_else(|| id.clone()) } else { label };
        out.push(Choice { id, label, note });
    }
    out
}

impl Options {
    /// Les sept niveaux et les trois conservations, libellés de secours.
    pub fn fallback(scope: Scope) -> Options {
        Options {
            levels: LEVELS.iter().map(|(id, l)| Choice::new(id, l)).collect(),
            preserve: PRESERVE.iter().map(|(id, l)| Choice::new(id, scope.preserve_label(id).unwrap_or(l))).collect(),
            preserve_fixed: None,
            fallback: true,
            scope,
        }
    }

    /// Réponse de `GET /api/reasoning` ; None si elle n'a pas de liste `levels`.
    pub fn from_value(v: &Value, scope: Scope) -> Option<Options> {
        let mut levels = choices(v.get("levels")?.as_array()?, level_label);
        // « Par défaut » toujours proposé, en premier.
        match levels.iter().position(|c| c.id == DEFAULT_LEVEL) {
            Some(0) => {}
            Some(i) => {
                let d = levels.remove(i);
                levels.insert(0, d);
            }
            None => levels.insert(0, Choice::new(DEFAULT_LEVEL, "Par défaut")),
        }
        let mut preserve = v.get("preserve").and_then(Value::as_array).map(|a| choices(a, |id| scope.preserve_label(id))).unwrap_or_default();
        let text = |k: &str| v.get("preserveFixed").and_then(|f| f.get(k)).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
        let preserve_fixed = match (preserve.is_empty(), text("label")) {
            (true, Some(label)) => Some(Choice { id: "fixed".to_owned(), label, note: text("note") }),
            _ => None,
        };
        if preserve.is_empty() && preserve_fixed.is_none() {
            preserve = Options::fallback(scope).preserve;
        }
        Some(Options { levels, preserve, preserve_fixed, fallback: false, scope })
    }

    pub fn level(&self, id: &str) -> Option<&Choice> {
        self.levels.iter().find(|c| c.id == id)
    }

    pub fn preserve_choice(&self, id: &str) -> Option<&Choice> {
        self.preserve.iter().find(|c| c.id == id)
    }

    /// Libellé d'un niveau : celui du serveur, sinon celui de secours, sinon l'identifiant.
    pub fn level_label(&self, id: &str) -> String {
        self.level(id).map(|c| c.label.clone()).or_else(|| level_label(id).map(str::to_owned)).unwrap_or_else(|| id.to_owned())
    }

    /// Libellé d'une conservation (même règle) ; celle du serveur quand il la fixe.
    pub fn preserve_label(&self, id: &str) -> String {
        if let Some(f) = &self.preserve_fixed {
            return f.label.clone();
        }
        self.preserve_choice(id).map(|c| c.label.clone()).or_else(|| self.scope.preserve_label(id).map(str::to_owned)).unwrap_or_else(|| id.to_owned())
    }

    /// « `default` (Par défaut), `none` (Sans)… » : niveaux proposés, pour les messages.
    pub fn levels_text(&self) -> String {
        self.levels.iter().map(|c| format!("`{}` ({})", c.id, c.label)).collect::<Vec<_>>().join(", ")
    }
}

/// Choix proposés pour ce modèle ; liste de secours si la route échoue (serveur ancien,
/// réponse illisible). BLOQUANT : à appeler sur un fil de travail.
pub fn fetch(api: &Api, provider_id: &str, model: &str, scope: Scope) -> Options {
    // Le chat dit « Toute la conversation » : le serveur l'adapte avec `scope=chat`.
    let scope_q = if scope == Scope::Chat { "&scope=chat" } else { "" };
    let path = format!("/api/reasoning?providerId={}&model={}{scope_q}", enc(provider_id), enc(model));
    api.get(&path).ok().and_then(|v| Options::from_value(&v, scope)).unwrap_or_else(|| Options::fallback(scope))
}

// ---------------------------------------------------------------------------
// Réglage d'une session ou d'une conversation

/// Niveau et conservation choisis.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Setting {
    pub level: String,
    pub preserve: String,
}

impl Default for Setting {
    fn default() -> Self {
        Setting { level: DEFAULT_LEVEL.to_owned(), preserve: DEFAULT_PRESERVE.to_owned() }
    }
}

/// Ce que l'utilisateur vient de choisir dans le sélecteur.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Pick {
    Level(String),
    Preserve(String),
}

impl Pick {
    /// Champ du serveur et valeur (`{ "reasoning": "high" }`).
    pub fn field(&self) -> (&'static str, &str) {
        match self {
            Pick::Level(id) => ("reasoning", id),
            Pick::Preserve(id) => ("preserveThinking", id),
        }
    }

    /// Corps d'un `PATCH` qui ne change que ce champ.
    pub fn patch_body(&self) -> Value {
        let (k, v) = self.field();
        json!({ k: v })
    }
}

impl Setting {
    /// Valeurs d'une session ou d'une conversation (champ absent : valeur par défaut).
    pub fn of(level: Option<&str>, preserve: Option<&str>) -> Setting {
        let pick = |v: Option<&str>, d: &str| v.map(str::trim).filter(|s| !s.is_empty()).unwrap_or(d).to_owned();
        Setting { level: pick(level, DEFAULT_LEVEL), preserve: pick(preserve, DEFAULT_PRESERVE) }
    }

    /// Préférence `{ "reasoning": …, "preserveThinking": … }` ; une valeur inconnue (fichier
    /// modifié à la main) reprend sa valeur par défaut.
    pub fn from_pref(v: Option<&Value>) -> Setting {
        let get = |k: &str| v.and_then(|v| v.get(k)).and_then(Value::as_str).map(str::trim);
        Setting {
            level: get("reasoning").filter(|s| is_known_level(s)).unwrap_or(DEFAULT_LEVEL).to_owned(),
            preserve: get("preserveThinking").filter(|s| is_known_preserve(s)).unwrap_or(DEFAULT_PRESERVE).to_owned(),
        }
    }

    pub fn to_pref(&self) -> Value {
        json!({ "reasoning": self.level, "preserveThinking": self.preserve })
    }

    /// Dernier choix de l'utilisateur dans ce domaine.
    pub fn load(prefs: &Prefs, scope: Scope) -> Setting {
        Setting::from_pref(prefs.get(scope.pref_key()))
    }

    /// Retient ce choix pour les prochaines sessions ou conversations.
    pub fn save(&self, prefs: &mut Prefs, scope: Scope) {
        prefs.set(scope.pref_key(), self.to_pref());
    }

    /// Réglage après un choix.
    pub fn with(&self, pick: &Pick) -> Setting {
        let mut s = self.clone();
        match pick {
            Pick::Level(id) => s.level = id.clone(),
            Pick::Preserve(id) => s.preserve = id.clone(),
        }
        s
    }

    /// Ajoute les deux champs au corps d'une création (`POST`).
    pub fn insert_into(&self, body: &mut Map<String, Value>) {
        body.insert("reasoning".into(), self.level.clone().into());
        body.insert("preserveThinking".into(), self.preserve.clone().into());
    }

    pub fn is_default_level(&self) -> bool {
        self.level == DEFAULT_LEVEL
    }
}

// ---------------------------------------------------------------------------
// `/effort <niveau>`

/// Forme comparable : minuscules, sans accents, espaces, tirets ni soulignés.
fn normalize(s: &str) -> String {
    s.trim()
        .to_lowercase()
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-' && *c != '_' && *c != '\'' && *c != '’')
        .map(|c| match c {
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'à' | 'â' | 'ä' => 'a',
            'î' | 'ï' => 'i',
            'ô' | 'ö' => 'o',
            'ù' | 'û' | 'ü' => 'u',
            'ç' => 'c',
            other => other,
        })
        .collect()
}

/// Alias français et anglais des niveaux connus.
fn alias(key: &str) -> Option<&'static str> {
    Some(match key {
        "default" | "defaut" | "pardefaut" | "auto" => "default",
        "none" | "sans" | "aucun" | "aucune" | "off" | "non" | "0" => "none",
        "low" | "faible" | "bas" | "basse" => "low",
        "medium" | "moyen" | "moyenne" | "med" => "medium",
        "high" | "eleve" | "elevee" | "haut" | "haute" => "high",
        "xhigh" | "treseleve" | "treselevee" | "veryhigh" | "extrahigh" => "xhigh",
        "max" | "maximum" | "maximal" | "maximale" => "max",
        "on" | "active" | "activee" | "avec" | "oui" => "on",
        _ => return None,
    })
}

/// `/effort <niveau>` : identifiant (`high`), libellé (« Élevé ») ou alias. Erreur : message
/// prêt à afficher (Markdown) listant les niveaux proposés pour ce modèle.
pub fn parse_level(arg: &str, options: &Options) -> Result<String, String> {
    let key = normalize(arg);
    let listed = options.levels.iter().find(|c| normalize(&c.id) == key || normalize(&c.label) == key).map(|c| c.id.clone());
    let id = listed.or_else(|| alias(&key).map(str::to_owned));
    match id {
        Some(id) if options.level(&id).is_some() => Ok(id),
        Some(id) => Err(format!("« {} » n’est pas proposé pour ce modèle. Niveaux proposés : {}.", options.level_label(&id), options.levels_text())),
        None => Err(format!("Niveau de raisonnement inconnu : « {} ». Niveaux proposés pour ce modèle : {}.", arg.trim(), options.levels_text())),
    }
}

// ---------------------------------------------------------------------------
// Cache des choix par modèle

type Key = (String, String);

fn key(provider_id: Option<&str>, model: Option<&str>) -> Option<Key> {
    match (provider_id.filter(|p| !p.is_empty()), model.filter(|m| !m.is_empty())) {
        (Some(p), Some(m)) => Some((p.to_owned(), m.to_owned())),
        _ => None,
    }
}

/// Choix proposés par modèle, lus sur un fil de travail.
pub struct Cache {
    scope: Scope,
    ready: HashMap<Key, Options>,
    pending: Vec<(Key, Task<Options>)>,
}

impl Cache {
    pub fn new(scope: Scope) -> Self {
        Cache { scope, ready: HashMap::new(), pending: Vec::new() }
    }

    pub fn scope(&self) -> Scope {
        self.scope
    }

    /// Choix du modèle s'ils sont connus (None sans modèle ou pendant la lecture).
    pub fn get(&self, provider_id: Option<&str>, model: Option<&str>) -> Option<&Options> {
        match key(provider_id, model) {
            Some(k) => self.ready.get(&k),
            None => None,
        }
    }

    /// Choix à montrer : ceux du modèle, la liste de secours sans modèle, None pendant
    /// la première lecture.
    pub fn options(&self, provider_id: Option<&str>, model: Option<&str>) -> Option<Options> {
        match key(provider_id, model) {
            Some(k) => self.ready.get(&k).cloned(),
            None => Some(Options::fallback(self.scope)),
        }
    }

    /// Libellé d'un niveau pour ce modèle (libellé de secours tant que la liste manque).
    pub fn level_label(&self, provider_id: Option<&str>, model: Option<&str>, id: &str) -> String {
        match self.get(provider_id, model) {
            Some(o) => o.level_label(id),
            None => Options::fallback(self.scope).level_label(id),
        }
    }

    /// Libellé d'une conservation pour ce modèle.
    pub fn preserve_label(&self, provider_id: Option<&str>, model: Option<&str>, id: &str) -> String {
        match self.get(provider_id, model) {
            Some(o) => o.preserve_label(id),
            None => Options::fallback(self.scope).preserve_label(id),
        }
    }

    /// Lit les choix d'un modèle s'ils ne sont ni connus ni en cours de lecture. `retry` :
    /// relit aussi une liste de secours (serveur injoignable au premier essai).
    pub fn request(&mut self, ctx: &egui::Context, api: &Api, provider_id: Option<&str>, model: Option<&str>, retry: bool) {
        let Some(k) = key(provider_id, model) else { return };
        if self.pending.iter().any(|(p, _)| *p == k) {
            return;
        }
        if self.ready.get(&k).is_some_and(|o| !(retry && o.fallback)) {
            return;
        }
        self.spawn(ctx, api, k);
    }

    /// Relit les choix d'un modèle (bouton « Actualiser »).
    pub fn refresh(&mut self, ctx: &egui::Context, api: &Api, provider_id: Option<&str>, model: Option<&str>) {
        let Some(k) = key(provider_id, model) else { return };
        if !self.pending.iter().any(|(p, _)| *p == k) {
            self.spawn(ctx, api, k);
        }
    }

    fn spawn(&mut self, ctx: &egui::Context, api: &Api, k: Key) {
        let (api, scope, (p, m)) = (api.clone(), self.scope, k.clone());
        self.pending.push((k, Task::spawn(ctx, move || fetch(&api, &p, &m, scope))));
    }

    /// Oublie les choix lus (fournisseurs modifiés) : ils seront relus à la demande.
    pub fn invalidate(&mut self) {
        self.ready.clear();
    }

    /// Intègre les lectures terminées ; vrai si quelque chose a changé.
    pub fn poll(&mut self) -> bool {
        let mut changed = false;
        let mut still = Vec::new();
        for (k, mut t) in std::mem::take(&mut self.pending) {
            match t.take() {
                Some(o) => {
                    self.ready.insert(k, o);
                    changed = true;
                }
                None if t.is_pending() => still.push((k, t)),
                // Fil de travail interrompu : liste de secours.
                None => {
                    self.ready.insert(k, Options::fallback(self.scope));
                    changed = true;
                }
            }
        }
        self.pending = still;
        changed
    }

    /// Insère des choix connus (tests).
    pub fn insert(&mut self, provider_id: &str, model: &str, options: Options) {
        self.ready.insert((provider_id.to_owned(), model.to_owned()), options);
    }
}

// ---------------------------------------------------------------------------
// Sélecteur

/// Ce que le sélecteur doit montrer.
pub struct PickerView<'a> {
    /// None : lecture des choix du modèle en cours.
    pub options: Option<&'a Options>,
    pub current: &'a Setting,
    /// Donne le focus clavier au niveau choisi (ouverture par `/effort`).
    pub focus_level: bool,
}

/// Titre d'une section (petites capitales, comme les groupes du menu des modèles).
fn section_head(ui: &mut Ui, label: &str) {
    let text = RichText::new(label.to_uppercase()).font(heavy(11.0)).color(TEXT_DIM).extra_letter_spacing(0.35);
    let resp = ui.add(egui::Label::new(text).selectable(false));
    let label = label.to_owned();
    resp.widget_info(|| WidgetInfo::labeled(Role::Group, true, &label));
}

/// Largeur d'une pastille : celle de son libellé en gras, pour qu'elle ne change pas
/// quand on la choisit (la rangée ne bouge pas).
fn chip_width(ui: &Ui, label: &str) -> f32 {
    ui.fonts_mut(|f| f.layout_no_wrap(label.to_owned(), strong(12.5), Color32::PLACEHOLDER)).size().x + 22.0
}

/// Pastille d'un choix (rond plein, voile d'accent quand elle est choisie).
fn chip(ui: &mut Ui, label: &str, a11y: &str, selected: bool, tip: Option<&str>) -> Response {
    let font = if selected { strong(12.5) } else { body(12.5) };
    let galley = ui.fonts_mut(|f| f.layout_no_wrap(label.to_owned(), font, Color32::PLACEHOLDER));
    let size = vec2(chip_width(ui, label), 26.0);
    // Identifiant stable (groupe et libellé), pas un identifiant automatique : la liste des
    // modèles au-dessus, dans le même menu, change pendant son chargement, ce qui décalerait
    // les identifiants automatiques et ferait perdre un clic.
    let (_, rect) = ui.allocate_space(size);
    let resp = ui.interact(rect, Id::unique(("reasoning-chip", a11y)), Sense::click());
    resp.widget_info(|| WidgetInfo::selected(Role::RadioButton, true, selected, a11y));
    let mut resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    if let Some(t) = tip {
        resp = resp.on_hover_text(t);
    }
    if ui.is_rect_visible(rect) {
        let hovered = resp.hovered();
        let (fill, stroke, fg): (Color32, Stroke, Color32) = if selected {
            (ACCENT.gamma_multiply(0.22), Stroke::new(1.0, ACCENT), *ON_ACCENT_SOFT)
        } else if hovered {
            (*BG_ELEV_2, Stroke::new(1.0, BORDER), *TEXT)
        } else {
            (Color32::TRANSPARENT, Stroke::new(1.0, BORDER), *TEXT_DIM)
        };
        let p = ui.painter();
        p.rect(rect, CornerRadius::same(255), fill, stroke, StrokeKind::Inside);
        p.galley(pos2(rect.center().x - galley.size().x / 2.0, rect.center().y - galley.size().y / 2.0), galley, fg);
    }
    focus_ring(ui, &resp, 13);
    resp
}

/// Sous-texte d'un choix.
fn note(ui: &mut Ui, text: &str) {
    ui.add(egui::Label::new(RichText::new(text).size(11.5).color(MUTED)).wrap());
}

/// Pastilles par rangée : le moins de rangées possible, aussi pleines les unes que les
/// autres (7 niveaux sur 400 px : 4 puis 3, pas 6 puis 1).
pub fn per_row(widths: &[f32], gap: f32, avail: f32) -> usize {
    let n = widths.len().max(1);
    let fits = |per: usize| widths.chunks(per).all(|c| c.iter().sum::<f32>() + gap * (c.len() - 1) as f32 <= avail);
    (1..=n).map(|rows| n.div_ceil(rows)).find(|per| fits(*per)).unwrap_or(1)
}

/// Pastilles d'un choix ; la valeur actuelle absente de la liste (changement de modèle)
/// est montrée quand même, choisie.
fn row(ui: &mut Ui, list: &[Choice], current: &str, current_label: &str, group: &str, focus: bool, off_note: &str) -> Option<String> {
    let mut picked = None;
    let missing = !list.iter().any(|c| c.id == current);
    let extra = missing.then(|| Choice { id: current.to_owned(), label: current_label.to_owned(), note: Some(off_note.to_owned()) });
    let items: Vec<&Choice> = list.iter().chain(extra.iter()).collect();
    let widths: Vec<f32> = items.iter().map(|c| chip_width(ui, &c.label)).collect();
    let per = per_row(&widths, 6.0, ui.available_width());
    for chunk in items.chunks(per) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
            for c in chunk {
                let selected = c.id == current;
                let resp = chip(ui, &c.label, &format!("{group} : {}", c.label), selected, c.note.as_deref());
                if selected && focus {
                    resp.request_focus();
                }
                if resp.clicked() && !selected {
                    picked = Some(c.id.clone());
                }
            }
        });
    }
    let selected_note = if missing { Some(off_note) } else { list.iter().find(|c| c.id == current).and_then(|c| c.note.as_deref()) };
    if let Some(n) = selected_note {
        note(ui, n);
    }
    picked
}

/// Sections « Raisonnement » et « Garder le raisonnement ». Renvoie le choix fait.
pub fn picker(ui: &mut Ui, view: &PickerView<'_>) -> Option<Pick> {
    let mut out = None;
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
        section_head(ui, "Raisonnement");
        match view.options {
            None => {
                let a = (ui.input(|i| i.time) * 2.4).sin() as f32 * 0.3 + 0.7;
                ui.label(RichText::new("Chargement des niveaux…").size(12.5).color(MUTED.gamma_multiply(a)));
                ui.ctx().request_repaint_after(std::time::Duration::from_millis(60));
            }
            Some(o) => {
                let label = o.level_label(&view.current.level);
                if let Some(id) = row(ui, &o.levels, &view.current.level, &label, "Raisonnement", view.focus_level, "Ce niveau n’est pas proposé pour ce modèle.") {
                    out = Some(Pick::Level(id));
                }
                ui.add_space(4.0);
                section_head(ui, "Garder le raisonnement");
                if let Some(f) = &o.preserve_fixed {
                    // Réglé par le serveur du modèle (LM Studio) : pas de choix ici.
                    let resp = ui.add(egui::Label::new(RichText::new(&f.label).font(strong(12.5)).color(TEXT)).selectable(false));
                    let a11y = format!("Garder le raisonnement : {}", f.label);
                    resp.widget_info(|| WidgetInfo::labeled(Role::Label, true, &a11y));
                    if let Some(n) = &f.note {
                        note(ui, n);
                    }
                } else {
                    let label = o.preserve_label(&view.current.preserve);
                    if let Some(id) = row(ui, &o.preserve, &view.current.preserve, &label, "Garder le raisonnement", false, "Ce choix n’est pas proposé pour ce modèle.") {
                        out = Some(Pick::Preserve(id));
                    }
                }
            }
        }
    });
    out
}

// ---------------------------------------------------------------------------
// Bouton « cerveau + niveau » (rangée sous la zone de saisie, Chat et Hector Code)

/// Ce que le bouton du raisonnement doit montrer.
pub struct ButtonView<'a> {
    /// None : lecture des niveaux du modèle en cours.
    pub options: Option<&'a Options>,
    pub current: &'a Setting,
    pub level_label: &'a str,
    pub preserve_label: &'a str,
    /// À qui le choix s'applique (infobulle).
    pub scope_tip: &'a str,
    /// Note sous les choix, dans le menu.
    pub foot: &'a str,
}

/// Ce que l'utilisateur a fait avec le bouton.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ButtonOut {
    pub pick: Option<Pick>,
    /// Menu ouvert à cette image.
    pub opened: bool,
}

/// Largeur du libellé du niveau dans le bouton, au plus.
const BUTTON_LABEL_MAX: f32 = 120.0;
/// Hauteur des boutons de la rangée sous la zone de saisie.
pub const BUTTON_HEIGHT: f32 = 26.0;
const POPUP_WIDTH: f32 = 380.0;

fn label_galley(ui: &Ui, text: &str, color: Color32) -> std::sync::Arc<egui::Galley> {
    ui.fonts_mut(|f| {
        let mut job = egui::text::LayoutJob::single_section(text.to_owned(), egui::TextFormat::simple(body(12.5), color));
        job.wrap = egui::text::TextWrapping::truncate_at_width(BUTTON_LABEL_MAX);
        f.layout_job(job)
    })
}

/// Largeur du bouton pour ce niveau.
pub fn button_width(ui: &Ui, level_label: &str) -> f32 {
    8.0 + 14.0 + 6.0 + label_galley(ui, level_label, Color32::PLACEHOLDER).size().x + 6.0 + 12.0 + 7.0
}

/// Bouton du raisonnement et son menu (niveaux, conservation), qui s'ouvre vers le haut
/// s'il n'a pas la place dessous.
pub fn button(ui: &mut Ui, view: &ButtonView<'_>) -> ButtonOut {
    let mut out = ButtonOut::default();
    let width = button_width(ui, view.level_label);
    let (rect, resp) = ui.allocate_exact_size(vec2(width, BUTTON_HEIGHT), Sense::click());
    let open = egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(&resp));
    let label = format!("Raisonnement du modèle : {}", view.level_label);
    resp.widget_info(|| {
        let mut wi = WidgetInfo::labeled(Role::ComboBox, true, &label);
        wi.current_text_value = Some(view.level_label.to_owned());
        wi
    });
    let tip = format!("Raisonnement : {}\nGarder le raisonnement : {}\n{}", view.level_label, view.preserve_label, view.scope_tip);
    let resp = resp.on_hover_text(tip).on_hover_cursor(CursorIcon::PointingHand);
    if ui.is_rect_visible(rect) {
        let fill = if resp.hovered() || open { *BG_ELEV_2 } else { Color32::TRANSPARENT };
        let border = if open || resp.has_focus() { ACCENT_HOVER } else if resp.hovered() { ACCENT } else { BORDER };
        ui.painter().rect(rect, CornerRadius::same(RADIUS_SM), fill, Stroke::new(1.0, border), StrokeKind::Inside);
        let cy = rect.center().y;
        let color: Color32 = if view.current.is_default_level() { *TEXT_DIM } else { *TEXT };
        crate::icons::paint_centered(ui, pos2(rect.left() + 8.0 + 7.0, cy), 14.0, "brain", color);
        let g = label_galley(ui, view.level_label, color);
        ui.painter().galley(pos2(rect.left() + 8.0 + 14.0 + 6.0, cy - g.size().y / 2.0), g, color);
        crate::icons::paint_centered(ui, pos2(rect.right() - 7.0 - 6.0, cy), 12.0, "chevron-down", MUTED);
    }
    focus_ring(ui, &resp, RADIUS_SM);
    out.opened = resp.clicked() && !open;
    egui::Popup::menu(&resp)
        .width(POPUP_WIDTH)
        .gap(4.0)
        .frame(crate::widgets::popup_frame())
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            egui::Frame::new().inner_margin(egui::Margin::symmetric(8, 6)).show(ui, |ui| {
                ui.set_width(POPUP_WIDTH - 28.0);
                out.pick = picker(ui, &PickerView { options: view.options, current: view.current, focus_level: false });
                ui.add_space(6.0);
                crate::widgets::divider(ui);
                ui.add_space(4.0);
                ui.add(egui::Label::new(RichText::new(view.foot).size(11.5).color(MUTED)).wrap());
            });
        });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server_reply() -> Value {
        json!({
            "levels": [
                { "id": "default", "label": "Par défaut", "note": "Rien n’est envoyé : le modèle décide." },
                { "id": "none", "label": "Sans" },
                { "id": "high", "label": "Élevé" },
                { "id": "max", "label": "Max", "note": "envoyé comme xhigh (maximum de LM Studio)" }
            ],
            "preserve": [
                { "id": "turn", "label": "Tour en cours", "note": "Le raisonnement sert pendant le tour." },
                { "id": "session", "label": "Toute la session" },
                { "id": "off", "label": "Jamais" }
            ]
        })
    }

    #[test]
    fn preserve_fixed_by_the_server_replaces_the_choices() {
        let v = json!({
            "levels": [{ "id": "default", "label": "Par défaut" }, { "id": "none", "label": "Sans" }, { "id": "on" }],
            "preserve": [],
            "preserveFixed": { "label": "Toute la session", "note": "Réglé dans LM Studio." }
        });
        let o = Options::from_value(&v, Scope::Code).expect("choix");
        assert!(o.preserve.is_empty(), "aucun choix : LM Studio décide");
        assert_eq!(o.preserve_fixed.as_ref().map(|c| c.label.as_str()), Some("Toute la session"));
        assert_eq!(o.preserve_fixed.as_ref().and_then(|c| c.note.as_deref()), Some("Réglé dans LM Studio."));
        assert_eq!(o.preserve_label("off"), "Toute la session", "le libellé fixé l'emporte sur la valeur de la session");
        assert_eq!(o.level_label("on"), "Activé", "libellé de secours de « on »");
        assert_eq!(parse_level("activé", &o), Ok("on".to_owned()));
        assert_eq!(parse_level("on", &o), Ok("on".to_owned()));
        // Liste vide sans valeur fixée (serveur ancien) : choix de secours.
        let old = Options::from_value(&json!({ "levels": [], "preserve": [] }), Scope::Code).expect("choix");
        assert!(old.preserve_fixed.is_none());
        assert_eq!(old.preserve.len(), 3);
    }

    #[test]
    fn server_levels_are_read_as_is() {
        let o = Options::from_value(&server_reply(), Scope::Code).expect("choix");
        assert!(!o.fallback);
        assert_eq!(o.levels.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), ["default", "none", "high", "max"]);
        assert_eq!(o.level("max").and_then(|c| c.note.as_deref()), Some("envoyé comme xhigh (maximum de LM Studio)"));
        assert_eq!(o.level("none").and_then(|c| c.note.as_deref()), None);
        assert_eq!(o.preserve_label("session"), "Toute la session");
        // Niveau absent de la liste : libellé de secours.
        assert_eq!(o.level_label("medium"), "Moyen");
        assert_eq!(o.level_label("inconnu"), "inconnu");
    }

    #[test]
    fn default_is_always_first_and_lists_are_tolerant() {
        let v = json!({ "levels": ["high", { "id": "default", "label": "" }, { "id": "high" }, { "label": "sans id" }, 4, { "id": "minimal", "label": "Minimal" }] });
        let o = Options::from_value(&v, Scope::Chat).expect("choix");
        assert_eq!(o.levels.iter().map(|c| (c.id.as_str(), c.label.as_str())).collect::<Vec<_>>(), [("default", "Par défaut"), ("high", "Élevé"), ("minimal", "Minimal")]);
        // Conservation absente : les trois choix de secours, « conversation » dans le chat.
        assert_eq!(o.preserve.iter().map(|c| c.label.as_str()).collect::<Vec<_>>(), ["Tour en cours", "Toute la conversation", "Jamais"]);
        let o = Options::from_value(&json!({ "levels": [] }), Scope::Code).expect("choix");
        assert_eq!(o.levels.len(), 1, "« Par défaut » ajouté");
        assert_eq!(Options::from_value(&json!({ "error": "x" }), Scope::Code), None);
        assert_eq!(Options::from_value(&json!([]), Scope::Code), None);
    }

    #[test]
    fn fallback_when_the_route_fails() {
        // Port libre puis fermé : connexion refusée → liste complète.
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let o = fetch(&Api::local(port), "lm", "qwen", Scope::Code);
        assert!(o.fallback);
        assert_eq!(o.levels.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), ["default", "none", "low", "medium", "high", "xhigh", "max"]);
        assert_eq!(o.levels.iter().map(|c| c.label.as_str()).collect::<Vec<_>>(), ["Par défaut", "Sans", "Faible", "Moyen", "Élevé", "Très élevé", "Max"]);
        assert_eq!(o.preserve.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), ["turn", "session", "off"]);
        assert_eq!(Options::fallback(Scope::Code).preserve_label("session"), "Toute la session");
        assert_eq!(Options::fallback(Scope::Chat).preserve_label("session"), "Toute la conversation");
    }

    #[test]
    fn cache_without_model_uses_the_fallback() {
        let mut c = Cache::new(Scope::Code);
        assert!(c.options(None, Some("m")).is_some_and(|o| o.fallback));
        assert_eq!(c.options(Some("lm"), Some("m")), None, "lecture en attente");
        assert_eq!(c.level_label(Some("lm"), Some("m"), "xhigh"), "Très élevé");
        c.insert("lm", "m", Options::from_value(&server_reply(), Scope::Code).unwrap());
        assert_eq!(c.get(Some("lm"), Some("m")).map(|o| o.levels.len()), Some(4));
        c.invalidate();
        assert!(c.get(Some("lm"), Some("m")).is_none());
    }

    #[test]
    fn effort_argument() {
        let o = Options::from_value(&server_reply(), Scope::Code).unwrap();
        assert_eq!(parse_level("high", &o), Ok("high".into()));
        assert_eq!(parse_level("  HIGH ", &o), Ok("high".into()));
        assert_eq!(parse_level("élevé", &o), Ok("high".into()), "libellé du serveur");
        assert_eq!(parse_level("eleve", &o), Ok("high".into()), "sans accent");
        assert_eq!(parse_level("Par défaut", &o), Ok("default".into()));
        assert_eq!(parse_level("aucun", &o), Ok("none".into()), "alias");
        assert_eq!(parse_level("maximum", &o), Ok("max".into()));
        // Niveau connu mais non proposé pour ce modèle.
        let e = parse_level("moyen", &o).unwrap_err();
        assert!(e.starts_with("« Moyen » n’est pas proposé pour ce modèle."), "{e}");
        assert!(e.contains("`default` (Par défaut), `none` (Sans), `high` (Élevé), `max` (Max)"), "{e}");
        // Niveau inconnu : message clair listant les niveaux.
        let e = parse_level("turbo", &o).unwrap_err();
        assert_eq!(e, "Niveau de raisonnement inconnu : « turbo ». Niveaux proposés pour ce modèle : `default` (Par défaut), `none` (Sans), `high` (Élevé), `max` (Max).");
        // Liste de secours : les sept niveaux.
        let f = Options::fallback(Scope::Code);
        assert_eq!(parse_level("très élevé", &f), Ok("xhigh".into()));
        assert_eq!(parse_level("x-high", &f), Ok("xhigh".into()));
        assert_eq!(parse_level("moyen", &f), Ok("medium".into()));
    }

    #[test]
    fn chips_are_spread_over_balanced_rows() {
        let seven = [84.0, 52.0, 60.0, 64.0, 58.0, 84.0, 48.0];
        assert_eq!(per_row(&seven, 6.0, 1000.0), 7, "une rangée si tout tient");
        assert_eq!(per_row(&seven, 6.0, 400.0), 4, "4 puis 3, pas 6 puis 1");
        assert_eq!(per_row(&seven, 6.0, 220.0), 3);
        assert_eq!(per_row(&seven, 6.0, 200.0), 2);
        assert_eq!(per_row(&seven, 6.0, 10.0), 1, "une par rangée au pire");
        assert_eq!(per_row(&[], 6.0, 100.0), 1);
    }

    #[test]
    fn setting_from_prefs_and_bodies() {
        let mut prefs = Prefs::in_memory();
        assert_eq!(Setting::load(&prefs, Scope::Code), Setting::default());
        assert_eq!(Setting::default(), Setting { level: "default".into(), preserve: "turn".into() });
        let s = Setting::default().with(&Pick::Level("high".into())).with(&Pick::Preserve("session".into()));
        s.save(&mut prefs, Scope::Code);
        assert_eq!(prefs.get(CODE_PREF), Some(&json!({ "reasoning": "high", "preserveThinking": "session" })));
        assert_eq!(Setting::load(&prefs, Scope::Code), s);
        assert_eq!(Setting::load(&prefs, Scope::Chat), Setting::default(), "une clé par domaine");
        // Valeur inconnue (fichier modifié à la main) : défaut.
        prefs.set(CHAT_PREF, json!({ "reasoning": "turbo", "preserveThinking": "off" }));
        assert_eq!(Setting::load(&prefs, Scope::Chat), Setting { level: "default".into(), preserve: "off".into() });
        // Champs d'une session (absents : défaut) et corps des requêtes.
        assert_eq!(Setting::of(None, Some(" ")), Setting::default());
        assert_eq!(Setting::of(Some("max"), None).level, "max");
        let mut body = Map::new();
        s.insert_into(&mut body);
        assert_eq!(Value::Object(body), json!({ "reasoning": "high", "preserveThinking": "session" }));
        assert_eq!(Pick::Preserve("off".into()).patch_body(), json!({ "preserveThinking": "off" }));
        assert_eq!(Pick::Level("low".into()).patch_body(), json!({ "reasoning": "low" }));
    }
}
