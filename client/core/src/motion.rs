//! Mouvement de l'interface : courbes d'accélération, ressorts, apparitions, repères
//! glissants, dépliages, reflets, indicateurs d'attente, éclosion des fenêtres
//! surgissantes et onde des appuis.
//!
//! Principes :
//! - **La mise en page et les zones cliquables ne bougent pas.** Une entrée (message,
//!   ligne, menu) dessine à sa place puis transforme ses formes après coup
//!   ([`Painted::transform`], appliquée après la tessellation, sans toucher aux zones de
//!   découpe) : les clics, les tests et les lecteurs d'écran voient l'élément à sa place
//!   dès la première image. Seul [`reveal`] fait varier une hauteur, comme le
//!   `CollapsingHeader` d'egui.
//! - **Le temps est celui d'egui** (`input.time`) : les tests, qui avancent de 50 ms par
//!   image, voient les animations progresser et se terminer.
//! - **Une animation finie demande l'image suivante tout de suite ; une animation
//!   continue** (attente, curseur, reflet) **ne demande qu'une image différée**
//!   ([`ambient`], ≈ 30 images/s) : le GPU est partagé avec les modèles locaux, et
//!   `Harness::run` des tests ne tourne pas sans fin.
//! - **Ferme plutôt que souple.** Un retour (survol, appui) est immédiat, un changement
//!   d'état tient en un cinquième de seconde, et un ressort se pose presque sans rebond
//!   ([`firm`]). Les durées sont celles de cette page ([`FAST`], [`BASE`], [`ENTER`]) : pas
//!   de durée ni de ressort écrits ailleurs.
//! - **« Réduire les animations »** (préférence `motion`, ou le réglage de Windows en mode
//!   « Système ») : tout arrive à sa place tout de suite ([`enabled`]).

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::time::Duration;

use egui::emath::TSTransform;
use egui::epaint::ClippedShape;
use egui::layers::ShapeIdx;
use egui::plugin::Plugin;
use egui::text::{LayoutJob, TextFormat};
use egui::{Color32, Context, FontId, Galley, Id, LayerId, Order, Painter, Pos2, Rect, Response, Sense, Shape, Stroke, Ui, UiBuilder, Vec2, pos2, vec2};

/// Délai entre deux images d'une animation continue (≈ 30 images/s).
pub const AMBIENT: Duration = Duration::from_millis(33);

/// Retour à un geste : survol, couleur d'une icône.
pub const FAST: f32 = 0.1;
/// Changement d'état : interrupteur, chevron, contour d'un champ, coche.
pub const BASE: f32 = 0.2;
/// Entrée d'un élément : message, ligne, bandeau, carte.
pub const ENTER: f32 = 0.32;

// ---------------------------------------------------------------------------
// Préférence

/// Préférence locale « Animations » (`motion` : « system », « on », « off »).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MotionPref {
    /// Suit Windows (« Afficher les animations dans Windows »).
    System,
    /// Toujours animé.
    Full,
    /// Réduit : chaque chose arrive à sa place tout de suite.
    Reduced,
}

impl MotionPref {
    pub const PREF_KEY: &'static str = "motion";

    pub fn from_pref(value: Option<&str>) -> Self {
        match value {
            Some("on") => MotionPref::Full,
            Some("off") => MotionPref::Reduced,
            _ => MotionPref::System,
        }
    }

    pub fn as_pref(self) -> &'static str {
        match self {
            MotionPref::System => "system",
            MotionPref::Full => "on",
            MotionPref::Reduced => "off",
        }
    }
}

static PREF: AtomicU8 = AtomicU8::new(0);
static SYSTEM_REDUCED: AtomicBool = AtomicBool::new(false);

/// Applique la préférence (réglages, démarrage).
pub fn set_pref(ctx: &Context, pref: MotionPref) {
    let v = match pref {
        MotionPref::System => 0,
        MotionPref::Full => 1,
        MotionPref::Reduced => 2,
    };
    PREF.store(v, Ordering::Relaxed);
    ctx.request_repaint();
}

/// Préférence courante.
pub fn pref() -> MotionPref {
    match PREF.load(Ordering::Relaxed) {
        1 => MotionPref::Full,
        2 => MotionPref::Reduced,
        _ => MotionPref::System,
    }
}

/// Réglage de Windows (relu par la coquille, seul endroit qui parle au système).
pub fn set_system_reduced(reduced: bool) {
    SYSTEM_REDUCED.store(reduced, Ordering::Relaxed);
}

/// Les animations sont-elles permises ?
pub fn enabled() -> bool {
    match pref() {
        MotionPref::Full => true,
        MotionPref::Reduced => false,
        MotionPref::System => !SYSTEM_REDUCED.load(Ordering::Relaxed),
    }
}

// ---------------------------------------------------------------------------
// Courbes

/// Courbes d'accélération (entrée 0 → 1, sortie 0 → 1 ; un ressort peut dépasser 1).
pub mod ease {
    fn clamp(t: f32) -> f32 {
        t.clamp(0.0, 1.0)
    }

    pub fn out_cubic(t: f32) -> f32 {
        let u = 1.0 - clamp(t);
        1.0 - u * u * u
    }

    pub fn in_cubic(t: f32) -> f32 {
        let t = clamp(t);
        t * t * t
    }

    pub fn in_out_cubic(t: f32) -> f32 {
        let t = clamp(t);
        if t < 0.5 { 4.0 * t * t * t } else { 1.0 - (-2.0 * t + 2.0).powi(3) / 2.0 }
    }

    pub fn out_quint(t: f32) -> f32 {
        let u = 1.0 - clamp(t);
        1.0 - u.powi(5)
    }

    pub fn out_expo(t: f32) -> f32 {
        let t = clamp(t);
        if t >= 1.0 { 1.0 } else { 1.0 - 2f32.powf(-10.0 * t) }
    }

    /// Sortie avec un léger dépassement (`overshoot` ≈ 1,2 à 1,7).
    pub fn out_back(t: f32, overshoot: f32) -> f32 {
        let t = clamp(t) - 1.0;
        1.0 + (overshoot + 1.0) * t * t * t + overshoot * t * t
    }

    /// Réponse d'un ressort amorti qui se pose à `t` = 1 : `zeta` est le taux
    /// d'amortissement (1 : sans rebond ; 0,7 : rebond d'environ 5 %).
    pub fn spring(t: f32, zeta: f32) -> f32 {
        let t = clamp(t);
        if t >= 1.0 {
            return 1.0;
        }
        let zeta = zeta.clamp(0.05, 0.999);
        // Décroissance e^(-6t) : il reste 0,25 % d'écart à t = 1.
        let omega = 6.0 / zeta;
        let root = (1.0 - zeta * zeta).sqrt();
        let wd = omega * root;
        let decay = (-zeta * omega * t).exp();
        1.0 - decay * ((wd * t).cos() + zeta / root * (wd * t).sin())
    }

    /// Courbe de Bézier cubique, comme `cubic-bezier(x1, y1, x2, y2)` en CSS.
    pub fn cubic_bezier(x1: f32, y1: f32, x2: f32, y2: f32, t: f32) -> f32 {
        let t = clamp(t);
        let bez = |a: f32, b: f32, s: f32| {
            let u = 1.0 - s;
            3.0 * u * u * s * a + 3.0 * u * s * s * b + s * s * s
        };
        // Newton puis dichotomie : s tel que x(s) = t.
        let mut s = t;
        for _ in 0..8 {
            let x = bez(x1, x2, s) - t;
            let u = 1.0 - s;
            let dx = 3.0 * u * u * x1 + 6.0 * u * s * (x2 - x1) + 3.0 * s * s * (1.0 - x2);
            if dx.abs() < 1e-6 {
                break;
            }
            s = (s - x / dx).clamp(0.0, 1.0);
        }
        let (mut lo, mut hi) = (0.0f32, 1.0f32);
        for _ in 0..20 {
            let x = bez(x1, x2, s);
            if (x - t).abs() < 1e-5 {
                break;
            }
            if x < t {
                lo = s;
            } else {
                hi = s;
            }
            s = (lo + hi) / 2.0;
        }
        bez(y1, y2, s)
    }

    /// « Emphasized decelerate » : départ vif, arrivée très douce (entrées).
    pub fn emphasized(t: f32) -> f32 {
        cubic_bezier(0.05, 0.7, 0.1, 1.0, t)
    }

    /// Courbe standard des changements d'état.
    pub fn standard(t: f32) -> f32 {
        cubic_bezier(0.2, 0.0, 0.0, 1.0, t)
    }
}

/// Interpolation linéaire.
pub fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// Mélange de deux couleurs (`t` = 0 : `a`, 1 : `b`).
pub fn mix(a: impl Into<Color32>, b: impl Into<Color32>, t: f32) -> Color32 {
    let a: Color32 = a.into();
    a.lerp_to_gamma(b.into(), t.clamp(0.0, 1.0))
}

// ---------------------------------------------------------------------------
// Temps

/// Temps d'egui, en secondes.
pub fn now(ctx: &Context) -> f64 {
    ctx.input(|i| i.time)
}

/// Demande une image différée (animation continue).
pub fn ambient(ctx: &Context) {
    ctx.request_repaint_after(AMBIENT);
}

/// Avancement linéaire (0 → 1) d'une animation de `dur` secondes commencée à `start`,
/// après `delay` secondes. Demande l'image suivante tant qu'elle n'est pas finie.
pub fn progress(ctx: &Context, start: f64, delay: f32, dur: f32) -> f32 {
    if !enabled() {
        return 1.0;
    }
    let t = ((now(ctx) - start) as f32 - delay) / dur.max(1e-3);
    if t < 1.0 {
        ctx.request_repaint();
    }
    t.clamp(0.0, 1.0)
}

#[derive(Clone, Copy, Debug)]
struct Seen {
    start: f64,
    pass: u64,
}

/// Instant où l'élément `id` est apparu : depuis, il a été dessiné à chaque passe.
/// Un élément qui disparaît puis revient (menu rouvert, projet déplié) réapparaît.
pub fn appeared_at(ctx: &Context, id: Id) -> f64 {
    let pass = ctx.cumulative_pass_nr();
    let now = now(ctx);
    let key = id.with("motion-seen");
    ctx.data_mut(|d| {
        let start = match d.get_temp::<Seen>(key) {
            Some(s) if s.pass + 1 >= pass => s.start,
            _ => now,
        };
        d.insert_temp(key, Seen { start, pass });
        start
    })
}

/// Avancement (0 → 1, linéaire) de l'apparition de `id`.
pub fn appear(ctx: &Context, id: Id, delay: f32, dur: f32) -> f32 {
    let start = appeared_at(ctx, id);
    progress(ctx, start, delay, dur)
}

/// Contenu d'un dépliable : à l'ouverture, il descend de quelques points en fondu ; fermé,
/// rien n'est dessiné. La hauteur, elle, change d'un coup (zones cliquables et tests
/// voient le contenu à sa place dès l'image du clic), contrairement à [`reveal`].
/// L'entrée ne se joue qu'au changement d'état, pas quand le contenu revient à l'écran.
pub fn unfold<R>(ui: &mut Ui, id: Id, open: bool, add: impl FnOnce(&mut Ui) -> R) -> Option<R> {
    let t = toward(ui.ctx(), id.with("unfold"), open, BASE);
    if !open {
        return None;
    }
    let e = ease::emphasized(t);
    Some(Entrance::rise(e, (t * 1.6).min(1.0), -6.0).show(ui, add))
}

/// Valeur animée vers 1 (`on`) ou 0, en `dur` secondes, adoucie (départ vif).
pub fn toward(ctx: &Context, id: Id, on: bool, dur: f32) -> f32 {
    if !enabled() {
        return if on { 1.0 } else { 0.0 };
    }
    ctx.animate_bool_with_time_and_easing(id, on, dur, ease::out_cubic)
}

/// Comme [`toward`], avec sa courbe (à l'aller ; le retour la prend à l'envers).
pub fn toward_eased(ctx: &Context, id: Id, on: bool, dur: f32, curve: fn(f32) -> f32) -> f32 {
    if !enabled() {
        return if on { 1.0 } else { 0.0 };
    }
    ctx.animate_bool_with_time_and_easing(id, on, dur, curve)
}

/// Ressort commun de l'interface : raide, dépassement d'environ 1 % (il arrive net, sans
/// rebond qui se remarque).
pub fn firm(t: f32) -> f32 {
    ease::spring(t, 0.82)
}

/// Entrée d'une ligne de liste, `rank` lignes après la première : elle vient de la gauche,
/// d'un pas court, juste après sa voisine. Renvoie (opacité, décalage).
pub fn row_in(ctx: &Context, id: Id, rank: usize) -> (f32, Vec2) {
    let t = appear(ctx, id, 0.02 + 0.015 * rank.min(12) as f32, ENTER);
    ((t * 1.8).min(1.0), vec2(-8.0 * (1.0 - ease::emphasized(t)), 0.0))
}

/// Survol adouci (fond et couleur des boutons, lignes des listes).
pub fn hover(ctx: &Context, id: Id, hovered: bool) -> f32 {
    toward(ctx, id.with("motion-hover"), hovered, FAST)
}

/// Appui (touche enfoncée) : bref, pour que la touche réponde sous le doigt ; sans
/// animations, rien ne s'enfonce.
pub fn press(ctx: &Context, id: Id, pressed: bool) -> f32 {
    if !enabled() {
        return 0.0;
    }
    toward(ctx, id.with("motion-press"), pressed, 0.05)
}

// ---------------------------------------------------------------------------
// Formes dessinées puis transformées

/// Formes dessinées par un bloc (une plage de la liste de son calque).
#[derive(Clone, Copy, Debug)]
pub struct Painted {
    layer: LayerId,
    start: usize,
    end: usize,
}

fn next_idx(ctx: &Context, layer: LayerId) -> usize {
    ctx.graphics(|g| g.get(layer).map_or(0, |l| l.next_idx().0))
}

/// Dessine `add` avec une opacité (0 → 1) et renvoie la plage de ses formes, à
/// transformer ensuite. La mise en page n'est pas touchée. Même au tout début d'une
/// entrée, les formes existent (opacité plancher invisible, et non nulle : egui
/// remplacerait chaque forme par une forme vide).
pub fn record<R>(ui: &mut Ui, opacity: f32, add: impl FnOnce(&mut Ui) -> R) -> (R, Painted) {
    let layer = ui.layer_id();
    let start = next_idx(ui.ctx(), layer);
    let before = ui.opacity();
    let fade = opacity < 1.0;
    if fade {
        ui.multiply_opacity(opacity.clamp(0.002, 1.0));
    }
    let r = add(ui);
    if fade {
        ui.set_opacity(before);
    }
    let end = next_idx(ui.ctx(), layer);
    (r, Painted { layer, start, end })
}

impl Painted {
    /// Rectangle qui contient tout ce qui a été dessiné.
    pub fn bounds(&self, ctx: &Context) -> Rect {
        ctx.graphics(|g| {
            g.get(self.layer).map_or(Rect::NOTHING, |l| {
                l.all_entries().skip(self.start).take(self.end.saturating_sub(self.start)).fold(Rect::NOTHING, |r, c| r.union(c.shape.visual_bounding_rect()))
            })
        })
    }

    /// Déplace et met à l'échelle les formes, après leur tessellation (pas de saut d'un
    /// pixel à l'arrivée). Les zones de découpe restent à leur place : un message qui
    /// monte reste dans son fil.
    pub fn transform(&self, ctx: &Context, t: TSTransform) {
        if t == TSTransform::IDENTITY || self.end <= self.start {
            return;
        }
        ctx.graphics_mut(|g| {
            let list = g.entry(self.layer);
            for i in self.start..self.end {
                list.mutate_shape(ShapeIdx(i), |c| c.transform_after_tessellation = t * c.transform_after_tessellation);
            }
        });
    }
}

impl Painted {
    /// Retire les formes de leur place, pour les redessiner plus tard.
    pub fn take(self, ctx: &Context) -> Vec<ClippedShape> {
        let mut out = Vec::with_capacity(self.end.saturating_sub(self.start));
        ctx.graphics_mut(|g| {
            let list = g.entry(self.layer);
            for i in self.start..self.end {
                list.mutate_shape(ShapeIdx(i), |c| {
                    let shape = std::mem::replace(&mut c.shape, Shape::Noop);
                    out.push(ClippedShape { shape, ..c.clone() });
                });
            }
        });
        out
    }
}

/// Mise à l'échelle `s` autour d'un point.
pub fn scale_about(anchor: Pos2, s: f32) -> TSTransform {
    TSTransform::new(anchor.to_vec2() * (1.0 - s), s)
}

/// Déplacement.
pub fn offset(v: Vec2) -> TSTransform {
    TSTransform::from_translation(v)
}

/// Une entrée : opacité et transformation pour un avancement déjà adouci.
#[derive(Clone, Copy, Debug)]
pub struct Entrance {
    pub opacity: f32,
    pub transform: TSTransform,
}

impl Entrance {
    pub const DONE: Entrance = Entrance { opacity: 1.0, transform: TSTransform::IDENTITY };

    pub fn is_done(&self) -> bool {
        self.opacity >= 1.0 && self.transform == TSTransform::IDENTITY
    }

    /// Fondu et montée de `dy` points (`e` : avancement adouci).
    pub fn rise(e: f32, opacity_t: f32, dy: f32) -> Entrance {
        Entrance { opacity: opacity_t.clamp(0.0, 1.0), transform: offset(vec2(0.0, dy * (1.0 - e))) }
    }

    /// Fondu, glissement et mise à l'échelle depuis `anchor`.
    pub fn pop(e: f32, opacity_t: f32, anchor: Pos2, from_scale: f32, shift: Vec2) -> Entrance {
        let s = lerp(from_scale, 1.0, e);
        Entrance { opacity: opacity_t.clamp(0.0, 1.0), transform: offset(shift * (1.0 - e)) * scale_about(anchor, s) }
    }

    /// Dessine `add` avec cette entrée.
    pub fn show<R>(self, ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
        if self.is_done() {
            return add(ui);
        }
        let (r, painted) = record(ui, self.opacity, add);
        painted.transform(ui.ctx(), self.transform);
        r
    }
}

// ---------------------------------------------------------------------------
// Arrivées dans une liste (messages)

/// Une arrivée : quand l'élément est entré et s'il faisait partie du premier affichage.
#[derive(Clone, Copy, Debug)]
pub struct Arrival {
    pub start: f64,
    /// Arrivé avec le premier affichage de la liste (cascade), et non pendant la vie
    /// de la liste (nouveau message).
    pub initial: bool,
}

/// Arrivées des éléments d'une liste (fil d'une discussion, transcription) : ceux du
/// premier affichage arrivent ensemble, en cascade ; les suivants entrent un à un.
#[derive(Default)]
pub struct Arrivals {
    key: Option<u64>,
    first: Option<f64>,
    born: HashMap<String, Arrival>,
}

/// Fenêtre pendant laquelle les éléments chargés comptent pour le premier affichage.
const INITIAL_WINDOW: f64 = 0.3;

impl Arrivals {
    /// Nouvelle liste (autre discussion, autre session) : tout recommence.
    pub fn begin(&mut self, key: u64) {
        if self.key != Some(key) {
            self.key = Some(key);
            self.first = None;
            self.born.clear();
        }
    }

    /// Arrivée de l'élément `id` ; `live` : élément né sous les yeux de l'utilisateur
    /// (message envoyé, réponse en cours), qui entre seul même au premier affichage.
    pub fn get(&mut self, id: &str, now: f64, live: bool) -> Arrival {
        if let Some(a) = self.born.get(id) {
            return *a;
        }
        let first = *self.first.get_or_insert(now);
        let initial = !live && now - first <= INITIAL_WINDOW;
        let a = Arrival { start: if initial { first } else { now }, initial };
        self.born.insert(id.to_owned(), a);
        a
    }

    /// Oublie les éléments qui ne sont plus dans la liste.
    pub fn retain(&mut self, keep: impl Fn(&str) -> bool) {
        self.born.retain(|k, _| keep(k));
    }
}

// ---------------------------------------------------------------------------
// Repère glissant (élément choisi d'une liste, segment actif)

#[derive(Clone, Copy, Debug)]
struct GlideState {
    rect: [f32; 4],
    vel: [f32; 4],
    time: f64,
    seen: f64,
    born: f64,
}

/// Raideur et amortissement du ressort des repères (≈ 0,18 s, sans rebond visible).
const GLIDE_K: f32 = 780.0;
const GLIDE_ZETA: f32 = 0.88;

/// Repère qui rejoint d'un ressort la place de l'élément choisi : fond de la discussion
/// ouverte, segment actif. Il se dessine SOUS les éléments (place réservée au début)
/// et suit le contenu quand il défile (positions relatives à l'origine de la liste).
pub struct Glide {
    id: Id,
    slot: ShapeIdx,
    origin: Vec2,
    target: Option<Rect>,
}

impl Glide {
    /// À appeler avant de dessiner les éléments.
    pub fn begin(ui: &Ui, id: Id) -> Self {
        let slot = ui.painter().add(Shape::Noop);
        Glide { id, slot, origin: ui.max_rect().min.to_vec2(), target: None }
    }

    /// Origine des positions (par défaut, le coin du `Ui`) : le repère glisse d'un
    /// élément à l'autre dans ce repère-là.
    pub fn origin(mut self, origin: Pos2) -> Self {
        self.origin = origin.to_vec2();
        self
    }

    /// Place de l'élément choisi à cette image.
    pub fn set_target(&mut self, rect: Rect) {
        self.target = Some(rect);
    }

    /// Avance le ressort et dessine le repère : `paint` reçoit sa place et son opacité
    /// d'apparition. Sans élément choisi, rien n'est dessiné ; le repère repart de sa
    /// dernière place s'il revient vite (changement de discussion en deux temps).
    pub fn finish(self, ui: &Ui, paint: impl FnOnce(Rect, f32) -> Shape) {
        let Some(target) = self.target else { return };
        let ctx = ui.ctx();
        let now = now(ctx);
        let key = self.id.with("motion-glide");
        let rel = target.translate(-self.origin);
        let goal = [rel.min.x, rel.min.y, rel.max.x, rel.max.y];
        let prev = ctx.data(|d| d.get_temp::<GlideState>(key));
        let mut s = match prev {
            Some(s) if enabled() && now - s.seen <= 0.8 => s,
            Some(s) if !enabled() => GlideState { rect: goal, vel: [0.0; 4], time: now, seen: now, born: s.born },
            _ => GlideState { rect: goal, vel: [0.0; 4], time: now, seen: now, born: now },
        };
        let c = 2.0 * GLIDE_ZETA * GLIDE_K.sqrt();
        let mut dt = ((now - s.time) as f32).clamp(0.0, 1.0 / 15.0);
        while dt > 1e-6 {
            let h = dt.min(1.0 / 240.0);
            for k in 0..4 {
                let a = -GLIDE_K * (s.rect[k] - goal[k]) - c * s.vel[k];
                s.vel[k] += a * h;
                s.rect[k] += s.vel[k] * h;
            }
            dt -= h;
        }
        let settled = (0..4).all(|k| (s.rect[k] - goal[k]).abs() < 0.2 && s.vel[k].abs() < 3.0);
        if settled {
            s.rect = goal;
            s.vel = [0.0; 4];
        } else {
            ctx.request_repaint();
        }
        s.time = now;
        s.seen = now;
        let alpha = if enabled() { ease::out_cubic(((now - s.born) as f32 / BASE).clamp(0.0, 1.0)) } else { 1.0 };
        if alpha < 1.0 {
            ctx.request_repaint();
        }
        ctx.data_mut(|d| d.insert_temp(key, s));
        let r = Rect::from_min_max(pos2(s.rect[0], s.rect[1]), pos2(s.rect[2], s.rect[3])).translate(self.origin);
        ui.painter().set(self.slot, paint(r, alpha));
    }
}

// ---------------------------------------------------------------------------
// Dépliage

/// Contenu qui se déplie et se replie en douceur (hauteur et opacité), comme le
/// `CollapsingHeader` d'egui mais plus lent et adouci. Renvoie `None` replié.
pub fn reveal<R>(ui: &mut Ui, id: Id, open: bool, add: impl FnOnce(&mut Ui) -> R) -> Option<R> {
    let t = if enabled() {
        ui.ctx().animate_bool_with_time_and_easing(id.with("motion-reveal"), open, BASE, ease::in_out_cubic)
    } else if open {
        1.0
    } else {
        0.0
    };
    if t <= 0.0 {
        return None;
    }
    let h_key = id.with("motion-reveal-h");
    if t >= 1.0 {
        let r = ui.scope(add);
        let h = r.response.rect.height();
        ui.data_mut(|d| d.insert_temp(h_key, h));
        return Some(r.inner);
    }
    // En cours : le contenu se dessine dans un sous-`Ui` à part (il n'avance pas le
    // curseur), découpé à la hauteur animée, qui seule est réservée dans le parent.
    let full = ui.data(|d| d.get_temp::<f32>(h_key)).unwrap_or(12.0);
    let h = (full * t).round().max(0.0);
    let top = ui.cursor().min;
    let width = ui.available_width();
    let mut child = ui.new_child(UiBuilder::new().max_rect(Rect::from_min_size(top, vec2(width, f32::INFINITY))).layout(*ui.layout()));
    let mut clip = child.clip_rect();
    clip.max.y = clip.max.y.min(top.y + h);
    child.set_clip_rect(clip);
    child.multiply_opacity(ease::out_cubic(t));
    let r = add(&mut child);
    let content = child.min_rect();
    ui.data_mut(|d| d.insert_temp(h_key, content.height()));
    ui.allocate_exact_size(vec2(content.width().max(0.0), h), Sense::hover());
    Some(r)
}

// ---------------------------------------------------------------------------
// Texte et indicateurs

/// Texte balayé par un reflet (`glint`) qui passe toutes les `period` secondes : libellés
/// d'attente (« Hector réfléchit… »). Sans animation, le texte reste uni.
pub fn shimmer(ui: &Ui, text: &str, font: FontId, base: impl Into<Color32>, glint: impl Into<Color32>, period: f64) -> Arc<Galley> {
    let base: Color32 = base.into();
    let glint: Color32 = glint.into();
    let plain = ui.painter().layout_no_wrap(text.to_owned(), font.clone(), base);
    if !enabled() {
        return plain;
    }
    let w = plain.size().x.max(1.0);
    let time = now(ui.ctx());
    let t = ((time % period) / period) as f32;
    // Le reflet entre par la gauche et sort par la droite, large d'un quart du texte.
    let center = -0.3 * w + 1.6 * w * t;
    let half = 0.28 * w;
    let mut job = LayoutJob::default();
    let mut x = 0.0;
    for row in &plain.rows {
        for g in &row.glyphs {
            let mid = x + g.advance_width / 2.0;
            let d = ((mid - center).abs() / half).clamp(0.0, 1.0);
            // Profil en cloche (cosinus) : bords du reflet sans arête.
            let k = 0.5 + 0.5 * (std::f32::consts::PI * d).cos();
            job.append(&g.chr.to_string(), 0.0, TextFormat::simple(font.clone(), mix(base, glint, k)));
            x += g.advance_width;
        }
    }
    ambient(ui.ctx());
    ui.painter().layout_job(job)
}

/// Titre dont les lettres montent une à une sur un ressort (accueil, démarrage), à chaque
/// apparition. `color(i, n)` colore la lettre `i` sur `n` (dégradés).
pub fn cascade(ui: &mut Ui, id: Id, text: &str, font: FontId, color: impl Fn(usize, usize) -> Color32, delay: f32) -> Response {
    const STAGGER: f32 = 0.02;
    const DUR: f32 = 0.38;
    let chars: Vec<char> = text.chars().collect();
    let n = chars.len();
    let mut job = LayoutJob::default();
    for (i, ch) in chars.iter().enumerate() {
        job.append(&ch.to_string(), 0.0, TextFormat::simple(font.clone(), color(i, n)));
    }
    let galley = ui.fonts_mut(|f| f.layout_job(job));
    let (rect, resp) = ui.allocate_exact_size(galley.size(), Sense::hover());
    let ctx = ui.ctx().clone();
    let start = appeared_at(&ctx, id);
    let total = delay + STAGGER * n as f32 + DUR;
    if !enabled() || (now(&ctx) - start) as f32 >= total || !ui.is_rect_visible(rect) {
        ui.painter().galley(rect.min, galley, Color32::PLACEHOLDER);
        return resp;
    }
    let mut i = 0;
    for row in &galley.rows {
        for g in &row.glyphs {
            let t = progress(&ctx, start, delay + STAGGER * i as f32, DUR);
            let e = firm(t);
            let c = color(i.min(n.saturating_sub(1)), n);
            let single = ui.fonts_mut(|f| f.layout_no_wrap(g.chr.to_string(), font.clone(), c));
            let pos = rect.min + row.pos.to_vec2() + vec2(g.pos.x, 0.0) + vec2(0.0, 0.3 * font.size * (1.0 - e));
            let mut p = ui.painter().clone();
            p.multiply_opacity((t * 2.2).clamp(0.002, 1.0));
            p.galley(pos, single, c);
            i += 1;
        }
    }
    resp
}

/// Pulsation douce entre `low` et 1 (période `period`).
pub fn breathe(time: f64, period: f64, low: f32) -> f32 {
    let phase = ((time / period) * std::f64::consts::TAU).cos() as f32 * 0.5 + 0.5;
    lerp(low, 1.0, phase)
}

/// Indicateur d'activité : un arc qui tourne en s'allongeant puis en se rétractant.
pub fn spinner(ui: &mut Ui, size: f32, color: impl Into<Color32>) -> Response {
    let color: Color32 = color.into();
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    if ui.is_rect_visible(rect) {
        paint_spinner(ui.painter(), rect.center(), size / 2.0 - 1.5, color, now(ui.ctx()));
        ui.ctx().request_repaint_after(Duration::from_millis(16));
    }
    resp
}

/// Dessine l'arc de [`spinner`].
pub fn paint_spinner(p: &Painter, center: Pos2, radius: f32, color: Color32, time: f64) {
    const CYCLE: f64 = 1.5;
    const SWEEP: f32 = 4.4;
    let n = (time / CYCLE).floor();
    let cycle = ((time / CYCLE) - n) as f32;
    let rot = (time * std::f64::consts::TAU * 0.45) as f32 + (n as f32 * SWEEP) % std::f32::consts::TAU;
    let (head, tail) = if enabled() {
        (rot + 0.12 + SWEEP * ease::in_out_cubic((cycle * 2.0).min(1.0)), rot + SWEEP * ease::in_out_cubic((cycle * 2.0 - 1.0).max(0.0)))
    } else {
        (1.9, 0.0)
    };
    let steps = 32;
    let pts: Vec<Pos2> = (0..=steps)
        .map(|i| {
            let a = tail + (head - tail) * i as f32 / steps as f32;
            center + radius * vec2(a.cos(), a.sin())
        })
        .collect();
    p.circle_stroke(center, radius, Stroke::new(2.0, color.gamma_multiply(0.15)));
    p.add(Shape::line(pts, Stroke::new(2.0, color)));
}

/// Pastille qui bat et émet une onde (activité discrète : discussion qui répond).
pub fn ripple_dot(p: &Painter, center: Pos2, radius: f32, color: Color32, time: f64) {
    if enabled() {
        let phase = ((time / 1.6) % 1.0) as f32;
        let e = ease::out_cubic(phase);
        let ring = radius + 5.0 * e;
        p.circle_stroke(center, ring, Stroke::new(1.5, color.gamma_multiply(0.55 * (1.0 - e))));
    }
    p.circle_filled(center, radius, color.gamma_multiply(breathe(time, 1.6, 0.55)));
}

// ---------------------------------------------------------------------------
// Ouverture et fermeture des fenêtres surgissantes

#[derive(Clone, Copy, Debug)]
struct Popped {
    start: f64,
    pass: u64,
    rect: Rect,
    anchor: Pos2,
}

/// Une fenêtre fermée : ses dernières formes, rejouées le temps de s'effacer.
struct Leaving {
    order: Order,
    start: f64,
    anchor: Pos2,
    shapes: Vec<ClippedShape>,
    /// Images de ces formes, gardées tant qu'on les rejoue.
    _textures: KeptTextures,
}

/// Textures retenues : egui libère à l'image suivante la taille d'une icône que plus rien
/// ne dessine, et les icônes d'une fenêtre qui se ferme s'éteindraient avant elle.
struct KeptTextures {
    manager: Arc<egui::mutex::RwLock<egui::epaint::TextureManager>>,
    ids: Vec<egui::TextureId>,
}

impl KeptTextures {
    fn of(ctx: &Context, shapes: &[ClippedShape]) -> Self {
        fn collect(shape: &Shape, ids: &mut Vec<egui::TextureId>) {
            match shape {
                Shape::Vec(list) => list.iter().for_each(|s| collect(s, ids)),
                s => ids.push(s.texture_id()),
            }
        }
        let mut ids = Vec::new();
        shapes.iter().for_each(|c| collect(&c.shape, &mut ids));
        ids.sort_unstable();
        ids.dedup();
        let manager = ctx.tex_manager();
        {
            let mut m = manager.write();
            // L'atlas des polices (texture par défaut) vit autant que le contexte.
            ids.retain(|id| *id != egui::TextureId::default() && m.meta(*id).is_some());
            ids.iter().for_each(|id| m.retain(*id));
        }
        Self { manager, ids }
    }
}

impl Drop for KeptTextures {
    fn drop(&mut self) {
        let mut m = self.manager.write();
        self.ids.iter().for_each(|id| m.free(*id));
    }
}

/// Greffon : chaque menu, liste déroulante, infobulle ou fenêtre modale qui apparaît
/// s'ouvre depuis le point d'où on l'a demandée (mise à l'échelle et glissement) ; egui y
/// ajoute son fondu. À la fermeture, ses dernières formes s'effacent en se resserrant un
/// peu : la fenêtre, elle, n'existe déjà plus (les clics vont à ce qu'elle cachait). Seul
/// le dessin bouge.
#[derive(Default)]
struct Popups {
    layers: HashMap<LayerId, Popped>,
    /// Dernières formes de chaque fenêtre ouverte (pour sa fermeture).
    last: HashMap<LayerId, Vec<ClippedShape>>,
    leaving: Vec<Leaving>,
}

/// Ouverture et fermeture : la sortie est plus brève que l'entrée.
const POP_DUR: f32 = 0.17;
const POP_OUT: f32 = 0.09;
/// Au-delà, une fenêtre se ferme sans effet : ses formes ne sont pas gardées à chaque image.
const POP_OUT_MAX_SHAPES: usize = 3000;

/// Cette forme couvre-t-elle tout l'écran (voile d'une fenêtre modale) ?
fn covers(shape: &Shape, screen: Rect) -> bool {
    matches!(shape, Shape::Rect(r) if r.rect.width() >= screen.width() * 0.98 && r.rect.height() >= screen.height() * 0.98)
}

fn no_pop_key() -> Id {
    Id::unique("hector-motion-no-pop")
}

/// Exclut un calque de l'éclosion (il anime lui-même ses éléments : notifications).
pub fn no_pop(ctx: &Context, layer: LayerId) {
    ctx.data_mut(|d| {
        let mut set: Vec<LayerId> = d.get_temp(no_pop_key()).unwrap_or_default();
        if !set.contains(&layer) {
            set.push(layer);
            d.insert_temp(no_pop_key(), set);
        }
    });
}

impl Plugin for Popups {
    fn debug_name(&self) -> &'static str {
        "hector-motion-popups"
    }

    fn on_end_pass(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let pass = ctx.cumulative_pass_nr();
        let now = now(&ctx);
        let screen = ctx.content_rect();
        let skip: Vec<LayerId> = ctx.data(|d| d.get_temp(no_pop_key()).unwrap_or_default());
        let candidates: Vec<(LayerId, Rect)> = ctx.memory(|m| {
            m.layer_ids()
                .filter(|l| matches!(l.order, Order::Foreground | Order::Tooltip))
                .filter_map(|l| m.area_rect(l.id).map(|r| (l, r)))
                .collect()
        });
        let pointer = ctx.input(|i| i.pointer.interact_pos().or(i.pointer.latest_pos()));
        // Fenêtres dessinées tout récemment et plus à cette passe : elles viennent de se
        // fermer (ou d'être remplacées par une autre au même endroit).
        let open: Vec<LayerId> = ctx.graphics(|g| candidates.iter().map(|(l, _)| *l).filter(|l| g.get(*l).is_some_and(|p| !p.is_empty())).collect());
        let gone: Vec<Popped> = self.layers.iter().filter(|(l, p)| p.pass + 3 >= pass && !open.contains(l)).map(|(_, p)| *p).collect();
        let mut opened: Vec<Rect> = Vec::new();
        for (layer, rect) in candidates {
            if skip.contains(&layer) {
                continue;
            }
            // Voiles plein écran (fond des fenêtres modales) : seulement le fondu d'egui.
            if rect.width() >= screen.width() * 0.9 && rect.height() >= screen.height() * 0.9 {
                continue;
            }
            if !open.contains(&layer) {
                continue;
            }
            let entry = match self.layers.get(&layer) {
                Some(p) if p.pass + 1 >= pass => Popped { pass, rect, ..*p },
                _ => {
                    // Une fenêtre qui en remplace une autre au même endroit (identifiant
                    // recalculé) ne rejoue pas son entrée.
                    let replaces = gone.iter().any(|g| g.rect.min.distance(rect.min) < 6.0 && (g.rect.size() - rect.size()).length() < 24.0);
                    let large = rect.width() > screen.width() * 0.45 || rect.height() > screen.height() * 0.6;
                    let anchor = if large { rect.center() } else { pointer.map_or(rect.center_top(), |p| rect.clamp(p)) };
                    opened.push(rect);
                    Popped { start: if replaces { now - 10.0 } else { now }, pass, rect, anchor }
                }
            };
            self.layers.insert(layer, entry);
            if !enabled() {
                continue;
            }
            let t = ((now - entry.start) as f32 / POP_DUR).clamp(0.0, 1.0);
            if t < 1.0 {
                let e = firm(t);
                let large = rect.width() > screen.width() * 0.45 || rect.height() > screen.height() * 0.6;
                let (from, shift) = if large { (0.98, vec2(0.0, 8.0)) } else { (0.94, Vec2::ZERO) };
                let transform = offset(shift * (1.0 - e)) * scale_about(entry.anchor, lerp(from, 1.0, e));
                ctx.graphics_mut(|g| {
                    let list = g.entry(layer);
                    // Le voile d'une fenêtre modale est la première forme de son calque : il
                    // reste en place, sinon les bords de l'écran se découvriraient.
                    let skip = list.all_entries().take_while(|c| covers(&c.shape, screen)).count();
                    let end = list.next_idx();
                    list.transform_after_rounding_range(ShapeIdx(skip), end, transform);
                });
                ctx.request_repaint();
            }
            // Les infobulles s'effacent d'un coup : d'un bouton à l'autre, l'ancienne
            // traînerait sous la nouvelle.
            if layer.order == Order::Foreground {
                let shapes = ctx.graphics(|g| g.get(layer).filter(|l| l.next_idx().0 <= POP_OUT_MAX_SHAPES).map(|l| l.all_entries().cloned().collect::<Vec<_>>()));
                match shapes {
                    Some(s) => self.last.insert(layer, s),
                    None => self.last.remove(&layer),
                };
            }
        }
        self.close(&ctx, pass, now, &opened);
        // Calques disparus depuis longtemps : oubliés.
        self.layers.retain(|_, p| p.pass + 120 >= pass);
        let n = self.leaving.len();
        ctx.data_mut(|d| d.insert_temp(leaving_key(), n));
    }
}

impl Popups {
    /// Rejoue les dernières formes des fenêtres qui viennent de se fermer, en fondu.
    fn close(&mut self, ctx: &Context, pass: u64, now: f64, opened: &[Rect]) {
        let closed: Vec<LayerId> = self.last.keys().filter(|l| self.layers.get(l).is_none_or(|p| p.pass != pass)).copied().collect();
        for layer in closed {
            let shapes = self.last.remove(&layer).unwrap_or_default();
            let Some(p) = self.layers.get(&layer) else { continue };
            // Remplacée par une fenêtre qui la recouvre : celle-ci prend le relais.
            let replaced = opened.iter().any(|r| r.expand(4.0).contains(p.rect.center()));
            if enabled() && !replaced && p.pass + 1 == pass {
                let textures = KeptTextures::of(ctx, &shapes);
                self.leaving.push(Leaving { order: layer.order, start: now, anchor: p.anchor, shapes, _textures: textures });
            }
        }
        if !enabled() {
            self.leaving.clear();
        }
        self.leaving.retain(|l| ((now - l.start) as f32) < POP_OUT);
        let screen = ctx.content_rect();
        for (i, l) in self.leaving.iter().enumerate() {
            let t = ((now - l.start) as f32 / POP_OUT).clamp(0.0, 1.0);
            let layer = LayerId::new(l.order, Id::unique(("hector-motion-leaving", i)));
            let mut painter = ctx.layer_painter(layer);
            painter.multiply_opacity((1.0 - ease::out_cubic(t)).max(0.002));
            let transform = scale_about(l.anchor, lerp(1.0, 0.97, t));
            for c in &l.shapes {
                if matches!(c.shape, Shape::Callback(_)) {
                    continue;
                }
                let idx = painter.with_clip_rect(c.clip_rect).add(c.shape.clone());
                let after = if covers(&c.shape, screen) { c.transform_after_tessellation } else { transform * c.transform_after_tessellation };
                ctx.graphics_mut(|g| g.entry(layer).mutate_shape(idx, |s| s.transform_after_tessellation = after));
            }
            ctx.request_repaint();
        }
    }
}

fn leaving_key() -> Id {
    Id::unique("hector-motion-leaving")
}

/// Fenêtres surgissantes en train de s'effacer à la dernière image (tests).
pub fn leaving_count(ctx: &Context) -> usize {
    ctx.data(|d| d.get_temp(leaving_key())).unwrap_or(0)
}

// ---------------------------------------------------------------------------
// Onde d'appui

/// Onde d'un appui sur un élément cliquable.
#[derive(Clone, Copy, Debug)]
struct Ripple {
    id: Id,
    /// Point d'appui, relatif au coin de l'élément (l'onde suit l'élément qui défile).
    origin: Vec2,
    start: f64,
    released: Option<f64>,
}

/// Greffon : chaque appui sur un élément cliquable (bouton, ligne d'une liste, onglet,
/// en-tête d'un bloc, puce…) fait naître une onde douce depuis le point d'appui, qui
/// remplit l'élément puis s'efface au relâchement ; un élément activé au clavier l'a
/// depuis son centre. Commun à toute l'application : un élément dessiné à la main n'a
/// rien à faire pour l'avoir. Seul un voile translucide s'ajoute par-dessus l'élément ;
/// rien ne bouge. Exclus : zones de texte et éléments qu'on fait glisser (sélection,
/// défilement), zones trop grandes (voiles, panneaux).
#[derive(Default)]
struct Ripples {
    list: Vec<Ripple>,
}

/// Durée de l'expansion, puis de l'effacement après le relâchement (secondes).
const RIPPLE_GROW: f32 = 0.26;
const RIPPLE_FADE: f32 = 0.22;
/// Un relâchement trop rapide laisse l'onde grandir un peu avant de s'effacer.
const RIPPLE_MIN_HOLD: f32 = 0.08;
/// Opacité du voile au plus fort (couleur du texte : il assombrit en clair, éclaircit en
/// sombre).
const RIPPLE_ALPHA: f32 = 0.09;

/// L'élément reçoit-il une onde ? Cliquable sans glisser, actif, de taille raisonnable.
fn ripple_target(ctx: &Context, id: Id, screen: Rect) -> Option<Response> {
    let r = ctx.read_response(id)?;
    let rect = r.interact_rect;
    let ok = r.enabled()
        && r.sense.senses_click()
        && !r.sense.senses_drag()
        && rect.is_positive()
        && rect.height() <= 160.0
        && rect.area() <= screen.area() * 0.2;
    ok.then_some(r)
}

/// Rayon d'angle de l'onde : celui des boutons du thème, ou une pastille ronde pour un
/// élément plus bas.
fn ripple_radius(rect: Rect) -> f32 {
    (rect.height() / 2.0).min(crate::theme::RADIUS_SM as f32)
}

impl Plugin for Ripples {
    fn debug_name(&self) -> &'static str {
        "hector-motion-ripples"
    }

    fn on_end_pass(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        if !enabled() {
            self.list.clear();
            ctx.data_mut(|d| d.insert_temp(ripples_key(), 0usize));
            return;
        }
        let now = now(&ctx);
        let screen = ctx.content_rect();
        let (pressed, released, pos) = ctx.input(|i| (i.pointer.primary_pressed(), i.pointer.primary_released(), i.pointer.interact_pos()));
        let (hovered, clicked) = ctx.interaction_snapshot(|s| (s.hovered.iter().copied().collect::<Vec<Id>>(), s.clicked));
        if pressed && let Some(p) = pos {
            // Le plus petit élément cliquable sous le pointeur (le plus précis).
            let target = hovered.iter().filter_map(|&id| ripple_target(&ctx, id, screen)).filter(|r| r.interact_rect.contains(p)).min_by(|a, b| a.interact_rect.area().total_cmp(&b.interact_rect.area()));
            if let Some(r) = target {
                self.list.retain(|x| x.id != r.id);
                self.list.push(Ripple { id: r.id, origin: p - r.interact_rect.min, start: now, released: None });
            }
        }
        // Activé sans appui du pointeur (clavier, lecteur d'écran) : onde depuis le centre.
        if let Some(id) = clicked
            && !released
            && !self.list.iter().any(|x| x.id == id && now - x.start < 1.0)
            && let Some(r) = ripple_target(&ctx, id, screen)
        {
            self.list.push(Ripple { id, origin: r.interact_rect.size() / 2.0, start: now, released: Some(now) });
        }
        if released {
            for x in self.list.iter_mut().filter(|x| x.released.is_none()) {
                x.released = Some(now);
            }
        }
        let mut alive = false;
        self.list.retain(|x| {
            let Some(r) = ctx.read_response(x.id) else { return false };
            let rect = r.interact_rect;
            if !rect.is_positive() {
                return false;
            }
            let grow = ((now - x.start) as f32 / RIPPLE_GROW).clamp(0.0, 1.0);
            let fade = match x.released {
                Some(at) => {
                    let from = at.max(x.start + RIPPLE_MIN_HOLD as f64);
                    ((now - from) as f32 / RIPPLE_FADE).clamp(0.0, 1.0)
                }
                None => 0.0,
            };
            if fade >= 1.0 {
                return false;
            }
            alive = true;
            // Rectangle arrondi qui grandit depuis le point d'appui jusqu'à l'élément entier.
            let e = ease::out_cubic(grow);
            let o = rect.min + x.origin;
            let wash = Rect::from_min_max(o + (rect.min - o) * e, o + (rect.max - o) * e);
            let radius = lerp(rect.height().min(rect.width()) * 0.5, ripple_radius(rect), e).min(wash.height() / 2.0).min(wash.width() / 2.0);
            let alpha = RIPPLE_ALPHA * (0.55 + 0.45 * e) * (1.0 - ease::out_cubic(fade));
            let color = crate::theme::TEXT.gamma_multiply(alpha);
            ctx.layer_painter(r.layer_id).with_clip_rect(rect).rect_filled(wash, radius, color);
            true
        });
        if alive {
            ctx.request_repaint();
        }
        let n = self.list.len();
        ctx.data_mut(|d| d.insert_temp(ripples_key(), n));
    }
}

fn ripples_key() -> Id {
    Id::unique("hector-motion-ripples")
}

/// Ondes d'appui visibles à la dernière image (tests).
pub fn ripple_count(ctx: &Context) -> usize {
    ctx.data(|d| d.get_temp(ripples_key())).unwrap_or(0)
}

/// Installe l'éclosion des fenêtres surgissantes et l'onde des appuis (une seule fois
/// par contexte).
pub fn install(ctx: &Context) {
    let key = Id::unique("hector-motion-installed");
    if ctx.data(|d| d.get_temp::<bool>(key)).unwrap_or(false) {
        return;
    }
    ctx.data_mut(|d| d.insert_temp(key, true));
    ctx.add_plugin(Popups::default());
    ctx.add_plugin(Ripples::default());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_closing_window_keeps_its_images() {
        let ctx = Context::default();
        let image = egui::ColorImage::filled([2, 2], Color32::WHITE);
        let handle = ctx.load_texture("icône", image, egui::TextureOptions::LINEAR);
        let id = handle.id();
        let mut mesh = egui::Mesh::with_texture(id);
        mesh.add_rect_with_uv(Rect::from_min_size(Pos2::ZERO, vec2(8.0, 8.0)), Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)), Color32::WHITE);
        let clip = |shape| ClippedShape { clip_rect: Rect::EVERYTHING, shape, transform_after_tessellation: TSTransform::IDENTITY };
        let shapes = [clip(Shape::Vec(vec![Shape::mesh(mesh)])), clip(Shape::rect_filled(Rect::NOTHING, 0.0, Color32::WHITE))];
        let alive = || ctx.tex_manager().read().meta(id).is_some();
        let kept = KeptTextures::of(&ctx, &shapes);
        assert_eq!(kept.ids, [id]);
        drop(handle);
        assert!(alive(), "l'icône reste tant que la fenêtre s'efface");
        drop(kept);
        assert!(!alive(), "puis sa texture est libérée");
        assert!(KeptTextures::of(&ctx, &shapes).ids.is_empty(), "une texture déjà libérée est ignorée");
    }

    #[test]
    fn curves_start_at_zero_and_end_at_one() {
        let curves: [(&str, fn(f32) -> f32); 7] = [
            ("out_cubic", ease::out_cubic),
            ("in_cubic", ease::in_cubic),
            ("in_out_cubic", ease::in_out_cubic),
            ("out_quint", ease::out_quint),
            ("out_expo", ease::out_expo),
            ("emphasized", ease::emphasized),
            ("standard", ease::standard),
        ];
        for (name, f) in curves {
            assert!(f(0.0).abs() < 1e-3, "{name}(0) = {}", f(0.0));
            assert!((f(1.0) - 1.0).abs() < 1e-3, "{name}(1) = {}", f(1.0));
            assert!(f(0.5) > 0.0 && f(0.5) < 1.0, "{name}(0,5)");
        }
        assert!((ease::out_back(1.0, 1.5) - 1.0).abs() < 1e-4);
        assert!(ease::out_back(0.0, 1.5).abs() < 1e-4);
    }

    #[test]
    fn spring_overshoots_a_little_then_settles() {
        assert_eq!(ease::spring(0.0, 0.7), 0.0);
        assert_eq!(ease::spring(1.0, 0.7), 1.0);
        let peak = (1..100).map(|i| ease::spring(i as f32 / 100.0, 0.7)).fold(0.0f32, f32::max);
        assert!(peak > 1.0 && peak < 1.1, "rebond de 0 à 10 % : {peak}");
        let calm = (1..100).map(|i| ease::spring(i as f32 / 100.0, 0.99)).fold(0.0f32, f32::max);
        assert!(calm < 1.01, "presque sans rebond : {calm}");
        assert!((ease::spring(0.99, 0.7) - 1.0).abs() < 0.01, "posé avant la fin");
    }

    #[test]
    fn the_common_spring_is_firm() {
        let peak = (1..100).map(|i| firm(i as f32 / 100.0)).fold(0.0f32, f32::max);
        assert!(peak > 1.0 && peak < 1.02, "dépassement de 2 % au plus : {peak}");
        // Presque arrivé à la moitié du temps : le reste n'est qu'une mise en place.
        assert!(firm(0.5) > 0.9, "{}", firm(0.5));
        assert!(FAST < BASE && BASE < ENTER && ENTER < 0.4);
    }

    #[test]
    fn cubic_bezier_matches_css_reference_points() {
        // cubic-bezier(0.25, 0.1, 0.25, 1) (« ease ») vaut ≈ 0,8024 à 0,5.
        let v = ease::cubic_bezier(0.25, 0.1, 0.25, 1.0, 0.5);
        assert!((v - 0.8024).abs() < 0.002, "{v}");
        // Diagonale : linéaire.
        let l = ease::cubic_bezier(0.0, 0.0, 1.0, 1.0, 0.3);
        assert!((l - 0.3).abs() < 0.002, "{l}");
    }

    #[test]
    fn scaling_keeps_the_anchor_in_place() {
        let a = pos2(120.0, 80.0);
        let t = scale_about(a, 0.9);
        assert!((t * a - a).length() < 1e-4);
        assert!(((t * pos2(220.0, 80.0)).x - 210.0).abs() < 1e-4);
    }

    #[test]
    fn first_batch_cascades_then_new_items_enter_alone() {
        let mut a = Arrivals::default();
        a.begin(1);
        let x = a.get("a", 10.0, false);
        let y = a.get("b", 10.1, false);
        assert!(x.initial && y.initial && x.start == y.start, "premier affichage");
        let z = a.get("c", 12.0, false);
        assert!(!z.initial && z.start == 12.0, "nouveau message");
        let live = {
            let mut b = Arrivals::default();
            b.begin(2);
            b.get("m", 5.0, true)
        };
        assert!(!live.initial, "message envoyé : entrée seule");
        assert_eq!(a.get("a", 20.0, false).start, 10.0, "déjà connu");
        a.begin(3);
        assert!(a.get("a", 30.0, false).initial, "autre liste : tout recommence");
    }

    #[test]
    fn preference_round_trips() {
        for p in [MotionPref::System, MotionPref::Full, MotionPref::Reduced] {
            assert_eq!(MotionPref::from_pref(Some(p.as_pref())), p);
        }
        assert_eq!(MotionPref::from_pref(None), MotionPref::System);
    }
}
