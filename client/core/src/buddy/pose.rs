//! Attitudes et gestes de la créature : rien n'est dessiné ici.

use std::f32::consts::{PI, TAU};

use egui::{Vec2, vec2};

use super::{Mood, play};
use crate::motion::{self, ease, lerp};

// ---------------------------------------------------------------------------
// Gestes

/// Un geste, joué une fois. Les trajets sont des distances au bord droit de la place.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Act {
    Blink,
    /// Deux clignements : réveil, surprise.
    Flutter,
    /// Regard de côté (-1 à gauche, 1 à droite).
    Glance(f32),
    /// Quelques pas, d'une place à l'autre.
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
    /// Elle arrive : sa tête dépasse du bord, puis elle grimpe dessus.
    Arrive,

    // Hiver
    /// Un frisson, puis un petit nuage de buée.
    Shiver,
    /// Il neige ; un flocon se pose sur son nez, elle éternue.
    Snowfall,
    /// Une glissade, comme sur une patinoire.
    Skate { from: f32, to: f32 },
    /// Une gorgée de chocolat chaud.
    Cocoa,

    // Été
    /// Des lunettes de soleil lui tombent sur le nez.
    Shades,
    /// Un ballon de plage rebondit sur sa tête.
    Ball,
    /// Une vague passe : elle surfe.
    Surf { from: f32, to: f32 },
    /// Une glace.
    Cone,

    // Dans la neige de la saisie (`snow.rs`)
    /// Elle s'ébroue : la neige de son bonnet s'envole.
    Shake,
    /// Un coup de patte dans la neige, de ce côté.
    Kick(f32),
    /// Une boule lancée de ce côté.
    Throw(f32),
    /// Une boule reçue, qui allait de ce côté.
    Struck(f32),
    /// Ensevelie sous une très grosse boule : elle ressort du tas.
    Buried,
    /// Un plongeon tête la première : il n'en dépasse que les pattes.
    Dive,
    /// Elle creuse un tunnel et ressort plus loin.
    Tunnel { from: f32, to: f32 },
    /// Un bonhomme de neige, repris à l'avancement `from`, de ce côté.
    Build { from: f32, side: f32 },
    /// Un tour de luge.
    Sled { from: f32, to: f32 },
    /// Trois pelletées, de ce côté.
    Shovel(f32),
    /// Un flocon attrapé sur la langue.
    Taste,

    // Avec l'utilisateur
    /// Une patte levée, de ce côté : elle dit bonjour.
    Hello(f32),
    /// Une pirouette (double clic).
    Flip,
    /// Elle ronronne sous la caresse du pointeur.
    Purr,
    /// La tête lui tourne : trop secouée.
    Dizzy,
    /// Lancée, elle glisse jusqu'à l'arrêt.
    Slide { from: f32, to: f32 },
    /// Lâchée de cette hauteur.
    Drop(f32),
    /// Elle attrape le fichier déposé.
    Catch,
    /// Un message part : elle le lance de ce côté, en avion de papier.
    Send(f32),
    /// Un long texte collé d'un coup : elle en reste bouche bée.
    Gasp,

    // Au calme, avant de dormir
    /// Quelques pages d'un livre.
    Read,
    /// Une partie sur sa console, gagnée ou perdue.
    Game(bool),
}

/// Vitesses (points par seconde) : à pied, en glissade, sur la vague.
const PACE: f32 = 30.0;
const GLIDE: f32 = 74.0;
const WAVE: f32 = 52.0;
/// En luge, sous la neige, lancée par l'utilisateur.
const SLEDGE: f32 = 92.0;
const DIG: f32 = 64.0;
const SHOT: f32 = 270.0;

/// Livre et console : sortis en ce temps, rangés à partir de là (avancement).
pub(super) const TAKEN: f32 = 0.04;
pub(super) const PUT_AWAY: f32 = 0.95;

/// Moments des gestes où quelque chose se passe autour d'elle (avancement).
pub(super) const RELEASE: f32 = 0.5;
pub(super) const DIVE_IN: f32 = 0.26;
pub(super) const DIVE_OUT: f32 = 0.84;
/// Ensevelie : la tête sort, elle se secoue, elle saute hors du tas.
pub(super) const PEEK: f32 = 0.36;
pub(super) const SHRUG: f32 = 0.64;
pub(super) const FREE: f32 = 0.75;
pub(super) const TUNNEL: (f32, f32) = (0.2, 0.82);
pub(super) const LANDED: f32 = 0.42;
pub(super) const TOSSED: f32 = 0.34;

impl Act {
    pub fn duration(self) -> f32 {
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
            Act::Arrive => 0.95,
            Act::Shiver => 1.7,
            Act::Snowfall => 3.8,
            Act::Skate { from, to } => 0.6 + (from - to).abs() / GLIDE,
            Act::Cocoa => 3.6,
            Act::Shades => 3.2,
            Act::Ball => 2.8,
            Act::Surf { from, to } => 0.7 + (from - to).abs() / WAVE,
            Act::Cone => 3.4,
            Act::Shake => 1.1,
            Act::Kick(_) => 1.3,
            Act::Throw(_) => 1.5,
            Act::Struck(_) => 1.9,
            Act::Buried => 3.9,
            Act::Dive => 3.4,
            Act::Tunnel { from, to } => 1.5 + (from - to).abs() / DIG,
            Act::Build { from, .. } => 0.6 + 6.4 * (1.0 - from),
            Act::Sled { from, to } => 0.9 + (from - to).abs() / SLEDGE,
            Act::Shovel(_) => 3.3,
            Act::Taste => 2.7,
            Act::Hello(_) => 1.8,
            Act::Flip => 0.95,
            Act::Purr => 2.2,
            Act::Dizzy => 2.6,
            Act::Slide { from, to } => 0.35 + (from - to).abs() / SHOT,
            Act::Drop(_) => 0.6,
            Act::Catch => 2.1,
            Act::Send(_) => 1.6,
            Act::Gasp => 1.0,
            Act::Read | Act::Game(_) => 14.0,
        }
    }

    /// Un passe-temps : long et tranquille, à peu d'images par seconde.
    pub fn quiet(self) -> bool {
        matches!(self, Act::Read | Act::Game(_))
    }

    /// Départ et arrivée d'un geste qui la déplace.
    pub fn travel(self) -> Option<(f32, f32)> {
        match self {
            Act::Stroll { from, to } | Act::Skate { from, to } | Act::Surf { from, to } | Act::Tunnel { from, to } | Act::Sled { from, to } | Act::Slide { from, to } => Some((from, to)),
            _ => None,
        }
    }

    /// Côté de l'écran vers lequel elle se tourne (1 : la droite).
    pub fn facing(self) -> Option<f32> {
        match self {
            Act::Kick(dir) | Act::Throw(dir) | Act::Shovel(dir) | Act::Build { side: dir, .. } => Some(dir),
            _ => self.travel().map(|(from, to)| if to < from { 1.0 } else { -1.0 }),
        }
    }

    /// Sa place pendant un trajet, à l'avancement `t`.
    pub fn place(self, t: f32) -> Option<f32> {
        let (from, to) = self.travel()?;
        let t = match self {
            // Elle n'avance qu'une fois dessous.
            Act::Tunnel { .. } => between(t, TUNNEL.0, TUNNEL.1),
            Act::Slide { .. } => return Some(lerp(from, to, ease::out_cubic(t))),
            _ => t,
        };
        // Départ et arrivée doux ; à pied, pas réguliers entre les deux.
        let steady = match self {
            Act::Stroll { .. } => 0.6,
            Act::Surf { .. } | Act::Tunnel { .. } => 0.45,
            _ => 0.0,
        };
        Some(lerp(from, to, lerp(ease::in_out_cubic(t), t, steady)))
    }
}

// ---------------------------------------------------------------------------
// Pose

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Eyes {
    /// Ouverts, de 0 (clignement) à 1 ; au-delà, écarquillés.
    Open(f32),
    /// Plissés de plaisir.
    Happy,
    /// Endormis.
    Closed,
    /// En tourbillon, à cet angle.
    Dizzy(f32),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Mouth {
    Cat,
    /// Trait court : concentrée.
    Flat,
    /// Ronde, de ce rayon.
    Round(f32),
    Sad,
}

/// Ce qui l'accompagne.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Extra {
    None,
    /// Trois points qui s'allument l'un après l'autre.
    Dots(f32),
    /// Point d'exclamation (0 → 1 : son arrivée).
    Mark(f32),
    /// « z » qui montent.
    Zzz(f32),
    Sparks(f32),
    Hearts(f32),
    /// Petit nuage de buée.
    Puff(f32),
    /// Chute de neige.
    Flakes(f32),
    /// Tasse tenue à deux pattes : présence (0 à 1), hauteur, secondes.
    Mug { held: f32, raise: f32, secs: f32 },
    /// Cornet de glace, de même ; `lick` : la langue sort.
    Cone { held: f32, raise: f32, lick: bool },
    /// Livre ouvert devant elle ; `turn` : une page qui se tourne (0 à 1).
    Book { held: f32, turn: f32 },
    /// Console portable : présence, hauteur, secondes, joie d'une partie gagnée (0 à 1).
    Console { held: f32, raise: f32, secs: f32, glee: f32 },
    /// Ballon au-dessus de la tête : hauteur, tours, opacité.
    Ball { height: f32, spin: f32, alpha: f32 },
    /// Éclats de glace derrière une glissade (`dir` : 1 vers la droite).
    Ice { dir: f32, force: f32, secs: f32 },
    /// Planche et vague.
    Wave { dir: f32, force: f32, secs: f32 },
    /// Boule de neige dans la patte levée : taille.
    Snowball(f32),
    /// Neige sur la figure : ce qu'il en reste (1 à 0).
    Splat(f32),
    /// Luge, et la neige qu'elle soulève.
    Sled { dir: f32, force: f32, secs: f32 },
    /// Pelle : côté, présence, avancement de la pelletée.
    Shovel { side: f32, held: f32, swing: f32 },
    /// Flocon qui descend jusqu'à sa langue.
    Morsel(f32),
    /// Étoiles qui tournent autour de la tête.
    Stars { secs: f32, alpha: f32 },
    /// Feuille attrapée au vol.
    Paper(f32),
    /// Avion de papier, lancé de ce côté.
    Plane { t: f32, dir: f32 },
}

/// Attitude à un instant donné. Les longueurs sont en points, pieds en (0, 0), y vers le bas.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Pose {
    pub eyes: Eyes,
    pub mouth: Mouth,
    pub extra: Extra,
    /// Direction du regard, de -1 à 1 sur chaque axe.
    pub look: Vec2,
    /// Oreilles : 1 dressées, 0 normales, -1 couchées.
    pub ears: f32,
    /// Frémissement de l'oreille droite (radians).
    pub twitch: f32,
    /// Inclinaison (radians).
    pub lean: f32,
    /// Hauteur du saut ; négative, elle est encore derrière le bord.
    pub lift: f32,
    /// Écrasement : 0 aucun, positif aplatie, négatif étirée.
    pub squash: f32,
    /// Décalage horizontal bref (secousse).
    pub shake: f32,
    /// Levée de chaque pied.
    pub feet: [f32; 2],
    /// Pattes avant posées sur le bord (levée de chacune), quand elle tapote.
    pub paws: Option<[f32; 2]>,
    /// Balancement de la queue (-1 à 1).
    pub tail: f32,
    /// Lunettes de soleil : 0 absentes, 1 sur le nez.
    pub shades: f32,
    /// Reflet qui passe sur les lunettes (0 à 1).
    pub glint: f32,
    /// Tour sur elle-même, autour de son milieu (radians).
    pub spin: f32,
    /// Pattes levées, gauche et droite : hauteur (0 à 1), et leur balancement (radians).
    pub hands: [f32; 2],
    pub sway: f32,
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
            shades: 0.0,
            glint: 0.0,
            spin: 0.0,
            hands: [0.0; 2],
            sway: 0.0,
        }
    }
}

/// Durée de la montée des « z ».
pub(super) const ZZZ: f32 = 4.0;

/// Arc de saut : 0 au départ et à l'arrivée, 1 au sommet.
pub(super) fn arc(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    4.0 * t * (1.0 - t)
}

/// Un saut : élan, vol, réception. `t` de 0 à 1. Renvoie (hauteur, écrasement).
pub(super) fn jump(t: f32, height: f32) -> (f32, f32) {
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

/// Avancement de `t` entre deux instants, de 0 à 1.
pub(super) fn between(t: f32, from: f32, to: f32) -> f32 {
    ((t - from) / (to - from)).clamp(0.0, 1.0)
}

/// Attitude de fond d'une humeur au temps `time` (secondes). `asleep` : depuis combien de temps
/// elle dort. `still` : animations réduites, rien ne dépend du temps.
pub(super) fn posture(mood: Mood, asleep: Option<f32>, time: f64, since: f32, still: bool) -> Pose {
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
        Mood::Sorry => Pose { eyes: Eyes::Open(0.72), mouth: Mouth::Sad, look: vec2(0.0, 0.9), ears: -1.0, squash: 0.07, ..Pose::default() },
    }
}

/// Applique un geste (avancement `t`, de 0 à 1) à l'attitude de fond.
pub(super) fn gesture(mut p: Pose, act: Act, t: f32) -> Pose {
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
        Act::Arrive => {
            // Le haut de la tête apparaît, elle regarde des deux côtés, puis saute sur le bord.
            let peek = ease::out_cubic(between(t, 0.0, 0.22));
            let up = between(t, 0.58, 0.86);
            p = Pose { eyes: Eyes::Open(1.1), ears: 0.5, look: vec2((between(t, 0.24, 0.56) * TAU).sin(), -0.1), ..Pose::default() };
            p.lift = lerp(-32.0, -9.5, peek) + 9.5 * ease::out_cubic(up) + 5.0 * arc(up);
            p.squash = 0.15 * (between(t, 0.86, 1.0) * PI).sin() - 0.06 * arc(up);
        }

        Act::Shiver => {
            let cold = between(t, 0.0, 0.08) * (1.0 - between(t, 0.5, 0.58));
            let out = between(t, 0.58, 1.0);
            p.shake = 0.9 * cold * (secs * TAU * 10.0).sin();
            p.squash += 0.06 * cold;
            p.ears -= 0.7 * cold;
            if cold > 0.5 {
                (p.eyes, p.mouth) = (Eyes::Closed, Mouth::Flat);
            } else if out > 0.0 && out < 0.6 {
                p.mouth = Mouth::Round(1.2);
            }
            p.extra = Extra::Puff(out);
        }
        Act::Snowfall => {
            // Elle suit les flocons, louche sur celui de son nez, puis éternue.
            let (watch, itch, sneeze) = (between(t, 0.0, 0.1) * (1.0 - between(t, 0.55, 0.62)), between(t, 0.62, 0.8), between(t, 0.8, 0.92));
            p.look = vec2(0.8 * (secs * 1.9).sin(), -0.95) * watch;
            p.ears += 0.5 * watch;
            p.extra = Extra::Flakes(t);
            if itch > 0.0 && sneeze <= 0.0 {
                p.look = vec2(0.0, 0.35);
                p.eyes = if itch < 0.45 { Eyes::Open(1.2) } else { Eyes::Closed };
                p.mouth = Mouth::Round(0.8 + 1.4 * between(itch, 0.45, 1.0));
                p.squash = -0.07 * between(itch, 0.4, 1.0);
            } else if sneeze > 0.0 && sneeze < 1.0 {
                (p.eyes, p.mouth) = (Eyes::Closed, Mouth::Flat);
                p.squash = 0.17 * (1.0 - sneeze);
                p.shake = 1.6 * (1.0 - sneeze) * (sneeze * TAU * 2.0).sin();
                p.ears = -0.8 * (1.0 - sneeze);
            }
        }
        Act::Skate { from, to } => {
            let dir = (from - to).signum();
            let brake = between(t, 0.78, 0.92) * (1.0 - between(t, 0.92, 1.0));
            p.lean += dir * (0.17 * hold * (1.0 - between(t, 0.7, 0.82)) - 0.13 * brake);
            p.look = vec2(dir * 0.9, 0.0) * hold;
            p.ears -= 0.55 * hold;
            p.squash += 0.05 * hold;
            p.mouth = if brake > 0.3 { Mouth::Round(1.1) } else { Mouth::Cat };
            // Deux poussées, une jambe après l'autre.
            let push = |a: f32, b: f32| 2.4 * arc(between(t, a, b));
            p.feet = [push(0.05, 0.28), push(0.25, 0.48)];
            p.tail = 0.6 * (secs * TAU * 0.9).sin() * hold;
            p.extra = Extra::Ice { dir, force: arc(t).max(brake), secs };
        }
        Act::Cocoa => {
            let sip = between(t, 0.3, 0.4) * (1.0 - between(t, 0.68, 0.78));
            p.paws = Some([1.6 + 2.6 * sip; 2]);
            p.look = vec2(0.0, 0.6 * (1.0 - sip)) * hold;
            if sip > 0.4 {
                p.eyes = Eyes::Happy;
            } else if t > 0.78 {
                p.eyes = Eyes::Happy;
                p.tail = (secs * TAU * 1.6).sin() * hold;
            }
            p.ears += 0.3 * hold;
            p.extra = Extra::Mug { held: hold, raise: 2.6 * sip, secs };
        }

        Act::Shades => {
            let on = between(t, 0.0, 0.14);
            let off = between(t, 0.88, 1.0);
            p.shades = if off > 0.0 { 1.0 - ease::in_cubic(off) } else { ease::out_back(on, 1.4) };
            p.glint = between(t, 0.3, 0.55);
            let cool = between(t, 0.14, 0.24) * (1.0 - between(t, 0.8, 0.88));
            p.squash += 0.08 * (between(t, 0.12, 0.22) * PI).sin();
            p.lean += 0.07 * cool * (secs * TAU * 0.55).sin();
            p.tail = (secs * TAU * 0.9).sin() * cool;
            p.ears += 0.25 * cool;
            p.look = Vec2::ZERO;
        }
        Act::Ball => {
            // Elle tombe du haut, rebondit quatre fois, repart.
            let phase = t * 4.0 + 0.5;
            let f = phase.fract();
            let hit = (1.0 - f.min(1.0 - f) / 0.14).clamp(0.0, 1.0);
            let alpha = (t * 9.0).min((1.0 - t) * 9.0).clamp(0.0, 1.0);
            p.squash += 0.12 * hit;
            p.look = vec2(0.0, -1.0) * hold;
            p.ears -= 0.5 * hit;
            p.eyes = if hit > 0.3 { Eyes::Happy } else { Eyes::Open(1.1) };
            p.tail = (secs * TAU * 1.4).sin() * hold;
            p.extra = Extra::Ball { height: 9.0 * arc(f), spin: phase * 0.45, alpha };
        }
        Act::Surf { from, to } => {
            let dir = (from - to).signum();
            p.lift = (3.0 + 0.9 * (secs * TAU * 1.1).sin()) * hold;
            p.lean += (0.09 * dir + 0.06 * (secs * TAU * 0.8).sin()) * hold;
            p.look = vec2(dir * 0.9, 0.0) * hold;
            p.ears -= 0.45 * hold;
            p.tail = 0.8 * (secs * TAU * 1.3).sin() * hold;
            p.extra = Extra::Wave { dir, force: hold, secs };
        }
        Act::Cone => {
            let lick = between(t, 0.2, 0.28) * (1.0 - between(t, 0.72, 0.8));
            let beat = (secs * TAU * 1.5).sin();
            p.paws = Some([1.2 + 1.0 * lick; 2]);
            p.squash += 0.025 * beat * lick;
            p.eyes = if lick > 0.5 || t > 0.8 { Eyes::Happy } else { p.eyes };
            p.look = vec2(0.0, 0.5) * hold * (1.0 - lick);
            p.tail = (secs * TAU * 1.3).sin() * hold;
            p.extra = Extra::Cone { held: hold, raise: lick * (1.0 + 0.6 * beat.max(0.0)), lick: lick > 0.5 && beat > 0.0 };
        }
        _ => return play::gesture(p, act, t, secs, hold),
    }
    p
}
