//! Hector Buddy : une petite créature posée sur le bord de la zone de saisie, dans le Chat et
//! dans Hector Code. Une touche de clavier vivante (la forme des boutons de l'application),
//! avec des oreilles, une queue et des pattes.
//!
//! Elle ne parle pas et n'appelle aucun modèle : elle montre ce que fait Hector ([`Mood`]) par
//! ses gestes. Elle lève les yeux quand il réfléchit, tapote quand il travaille, sautille quand
//! il attend un accord, fête un tour réussi, baisse les oreilles après une erreur. Au repos,
//! elle suit le pointeur et le curseur du regard, cligne des yeux, fait quelques pas, puis
//! s'endort. Un clic la caresse, un glissement la déplace, un clic droit propose de la masquer.
//!
//! - **Aucune animation continue au repos** : ses gestes sont finis, séparés par des attentes
//!   (`request_repaint_after`), et cessent quand elle dort. Seul un tour en cours l'anime sans
//!   arrêt, au rythme de [`motion::ambient`]. Elle ne demande jamais l'image suivante sans
//!   délai : `Harness::run` des tests s'arrête.
//! - **« Réduire les animations »** : elle garde ses expressions, sans bouger.
//! - Tout est tracé par le code, avec les jetons du thème ; ses formes sont calculées à leur
//!   place (pas de transformation après tessellation).
//! - C'est un décor : elle ne prend pas le focus du clavier. Le réglage (Réglages › Apparence)
//!   se fait, lui, au clavier.

use std::f32::consts::{PI, TAU};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use egui::{Color32, Context, CursorIcon, Event, Id, Painter, Pos2, Rect, Role, Sense, Shape, Stroke, Ui, Vec2, WidgetInfo, pos2, vec2};

use crate::motion::{self, ease, lerp};
use crate::theme::*;
use crate::widgets;

// ---------------------------------------------------------------------------
// Préférence

/// Préférence locale « Hector Buddy » (vrai par défaut).
pub const PREF_KEY: &str = "buddy";

static SHOWN: AtomicBool = AtomicBool::new(true);

/// Applique la préférence (réglages, démarrage, menu de la créature).
pub fn set_shown(ctx: &Context, shown: bool) {
    SHOWN.store(shown, Ordering::Relaxed);
    ctx.request_repaint();
}

/// La créature est-elle demandée ?
pub fn shown() -> bool {
    SHOWN.load(Ordering::Relaxed)
}

/// Message affiché quand on la masque par son menu.
pub const HIDDEN_NOTE: &str = "Hector Buddy est masqué. Pour le revoir : Réglages › Apparence.";

/// Libellé de la créature (lecteurs d'écran, tests).
pub const LABEL: &str = "Hector Buddy";

// ---------------------------------------------------------------------------
// Ce qu'elle doit savoir

/// Ce que fait Hector.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mood {
    #[default]
    Idle,
    /// Rien à qui parler (aucun modèle, discussion close) : elle dort.
    Off,
    /// Le modèle réfléchit, ou n'a encore rien écrit.
    Thinking,
    /// Le modèle écrit, ou un outil tourne.
    Working,
    /// Hector attend une réponse de l'utilisateur.
    Waiting,
    /// L'utilisateur dicte.
    Listening,
}

impl Mood {
    /// Un tour est en cours.
    fn busy(self) -> bool {
        matches!(self, Mood::Thinking | Mood::Working | Mood::Waiting)
    }
}

/// Comment le dernier tour s'est terminé.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum End {
    Done,
    Failed,
    /// Interrompu par l'utilisateur, ou inconnu : ni fête ni peine.
    #[default]
    Stopped,
}

/// Ce qui se passe à cette image.
#[derive(Clone, Copy, Debug, Default)]
pub struct Scene<'a> {
    /// Discussion ou session ouverte : en changer ne fête rien.
    pub key: Option<&'a str>,
    pub mood: Mood,
    pub end: End,
}

/// Le modèle réfléchit-il encore ? Vrai si le texte est vide ou si son dernier bloc de
/// raisonnement (`<think>`) n'est pas refermé.
pub fn thinks(text: &str) -> bool {
    match (text.rfind("<think"), text.rfind("</think")) {
        (Some(open), Some(close)) => open > close,
        (Some(_), None) => true,
        _ => text.trim().is_empty(),
    }
}

// ---------------------------------------------------------------------------
// Gestes

/// Un geste, joué une fois.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Act {
    Blink,
    /// Deux clignements : réveil, surprise.
    Flutter,
    /// Regard de côté (-1 à gauche, 1 à droite).
    Glance(f32),
    /// Quelques pas, d'une place à l'autre (distances au bord droit).
    Stroll { from: f32, to: f32 },
    Hop,
    /// Une oreille frémit.
    Twitch,
    Wag,
    Yawn,
    /// Deux petits sauts : Hector attend une réponse.
    Alert,
    /// Un tour réussi.
    Cheer,
    /// Un tour en échec.
    Droop,
    /// Une caresse.
    Pat,
    /// Posée après avoir été déplacée.
    Land,
}

/// Vitesse de marche (points par seconde).
const PACE: f32 = 30.0;

impl Act {
    fn duration(self) -> f32 {
        match self {
            Act::Blink => 0.18,
            Act::Flutter => 0.5,
            Act::Glance(_) => 1.3,
            Act::Stroll { from, to } => ((from - to).abs() / PACE).max(0.3),
            Act::Hop => 0.5,
            Act::Twitch => 0.4,
            Act::Wag => 1.1,
            Act::Yawn => 1.4,
            Act::Alert => 0.9,
            Act::Cheer => 1.7,
            Act::Droop => 2.8,
            Act::Pat => 1.5,
            Act::Land => 0.3,
        }
    }
}

// ---------------------------------------------------------------------------
// Pose

#[derive(Clone, Copy, Debug, PartialEq)]
enum Eyes {
    /// Ouverts, de 0 (clignement) à 1 ; au-delà, écarquillés.
    Open(f32),
    /// Plissés de plaisir.
    Happy,
    /// Endormis.
    Closed,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Mouth {
    Cat,
    /// Trait court : concentrée.
    Flat,
    /// Ronde, de ce rayon.
    Round(f32),
    Sad,
}

/// Ce qui l'accompagne, à côté d'elle.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Extra {
    None,
    /// Trois points qui s'allument l'un après l'autre.
    Dots(f32),
    /// Point d'exclamation (0 → 1 : son arrivée).
    Mark(f32),
    /// « z » qui montent.
    Zzz(f32),
    Sparks(f32),
    Hearts(f32),
}

/// Attitude à un instant donné. Les longueurs sont en points, pieds en (0, 0), y vers le bas.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Pose {
    eyes: Eyes,
    mouth: Mouth,
    extra: Extra,
    /// Direction du regard, de -1 à 1 sur chaque axe.
    look: Vec2,
    /// Oreilles : 1 dressées, 0 normales, -1 couchées.
    ears: f32,
    /// Frémissement de l'oreille droite (radians).
    twitch: f32,
    /// Inclinaison (radians).
    lean: f32,
    /// Hauteur du saut.
    lift: f32,
    /// Écrasement : 0 aucun, positif aplatie, négatif étirée.
    squash: f32,
    /// Décalage horizontal bref (secousse).
    shake: f32,
    /// Levée de chaque pied.
    feet: [f32; 2],
    /// Pattes avant posées sur le bord (levée de chacune), quand elle tapote.
    paws: Option<[f32; 2]>,
    /// Balancement de la queue (-1 à 1).
    tail: f32,
}

impl Default for Pose {
    fn default() -> Self {
        Pose {
            eyes: Eyes::Open(1.0),
            mouth: Mouth::Cat,
            extra: Extra::None,
            look: Vec2::ZERO,
            ears: 0.0,
            twitch: 0.0,
            lean: 0.0,
            lift: 0.0,
            squash: 0.0,
            shake: 0.0,
            feet: [0.0; 2],
            paws: None,
            tail: 0.0,
        }
    }
}

/// Arc de saut : 0 au départ et à l'arrivée, 1 au sommet.
fn arc(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    4.0 * t * (1.0 - t)
}

/// Un saut : élan, vol, réception. `t` de 0 à 1. Renvoie (hauteur, écrasement).
fn jump(t: f32, height: f32) -> (f32, f32) {
    let t = t.clamp(0.0, 1.0);
    if t < 0.2 {
        (0.0, 0.16 * (t / 0.2 * PI).sin())
    } else if t < 0.8 {
        let u = (t - 0.2) / 0.6;
        (height * arc(u), -0.08 * arc(u))
    } else {
        (0.0, 0.14 * ((t - 0.8) / 0.2 * PI).sin())
    }
}

/// Ouverture des yeux pendant un clignement (1 → 0 → 1).
fn blink(t: f32) -> f32 {
    (2.0 * t.clamp(0.0, 1.0) - 1.0).abs()
}

/// Attitude de fond d'une humeur au temps `time` (secondes). `asleep` : depuis combien de temps
/// elle dort. `still` : animations réduites, rien ne dépend du temps.
fn posture(mood: Mood, asleep: Option<f32>, time: f64, since: f32, still: bool) -> Pose {
    let wave = |period: f64| if still { 0.0 } else { (time / period * std::f64::consts::TAU).sin() as f32 };
    if let Some(t) = asleep {
        // Les « z » montent le temps qu'elle s'endorme, puis restent en suspens.
        let drift = if still { ZZZ } else { t.min(ZZZ) };
        return Pose { eyes: Eyes::Closed, mouth: Mouth::Round(0.9), extra: Extra::Zzz(drift), ears: -0.6, squash: 0.13, look: vec2(0.0, 0.5), ..Pose::default() };
    }
    match mood {
        Mood::Idle | Mood::Off => Pose::default(),
        Mood::Thinking => Pose {
            mouth: Mouth::Flat,
            extra: Extra::Dots(if still { 2.4 } else { (time / 0.4 % 4.0) as f32 }),
            look: vec2(0.55 * wave(4.2), -0.95),
            ears: 0.35,
            lean: 0.05 * wave(2.6),
            tail: 0.5 * wave(2.6),
            ..Pose::default()
        },
        Mood::Working => {
            let beat = if still { 0.0 } else { (time * 3.2 % 1.0) as f32 };
            let tap = |phase: f32| if still { 0.0 } else { arc(((beat + phase) % 1.0) * 2.0) * 2.6 };
            Pose {
                mouth: Mouth::Flat,
                look: vec2(0.35 * wave(1.9), 0.9),
                ears: 0.15,
                squash: 0.03 * wave(0.3125),
                paws: Some([tap(0.0), tap(0.5)]),
                tail: 0.35 * wave(1.25),
                ..Pose::default()
            }
        }
        Mood::Waiting => Pose {
            eyes: Eyes::Open(1.22),
            mouth: Mouth::Round(1.25),
            extra: Extra::Mark(if still { 1.0 } else { (since / motion::ENTER).min(1.0) }),
            ears: 1.0,
            ..Pose::default()
        },
        Mood::Listening => Pose { eyes: Eyes::Open(1.08), look: vec2(-0.5, 0.75), ears: 1.0, lean: -0.09, tail: 0.3 * wave(1.8), ..Pose::default() },
    }
}

/// Applique un geste (avancement `t`, de 0 à 1) à l'attitude de fond.
fn gesture(mut p: Pose, act: Act, t: f32) -> Pose {
    // Entrée et sortie en douceur des attitudes tenues.
    let hold = (t * 6.0).min((1.0 - t) * 6.0).clamp(0.0, 1.0);
    let secs = t * act.duration();
    match act {
        Act::Blink => {
            if let Eyes::Open(o) = p.eyes {
                p.eyes = Eyes::Open(o * blink(t));
            }
        }
        Act::Flutter => {
            if let Eyes::Open(o) = p.eyes {
                p.eyes = Eyes::Open(o * blink((t * 2.0) % 1.0));
            }
            p.ears += 0.7 * hold;
        }
        Act::Glance(side) => {
            p.look = p.look * (1.0 - hold) + vec2(side, -0.15) * hold;
            p.lean += 0.04 * side * hold;
        }
        Act::Stroll { from, to } => {
            let dir = (from - to).signum();
            let step = secs * 2.6;
            p.feet = [arc((step % 1.0) * 2.0) * 2.2, arc(((step + 0.5) % 1.0) * 2.0) * 2.2];
            p.lift = (step * TAU).sin().abs() * 0.8 * hold;
            p.lean += 0.05 * dir * hold;
            p.look = vec2(dir * 0.9, 0.1) * hold;
            p.tail = (step * PI).sin() * 0.6;
        }
        Act::Hop => {
            let (lift, squash) = jump(t, 6.0);
            p.lift += lift;
            p.squash += squash;
            p.ears += 0.6 * hold;
        }
        Act::Twitch => p.twitch = 0.32 * (t * TAU * 2.0).sin() * hold,
        Act::Wag => p.tail = (secs * TAU * 2.2).sin() * hold,
        Act::Yawn => {
            p.eyes = Eyes::Closed;
            p.mouth = Mouth::Round(0.9 + 1.7 * arc(t));
            p.squash -= 0.07 * arc(t);
            p.ears -= 0.6 * hold;
        }
        Act::Alert => {
            let (lift, squash) = jump((t * 2.0) % 1.0, if t < 0.5 { 6.5 } else { 3.5 });
            p.lift += lift;
            p.squash += squash;
        }
        Act::Cheer => {
            let (lift, squash) = jump((t * 3.0) % 1.0, 8.0 - 4.5 * t);
            p = Pose { eyes: Eyes::Happy, mouth: Mouth::Cat, extra: Extra::Sparks(t), ears: 0.9, lift, squash, tail: (secs * TAU * 2.6).sin(), lean: 0.05 * (secs * TAU * 1.2).sin(), ..Pose::default() };
        }
        Act::Droop => {
            let shock = (1.0 - secs / 0.45).clamp(0.0, 1.0);
            p = Pose { eyes: Eyes::Open(0.72), mouth: Mouth::Sad, look: vec2(0.0, 0.9), ears: -hold, squash: 0.07 * hold, shake: 2.2 * shock * (secs * TAU * 9.0).sin(), ..Pose::default() };
        }
        Act::Pat => {
            p = Pose { eyes: Eyes::Happy, mouth: Mouth::Cat, extra: Extra::Hearts(t), ears: -0.45 * hold, squash: 0.07 * hold * (0.6 + 0.4 * (secs * TAU * 1.6).sin()), lean: 0.05 * (secs * TAU * 0.8).sin() * hold, tail: (secs * TAU * 1.8).sin() * hold, ..Pose::default() };
        }
        Act::Land => p.squash += 0.2 * (t * PI).sin(),
    }
    p
}

// ---------------------------------------------------------------------------
// Créature

/// Hauteur réservée au-dessus de la carte de saisie. Le bout des oreilles et les sauts
/// débordent sur la marge du dessus.
const BAND: f32 = 23.0;
/// Demi-largeur du corps.
const HALF: f32 = 13.0;
/// Place de départ : distance entre son milieu et le bord droit de la carte.
const HOME: f32 = 40.0;
/// Distance minimale aux deux bouts de la carte (la queue comprise).
const MARGIN: f32 = 24.0;
/// Sans rien faire pendant ce temps, elle s'endort (secondes).
const REST: f64 = 45.0;
/// Elle regarde le pointeur ou le curseur pendant ce temps après leur dernier mouvement.
const NOTICE: f64 = 2.5;
/// Le pointeur la réveille à cette distance.
const NEAR: f32 = 90.0;
/// Durée de la montée des « z ».
const ZZZ: f32 = 4.0;
/// Délai entre deux images d'un geste.
const FRAME: Duration = Duration::from_millis(16);
/// Fenêtre trop basse pour lui laisser une place.
const MIN_HEIGHT: f32 = 520.0;

/// Y a-t-il une créature à dessiner dans cette fenêtre ?
fn present(ctx: &Context) -> bool {
    shown() && ctx.content_rect().height() >= MIN_HEIGHT
}

/// Réserve sa place : à appeler juste avant de dessiner la carte de saisie.
pub fn reserve(ui: &mut Ui) {
    if present(ui.ctx()) {
        ui.add_space(BAND);
    }
}

/// Valeurs qui rejoignent leur cible en douceur.
#[derive(Clone, Copy, Debug, Default)]
struct Eased {
    look: Vec2,
    ears: f32,
    lean: f32,
    squash: f32,
    /// Côté de la queue : -1 à gauche, 1 à droite.
    side: f32,
}

/// La créature d'une zone de saisie.
pub struct Buddy {
    /// Première image dessinée ?
    born: bool,
    key: Option<String>,
    mood: Mood,
    /// Début de l'humeur.
    since: f64,
    act: Option<(Act, f64)>,
    /// Prochain geste spontané.
    next: f64,
    /// Dernier signe de l'utilisateur.
    active_at: f64,
    pointer_at: f64,
    typed_at: f64,
    asleep: Option<f64>,
    /// Distance entre son milieu et le bord droit de la carte.
    x: f32,
    /// Côté de la queue, à l'opposé de sa marche.
    side: f32,
    held: bool,
    eased: Eased,
    drawn_at: f64,
    seed: u32,
}

impl Default for Buddy {
    fn default() -> Self {
        Buddy {
            born: false,
            key: None,
            mood: Mood::Idle,
            since: 0.0,
            act: None,
            next: 0.0,
            active_at: 0.0,
            pointer_at: f64::NEG_INFINITY,
            typed_at: f64::NEG_INFINITY,
            asleep: None,
            x: HOME,
            side: 1.0,
            held: false,
            eased: Eased { side: 1.0, ..Eased::default() },
            drawn_at: 0.0,
            seed: 0x9e37_79b9,
        }
    }
}

impl Buddy {
    /// Hasard reproductible, entre 0 et 1.
    fn chance(&mut self) -> f32 {
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 17;
        self.seed ^= self.seed << 5;
        (self.seed >> 8) as f32 / (1u32 << 24) as f32
    }

    fn play(&mut self, act: Act, now: f64) {
        self.act = Some((act, now));
    }

    /// Prend l'humeur de la scène ; la fin d'un tour se fête, un échec se voit.
    fn feel(&mut self, scene: &Scene<'_>, now: f64) {
        let same = self.key.as_deref() == scene.key;
        if same && self.mood == scene.mood {
            return;
        }
        let was = self.mood;
        self.mood = scene.mood;
        self.since = now;
        self.next = now + 2.0;
        self.act = None;
        self.asleep = (scene.mood == Mood::Off).then_some(now);
        if !same {
            self.key = scene.key.map(str::to_owned);
        }
        if scene.mood == Mood::Waiting {
            self.play(Act::Alert, now);
        } else if same && was.busy() && scene.mood == Mood::Idle {
            // Elle reste éveillée un moment : l'utilisateur revient peut-être.
            self.active_at = now;
            match scene.end {
                End::Done => self.play(Act::Cheer, now),
                End::Failed => self.play(Act::Droop, now),
                End::Stopped => self.play(Act::Flutter, now),
            }
        }
    }

    /// Geste spontané suivant. `width` : largeur de la carte.
    fn fidget(&mut self, now: f64, width: f32) {
        let typing = now - self.typed_at < NOTICE;
        let pick = self.chance();
        let act = match self.mood {
            Mood::Waiting if now - self.since < REST => Act::Alert,
            Mood::Idle if !typing => match pick {
                p if p < 0.42 => Act::Blink,
                p if p < 0.52 => Act::Flutter,
                p if p < 0.64 => Act::Glance(if self.chance() < 0.5 { -1.0 } else { 1.0 }),
                p if p < 0.74 => Act::Twitch,
                p if p < 0.84 => Act::Wag,
                p if p < 0.90 => Act::Hop,
                _ => self.stroll(width),
            },
            _ => Act::Blink,
        };
        if let Act::Stroll { from, to } = act {
            self.side = (to - from).signum();
        }
        self.play(act, now);
        let pause = if self.mood == Mood::Waiting { 5.0 } else { 1.8 + 3.0 * self.chance() };
        self.next = now + (act.duration() + pause) as f64;
    }

    /// Une courte promenade sur la moitié droite de la carte.
    fn stroll(&mut self, width: f32) -> Act {
        let far = (width * 0.5).max(MARGIN);
        let step = 24.0 + 60.0 * self.chance();
        let left = self.x + step <= far && (self.x - step < MARGIN || self.chance() < 0.5);
        let to = if left { self.x + step } else { self.x - step };
        Act::Stroll { from: self.x, to: to.clamp(MARGIN, far) }
    }

    /// Relève ce que fait l'utilisateur ; renvoie le point qu'elle regarde.
    fn watch(&mut self, ctx: &Context, head: Pos2, now: f64) -> Option<Pos2> {
        let (moved, typed, any, pointer) = ctx.input(|i| {
            let moved = i.pointer.delta() != Vec2::ZERO || i.pointer.any_pressed();
            let typed = i.events.iter().any(|e| matches!(e, Event::Text(_) | Event::Paste(_) | Event::Key { pressed: true, .. }));
            (moved, typed, !i.events.is_empty(), i.pointer.latest_pos())
        });
        if any {
            self.active_at = now;
        }
        if moved {
            self.pointer_at = now;
        }
        if typed {
            self.typed_at = now;
        }
        let near = moved && pointer.is_some_and(|p| p.distance(head) < NEAR);
        if self.asleep.is_some() && self.mood != Mood::Off && (typed || near) {
            self.asleep = None;
            self.play(Act::Flutter, now);
            self.next = now + 2.5;
        }
        // Le curseur de la saisie d'abord : on écrit, elle lit.
        if now - self.typed_at < NOTICE && self.typed_at >= self.pointer_at {
            return ctx.output(|o| o.ime.as_ref().map(|i| i.cursor_rect.center()));
        }
        pointer.filter(|_| now - self.pointer_at < NOTICE)
    }

    /// La dessine sur le bord haut de la carte `card` (à appeler après la carte). Renvoie vrai
    /// quand l'utilisateur demande à la masquer : à l'appelant d'enregistrer [`PREF_KEY`].
    pub fn show(&mut self, ui: &mut Ui, card: Rect, id: Id, scene: &Scene<'_>) -> bool {
        let ctx = ui.ctx().clone();
        if !present(&ctx) {
            return false;
        }
        let now = motion::now(&ctx);
        if !self.born {
            self.born = true;
            self.key = scene.key.map(str::to_owned);
            self.mood = scene.mood;
            self.since = now;
            self.active_at = now;
            self.next = now + 1.5;
            self.asleep = (scene.mood == Mood::Off).then_some(now);
        }
        self.feel(scene, now);
        let still = !motion::enabled();
        let far = (card.width() - MARGIN).max(MARGIN);
        self.x = self.x.clamp(MARGIN, far);

        let base = |x: f32| pos2(card.right() - x, card.top());
        let zone = Rect::from_min_max(base(self.x) + vec2(-HALF - 3.0, -26.0), base(self.x) + vec2(HALF + 3.0, 1.0));
        // Sans focus : la touche Tab passe de la saisie aux boutons, pas par le décor.
        let resp = ui.interact(zone, id, Sense::CLICK | Sense::DRAG);
        resp.widget_info(|| WidgetInfo::labeled(Role::Image, true, LABEL));
        let resp = resp.on_hover_cursor(CursorIcon::PointingHand);

        let target = self.watch(&ctx, base(self.x) + vec2(0.0, -13.0), now);
        if resp.dragged() {
            ctx.set_cursor_icon(CursorIcon::Grabbing);
            self.x = (self.x - resp.drag_delta().x).clamp(MARGIN, far);
            if resp.drag_delta().x.abs() > 0.5 {
                self.side = -resp.drag_delta().x.signum();
            }
            self.act = None;
            self.asleep = None;
        } else if self.held {
            self.play(Act::Land, now);
            self.next = now + 2.0;
        }
        self.held = resp.dragged();
        if resp.clicked() {
            self.play(Act::Pat, now);
            self.next = now + 3.0;
        }

        // --- Geste en cours, geste suivant, sommeil ---
        if let Some((act, start)) = self.act
            && (still && !matches!(act, Act::Cheer | Act::Droop | Act::Pat) || (now - start) as f32 >= act.duration())
        {
            if let Act::Stroll { to, .. } = act {
                self.x = to.clamp(MARGIN, far);
            }
            self.act = None;
            if act == Act::Yawn {
                self.asleep = Some(now);
            }
        }
        if self.act.is_none() && self.asleep.is_none() && !self.held {
            if self.mood == Mood::Idle && now - self.active_at >= REST {
                if still {
                    self.asleep = Some(now);
                } else {
                    self.play(Act::Yawn, now);
                }
            } else if !still && now >= self.next && !(self.mood == Mood::Waiting && now - self.since >= REST) {
                self.fidget(now, card.width());
            }
        }

        // --- Pose ---
        let asleep = self.asleep.filter(|_| self.act.is_none()).map(|t| (now - t) as f32);
        let mut pose = posture(self.mood, asleep, now, (now - self.since) as f32, still);
        if asleep.is_none()
            && !self.mood.busy()
            && let Some(p) = target
        {
            let d = p - (base(self.x) + vec2(0.0, -13.0));
            pose.look = d / d.length().max(70.0);
        }
        if let Some((act, start)) = self.act {
            let t = ((now - start) as f32 / act.duration()).clamp(0.0, 1.0);
            // Sans animations, un geste devient une expression tenue le même temps.
            pose = gesture(pose, act, if still { 0.5 } else { t });
            if still {
                (pose.lift, pose.shake) = (0.0, 0.0);
            }
            if let Act::Stroll { from, to } = act {
                // Départ et arrivée doux, pas réguliers entre les deux.
                self.x = lerp(from, to, lerp(ease::in_out_cubic(t), t, 0.6));
            }
        }
        if self.held {
            pose = Pose { eyes: Eyes::Open(1.2), mouth: Mouth::Round(1.1), lift: 5.0, squash: -0.08, feet: [-2.0, -2.0], ears: -0.5, ..Pose::default() };
        }
        let moving = self.settle(&mut pose, now, still);
        self.drawn_at = now;

        let clip = ui.clip_rect().union(Rect::from_min_max(card.left_top() - vec2(0.0, 60.0), card.right_top()));
        draw(&ui.painter().with_clip_rect(clip), base(self.x), &pose, self.eased.side);
        self.wake_up_later(&ctx, now, moving, still);

        let mut hide = false;
        egui::Popup::context_menu(&resp).width(210.0).frame(widgets::popup_frame()).show(|ui| {
            if widgets::menu_item(ui, Some("eye-off"), "Masquer Hector Buddy", false).clicked() {
                hide = true;
                ui.close();
            }
        });
        if hide {
            set_shown(&ctx, false);
        }
        hide
    }

    /// Rapproche regard, oreilles et inclinaison de leur cible ; vrai s'il en reste à faire.
    fn settle(&mut self, pose: &mut Pose, now: f64, still: bool) -> bool {
        let dt = ((now - self.drawn_at) as f32).clamp(0.0, 0.1);
        let k = if still { 1.0 } else { 1.0 - (-dt * 16.0).exp() };
        let mut left = 0.0f32;
        let mut go = |v: &mut f32, to: f32| {
            *v += (to - *v) * k;
            if (to - *v).abs() < 0.01 {
                *v = to;
            }
            left = left.max((to - *v).abs());
        };
        let e = &mut self.eased;
        go(&mut e.look.x, pose.look.x);
        go(&mut e.look.y, pose.look.y);
        go(&mut e.ears, pose.ears);
        go(&mut e.lean, pose.lean);
        go(&mut e.side, self.side);
        // Un saut s'écrase et s'étire franchement : pas d'adoucissement.
        if self.act.is_some() {
            e.squash = pose.squash;
        } else {
            go(&mut e.squash, pose.squash);
        }
        (pose.look, pose.ears, pose.lean, pose.squash) = (e.look, e.ears, e.lean, e.squash);
        left > 0.0
    }

    /// Demande la prochaine image utile, jamais sans délai.
    fn wake_up_later(&self, ctx: &Context, now: f64, moving: bool, still: bool) {
        if still {
            // Fin d'une expression tenue, endormissement.
            let end = self.act.map(|(a, s)| s + a.duration() as f64);
            let rest = (self.mood == Mood::Idle && self.asleep.is_none()).then_some(self.active_at + REST);
            if let Some(at) = end.or(rest).filter(|at| *at > now) {
                ctx.request_repaint_after(Duration::from_secs_f64(at - now + 0.01));
            }
            return;
        }
        let entering = self.mood == Mood::Waiting && now - self.since < motion::ENTER as f64;
        if self.act.is_some() || moving || self.held || entering {
            ctx.request_repaint_after(FRAME);
        } else if let Some(t) = self.asleep {
            if now - t < ZZZ as f64 {
                motion::ambient(ctx);
            }
        } else if matches!(self.mood, Mood::Thinking | Mood::Working | Mood::Listening) {
            motion::ambient(ctx);
        } else {
            let quiet = self.mood == Mood::Waiting && now - self.since >= REST;
            let moments = [(!quiet).then_some(self.next), Some(self.pointer_at + NOTICE), Some(self.typed_at + NOTICE), (self.mood == Mood::Idle).then_some(self.active_at + REST)];
            if let Some(at) = moments.into_iter().flatten().filter(|at| *at > now).min_by(f64::total_cmp) {
                ctx.request_repaint_after(Duration::from_secs_f64((at - now).max(FRAME.as_secs_f64())));
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Dessin

/// Repère de la créature : pieds à l'origine, penchée, écrasée, soulevée.
struct Body {
    at: Pos2,
    scale: Vec2,
    sin: f32,
    cos: f32,
}

impl Body {
    fn new(at: Pos2, p: &Pose) -> Self {
        let (sin, cos) = p.lean.sin_cos();
        Body { at: at + vec2(p.shake, -p.lift), scale: vec2(1.0 + p.squash * 0.8, 1.0 - p.squash), sin, cos }
    }

    fn at(&self, x: f32, y: f32) -> Pos2 {
        let (x, y) = (x * self.scale.x, y * self.scale.y);
        self.at + vec2(x * self.cos - y * self.sin, x * self.sin + y * self.cos)
    }

    fn fill(&self, p: &Painter, pts: impl IntoIterator<Item = (f32, f32)>, color: Color32) {
        p.add(Shape::convex_polygon(pts.into_iter().map(|(x, y)| self.at(x, y)).collect(), color, Stroke::NONE));
    }

    fn line(&self, p: &Painter, pts: impl IntoIterator<Item = (f32, f32)>, width: f32, color: Color32) {
        let pts: Vec<Pos2> = pts.into_iter().map(|(x, y)| self.at(x, y)).collect();
        // Bouts ronds.
        for end in [pts.first(), pts.last()].into_iter().flatten() {
            p.circle_filled(*end, width / 2.0, color);
        }
        p.add(Shape::line(pts, Stroke::new(width, color)));
    }
}

fn ellipse(cx: f32, cy: f32, rx: f32, ry: f32) -> impl Iterator<Item = (f32, f32)> {
    (0..20).map(move |i| {
        let (s, c) = (i as f32 / 20.0 * TAU).sin_cos();
        (cx + rx * c, cy + ry * s)
    })
}

/// Rectangle arrondi (`r` : rayon), dans le sens des aiguilles d'une montre.
fn slab(left: f32, top: f32, right: f32, bottom: f32, r: f32) -> Vec<(f32, f32)> {
    let corners = [(right - r, top + r, -0.25), (right - r, bottom - r, 0.0), (left + r, bottom - r, 0.25), (left + r, top + r, 0.5)];
    corners
        .into_iter()
        .flat_map(|(cx, cy, turn)| {
            (0..=6).map(move |i| {
                let (s, c) = ((turn + i as f32 / 24.0) * TAU).sin_cos();
                (cx + r * c, cy + r * s)
            })
        })
        .collect()
}

/// Arc de cercle aplati : `up` vrai pour « ∩ », faux pour « ∪ ».
fn bow(cx: f32, cy: f32, rx: f32, ry: f32, up: bool) -> impl Iterator<Item = (f32, f32)> {
    (0..=8).map(move |i| {
        let a = PI * i as f32 / 8.0;
        (cx - rx * a.cos(), if up { cy - ry * a.sin() } else { cy + ry * a.sin() })
    })
}

fn draw(p: &Painter, at: Pos2, pose: &Pose, side: f32) {
    let b = Body::new(at, pose);
    let (skin, edge, ink) = (*ACCENT, *ACCENT_EDGE, *ON_ACCENT);

    // Queue : derrière le corps, relevée au bout.
    let sway = pose.tail * 3.2;
    let tail = (0..=10).map(|i| {
        let t = i as f32 / 10.0;
        let u = 1.0 - t;
        let (x1, y1, x2, y2) = (HALF + 6.5, -3.0, HALF + 5.5 + sway, -15.0);
        (side * (u * u * (HALF - 3.0) + 2.0 * u * t * x1 + t * t * x2), u * u * -5.5 + 2.0 * u * t * y1 + t * t * y2)
    });
    b.line(p, tail, 3.0, edge);

    // Oreilles.
    for s in [-1.0f32, 1.0] {
        let turn = -0.30 * pose.ears * s + if s > 0.0 { pose.twitch } else { 0.0 };
        let (sin, cos) = turn.sin_cos();
        let tall = 1.0 + 0.16 * pose.ears.min(1.0);
        // Pivot au pied de l'oreille.
        let ear = |x: f32, y: f32| {
            let (x, y) = (x * s, y * tall);
            (s * 8.0 + x * cos - y * sin, -20.0 + x * sin + y * cos)
        };
        b.fill(p, [ear(-4.4, 2.4), ear(-0.5, -5.2), ear(0.4, -6.2), ear(1.5, -6.4), ear(2.4, -5.6), ear(3.6, 2.6)], skin);
        b.fill(p, [ear(-1.7, 0.0), ear(0.6, -4.0), ear(1.4, -4.1), ear(2.4, 0.0)], edge);
    }

    // Pieds.
    for (i, s) in [-1.0f32, 1.0].into_iter().enumerate() {
        b.fill(p, ellipse(s * 6.4, -1.6 - pose.feet[i], 3.6, 2.0), edge);
    }

    // Corps : la face d'une touche sur sa tranche.
    b.fill(p, slab(-HALF, -18.6, HALF, -2.2, 6.0), edge);
    b.fill(p, slab(-HALF, -21.6, HALF, -4.8, 6.0), skin);
    p.line_segment([b.at(-HALF + 6.0, -21.0), b.at(HALF - 6.0, -21.0)], Stroke::new(1.0, SHEEN));

    // Visage : il glisse un peu dans le sens du regard.
    let (fx, fy) = (pose.look.x * 1.9, pose.look.y * 1.3);
    for s in [-1.0f32, 1.0] {
        b.fill(p, ellipse(s * 8.6 + fx * 0.6, -9.6 + fy * 0.6, 2.0, 1.3), ACCENT_HOVER.gamma_multiply(0.75));
        let (x, y) = (s * 4.9 + fx, -13.0 + fy);
        match pose.eyes {
            Eyes::Open(o) if o > 0.25 => {
                b.fill(p, ellipse(x, y, 1.75 * o.max(1.0), 2.5 * o), ink);
                if o > 0.6 {
                    b.fill(p, ellipse(x + 0.55, y - 0.95 * o, 0.62, 0.62), *ON_COLOR);
                }
            }
            Eyes::Open(_) => b.line(p, [(x - 1.7, y + 0.4), (x + 1.7, y + 0.4)], 1.2, ink),
            Eyes::Happy => b.line(p, bow(x, y + 0.9, 2.1, 2.2, true), 1.4, ink),
            Eyes::Closed => b.line(p, bow(x, y + 0.3, 2.0, 1.4, false), 1.3, ink),
        }
    }
    let (mx, my) = (fx, -9.2 + fy);
    match pose.mouth {
        Mouth::Cat => {
            b.line(p, bow(mx - 1.35, my, 1.35, 1.2, false), 1.0, ink);
            b.line(p, bow(mx + 1.35, my, 1.35, 1.2, false), 1.0, ink);
        }
        Mouth::Flat => b.line(p, [(mx - 1.3, my + 0.5), (mx + 1.3, my + 0.5)], 1.1, ink),
        Mouth::Round(r) => b.fill(p, ellipse(mx, my + 0.6, r * 0.9, r), ink),
        Mouth::Sad => b.line(p, bow(mx, my + 1.4, 1.9, 1.4, true), 1.1, ink),
    }

    // Pattes avant, qui tapotent le bord de la carte.
    if let Some(taps) = pose.paws {
        for (i, s) in [-1.0f32, 1.0].into_iter().enumerate() {
            let y = -2.4 - taps[i];
            b.fill(p, ellipse(s * 4.6, y + 0.9, 2.9, 2.1), edge);
            b.fill(p, ellipse(s * 4.6, y, 2.9, 2.0), skin);
        }
    }
    extra(p, at, pose.extra, side);
}

/// Points, « ! », « z », étincelles, cœurs : à côté d'elle, du côté opposé à la queue.
fn extra(p: &Painter, at: Pos2, extra: Extra, side: f32) {
    let s = if side < 0.0 { 1.0 } else { -1.0 };
    let beside = |x: f32, y: f32| at + vec2(s * (HALF + x), y);
    match extra {
        Extra::None => {}
        Extra::Dots(phase) => {
            for i in 0..3 {
                let lit = (phase - i as f32).clamp(0.0, 1.0) * (4.0 - phase).clamp(0.0, 1.0);
                p.circle_filled(beside(5.0 + 4.4 * i as f32, -15.0 - 2.6 * i as f32), 1.3 + 0.35 * i as f32, MUTED.gamma_multiply(0.3 + 0.7 * lit));
            }
        }
        Extra::Mark(t) => {
            let e = motion::firm(t);
            let c = STATUS_WAIT.gamma_multiply((t * 2.0).min(1.0));
            let y = -9.0 + 4.0 * (1.0 - e);
            p.line_segment([beside(7.0, y - 11.0 * e), beside(7.0, y - 3.4)], Stroke::new(2.8, c));
            p.circle_filled(beside(7.0, y - 11.0 * e), 1.4, c);
            p.circle_filled(beside(7.0, y - 3.4), 1.4, c);
            p.circle_filled(beside(7.0, y + 1.0), 1.6, c);
        }
        Extra::Zzz(t) => {
            for i in 0..2 {
                let u = (t / 2.0 + 0.3 + i as f32 * 0.45).fract();
                let size = 1.9 + 1.6 * u;
                let c = beside(3.0 + 9.0 * u, -12.0 - 12.0 * u);
                let w = [vec2(-size, -size), vec2(size, -size), vec2(-size, size), vec2(size, size)].map(|v| c + v);
                p.add(Shape::line(w.to_vec(), Stroke::new(1.3, MUTED.gamma_multiply((u * PI).sin().max(0.0)))));
            }
        }
        Extra::Sparks(t) => {
            for i in 0..6 {
                let u = ((t - 0.06 * i as f32) * 2.0).clamp(0.0, 1.0);
                if u <= 0.0 || u >= 1.0 {
                    continue;
                }
                let a = PI * (0.06 + 0.176 * i as f32);
                let c = at + vec2(0.0, -11.0) + vec2(-a.cos() * 1.35, -a.sin() * 0.85) * (15.0 + 9.0 * ease::out_cubic(u));
                let r = 2.6 * (u * PI).sin();
                let color = if i % 2 == 0 { *METER_WARN } else { *ACCENT_HOVER };
                p.line_segment([c - vec2(r, 0.0), c + vec2(r, 0.0)], Stroke::new(1.4, color));
                p.line_segment([c - vec2(0.0, r), c + vec2(0.0, r)], Stroke::new(1.4, color));
            }
        }
        Extra::Hearts(t) => {
            for (i, x) in [-19.0f32, 18.0, -23.0].into_iter().enumerate() {
                let u = (t * 1.5 - 0.22 * i as f32).clamp(0.0, 1.0);
                if u > 0.0 && u < 1.0 {
                    heart(p, at + vec2(x + 1.5 * (u * TAU).sin(), -9.0 - 15.0 * ease::out_cubic(u)), 2.6 + 0.5 * i as f32, DANGER.gamma_multiply((4.0 * (1.0 - u)).min(1.0)));
                }
            }
        }
    }
}

/// Un cœur de demi-largeur `r`.
fn heart(p: &Painter, c: Pos2, r: f32, color: Color32) {
    let n = 22;
    let at = |i: usize| {
        let a = i as f32 / n as f32 * TAU;
        let (s, co) = a.sin_cos();
        let y = 13.0 * co - 5.0 * (2.0 * a).cos() - 2.0 * (3.0 * a).cos() - (4.0 * a).cos();
        c + vec2(16.0 * s * s * s, -y) * (r / 16.0)
    };
    // Forme creuse en haut : deux moitiés convexes autour du creux.
    for half in [0..=n / 2, n / 2..=n] {
        p.add(Shape::convex_polygon(half.map(at).collect(), color, Stroke::NONE));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ACTS: [Act; 13] = [
        Act::Blink,
        Act::Flutter,
        Act::Glance(1.0),
        Act::Stroll { from: 40.0, to: 100.0 },
        Act::Hop,
        Act::Twitch,
        Act::Wag,
        Act::Yawn,
        Act::Alert,
        Act::Cheer,
        Act::Droop,
        Act::Pat,
        Act::Land,
    ];

    fn scene(key: &str, mood: Mood, end: End) -> Scene<'_> {
        Scene { key: Some(key), mood, end }
    }

    fn awake(key: &str, mood: Mood) -> Buddy {
        Buddy { born: true, key: Some(key.into()), mood, ..Buddy::default() }
    }

    fn act(b: &Buddy) -> Option<Act> {
        b.act.map(|(a, _)| a)
    }

    #[test]
    fn a_finished_turn_is_celebrated_and_a_failed_one_is_not() {
        for (end, want) in [(End::Done, Act::Cheer), (End::Failed, Act::Droop), (End::Stopped, Act::Flutter)] {
            let mut b = awake("a", Mood::Working);
            b.feel(&scene("a", Mood::Idle, end), 10.0);
            assert_eq!(act(&b), Some(want), "{end:?}");
        }
    }

    #[test]
    fn opening_another_conversation_celebrates_nothing() {
        let mut b = awake("a", Mood::Working);
        b.feel(&scene("b", Mood::Idle, End::Done), 10.0);
        assert_eq!(act(&b), None);
        assert_eq!(b.key.as_deref(), Some("b"));
        // Le tour de la discussion ouverte, lui, se fête.
        b.feel(&scene("b", Mood::Thinking, End::Done), 11.0);
        b.feel(&scene("b", Mood::Idle, End::Done), 12.0);
        assert_eq!(act(&b), Some(Act::Cheer));
    }

    #[test]
    fn a_new_turn_wakes_it_and_a_missing_model_puts_it_to_sleep() {
        let mut b = Buddy { asleep: Some(5.0), ..awake("a", Mood::Idle) };
        b.feel(&scene("a", Mood::Thinking, End::Stopped), 9.0);
        assert!(b.asleep.is_none());
        b.feel(&scene("a", Mood::Waiting, End::Stopped), 10.0);
        assert_eq!(act(&b), Some(Act::Alert), "elle signale la demande");
        b.feel(&scene("a", Mood::Off, End::Stopped), 11.0);
        assert!(b.asleep.is_some());
    }

    #[test]
    fn strolls_stay_on_the_card() {
        for width in [200.0f32, 420.0, 760.0] {
            let mut b = awake("a", Mood::Idle);
            for _ in 0..400 {
                let Act::Stroll { from, to } = b.stroll(width) else { panic!("une promenade") };
                assert_eq!(from, b.x);
                assert!(to >= MARGIN && to <= (width * 0.5).max(MARGIN), "{to} sur {width}");
                b.x = to;
            }
        }
    }

    #[test]
    fn gestures_start_and_end_on_the_ground() {
        for a in ACTS {
            for t in [0.0, 1.0] {
                let p = gesture(Pose::default(), a, t);
                assert!(p.lift.abs() < 0.01 && p.squash.abs() < 0.01 && p.shake.abs() < 0.01, "{a:?} à {t} : {p:?}");
            }
            for i in 0..=100 {
                let p = gesture(Pose::default(), a, i as f32 / 100.0);
                assert!((0.0..=8.5).contains(&p.lift) && p.squash.abs() < 0.25, "{a:?} : {p:?}");
            }
        }
    }

    #[test]
    fn without_animations_a_posture_does_not_depend_on_time() {
        for mood in [Mood::Idle, Mood::Off, Mood::Thinking, Mood::Working, Mood::Waiting, Mood::Listening] {
            for asleep in [None, Some(1.0)] {
                assert_eq!(posture(mood, asleep, 1.23, 0.1, true), posture(mood, asleep.map(|t| t + 2.0), 77.7, 9.0, true), "{mood:?}");
            }
        }
    }

    #[test]
    fn open_reasoning_is_thinking() {
        assert!(thinks(""));
        assert!(thinks("  \n"));
        assert!(thinks("<think>je cherche"));
        assert!(thinks("<think>a</think>b<think>encore"));
        assert!(!thinks("<think>a</think>La réponse"));
        assert!(!thinks("La réponse"));
    }
}
