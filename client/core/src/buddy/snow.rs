//! La neige de l'application, l'hiver : de petites chutes derrière les messages, et le dépôt
//! qu'elles laissent sur la saisie, où la créature joue.
//!
//! - **Le ciel** ([`fall`]) : une averse d'un peu plus d'une minute, puis une longue accalmie.
//!   Rien n'est demandé entre deux averses, et aucune ne commence sans l'utilisateur : le GPU
//!   est partagé avec les modèles.
//! - **Le dépôt** ([`ground`], [`cover`]) : une hauteur tous les [`STEP`] points le long du bord
//!   de la saisie, la même au Chat et dans Hector Code. Il reçoit les flocons qui le touchent,
//!   s'affaisse quand la pente est trop raide, et fond lentement. Immobile, il ne demande
//!   aucune image.
//! - **Les boules** ([`ball`]) : prises à la souris ou lancées par la créature, avec une petite
//!   physique ; la poudreuse retombe et regarnit la couche.
//! - Les distances se comptent depuis le bout droit du bord, comme la place de la créature.
//! - **« Réduire les animations »** : une fine couche posée, rien ne tombe ni ne vole.

mod ball;

use std::f32::consts::TAU;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use egui::epaint::ClippedShape;
use egui::plugin::Plugin;
use egui::{Color32, Context, CursorIcon, Id, Pos2, Rect, Role, Sense, Ui, Vec2, WidgetInfo, pos2, vec2};

use super::draw::{self, Ink};
use super::season::snowy;
use crate::motion;
use crate::theme::*;

pub use ball::LABEL as BALL_LABEL;
pub(super) use ball::{Hit, take_hit, toss};

// ---------------------------------------------------------------------------
// Préférence

/// Préférence locale « Chutes de neige » (vrai par défaut).
pub const PREF_KEY: &str = "snow";

static ON: AtomicBool = AtomicBool::new(true);

/// Applique la préférence (réglages, démarrage).
pub fn set_on(ctx: &Context, on: bool) {
    ON.store(on, Ordering::Relaxed);
    ctx.request_repaint();
}

/// La neige est-elle demandée ?
pub fn on() -> bool {
    ON.load(Ordering::Relaxed)
}

/// Est-ce la saison ?
fn winter() -> bool {
    on() && snowy(super::shown())
}

/// Libellé du dépôt (lecteurs d'écran, tests).
pub const LABEL: &str = "Neige sur la saisie";

// ---------------------------------------------------------------------------
// Réglages

/// Durée d'une averse (secondes), et son arrivée et son départ en douceur.
const SHOWER: f32 = 110.0;
const EASE_IN: f32 = 8.0;
/// Première averse après l'ouverture, puis accalmies.
const FIRST: f64 = 4.0;
const CALM: (f64, f64) = (100.0, 200.0);
/// Une averse ne commence que si l'utilisateur était là il y a moins de ce temps.
const PRESENT: f64 = 180.0;
/// Flocons par seconde et par point de large, au plus fort.
const RATE: f32 = 0.0042;
const MOST_FLAKES: usize = 120;
/// Rayon des flocons les plus lointains, et ce qu'y ajoutent les plus proches.
const SMALL: f32 = 1.3;
const BIG: f32 = 2.2;

/// Écart entre deux hauteurs du dépôt.
const STEP: f32 = 3.0;
/// Hauteur la plus grande, et celle qui reste quand la créature n'a pas sa place réservée.
const DEEP: f32 = 13.0;
const SHALLOW: f32 = 5.0;
/// Couche déjà là à l'ouverture : il a neigé avant.
const FIRST_LAYER: f32 = 3.0;
/// Pente au-delà de laquelle la neige glisse (d'une hauteur à la suivante).
const SLOPE: f32 = 1.3;
/// Il faut ce temps pour qu'il fonde aux deux tiers.
const MELT: f64 = 5400.0;
/// Vie d'un bonhomme de neige, et combien tiennent sur la saisie.
const MAN_LIFE: f64 = 600.0;
const CROWD: usize = 4;

const GRAVITY: f32 = 260.0;
const MOST_GRAINS: usize = 90;
const FRAME: Duration = Duration::from_millis(16);

// ---------------------------------------------------------------------------
// État

struct Flake {
    at: Pos2,
    /// Vitesse de chute, balancement (phase), rayon.
    speed: f32,
    sway: f32,
    r: f32,
}

/// Un grain de poudreuse.
struct Grain {
    at: Pos2,
    speed: Vec2,
    born: f64,
    life: f32,
    r: f32,
}

/// Un bonhomme de neige : sa place, son avancement (0 à 1), l'heure de sa dernière boule.
#[derive(Clone, Copy, Debug)]
struct Man {
    x: f32,
    built: f32,
    at: f64,
    /// Sa taille suit celle de sa boule du bas.
    size: f32,
}

#[derive(Default)]
struct Snow {
    // Le ciel.
    flakes: Vec<Flake>,
    shower: Option<f32>,
    next: Option<f64>,
    fell_at: f64,
    acted_at: f64,
    debt: f32,
    /// Flocons tombés : chacun part loin du précédent.
    count: u32,
    // Le dépôt.
    drift: Drift,
    /// La première couche est posée.
    settled: bool,
    /// Bord de la saisie, et image où il a été dessiné.
    ledge: Option<(Rect, u64)>,
    grains: Vec<Grain>,
    balls: Vec<ball::Ball>,
    /// Poignée que tient l'utilisateur.
    hand: Option<ball::Hand>,
    /// Boule qui roule sous le pointeur ; chemin qu'il a fait dans la neige sans en trouver.
    rolled: Option<u32>,
    way: f32,
    /// Heure du dernier pas de la physique.
    stepped_at: f64,
    men: Vec<Man>,
    /// Bosse de la créature qui creuse, ou tas qui la recouvre : distance, hauteur,
    /// demi-largeur.
    bulge: Option<(f32, f32, f32)>,
    // La créature.
    /// Sa taille. Elle compte ses distances à cette taille, la neige en points.
    size: f32,
    /// Sa place et le haut de sa tête, si elle est sur ce bord à cette image.
    buddy: Option<(f32, f32)>,
    /// Neige sur son bonnet (0 à 1).
    cap: f32,
    /// Une boule vient de la toucher.
    hit: Option<ball::Hit>,
    /// Le bonhomme vient de tomber, sous un clic ou une boule.
    felled: bool,
    seed: u32,
}

impl Plugin for Snow {
    fn debug_name(&self) -> &'static str {
        "hector-snow"
    }
}

fn with<R>(ctx: &Context, f: impl FnOnce(&mut Snow) -> R) -> R {
    let snow = ctx.plugin_or_default::<Snow>();
    let mut snow = snow.lock();
    f(&mut snow)
}

/// Hauteur la plus grande qu'on dessine.
fn most(roomy: bool) -> f32 {
    if roomy { DEEP } else { SHALLOW }
}

/// Relief doux et fixe, de 0 à 1.
fn rough(x: f32) -> f32 {
    0.5 + 0.24 * (x * 0.047 + 1.3).sin() + 0.16 * (x * 0.113 + 0.4).sin() + 0.1 * (x * 0.29).sin()
}

// ---------------------------------------------------------------------------
// Dépôt : une hauteur par colonne

#[derive(Default)]
struct Drift {
    /// Hauteurs, depuis le bout droit.
    h: Vec<f32>,
    width: f32,
    seen_at: f64,
    /// De la neige glisse encore.
    loose: bool,
}

impl Drift {
    /// Suit la largeur du bord ; ce qui s'ajoute à gauche prend la hauteur moyenne.
    fn fit(&mut self, width: f32) {
        let n = (width / STEP) as usize + 1;
        if self.h.len() != n {
            let mean = if self.h.is_empty() { 0.0 } else { self.h.iter().sum::<f32>() / self.h.len() as f32 };
            self.h.resize(n, mean);
        }
        self.width = width;
    }

    /// Les bouts s'amincissent, sur les coins arrondis de la carte.
    fn taper(&self, x: f32) -> f32 {
        let end = x.min(self.width - x);
        let t = ((end - 3.0) / 18.0).clamp(0.0, 1.0);
        t * t * (3.0 - 2.0 * t)
    }

    /// Hauteur à la distance `x`.
    fn depth(&self, x: f32) -> f32 {
        let i = x / STEP;
        if self.h.is_empty() || i < 0.0 {
            return 0.0;
        }
        let k = (i as usize).min(self.h.len() - 1);
        let next = (k + 1).min(self.h.len() - 1);
        motion::lerp(self.h[k], self.h[next], i.fract()) * self.taper(x)
    }

    /// Hauteur moyenne à `reach` de `x`.
    fn mean(&self, x: f32, reach: f32) -> f32 {
        let n = 12;
        (0..=n).map(|i| self.depth(x - reach + 2.0 * reach * i as f32 / n as f32)).sum::<f32>() / (n + 1) as f32
    }

    /// Colonnes à moins de `reach` de `x`, avec leur écart.
    fn near(&mut self, x: f32, reach: f32) -> impl Iterator<Item = (f32, &mut f32)> {
        let from = ((x - reach) / STEP).ceil().max(0.0) as usize;
        let to = (((x + reach) / STEP) as usize + 1).min(self.h.len());
        let from = from.min(to);
        self.h[from..to].iter_mut().enumerate().map(move |(i, h)| ((from + i) as f32 * STEP - x, h))
    }

    /// Pose un petit tas.
    fn add(&mut self, x: f32, height: f32, spread: f32) {
        for (dx, h) in self.near(x, spread * 2.5) {
            *h = (*h + height * (1.0 - *h / DEEP).max(0.0) * (-(dx / spread).powi(2) / 2.0).exp()).min(DEEP);
        }
        self.loose = true;
    }

    /// Tasse à `floor` au plus sur `half` de chaque côté ; rend ce qui a été ôté.
    fn press(&mut self, x: f32, half: f32, floor: f32) -> f32 {
        let mut gone = 0.0;
        for (dx, h) in self.near(x, half + DEEP * STEP) {
            let most = floor + (dx.abs() - half).max(0.0) * SLOPE / STEP * 0.8;
            if *h > most {
                gone += (*h - most) * STEP;
                *h = most;
            }
        }
        gone
    }

    /// Fait glisser les pentes trop raides, un peu à chaque image.
    fn relax(&mut self) {
        let mut moved = false;
        for _ in 0..3 {
            for i in 1..self.h.len() {
                let d = self.h[i] - self.h[i - 1];
                let over = d.abs() - SLOPE;
                if over > 0.02 {
                    let m = over * 0.25 * d.signum();
                    self.h[i] -= m;
                    self.h[i - 1] += m;
                    moved = true;
                }
            }
        }
        self.loose = moved;
    }

    fn melt(&mut self, now: f64) {
        let dt = (now - self.seen_at).max(0.0);
        self.seen_at = now;
        // Par petites touches : la fonte ne se voit pas d'une image à l'autre.
        let keep = (-dt / MELT).exp() as f32;
        let mut most = 0.0f32;
        for h in &mut self.h {
            *h *= keep;
            most = most.max(*h);
        }
        if most < 0.25 {
            self.h.fill(0.0);
        }
    }

    fn empty(&self) -> bool {
        self.h.iter().all(|h| *h <= 0.0)
    }
}

// ---------------------------------------------------------------------------
// Ciel

/// Fait tomber la neige sur le fond d'un écran. À appeler juste après l'avoir peint, avant le
/// reste : elle passe derrière les messages.
pub fn fall(ui: &Ui) {
    let ctx = ui.ctx();
    let (now, acted, front) = ctx.input(|i| (i.time, !i.events.is_empty(), i.focused));
    let area = ui.max_rect();
    let pass = ctx.cumulative_pass_nr();
    let (flakes, wake) = with(ctx, |s| {
        if acted {
            s.acted_at = now;
        }
        if !winter() || !motion::enabled() {
            s.flakes.clear();
            s.shower = None;
            return (Vec::new(), false);
        }
        s.snowfall(area, now, pass, front);
        let shown = s.flakes.iter().map(|f| (f.at, f.r, f.sway)).collect::<Vec<_>>();
        (shown, front && s.shower.is_some() || !s.flakes.is_empty())
    });
    let painter = ui.painter().with_clip_rect(area);
    let ink = Ink::new(&painter, Pos2::ZERO, 1.0);
    for (at, r, turn) in flakes {
        // Les plus gros sont les plus proches, donc les plus nets.
        let near = ((r - SMALL) / BIG).clamp(0.0, 1.0);
        let color = BUDDY_FLAKE.gamma_multiply(motion::lerp(0.5, 0.85, near));
        if r < 1.9 {
            ink.dot(at, r * 0.8, color);
        } else {
            draw::flake(&ink, at, r, turn * 0.5, color);
        }
    }
    if wake {
        motion::ambient(ctx);
    }
}

/// Lance une averse tout de suite (tests).
pub fn start(ctx: &Context) {
    with(ctx, |s| s.shower = Some(0.0));
}

/// Pose une couche de cette hauteur (tests).
pub fn pile(ctx: &Context, height: f32) {
    with(ctx, |s| s.lay(height));
}

/// Neige-t-il en ce moment ? (tests)
pub fn falling(ctx: &Context) -> bool {
    with(ctx, |s| !s.flakes.is_empty())
}

/// Neige sur son bonnet, de 0 à 1 (tests).
pub fn hat(ctx: &Context) -> f32 {
    with(ctx, |s| s.cap)
}

/// Bonshommes de neige : place depuis le bout droit de la saisie, avancement (tests).
pub fn snowmen(ctx: &Context) -> Vec<(f32, f32)> {
    with(ctx, |s| s.men.iter().map(|m| (m.x, m.built)).collect())
}

/// Boules posées sur la saisie : place sur l'écran, rayon (tests).
pub fn balls(ctx: &Context) -> Vec<(Pos2, f32)> {
    with(ctx, |s| s.balls.iter().filter(|b| b.resting()).map(|b| (b.at, b.r)).collect())
}

/// Hauteur du tas qui la recouvre, ou de la bosse du tunnel (tests).
pub fn heap(ctx: &Context) -> f32 {
    with(ctx, |s| s.bulge.map_or(0.0, |b| b.1))
}

/// Hauteur moyenne du dépôt (tests).
pub fn mean(ctx: &Context) -> f32 {
    with(ctx, |s| s.drift.h.iter().sum::<f32>() / s.drift.h.len().max(1) as f32)
}

impl Snow {
    /// Hasard reproductible, entre 0 et 1.
    fn chance(&mut self) -> f32 {
        let mut s = self.seed.max(0x51ed_270b);
        s ^= s << 13;
        s ^= s >> 17;
        s ^= s << 5;
        self.seed = s;
        (s >> 8) as f32 / (1u32 << 24) as f32
    }

    fn lay(&mut self, height: f32) {
        for (i, h) in self.drift.h.iter_mut().enumerate() {
            *h = (height * (0.55 + 0.9 * rough(i as f32 * STEP))).min(DEEP);
        }
    }

    /// `front` : la fenêtre est au premier plan ; derrière une autre, l'averse attend.
    fn snowfall(&mut self, area: Rect, now: f64, pass: u64, front: bool) {
        let dt = (now - self.fell_at).clamp(0.0, 0.1) as f32;
        self.fell_at = now;
        let next = *self.next.get_or_insert(now + FIRST);
        if front && self.shower.is_none() && now >= next && now - self.acted_at < PRESENT {
            self.shower = Some(0.0);
        }
        if let Some(t) = self.shower.as_mut().filter(|_| front) {
            *t += dt;
            let t = *t;
            let force = (t / EASE_IN).min((SHOWER - t) / EASE_IN).clamp(0.0, 1.0);
            self.debt += RATE * area.width() * force * dt;
            if t >= SHOWER {
                self.shower = None;
                self.next = Some(now + CALM.0 + (CALM.1 - CALM.0) * self.chance() as f64);
            }
        }
        while self.debt >= 1.0 {
            self.debt -= 1.0;
            if self.flakes.len() < MOST_FLAKES {
                let near = self.chance().powf(1.5);
                // Suite du nombre d'or : la couche se dépose partout, sans trous ni paquets.
                self.count = self.count.wrapping_add(1);
                let along = (self.count as f64 * 0.618_033_988_75 + 0.06 * self.chance() as f64).fract() as f32;
                let at = pos2(motion::lerp(area.left(), area.right(), along), area.top() - 4.0);
                let (speed, sway) = (34.0 + 30.0 * near + 8.0 * self.chance(), TAU * self.chance());
                self.flakes.push(Flake { at, speed, sway, r: SMALL + BIG * near });
            }
        }

        // Une brise qui tourne lentement.
        let wind = 7.0 * (now * 0.23).sin() as f32;
        let ledge = self.ledge.filter(|l| l.1 + 2 >= pass).map(|l| l.0);
        let buddy = self.buddy;
        let mut landed = Vec::new();
        self.flakes.retain_mut(|f| {
            f.sway += dt * 1.6;
            let before = f.at.y;
            f.at += vec2(wind + 9.0 * f.sway.sin(), f.speed) * dt;
            if let Some(edge) = ledge
                && before <= edge.top()
                && (edge.left()..=edge.right()).contains(&f.at.x)
            {
                let x = edge.right() - f.at.x;
                if let Some((bx, top)) = buddy
                    && (x - bx).abs() < 8.5 * self.size
                    && f.at.y >= top
                {
                    landed.push(None);
                    return false;
                }
                if f.at.y >= edge.top() - self.drift.depth(x) {
                    landed.push(Some((x, f.r)));
                    return false;
                }
            }
            f.at.y < area.bottom() + 4.0
        });
        for l in landed {
            match l {
                // Elle ne monte pas sur un bonhomme : il resterait enfoui.
                Some((x, _)) if self.man_at(x, 9.0).is_some() => {}
                Some((x, r)) => self.drift.add(x, 0.5 + 0.32 * r, 10.0),
                None => self.cap = (self.cap + 0.16).min(1.0),
            }
        }
    }

    /// Point du bord à la distance `x`, à la surface de la neige.
    fn surface(&self, x: f32) -> Option<Pos2> {
        let (edge, _) = self.ledge?;
        Some(pos2(edge.right() - x, edge.top() - self.drift.depth(x)))
    }

    /// Une gerbe de `n` grains partie de `from`, poussée du côté `dir` (écran).
    fn burst(&mut self, from: Pos2, n: usize, force: f32, dir: f32, now: f64) {
        if !motion::enabled() {
            return;
        }
        for _ in 0..n {
            if self.grains.len() >= MOST_GRAINS {
                self.grains.remove(0);
            }
            let (a, b, c) = (self.chance() * 2.0 - 1.0, self.chance(), self.chance());
            let speed = vec2(dir * 46.0 + a * 40.0, -(34.0 + 66.0 * b)) * force;
            self.grains.push(Grain { at: from + vec2(a * 5.0, -b), speed, born: now, life: 0.6 + 0.5 * c, r: 0.9 + 0.9 * c });
        }
    }

    /// La poudreuse vole, puis retombe dans la couche.
    fn powder(&mut self, edge: Rect, dt: f32, now: f64) {
        let drift = &mut self.drift;
        self.grains.retain_mut(|g| {
            g.at += g.speed * dt + vec2(0.0, 0.5 * GRAVITY * dt * dt);
            g.speed.y += GRAVITY * dt;
            let x = edge.right() - g.at.x;
            if g.speed.y > 0.0 && g.at.y >= edge.top() - drift.depth(x) && edge.x_range().contains(g.at.x) {
                drift.add(x, 0.2 * g.r, 4.0);
                return false;
            }
            ((now - g.born) as f32) < g.life
        });
    }

    /// Rang du bonhomme à moins de `reach` de `x`.
    fn man_at(&self, x: f32, reach: f32) -> Option<usize> {
        self.men.iter().position(|m| (m.x - x).abs() < reach)
    }

    /// Un nouveau bonhomme ; de trop, il remplace le plus ancien.
    fn stand(&mut self, x: f32, built: f32, size: f32, now: f64) {
        if self.men.len() >= CROWD {
            self.men.remove(0);
        }
        self.men.push(Man { x, built, at: now, size });
    }

    /// Fait tomber celui qui se tient à `x`.
    fn fell_man(&mut self, x: f32, now: f64) {
        let Some(i) = self.man_at(x, 0.5) else { return };
        let m = self.men.remove(i);
        if let Some(at) = self.surface(m.x) {
            self.burst(at - vec2(0.0, 7.0 * m.size), (26.0 * m.size) as usize, 1.1, 0.0, now);
            self.drift.add(m.x, 2.4 * m.built * m.size, 8.0 * m.size);
        }
    }
}

// ---------------------------------------------------------------------------
// Dépôt sur une saisie

/// Prépare le dépôt sur le bord d'une saisie et prend les gestes de la souris : à appeler avant
/// la créature, qui passe devant. `roomy` : sa place est réservée au-dessus de la saisie ;
/// `size` : sa taille.
pub(super) fn ground(ui: &Ui, id: Id, edge: Rect, roomy: bool, size: f32) {
    let ctx = ui.ctx();
    let now = motion::now(ctx);
    let pass = ctx.cumulative_pass_nr();
    let snowy = with(ctx, |s| {
        (s.ledge, s.size) = (Some((edge, pass)), size);
        s.bulge = None;
        s.drift.fit(edge.width());
        if !winter() {
            s.drift.h.fill(0.0);
            s.settled = false;
            s.men.clear();
            s.cap = 0.0;
            s.grains.clear();
            s.balls.clear();
            (s.hand, s.rolled) = (None, None);
            return None;
        }
        if !s.settled || !motion::enabled() && s.drift.empty() {
            s.settled = true;
            s.lay(FIRST_LAYER);
        }
        if s.shower.is_none() && motion::enabled() {
            s.drift.melt(now);
        } else {
            s.drift.seen_at = now;
        }
        s.men.retain(|m| now - m.at < MAN_LIFE);
        Some((s.drift.empty(), s.men.iter().map(|m| (m.x, m.size)).collect::<Vec<_>>()))
    });
    if let Some((bare, men)) = snowy {
        hands(ui, id, edge, roomy, bare, &men);
    }
    // Elle redira où elle est ([`field`]).
    with(ctx, |s| s.buddy = None);
}

/// Les gestes de la souris dans la neige ; `bare` : il n'y en a pas, `men` : places et
/// tailles des bonshommes.
fn hands(ui: &Ui, id: Id, edge: Rect, roomy: bool, bare: bool, men: &[(f32, f32)]) {
    let ctx = ui.ctx();
    let now = motion::now(ctx);

    // La couche : un clic en lance une boule, un glissement en prend une poignée. Ce que le
    // pointeur y roule en passant : [`ball::hold`].
    let zone = Rect::from_min_max(edge.left_top() + vec2(8.0, -most(roomy) - 1.0), edge.right_top() + vec2(-8.0, 1.0));
    let snow = (!bare).then(|| ui.interact(zone, id.with("snow"), Sense::CLICK | Sense::DRAG));
    if let Some(resp) = &snow {
        resp.widget_info(|| WidgetInfo::labeled(Role::Image, true, LABEL));
        if let Some(p) = resp.hover_pos() {
            let x = edge.right() - p.x;
            if with(ctx, |s| s.hand.is_none() && s.drift.depth(x) > 0.8) {
                ctx.set_cursor_icon(CursorIcon::Grab);
                if resp.clicked() {
                    with(ctx, |s| s.user_ball(x, now));
                }
            }
        }
    }
    // Un clic sur un bonhomme, qui dépasse de la couche, le fait tomber.
    for (i, &(x, size)) in men.iter().enumerate() {
        let foot = pos2(edge.right() - x, edge.top());
        let resp = ui.interact(Rect::from_min_max(foot - vec2(7.0, 20.0) * size, foot + vec2(7.0 * size, 1.0)), id.with(("man", i)), Sense::CLICK | Sense::DRAG);
        resp.widget_info(|| WidgetInfo::labeled(Role::Image, true, "Bonhomme de neige"));
        let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
        if resp.clicked() || resp.drag_started() {
            with(ctx, |s| {
                s.fell_man(x, now);
                s.felled = true;
            });
        }
    }
    ball::hold(ui, id, snow.as_ref(), edge);
}

impl Snow {
    /// Pousse la neige du côté `side` (1 : vers la gauche de l'écran), en ne laissant que
    /// `floor`.
    fn push(&mut self, x: f32, side: f32, half: f32, floor: f32, now: f64) {
        let gone = self.drift.press(x, half, floor);
        if gone < 1.6 {
            return;
        }
        // Un bourrelet devant, le reste s'envole.
        self.drift.add(x + side * (half + 7.0), (gone / 14.0).min(2.6), 5.0);
        if let Some(at) = self.surface(x + side * half) {
            self.burst(at, if gone > 9.0 { 2 } else { 1 }, 0.62, -side, now);
        }
    }
}

/// Dessine le dépôt par-dessus la créature, dont les pattes s'enfoncent ; `roomy` : sa place est
/// réservée. Rend les formes, à poser en dernier.
pub(super) fn cover(ui: &mut Ui, edge: Rect, roomy: bool) -> Vec<ClippedShape> {
    let ctx = ui.ctx().clone();
    let now = motion::now(&ctx);
    let mut painter = ui.painter().clone();
    painter.set_clip_rect(ctx.content_rect());
    let ink = Ink::new(&painter, Pos2::ZERO, 1.0);
    let ((), painted) = motion::record(ui, 1.0, |_| {
        let moving = with(&ctx, |s| {
            s.step(now);
            if s.drift.loose {
                s.drift.relax();
            }
            s.paint(&ink, edge, most(roomy), now);
            s.drift.loose || !s.grains.is_empty() || s.balls.iter().any(ball::Ball::moving) || s.hand.is_some() || s.bulge.is_some()
        });
        if moving {
            ctx.request_repaint_after(FRAME);
        }
    });
    painted.take(&ctx)
}

impl Snow {
    fn paint(&self, ink: &Ink<'_>, edge: Rect, most: f32, now: f64) {
        for m in &self.men {
            let age = ((now - m.at) / MAN_LIFE).clamp(0.0, 1.0) as f32;
            draw::snowman(ink, pos2(edge.right() - m.x, edge.top() - self.drift.depth(m.x).min(2.0) + 1.0), m.size * (1.0 - 0.5 * age * age * age), m.built);
        }
        self.paint_balls(ink, true, now);
        let bulge = |x: f32| self.bulge.map_or(0.0, |(at, h, half)| h * draw::mound((x - at) / half) * (0.94 + 0.12 * rough(x * 2.7)));
        // Hauteur lissée avec ses voisines.
        let height = |x: f32| {
            let h = (self.drift.depth(x - STEP) + 2.0 * self.drift.depth(x) + self.drift.depth(x + STEP)) / 4.0;
            h.min(most) + bulge(x)
        };
        // Le bord suit les coins arrondis de la carte.
        let r = RADIUS as f32;
        let base = |x: f32| {
            let end = (r - x.min(edge.width() - x)).max(0.0);
            edge.top() + r - (r * r - end * end).max(0.0).sqrt()
        };
        // Six lignes, du ciel à la carte : le contour, la neige, l'ombre de sa lèvre. Elles
        // s'effacent là où la couche est mince.
        let mut rows: [Vec<(Pos2, Color32)>; 6] = Default::default();
        for i in 0..self.drift.h.len() {
            let x = i as f32 * STEP;
            let h = height(x);
            // Le contour garde son épaisseur sur les pentes.
            let k = ((height(x + 1.0) - height(x - 1.0)) / 2.0).hypot(1.0).min(2.5);
            let (y, left) = (base(x), edge.right() - x);
            // La lèvre déborde un peu sur la carte.
            let lip = (h * 0.45).min(2.4) * (0.45 + 0.8 * rough(x * 2.3));
            let (solid, line) = ((h / 1.1).min(1.0), (h / 2.4).min(1.0));
            let (snow, rim) = (BUDDY_SNOW.gamma_multiply(solid), BUDDY_SNOW_EDGE.gamma_multiply(line));
            let points = [(y - h - 0.9 * k, Color32::TRANSPARENT), (y - h - 0.1, rim), (y - h + 0.8 * k, snow), (y + lip - 0.7, snow), (y + lip + 0.1, rim), (y + lip + 1.3, Color32::TRANSPARENT)];
            for (row, (y, color)) in rows.iter_mut().zip(points) {
                row.push((pos2(left, y), color));
            }
        }
        if !self.drift.empty() || self.bulge.is_some() {
            ink.sheet(&rows);
        }

        for g in &self.grains {
            // Elle retombe dans la couche, pas sur le texte.
            if g.at.y > edge.top() + 1.0 && edge.x_range().contains(g.at.x) {
                continue;
            }
            let fade = ((1.0 - (now - g.born) as f32 / g.life) * 2.5).clamp(0.0, 1.0);
            ink.dot(g.at, g.r, BUDDY_SNOW_EDGE.gamma_multiply(fade));
            ink.dot(g.at, g.r - 0.5, BUDDY_SNOW.gamma_multiply(fade));
        }
        self.paint_balls(ink, false, now);
    }
}

// ---------------------------------------------------------------------------
// Ce que la créature en sait et en fait. Ses distances sont à sa taille : chaque fonction les
// ramène en points.

/// La neige autour d'elle, les distances à sa taille.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Field {
    /// Hauteur moyenne dans son coin.
    pub around: f32,
    pub falling: bool,
    /// Neige sur son bonnet (0 à 1).
    pub cap: f32,
    /// Bonhomme de neige, d'abord celui qui reste à finir : sa place, son avancement.
    pub man: Option<(f32, f32)>,
    /// Longueur du bord.
    pub width: f32,
}

/// Dit où elle est (sa place, le haut de sa tête, rien si elle est sous la neige) et relève la
/// neige autour d'elle.
pub(super) fn field(ctx: &Context, x: f32, top: Option<f32>) -> Field {
    with(ctx, |s| {
        let (k, x) = (s.size, x * s.size);
        s.buddy = top.map(|top| (x, top));
        Field { width: s.drift.width / k, around: s.drift.mean(x, 45.0 * k), falling: s.flakes.len() > 8, cap: s.cap, man: s.men.iter().min_by(|a, b| a.built.total_cmp(&b.built)).map(|m| (m.x / k, m.built)) }
    })
}

/// Le bonhomme vient-il de tomber, sous un clic ou une boule ?
pub(super) fn take_felled(ctx: &Context) -> bool {
    with(ctx, |s| std::mem::take(&mut s.felled))
}

/// Ses pattes tassent la neige sous elle.
pub(super) fn tread(ctx: &Context, x: f32) {
    with(ctx, |s| {
        let (k, x) = (s.size, x * s.size);
        let gone = s.drift.press(x, 8.0 * k, 2.0 * k);
        // Ce qu'elles chassent se tasse plus loin, de chaque côté : elle se fait un nid.
        if gone > 1.0 {
            for side in [-1.0, 1.0] {
                s.drift.add(x + side * 30.0 * k, gone / 50.0, 8.0);
            }
        }
    });
}

/// Elle passe en poussant la neige devant elle, sur `half` de chaque côté (`side` : 1 vers la
/// gauche de l'écran).
pub(super) fn plow(ctx: &Context, x: f32, side: f32, half: f32) {
    let now = motion::now(ctx);
    with(ctx, |s| {
        let (k, x) = (s.size, x * s.size);
        s.push(x, side, half * k, 0.9, now);
        if let Some(i) = s.man_at(x, 15.0 * k) {
            s.fell_man(s.men[i].x, now);
        }
    });
}

/// Une gerbe là où elle retombe, plonge ou donne un coup de patte ; `dir` : côté de l'écran.
pub(super) fn puff(ctx: &Context, x: f32, force: f32, dir: f32) {
    let now = motion::now(ctx);
    with(ctx, |s| {
        let (k, x) = (s.size, x * s.size);
        let deep = s.drift.depth(x);
        if deep < 0.5 {
            return;
        }
        if let Some(at) = s.surface(x) {
            let n = (4.0 + 3.0 * deep * force) as usize;
            for side in [-1.0f32, 1.0] {
                if dir == 0.0 || side == dir {
                    s.burst(at + vec2(side * 9.0 * k, 0.0), n.min(18), force, side * 0.8, now);
                }
            }
        }
        s.drift.press(x, 7.0 * k, (deep * 0.45).max(0.9));
        s.drift.loose = true;
    });
}

/// Un message part : toute la neige de la saisie tressaute.
pub(super) fn jolt(ctx: &Context) {
    let now = motion::now(ctx);
    with(ctx, |s| {
        for i in 0..16 {
            let x = (i as f32 + s.chance()) / 16.0 * s.drift.width;
            if s.drift.depth(x) > 0.7
                && let Some(at) = s.surface(x)
            {
                s.burst(at, 2, 0.6, 0.0, now);
            }
        }
    });
}

/// Une bosse au-dessus d'elle à cette image : elle creuse, ou un tas la recouvre.
pub(super) fn bulge(ctx: &Context, x: f32, height: f32, half: f32) {
    with(ctx, |s| s.bulge = Some((x * s.size, height * s.size, half * s.size)));
}

/// Le tas qui la recouvrait s'éparpille des deux côtés.
pub(super) fn scatter(ctx: &Context, x: f32) {
    let now = motion::now(ctx);
    with(ctx, |s| {
        let (k, x) = (s.size, x * s.size);
        for side in [-1.0f32, 1.0] {
            s.drift.add(x + side * 17.0 * k, 5.0, 8.0);
            if let Some(at) = s.surface(x - side * 9.0 * k) {
                s.burst(at - vec2(0.0, 9.0 * k), 18, 1.15, side, now);
            }
        }
    });
}

/// Elle se secoue : la neige de son bonnet s'envole. `at` : le bonnet.
pub(super) fn shed(ctx: &Context, at: Pos2) {
    let now = motion::now(ctx);
    with(ctx, |s| {
        let n = (4.0 + 14.0 * s.cap) as usize;
        for side in [-1.0f32, 1.0] {
            s.burst(at + vec2(side * 7.0 * s.size, 0.0), n / 2, 0.75, side, now);
        }
        s.cap = 0.0;
    });
}

/// Elle ressort d'un tas : il lui en reste sur la tête.
pub(super) fn powder(ctx: &Context) {
    with(ctx, |s| s.cap = 1.0);
}

/// Avancement du bonhomme qu'elle fait à la distance `x`.
pub(super) fn build(ctx: &Context, x: f32, built: f32) {
    let now = motion::now(ctx);
    with(ctx, |s| {
        let (k, x) = (s.size, x * s.size);
        match s.man_at(x, 5.0 * k) {
            Some(i) => (s.men[i].built, s.men[i].at) = (built, now),
            None => s.stand(x, built, k, now),
        }
        // La neige des boules vient d'autour.
        s.drift.press(x, (10.0 + 8.0 * built) * k, 2.0);
    });
}

/// Une pelletée, prise du côté `side` et jetée plus loin.
pub(super) fn dig(ctx: &Context, x: f32, side: f32) {
    let now = motion::now(ctx);
    with(ctx, |s| {
        let (k, x) = (s.size, x * s.size);
        let gone = s.drift.press(x + side * 17.0 * k, 8.0 * k, 1.2);
        s.drift.add(x + side * 58.0 * k, (gone / 22.0).min(2.0), 9.0);
        if let Some(at) = s.surface(x + side * 20.0 * k) {
            s.burst(at - vec2(0.0, 6.0 * k), 9, 0.95, -side, now);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drift(height: f32) -> Drift {
        let mut d = Drift::default();
        d.fit(600.0);
        d.h.fill(height);
        d
    }

    fn volume(d: &Drift) -> f32 {
        d.h.iter().sum()
    }

    #[test]
    fn snow_settles_without_vanishing() {
        let mut d = drift(0.0);
        d.h[80] = 7.0;
        let before = volume(&d);
        let mut turns = 0;
        d.loose = true;
        while d.loose {
            d.relax();
            turns += 1;
            assert!(turns < 400, "elle finit par se poser");
        }
        assert!((volume(&d) - before).abs() < 0.01, "ce qui glisse n'est pas perdu");
        assert!(d.h.windows(2).all(|w| (w[0] - w[1]).abs() <= SLOPE + 0.03));
    }

    #[test]
    fn it_never_piles_higher_than_the_band() {
        let mut d = drift(0.0);
        for i in 0..4000 {
            d.add((i * 37 % 600) as f32, 0.9, 9.0);
            d.relax();
        }
        assert!(d.h.iter().all(|h| (0.0..=DEEP).contains(h)));
        assert!(d.depth(300.0) > DEEP * 0.8);
        assert!(d.depth(0.0) < 0.01 && d.depth(600.0) < 0.01, "les bouts s'amincissent");
    }

    #[test]
    fn treading_packs_it_and_melting_ends() {
        let mut d = drift(6.0);
        let gone = d.press(200.0, 8.0, 2.0);
        assert!(gone > 0.0 && d.depth(200.0) <= 2.01 && d.depth(300.0) > 5.9);
        for _ in 0..400 {
            let now = d.seen_at + 60.0;
            d.melt(now);
        }
        assert!(d.empty(), "elle finit par fondre");
    }

    #[test]
    fn it_nests_in_deep_snow_and_settles() {
        let ctx = Context::default();
        with(&ctx, |s| {
            s.size = 1.0;
            s.drift.fit(600.0);
            s.drift.h.fill(11.0);
        });
        let before = with(&ctx, |s| volume(&s.drift));
        for _ in 0..600 {
            tread(&ctx, 300.0);
            with(&ctx, |s| s.drift.relax());
        }
        with(&ctx, |s| {
            assert!(!s.drift.loose, "la neige se pose : plus d'image demandée");
            assert!(s.drift.depth(300.0) <= 2.01 && s.drift.depth(345.0) > 9.0);
            assert!(volume(&s.drift) > before * 0.9, "elle n'en fait pas disparaître beaucoup");
        });
    }

    #[test]
    fn it_follows_the_width_of_the_box() {
        let mut d = drift(4.0);
        d.press(100.0, 8.0, 1.0);
        let hole = d.depth(100.0);
        d.fit(900.0);
        assert!((d.depth(100.0) - hole).abs() < 0.01, "la trace reste au même endroit, vue de la droite");
        assert!(d.depth(800.0) > 3.0);
        d.fit(300.0);
        assert!((d.depth(100.0) - hole).abs() < 0.01);
    }

    #[test]
    fn a_shower_ends_and_leaves_a_layer() {
        let area = Rect::from_min_size(Pos2::ZERO, vec2(1000.0, 800.0));
        let edge = Rect::from_min_size(pos2(120.0, 660.0), vec2(760.0, 90.0));
        let mut s = Snow { ledge: Some((edge, 0)), ..Snow::default() };
        s.drift.fit(edge.width());
        let (mut now, mut most) = (100.0, 0);
        s.acted_at = now;
        while s.next.is_none_or(|n| n < now + 60.0) || !s.flakes.is_empty() {
            now += 0.033;
            s.snowfall(area, now, 0, true);
            s.drift.relax();
            most = most.max(s.flakes.len());
            assert!(now < 260.0, "l'averse finit");
        }
        let mean = s.drift.h.iter().sum::<f32>() / s.drift.h.len() as f32;
        assert!((4.5..=9.0).contains(&mean), "une couche de {mean}");
        assert!((15..=MOST_FLAKES).contains(&most), "{most} flocons au plus fort");
        // Sans l'utilisateur, la suivante attend.
        now = s.next.unwrap() + 5.0;
        s.snowfall(area, now, 0, true);
        assert!(s.shower.is_none());
        s.acted_at = now;
        s.snowfall(area, now, 0, true);
        assert!(s.shower.is_some());
    }
}
