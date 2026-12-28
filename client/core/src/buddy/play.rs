//! Gestes de jeu : dans la neige de la saisie ([`super::snow`]) et avec l'utilisateur. Comme dans
//! `pose.rs`, des nombres seulement ; ce qui se passe autour d'elle (gerbes, boules, traces) est
//! déclenché par `Buddy::cue`.

use std::f32::consts::{PI, TAU};

use egui::vec2;

use super::pose::{Act, DIVE_IN, Extra, Eyes, FREE, LANDED, Mouth, PEEK, PUT_AWAY, Pose, RELEASE, SHRUG, TAKEN, TOSSED, TUNNEL, arc, between, jump};
use crate::motion::{ease, lerp};

/// Assez bas pour disparaître tout entière, bonnet compris.
pub(super) const UNDER: f32 = -38.0;

/// Tête en bas, enfoncée jusqu'à l'écharpe.
const HEAD_DOWN: f32 = -12.5;

/// Tas de neige qui l'ensevelit : demi-largeur, et hauteur à l'avancement `t` du geste.
pub(super) const HEAP: f32 = 19.0;
pub(super) fn heap(t: f32) -> f32 {
    // Il remue, s'affaisse quand sa tête en sort, puis s'éparpille.
    let stir = between(t, 0.19, 0.22) * (1.0 - between(t, 0.32, PEEK));
    let there = ease::out_cubic(between(t, 0.0, 0.06)) * (1.0 - ease::out_cubic(between(t, FREE, FREE + 0.09)));
    there * (28.0 - 9.5 * ease::out_cubic(between(t, PEEK, PEEK + 0.09)) + 1.6 * stir * (t * TAU * 21.0).sin())
}

/// Elle ressort de la neige d'un petit bond ; `t` de 0 à 1.
fn surge(p: &mut Pose, t: f32) {
    let up = ease::out_cubic(between(t, 0.0, 0.75));
    p.lift = lerp(UNDER, 0.0, up) + 6.0 * arc(between(t, 0.35, 0.9));
    p.squash = 0.14 * (between(t, 0.86, 1.0) * PI).sin();
    p.eyes = if t < 0.55 { Eyes::Closed } else { Eyes::Happy };
    p.ears = 0.7 * arc(t);
}

/// Présence d'un livre ou d'une console qu'elle sort, puis range.
fn taken(t: f32) -> f32 {
    ease::out_cubic(between(t, 0.0, TAKEN)) * (1.0 - ease::in_cubic(between(t, PUT_AWAY, 1.0)))
}

/// Un clignement de temps en temps, pendant un long geste.
fn wink(secs: f32) -> f32 {
    if (secs + 1.0) % 3.4 < 0.13 { 0.1 } else { 1.0 }
}

/// Lève la patte de ce côté à la hauteur `h`.
fn raise(p: &mut Pose, dir: f32, h: f32) {
    p.hands[(dir > 0.0) as usize] = h;
}

/// Applique un geste de jeu ; `t` : avancement, `secs` : secondes, `hold` : entrée et sortie en
/// douceur.
pub(super) fn gesture(mut p: Pose, act: Act, t: f32, secs: f32, hold: f32) -> Pose {
    match act {
        Act::Shake => {
            p.shake = 1.7 * hold * (secs * TAU * 8.0).sin();
            p.twitch = 0.3 * hold * (secs * TAU * 8.0).cos();
            p.squash += 0.07 * hold;
            p.ears -= 0.4 * hold;
            p.tail = (secs * TAU * 4.0).sin() * hold;
            p.eyes = if t > 0.1 && t < 0.85 { Eyes::Closed } else { p.eyes };
        }
        Act::Kick(dir) => {
            let (back, shot) = (between(t, 0.1, 0.36), between(t, 0.36, 0.5));
            let after = 1.0 - between(t, 0.55, 0.75);
            p.lean += dir * (-0.1 * back + 0.2 * shot) * after;
            p.feet[(dir > 0.0) as usize] = (2.0 * back + 2.6 * shot) * after;
            p.look = vec2(dir * 0.9, 0.5 - 0.9 * shot) * hold;
            p.ears += 0.4 * shot * after;
            if t > 0.6 {
                p.eyes = Eyes::Happy;
                p.tail = (secs * TAU * 1.8).sin() * hold;
            }
        }
        Act::Throw(dir) => {
            // Elle se baisse, tasse la boule, arme, lance, regarde où elle tombe.
            let low = between(t, 0.0, 0.12) * (1.0 - between(t, 0.26, 0.34));
            let (armed, shot) = (between(t, 0.3, 0.46), between(t, 0.46, 0.56));
            let after = 1.0 - between(t, 0.62, 0.78);
            p.squash += 0.12 * low;
            p.lean += dir * (0.08 * low - 0.13 * armed + 0.3 * shot) * after;
            p.look = if low > 0.3 { vec2(dir * 0.6, 0.9) } else { vec2(dir * 0.95, -0.3) * hold };
            raise(&mut p, dir, (0.25 * low).max(armed) * after);
            p.sway = dir * (-0.5 * armed + 1.3 * shot) * after;
            p.ears += 0.3 * armed * after;
            if t < RELEASE {
                p.extra = Extra::Snowball(between(t, 0.06, 0.28));
            } else if t > 0.7 {
                p.eyes = Eyes::Happy;
                p.tail = (secs * TAU * 1.8).sin() * hold;
            }
        }
        Act::Struck(dir) => {
            // Le choc, la surprise, elle se secoue la tête, et elle rit.
            let shock = 1.0 - between(t, 0.0, 0.18);
            let rub = between(t, 0.38, 0.44) * (1.0 - between(t, 0.6, 0.66));
            let laugh = between(t, 0.66, 0.72) * (1.0 - between(t, 0.94, 1.0));
            let on = between(t, 0.0, 0.03);
            p.lean += dir * 0.2 * shock * on;
            p.squash += 0.12 * shock * on + 0.05 * laugh * (secs * TAU * 4.0).sin();
            p.shake = 1.5 * rub * (secs * TAU * 7.0).sin();
            p.ears = -0.8 * (1.0 - between(t, 0.6, 0.7)) * on;
            p.eyes = if t < 0.2 || rub > 0.2 { Eyes::Closed } else if t < 0.4 { Eyes::Open(1.2) } else { Eyes::Happy };
            p.mouth = if t < 0.4 { Mouth::Round(1.1) } else { Mouth::Cat };
            p.tail = (secs * TAU * 2.2).sin() * laugh;
            p.look = vec2(0.0, 0.0);
            p.extra = Extra::Splat(1.0 - between(t, 0.36, 0.6));
        }
        Act::Buried => {
            // Plus rien ; ça remue ; la tête sort du tas, regarde à gauche, à droite ; elle se
            // secoue et saute dehors.
            let (peek, out) = (ease::out_cubic(between(t, PEEK, PEEK + 0.09)), between(t, FREE, 0.9));
            let shrug = between(t, SHRUG, SHRUG + 0.02) * (1.0 - between(t, FREE - 0.03, FREE));
            let glad = between(t, 0.9, 0.93) * (1.0 - between(t, 0.97, 1.0));
            let down = -17.0 * between(t, 0.0, 0.05);
            p.lift = if t < FREE { lerp(down, 13.0, peek) } else { lerp(13.0, 0.0, out) + 9.0 * arc(out) };
            p.shake = 1.6 * shrug * (secs * TAU * 8.0).sin();
            p.lean = 0.1 * between(t, PEEK + 0.1, PEEK + 0.13) * (1.0 - between(t, SHRUG - 0.04, SHRUG)) * if t < 0.54 { -1.0 } else { 1.0 };
            p.look = vec2(if t < 0.47 || t > SHRUG { 0.0 } else if t < 0.54 { -1.0 } else { 1.0 }, -0.1);
            p.ears = if t < PEEK { -0.8 * between(t, 0.0, 0.05) } else { lerp(-0.8, 0.6, peek) * (1.0 - between(t, 0.93, 1.0)) };
            p.eyes = if t < PEEK + 0.03 || shrug > 0.2 { Eyes::Closed } else if t < SHRUG { Eyes::Open(1.2) } else { Eyes::Happy };
            p.mouth = if t < SHRUG { Mouth::Round(1.0) } else { Mouth::Cat };
            p.squash = 0.13 * (between(t, 0.89, 0.95) * PI).sin();
            p.tail = (secs * TAU * 2.0).sin() * glad;
        }
        Act::Dive => {
            if t < DIVE_IN {
                // L'élan, puis le saut et la culbute.
                let up = between(t, 0.08, DIVE_IN);
                p.squash += 0.16 * (between(t, 0.0, 0.08) * PI).sin();
                p.spin = PI * ease::in_out_cubic(up);
                p.lift = lerp(0.0, HEAD_DOWN, up) + 19.0 * arc(up);
                p.eyes = Eyes::Happy;
                p.ears = -0.6 * up;
            } else if t < 0.8 {
                // La tête dans la neige, les pattes en l'air.
                let fuss = between(t, 0.32, 0.38) * (1.0 - between(t, 0.6, 0.66));
                let sink = between(t, 0.68, 0.8);
                p.spin = PI;
                p.lift = lerp(HEAD_DOWN, UNDER, ease::in_cubic(sink));
                p.feet = [0.0, 0.5].map(|k| 3.2 * fuss * arc(((secs * 2.4 + k) % 1.0) * 2.0));
                p.lean = 0.09 * fuss * (secs * TAU * 1.2).sin();
                p.tail = 0.9 * fuss * (secs * TAU * 1.9).sin();
            } else {
                surge(&mut p, between(t, 0.8, 1.0));
            }
        }
        Act::Tunnel { from, to } => {
            let dir = (from - to).signum();
            if t < TUNNEL.0 {
                let down = between(t, 0.07, TUNNEL.0);
                p.squash += 0.12 * (between(t, 0.0, 0.07) * PI).sin();
                p.lift = 5.0 * arc(between(t, 0.07, 0.13)) + UNDER * ease::in_cubic(down);
                p.look = vec2(dir * 0.8, 0.5);
                p.ears = -0.6 * down;
            } else if t < TUNNEL.1 {
                p.lift = UNDER;
            } else {
                surge(&mut p, between(t, TUNNEL.1, 1.0));
            }
        }
        Act::Build { from, side } => {
            let built = lerp(from, 1.0, between(t, 0.03, 0.9));
            let done = between(t, 0.9, 0.94);
            let roll = (secs * TAU * 0.9).sin();
            p.look = vec2(side * 0.9, 0.55 - 0.9 * between(built, 0.4, 0.8)) * hold;
            p.lean += side * (0.09 + 0.05 * roll) * hold * (1.0 - done);
            if built < 0.45 {
                // Elle roule la boule du bas.
                p.paws = Some([1.0 + 1.6 * roll.max(0.0), 1.0 + 1.6 * (-roll).max(0.0)]);
                p.feet = [1.4 * roll.max(0.0), 1.4 * (-roll).max(0.0)];
            } else if done <= 0.0 {
                // La tête, puis les yeux et la carotte, à bout de patte.
                raise(&mut p, side, (0.45 + 0.2 * roll.abs()) * between(built, 0.45, 0.52) * (1.0 - between(t, 0.86, 0.9)) * hold);
                p.lift += 1.6 * roll.abs() * hold;
            } else {
                let (lift, squash) = jump(between(t, 0.92, 1.0), 5.0);
                (p.lift, p.squash) = (lift, squash);
                p.eyes = Eyes::Happy;
                p.tail = (secs * TAU * 2.2).sin() * hold;
            }
        }
        Act::Sled { from, to } => {
            let dir = (from - to).signum();
            let on = between(t, 0.0, 0.1) * (1.0 - between(t, 0.92, 1.0));
            let run = arc(t).sqrt();
            p.lift = (4.4 + 0.5 * run * (secs * TAU * 3.0).sin()) * on;
            p.lean += -dir * 0.1 * run * on;
            p.look = vec2(dir * 0.9, 0.0) * on;
            p.ears -= 0.7 * run * on;
            p.eyes = if t > 0.2 && t < 0.85 { Eyes::Happy } else { p.eyes };
            p.tail = 0.5 * (secs * TAU * 1.5).sin() * on;
            p.extra = Extra::Sled { dir, force: on, secs: secs * run };
        }
        Act::Shovel(side) => {
            let swing = (t * 3.0).fract();
            let push = arc(between(swing, 0.0, 0.5));
            p.lean += side * (0.12 * push - 0.05 * arc(between(swing, 0.45, 0.9))) * hold;
            p.squash += 0.05 * push * hold;
            p.look = vec2(side * 0.9, 0.5 - 0.8 * between(swing, 0.4, 0.7)) * hold;
            p.paws = Some([1.4 + 1.6 * arc(between(swing, 0.4, 0.9)); 2]);
            p.extra = Extra::Shovel { side, held: hold, swing };
        }
        Act::Taste => {
            let wait = between(t, 0.04, 0.14) * (1.0 - between(t, 0.6, 0.66));
            p.look = vec2(0.5 * (secs * 2.6).sin() * (1.0 - between(t, 0.35, 0.6)), -1.0) * wait;
            p.ears += 0.5 * wait;
            p.lean += 0.05 * (secs * 2.6).sin() * wait;
            p.eyes = if t > 0.64 { Eyes::Happy } else { Eyes::Open(1.12) };
            p.mouth = if wait > 0.3 { Mouth::Round(1.5) } else { Mouth::Cat };
            p.tail = (secs * TAU * 1.8).sin() * between(t, 0.66, 0.72) * hold;
            p.extra = Extra::Morsel(t);
        }

        Act::Hello(side) => {
            raise(&mut p, side, hold);
            p.sway = 0.42 * (secs * TAU * 1.9).sin() * hold;
            p.lean += -0.05 * side * hold;
            p.ears += 0.5 * hold;
            p.look = vec2(0.0, -0.2) * hold;
            p.eyes = if t > 0.35 && t < 0.8 { Eyes::Happy } else { p.eyes };
            p.tail = 0.7 * (secs * TAU * 1.5).sin() * hold;
        }
        Act::Flip => {
            let up = between(t, 0.16, 0.82);
            p.squash += 0.18 * (between(t, 0.0, 0.16) * PI).sin() + 0.16 * (between(t, 0.82, 1.0) * PI).sin();
            p.lift = 21.0 * arc(up);
            p.spin = if up < 1.0 { TAU * lerp(ease::in_out_cubic(up), up, 0.4) } else { 0.0 };
            p.eyes = Eyes::Happy;
            p.ears = -0.5 * arc(up);
            p.look = vec2(0.0, 0.0);
        }
        Act::Purr => {
            p.eyes = Eyes::Happy;
            p.mouth = Mouth::Cat;
            p.ears = -0.5 * hold;
            // Le ronronnement : un tremblement à peine visible.
            p.squash += (0.07 + 0.012 * (secs * TAU * 11.0).sin()) * hold;
            p.lean += 0.08 * (secs * TAU * 0.6).sin() * hold;
            p.tail = (secs * TAU * 0.7).sin() * hold;
            p.extra = Extra::Hearts(t);
        }
        Act::Dizzy => {
            p.eyes = if t < 0.88 { Eyes::Dizzy(secs * 7.0) } else { Eyes::Open(1.0) };
            p.mouth = Mouth::Round(0.9);
            p.ears = -0.6 * hold;
            p.lean += 0.14 * (secs * TAU * 0.75).sin() * hold;
            p.shake = 1.6 * (secs * TAU * 0.75).cos() * hold * between(t, 0.0, 0.1);
            p.look = vec2(0.0, 0.0);
            p.extra = Extra::Stars { secs, alpha: hold };
        }
        Act::Slide { from, to } => {
            let dir = (from - to).signum();
            let fast = 1.0 - between(t, 0.1, 0.85);
            p.lean += -dir * 0.2 * fast * hold;
            p.squash += 0.05 * fast * hold;
            p.ears -= 0.8 * fast * hold;
            p.look = vec2(dir * 0.9, -0.1) * hold;
            p.eyes = if t < 0.7 { Eyes::Open(1.25) } else { Eyes::Happy };
            p.mouth = if t < 0.7 { Mouth::Round(1.2) } else { Mouth::Cat };
            p.extra = Extra::Ice { dir, force: fast * hold, secs };
        }
        Act::Drop(height) => {
            let fall = between(t, 0.0, LANDED);
            p.lift = height * (1.0 - fall * fall);
            p.squash = (0.12 + 0.004 * height).min(0.23) * (between(t, LANDED, 1.0) * PI).sin();
            p.eyes = if t < LANDED { Eyes::Open(1.25) } else { Eyes::Closed };
            p.ears = 0.9 * (1.0 - fall) - 0.5 * (between(t, LANDED, 1.0) * PI).sin();
            p.mouth = if t < LANDED { Mouth::Round(1.1) } else { Mouth::Cat };
        }
        Act::Catch => {
            let (seen, read) = (1.0 - between(t, 0.22, 0.3), between(t, 0.28, 0.36) * (1.0 - between(t, 0.74, 0.8)));
            let (lift, squash) = jump(between(t, 0.12, 0.36), 6.0);
            p.lift += lift;
            p.squash += squash;
            p.look = vec2(0.35 * (secs * TAU * 0.9).sin() * read, 0.8 * read - 1.0 * seen) * hold;
            p.eyes = if t > 0.8 { Eyes::Happy } else { Eyes::Open(1.12) };
            p.ears += 0.5 * hold;
            p.paws = (t > 0.24 && t < 0.86).then_some([2.6; 2]);
            p.tail = (secs * TAU * 1.8).sin() * between(t, 0.8, 0.86) * hold;
            p.extra = Extra::Paper(t);
        }
        Act::Send(dir) => {
            let (armed, shot) = (between(t, 0.0, 0.2), between(t, 0.22, TOSSED));
            let after = 1.0 - between(t, 0.6, 0.75);
            raise(&mut p, dir, armed * after);
            p.sway = dir * (-0.45 * armed + shot) * after;
            p.lean += dir * (-0.08 * armed + 0.2 * shot) * after;
            p.look = vec2(dir * 0.6, -0.95) * hold;
            p.ears += 0.5 * hold;
            p.extra = Extra::Plane { t, dir };
        }
        Act::Gasp => {
            let (lift, squash) = jump(between(t, 0.0, 0.4), 4.0);
            p.lift += lift;
            p.squash += squash;
            p.eyes = Eyes::Open(1.0 + 0.32 * hold);
            p.mouth = Mouth::Round(1.0 + 0.6 * hold);
            p.ears = hold;
        }
        Act::Read => {
            let held = taken(t);
            let turn = [0.3, 0.62].map(|k| between(t, k, k + 0.05)).into_iter().find(|u| *u > 0.0 && *u < 1.0).unwrap_or(0.0);
            // Ses yeux suivent les lignes ; une surprise, puis un passage drôle.
            let line = (secs / 1.5).fract();
            let scan = if line < 0.86 { lerp(-1.0, 1.0, line / 0.86) } else { lerp(1.0, -1.0, (line - 0.86) / 0.14) };
            let gasp = between(t, 0.44, 0.455) * (1.0 - between(t, 0.53, 0.55));
            let laugh = between(t, 0.75, 0.765) * (1.0 - between(t, 0.86, 0.88));
            p.look = vec2(0.8 * scan * (1.0 - gasp), 0.8) * held;
            p.eyes = if laugh > 0.5 { Eyes::Happy } else { Eyes::Open(wink(secs) * (1.0 + 0.25 * gasp)) };
            p.mouth = if gasp > 0.4 { Mouth::Round(1.1) } else { Mouth::Cat };
            p.ears += 0.2 * held + 0.7 * gasp;
            p.squash += 0.05 * laugh * (secs * TAU * 3.0).sin();
            p.lean += 0.035 * (secs * TAU * 0.12).sin() * held;
            p.tail = (0.5 * (secs * TAU * 0.4).sin() + 0.5 * laugh * (secs * TAU * 2.0).sin()) * held;
            // Une patte accompagne la page.
            p.paws = Some([1.5 * held, 1.5 * held + 3.0 * arc(turn)]);
            p.extra = Extra::Book { held, turn };
        }
        Act::Game(won) => {
            let held = taken(t);
            let over = between(t, 0.78, 0.8) * (1.0 - between(t, 0.92, 0.945));
            let play = held * (1.0 - over);
            // Elle se penche dans les virages, et passe tout près d'un obstacle.
            let bend = (secs * TAU * 0.23).sin() * (0.65 + 0.35 * (secs * TAU * 0.61).cos());
            let close = between(t, 0.42, 0.435) * (1.0 - between(t, 0.5, 0.52));
            p.lean += 0.15 * bend * play;
            p.look = vec2(0.55 * bend * play, 0.35 * held);
            p.eyes = Eyes::Open(wink(secs) * (1.0 + 0.28 * close));
            p.mouth = if close > 0.4 { Mouth::Round(1.0) } else if held > 0.5 { Mouth::Flat } else { Mouth::Cat };
            p.ears += (0.15 + 0.7 * close) * play;
            p.tail = 0.35 * (secs * TAU * 0.5).sin() * play;
            let mut raise = 0.0;
            if over > 0.3 && won {
                (p.eyes, p.mouth) = (Eyes::Happy, Mouth::Cat);
                raise = 1.5 * over * (0.6 + 0.4 * (secs * TAU * 2.6).sin());
                p.squash += 0.05 * over * (secs * TAU * 2.6).sin();
                p.tail = (secs * TAU * 2.2).sin() * over;
                p.ears += 0.6 * over;
            } else if over > 0.3 {
                (p.eyes, p.mouth) = (Eyes::Open(0.72), Mouth::Sad);
                p.ears -= over;
                p.squash += 0.06 * over;
                p.shake = 1.4 * (1.0 - between(t, 0.8, 0.83)) * (secs * TAU * 8.0).sin() * over;
            }
            // Les pouces, chacun à son rythme.
            let press = |beat: f32, k: f32| 1.0 * arc((secs * beat + k).fract()) * play;
            p.paws = Some([0.2 * held + raise + press(2.3, 0.0), 0.2 * held + raise + press(3.4, 0.4)]);
            p.extra = Extra::Console { held, raise, secs, glee: if won { over } else { 0.0 } };
        }
        _ => {}
    }
    p
}

/// Un fichier survole la fenêtre : elle le guette, prête à l'attraper.
pub(super) fn ready_to_catch(p: &mut Pose, now: f64, still: bool) {
    let bob = if still { 0.0 } else { (now * 1.4 % 1.0) as f32 };
    *p = Pose { eyes: Eyes::Open(1.2), mouth: Mouth::Round(1.0), ears: 1.0, look: vec2(0.0, -1.0), lift: 2.0 * arc(bob), hands: [1.0; 2], sway: if still { 0.0 } else { 0.3 * (now * 5.0).sin() as f32 }, ..Pose::default() };
}

/// Tenue en l'air par l'utilisateur, à la hauteur `up`, tirée à la vitesse `pull` (-1 à 1).
pub(super) fn dangling(up: f32, pull: f32, now: f64) -> Pose {
    let swing = (now * 7.0).sin() as f32;
    let high = (up / 30.0).clamp(0.0, 1.0);
    Pose {
        eyes: Eyes::Open(1.2),
        mouth: Mouth::Round(1.1),
        lift: up,
        squash: -0.08 - 0.05 * high,
        lean: (0.28 * pull + 0.04 * swing * high).clamp(-0.35, 0.35),
        feet: [-2.0 - 0.9 * swing * high, -2.0 + 0.9 * swing * high],
        ears: -0.5,
        tail: 0.5 * swing * high,
        ..Pose::default()
    }
}
