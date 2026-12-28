//! Les boules de neige et leur petite physique. Le pointeur qui passe dans la couche en roule une
//! sous lui, de plus en plus grosse ; un glissement la saisit, ou prend une poignée ; lâchée,
//! elle part avec l'élan du pointeur. Une boule vive éclate sur ce qu'elle touche, une boule
//! douce se pose et roule. Une boule posée sur une autre fait un bonhomme, que la créature vient
//! finir ; une très grosse l'ensevelit. Les siennes suivent les mêmes lois.

use egui::{Context, CursorIcon, Id, Pos2, Rect, Role, Sense, Ui, Vec2, WidgetInfo, pos2, vec2};

use super::{Snow, draw, with};
use crate::motion;

/// Pesanteur des boules (points par seconde, chaque seconde).
const WEIGHT: f32 = 700.0;
/// Rayon d'une boule qui se forme, d'une poignée, et de la plus grosse boule.
const SEED: f32 = 2.0;
const HANDFUL: f32 = 3.2;
const LARGE: f32 = 12.0;
/// À partir de ce rayon, elle l'ensevelit.
const BURIES: f32 = 8.0;
/// Chemin du pointeur dans la neige avant qu'une boule s'y forme.
const BUD: f32 = 12.0;
/// Part de la neige ramassée qui reste sur la boule.
const STICKY: f32 = 0.22;
/// Plus lente que cela, une boule se pose au lieu d'éclater.
const GENTLE: f32 = 320.0;
const FASTEST: f32 = 1500.0;
/// Rayon à partir duquel une boule posée peut en porter une autre.
const SOLID: f32 = 4.0;
/// Avancement d'un bonhomme fait de deux boules : il lui manque le visage et les bras.
pub(super) const STACKED: f32 = 0.7;
/// Vie d'une boule posée, et nombre de boules à la fois.
const LIFE: f64 = 480.0;
const MOST: usize = 10;
/// Demi-largeur de la créature, à sa taille.
const HER: f32 = 12.5;

/// Libellé d'une boule posée (lecteurs d'écran, tests).
pub const LABEL: &str = "Boule de neige";

pub(super) struct Ball {
    key: u32,
    pub at: Pos2,
    pub speed: Vec2,
    pub r: f32,
    /// De combien elle a tourné en roulant (radians).
    turn: f32,
    /// Lancée par la créature : elle ne la reçoit pas.
    hers: bool,
    /// Lancée vers le pointeur, elle éclate à cette heure.
    fuse: f64,
    /// Posée : distance au bout droit du bord, et depuis quand.
    rest: Option<(f32, f64)>,
}

/// La poignée que tient l'utilisateur.
#[derive(Clone, Copy)]
pub(super) struct Hand {
    pub at: Pos2,
    pub r: f32,
    turn: f32,
    speed: Vec2,
}

/// Comment une boule l'a touchée.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::buddy) struct Hit {
    /// Côté de l'écran où elle allait.
    pub dir: f32,
    /// Lancée, et non posée doucement sur sa tête.
    pub hard: bool,
    /// Assez grosse pour l'ensevelir.
    pub big: bool,
}

/// Vitesse de départ pour aller de `from` à `to` en `secs` secondes.
fn toward(from: Pos2, to: Pos2, secs: f32) -> Vec2 {
    (to - from) / secs - vec2(0.0, WEIGHT * secs / 2.0)
}

impl Ball {
    pub fn resting(&self) -> bool {
        self.rest.is_some()
    }

    pub fn moving(&self) -> bool {
        self.rest.is_none() || self.speed.x != 0.0
    }

    /// Rayon dessiné : posée, elle fond doucement.
    pub fn shown(&self, now: f64) -> f32 {
        let age = self.rest.map_or(0.0, |(_, t)| ((now - t) / LIFE).clamp(0.0, 1.0) as f32);
        self.r * (1.0 - 0.6 * age.powi(3))
    }
}

impl Snow {
    fn launch(&mut self, at: Pos2, speed: Vec2, r: f32, hers: bool, fuse: f64) {
        if self.balls.len() >= MOST {
            self.balls.remove(0);
        }
        self.count = self.count.wrapping_add(1);
        self.balls.push(Ball { key: self.count, at, speed, r, hers, fuse, turn: 0.0, rest: None });
    }

    /// Un clic à la distance `x` : une boule part toute seule vers la créature.
    pub(super) fn user_ball(&mut self, x: f32, now: f64) {
        let Some(from) = self.surface(x) else { return };
        if let Some(b) = self.take(x) {
            return self.lob(b.at, b.r);
        }
        self.drift.press(x, 4.0, 0.8);
        if motion::enabled() {
            self.burst(from, 5, 0.6, 0.0, now);
            self.lob(from, HANDFUL);
        }
    }

    /// Lance une boule de `from` sur la créature, ou plus loin dans la neige si elle n'est pas là.
    fn lob(&mut self, from: Pos2, r: f32) {
        let Some((edge, _)) = self.ledge.filter(|_| motion::enabled()) else { return };
        let to = match self.buddy {
            Some((x, top)) => pos2(edge.right() - x, top + 14.0 * self.size),
            None => pos2(from.x + if from.x < edge.center().x { 130.0 } else { -130.0 }, edge.top()),
        };
        self.launch(from, toward(from, to, 0.3 + (to.x - from.x).abs() / 900.0), r, false, f64::INFINITY);
    }

    /// Une boule de la créature : vers le pointeur (`target`), où elle éclate, ou dans la neige à
    /// la distance `x`.
    pub(super) fn her_ball(&mut self, from: Pos2, target: Option<Pos2>, x: f32, now: f64) {
        let ground = self.surface(x.clamp(12.0, (self.drift.width - 12.0).max(12.0)));
        let Some(to) = target.or(ground) else { return };
        let secs = 0.28 + from.distance(to) / 900.0;
        let fuse = if target.is_some() { now + secs as f64 } else { f64::INFINITY };
        self.launch(from, toward(from, to, secs), HANDFUL, true, fuse);
    }

    // --- Sous le pointeur ---

    /// Ôte la boule posée à la distance `x`.
    fn take(&mut self, x: f32) -> Option<Ball> {
        let i = self.balls.iter().position(|b| b.rest.is_some_and(|(at, _)| (at - x).abs() < b.r + 1.5))?;
        Some(self.balls.remove(i))
    }

    /// Centre d'une boule de rayon `r` posée à la distance `x`.
    fn on_top(&self, edge: Rect, x: f32, r: f32) -> Pos2 {
        pos2(edge.right() - x, edge.top() - self.drift.depth(x).min(3.0) - r * 0.75)
    }

    /// Roule une boule de rayon `r` d'une distance à l'autre : elle ramasse la couche sur son
    /// chemin. Rend son rayon.
    fn gather(&mut self, from: f32, to: f32, r: f32, now: f64) -> f32 {
        let steps = ((to - from).abs() / 6.0).ceil().max(1.0);
        let taken: f32 = (1..=steps as usize).map(|i| self.drift.press(motion::lerp(from, to, i as f32 / steps), r * 0.8, 0.9)).sum();
        if taken > 5.0
            && let Some(at) = self.surface(to)
        {
            self.burst(at, 1, 0.5, (to - from).signum(), now);
        }
        (r * r + STICKY * taken).sqrt().min(LARGE.max(r))
    }

    /// Ce qui arrête une boule qui roule : la créature, les bonshommes (place, demi-largeur).
    fn hurdles(&self) -> Vec<(f32, f32)> {
        let men = self.men.iter().map(|m| (m.x, 5.5 * m.size));
        men.chain(self.buddy.map(|(x, _)| (x, HER * self.size))).collect()
    }

    /// Le pointeur passe de `from` à `to` dans la couche sans appuyer : une boule se forme et
    /// roule sous lui, où il n'a plus qu'à la saisir.
    fn trail(&mut self, from: Pos2, to: Pos2, now: f64) {
        let Some((edge, _)) = self.ledge else { return };
        let (was, x) = (edge.right() - from.x, edge.right() - to.x);
        let moved = (x - was).abs();
        let on_the_way = |at: f32, r: f32| (was.min(x) - r..=was.max(x) + r).contains(&at);
        let found = self.balls.iter().position(|b| b.rest.is_some_and(|(at, _)| self.rolled == Some(b.key) || on_the_way(at, b.r * 0.6)));
        let Some(mut b) = found.map(|i| self.balls.remove(i)) else {
            // Traverser la couche de haut en bas n'en fait pas.
            if moved > (to.y - from.y).abs() {
                self.way += moved;
            }
            let free = self.balls.len() + 2 < MOST && self.hurdles().iter().all(|(at, half)| (at - x).abs() > half + 6.0);
            if self.way > BUD && free && self.drift.depth(x) > 0.8 {
                self.launch(self.on_top(edge, x, SEED), Vec2::ZERO, SEED, false, f64::INFINITY);
                if let Some(b) = self.balls.last_mut() {
                    b.rest = Some((x, now));
                    self.rolled = Some(b.key);
                }
            }
            return;
        };
        let start = b.rest.map_or(x, |(at, _)| at);
        let (mut goal, mut stopped) = (x, false);
        for (at, half) in self.hurdles() {
            let side = if start < at { -1.0 } else { 1.0 };
            let stop = at + side * (half + b.r);
            if (goal - stop) * side < 0.0 {
                (goal, stopped) = (stop, true);
            }
        }
        // Deux boules n'en font qu'une ; trop grosses, l'une chasse l'autre.
        let dir = (goal - start).signum();
        while let Some(i) = self.balls.iter().position(|o| o.rest.is_some_and(|(at, _)| (at - start) * dir > 0.0 && (at - goal) * dir < (b.r + o.r) * 0.7)) {
            let r = b.r.hypot(self.balls[i].r);
            if r > LARGE {
                self.balls[i].speed.x = -dir * 110.0;
                let at = self.balls[i].rest.map_or(goal, |(at, _)| at);
                (goal, stopped) = (at - dir * (b.r + self.balls[i].r) * 0.8, true);
                break;
            }
            b.r = r;
            self.balls.remove(i);
        }
        b.r = self.gather(start, goal, b.r, now);
        b.turn += (start - goal) / b.r;
        (b.at, b.speed, b.rest) = (self.on_top(edge, goal, b.r), Vec2::ZERO, Some((goal, now)));
        (self.rolled, self.way) = ((!stopped).then_some(b.key), 0.0);
        self.balls.push(b);
    }

    /// Le pointeur quitte la boule qu'il roulait : elle continue un peu, à la vitesse `speed`.
    fn leave(&mut self, speed: f32) {
        self.way = 0.0;
        if let Some(key) = self.rolled.take()
            && motion::enabled()
            && let Some(b) = self.balls.iter_mut().find(|b| b.key == key)
        {
            b.speed.x = (speed * 0.3).clamp(-90.0, 90.0);
        }
    }

    // --- En main ---

    /// Prend une poignée à la distance `x`, ou la boule qui s'y trouve.
    fn scoop(&mut self, at: Pos2, x: f32, now: f64) {
        if let Some(b) = self.take(x) {
            self.hand = Some(Hand { at: b.at, r: b.r, turn: b.turn, speed: Vec2::ZERO });
            return;
        }
        self.drift.press(x, 4.0, 0.8);
        self.burst(at, 3, 0.5, 0.0, now);
        self.hand = Some(Hand { at, r: HANDFUL, turn: 0.0, speed: Vec2::ZERO });
    }

    /// La poignée suit le pointeur ; au ras de la couche, elle roule et grossit.
    fn carry(&mut self, to: Pos2, speed: Vec2, now: f64) {
        let (Some(mut hand), Some((edge, _))) = (self.hand, self.ledge) else { return };
        let from = hand.at.x;
        (hand.at, hand.speed) = (to, speed);
        let low = (edge.top() - 8.0 - hand.r..edge.top() + 11.0).contains(&to.y) && edge.x_range().contains(to.x);
        if low && (to.x - from).abs() > 0.5 {
            let x = edge.right() - to.x;
            hand.r = self.gather(edge.right() - from, x, hand.r, now);
            hand.turn += (to.x - from) / hand.r;
            hand.at = self.on_top(edge, x, hand.r);
        }
        self.hand = Some(hand);
    }

    /// Lâche la poignée, avec l'élan du pointeur.
    fn let_go(&mut self) {
        let Some(hand) = self.hand.take() else { return };
        if motion::enabled() {
            let speed = hand.speed * (FASTEST / hand.speed.length().max(FASTEST));
            self.launch(hand.at, speed, hand.r, false, f64::INFINITY);
            if let Some(b) = self.balls.last_mut() {
                b.turn = hand.turn;
            }
        } else if let Some((edge, _)) = self.ledge {
            // Sans animations, la neige est tout de suite là où elle retombe.
            self.drift.add(edge.right() - hand.at.x, hand.r * 0.5, 5.0);
        }
    }

    // --- En l'air, au sol ---

    /// Fait avancer les boules et la poudreuse jusqu'à `now`.
    pub(super) fn step(&mut self, now: f64) {
        let dt = (now - self.stepped_at).clamp(0.0, 0.05) as f32;
        self.stepped_at = now;
        let Some((edge, _)) = self.ledge else { return };
        self.powder(edge, dt, now);
        let (resting, flying): (Vec<Ball>, Vec<Ball>) = std::mem::take(&mut self.balls).into_iter().partition(Ball::resting);
        for b in resting {
            let b = self.roll(b, edge, dt, now);
            self.balls.extend(b);
        }
        for b in flying {
            let b = self.fly(b, edge, dt, now);
            self.balls.extend(b);
        }
    }

    /// Une boule posée roule, ralentit, puis fond ; la créature la pousse en passant.
    fn roll(&mut self, mut b: Ball, edge: Rect, dt: f32, now: f64) -> Option<Ball> {
        let (mut x, since) = b.rest?;
        if now - since > LIFE {
            return None;
        }
        if b.speed.x != 0.0 {
            x -= b.speed.x * dt;
            b.turn += b.speed.x * dt / b.r;
            b.speed.x *= (-3.0 * dt).exp();
            let taken = self.drift.press(x, b.r * 0.6, 1.4);
            b.r = (b.r * b.r + STICKY * taken).sqrt().min(LARGE.max(b.r));
            if b.speed.x.abs() < 5.0 {
                b.speed.x = 0.0;
            }
        }
        let half = HER * self.size;
        if let Some((her, _)) = self.buddy
            && (x - her).abs() < half + b.r
        {
            let to = her + (half + b.r) * if x < her { -1.0 } else { 1.0 };
            b.turn += (x - to) / b.r;
            (x, b.speed.x) = (to, 0.0);
        }
        b.at = self.on_top(edge, x, b.r);
        // Passé le bout de la carte, elle tombe.
        b.rest = (0.0..=edge.width()).contains(&x).then_some((x, since));
        Some(b)
    }

    /// Une boule en l'air, par petits pas : elle ne traverse rien.
    fn fly(&mut self, mut b: Ball, edge: Rect, dt: f32, now: f64) -> Option<Ball> {
        let steps = (b.speed.length() * dt / 4.0).ceil().max(1.0);
        let h = dt / steps;
        for _ in 0..steps as usize {
            b.at += b.speed * h + vec2(0.0, 0.5 * WEIGHT * h * h);
            b.speed.y += WEIGHT * h;
            let gentle = b.speed.length() < GENTLE;
            let x = edge.right() - b.at.x;
            if now >= b.fuse {
                return self.splash(&b, now);
            }
            if let Some((her, top)) = self.buddy.filter(|_| !b.hers)
                && (x - her).abs() < HER * self.size + b.r * 0.5
                && (top - b.r * 0.4..edge.top()).contains(&b.at.y)
            {
                let dir = if b.speed.x.abs() > 40.0 { b.speed.x.signum() } else { (x - her).signum() };
                self.hit = Some(Hit { dir, hard: !gentle, big: b.r >= BURIES });
                self.cap = (self.cap + if gentle { 1.0 } else { 0.6 }).min(1.0);
                return self.splash(&b, now);
            }
            if let Some(m) = self.men.iter().find(|m| (x - m.x).abs() < 4.5 * m.size + b.r * 0.5 && (edge.top() - 17.0 * m.size..edge.top()).contains(&b.at.y)) {
                let x = m.x;
                self.fell_man(x, now);
                self.felled = true;
                return self.splash(&b, now);
            }
            if let Some(i) = self.balls.iter().position(|o| o.resting() && o.at.distance(b.at) < (o.r + b.r) * 0.85) {
                let Some((under, _)) = self.balls[i].rest else { continue };
                if gentle && b.at.y < self.balls[i].at.y && self.balls[i].r >= SOLID {
                    let base = self.balls.remove(i);
                    self.stand(under, STACKED, (base.r / 5.4).clamp(0.9, 2.0), now);
                    self.burst(b.at, 4, 0.4, 0.0, now);
                    return None;
                }
                // Un carreau : l'autre prend son élan.
                self.balls[i].speed.x += b.speed.x * 0.6;
                return self.splash(&b, now);
            }
            let ground = edge.top() - self.drift.depth(x);
            let above = b.at.y < edge.top() + 3.0 && edge.x_range().contains(b.at.x);
            if above && b.speed.y > 0.0 && b.at.y + b.r * 0.6 >= ground {
                if gentle {
                    b.speed.y = 0.0;
                    b.rest = Some((x, now));
                    return Some(b);
                }
                self.drift.add(x, b.r * 0.55, b.r.max(5.0));
                return self.splash(&b, now);
            }
        }
        let gone = b.at.y > edge.bottom() + 400.0 || (b.at.x - edge.center().x).abs() > edge.width() + 1200.0;
        (!gone).then_some(b)
    }

    /// Elle éclate : une gerbe d'autant plus forte qu'elle est grosse et rapide.
    fn splash(&mut self, b: &Ball, now: f64) -> Option<Ball> {
        let force = 0.55 + 0.35 * (b.speed.length() / 700.0).min(1.0);
        let n = 2.0 + 1.5 * b.r.min(10.0);
        for side in [-0.6, 0.6] {
            self.burst(b.at + vec2(side * (b.r - HANDFUL).max(0.0), 0.0), n as usize, force, -0.3 * b.speed.x.signum(), now);
        }
        None
    }
}

/// La souris dans la neige, une fois la couche sous le pointeur connue. `snow` : la réponse de la
/// zone enneigée ; `edge` : le bord de la saisie.
pub(super) fn hold(ui: &Ui, id: Id, snow: Option<&egui::Response>, edge: Rect) {
    let ctx = ui.ctx();
    let now = motion::now(ctx);

    // Le pointeur passe dans la couche : il y roule une boule, plus haute que la couche.
    let tall = with(ctx, |s| s.balls.iter().find(|b| Some(b.key) == s.rolled).map_or(0.0, |b| 2.0 * b.r + 3.0));
    let band = Rect::from_min_max(edge.left_top() + vec2(8.0, -super::DEEP.max(tall) - 1.0), edge.right_top() + vec2(-8.0, 5.0));
    let (at, delta, down, speed) = ctx.input(|i| (i.pointer.latest_pos(), i.pointer.delta(), i.pointer.any_down(), i.pointer.velocity().x));
    match at.filter(|_| !down && ui.rect_contains_pointer(band)) {
        Some(p) if delta != Vec2::ZERO => with(ctx, |s| s.trail(p - delta, p, now)),
        Some(_) => {}
        None => with(ctx, |s| s.leave(if down { 0.0 } else { speed })),
    }

    if with(ctx, |s| s.hand.is_some()) {
        // Où qu'aille le pointeur, jusqu'à ce que le bouton remonte.
        let (at, down, speed) = ctx.input(|i| (i.pointer.latest_pos(), i.pointer.primary_down(), i.pointer.velocity()));
        with(ctx, |s| match at {
            Some(p) if down => s.carry(p, speed, now),
            _ => s.let_go(),
        });
        ctx.set_cursor_icon(CursorIcon::Grabbing);
    } else if let Some(resp) = snow.filter(|r| r.drag_started()) {
        let from = ctx.input(|i| i.pointer.press_origin()).or(resp.interact_pointer_pos());
        with(ctx, |s| {
            if let Some(p) = from
                && s.drift.depth(edge.right() - p.x) > 0.8
            {
                s.scoop(p, edge.right() - p.x, now);
            }
        });
    }

    // Une boule posée se reprend ; un clic la lance sur la créature.
    let resting: Vec<(u32, Pos2, f32, f32)> = with(ctx, |s| s.balls.iter().filter(|b| b.resting()).map(|b| (b.key, b.at, b.r, b.turn)).collect());
    for (key, at, r, turn) in resting {
        let resp = ui.interact(Rect::from_center_size(at, Vec2::splat(2.0 * r + 3.0)), id.with(("ball", key)), Sense::CLICK | Sense::DRAG);
        resp.widget_info(|| WidgetInfo::labeled(Role::Image, true, LABEL));
        let resp = resp.on_hover_cursor(CursorIcon::Grab);
        // Sans animations, rien ne vole : elle reste là.
        if !resp.drag_started() && !(resp.clicked() && motion::enabled()) {
            continue;
        }
        with(ctx, |s| {
            s.balls.retain(|b| b.key != key);
            if resp.drag_started() {
                s.hand = Some(Hand { at, r, turn, speed: Vec2::ZERO });
            } else {
                s.lob(at, r);
            }
        });
    }
}

impl Snow {
    /// Les boules posées et la poignée, sous la couche ; celles qui volent, devant.
    pub(super) fn paint_balls(&self, ink: &draw::Ink<'_>, resting: bool, now: f64) {
        for b in self.balls.iter().filter(|b| b.resting() == resting) {
            draw::rolled(ink, b.at, b.shown(now), b.turn);
        }
        if let Some(hand) = self.hand.filter(|_| !resting) {
            draw::rolled(ink, hand.at, hand.r, hand.turn);
        }
    }
}

/// Une boule lancée par la créature.
pub(in crate::buddy) fn toss(ctx: &Context, from: Pos2, target: Option<Pos2>, x: f32) {
    let now = motion::now(ctx);
    with(ctx, |s| s.her_ball(from, target, x * s.size, now));
}

/// Comment une boule vient de la toucher, une seule fois.
pub(in crate::buddy) fn take_hit(ctx: &Context) -> Option<Hit> {
    with(ctx, |s| s.hit.take())
}

#[cfg(test)]
mod tests {
    use super::*;

    const EDGE: Rect = Rect { min: Pos2 { x: 0.0, y: 300.0 }, max: Pos2 { x: 600.0, y: 390.0 } };

    /// Une saisie sous 4 points de neige, la créature à 60 points du bout droit.
    fn yard() -> Snow {
        let mut s = Snow { size: 1.0, ledge: Some((EDGE, 0)), buddy: Some((60.0, 270.0)), stepped_at: 1.0, ..Snow::default() };
        s.drift.fit(EDGE.width());
        s.drift.h.fill(4.0);
        s
    }

    /// Avance jusqu'à ce que plus rien ne vole ; rend le temps passé.
    fn settle(s: &mut Snow) -> f32 {
        let mut now = s.stepped_at;
        for i in 1..=600 {
            now += 0.016;
            s.step(now);
            if !s.balls.iter().any(Ball::moving) {
                return i as f32 * 0.016;
            }
        }
        panic!("les boules finissent par s'arrêter");
    }

    #[test]
    fn a_click_throws_a_ball_at_her() {
        for x in [120.0, 300.0, 560.0] {
            let mut s = yard();
            s.user_ball(x, 1.0);
            s.step(1.05);
            assert!(s.hit.is_none(), "encore en vol");
            settle(&mut s);
            // Elle venait de la gauche de l'écran, et va donc vers la droite.
            assert_eq!(s.hit.map(|h| h.dir), Some(1.0), "lancée de {x}");
            assert!(s.cap > 0.5 && s.balls.is_empty());
        }
    }

    #[test]
    fn rolling_makes_it_bigger_and_clears_the_way() {
        let mut s = yard();
        s.scoop(pos2(200.0, 297.0), 400.0, 1.0);
        for i in 1..=20 {
            s.carry(pos2(200.0 + 3.0 * i as f32, 297.0), vec2(180.0, 0.0), 1.0);
        }
        let r = s.hand.unwrap().r;
        assert!(r > HANDFUL + 1.5 && r <= LARGE, "{r}");
        assert!(s.drift.depth(370.0) < 1.5 && s.drift.depth(500.0) > 3.9, "une trace là où elle a roulé");
        // Levée, elle ne ramasse plus rien.
        for i in 1..=20 {
            s.carry(pos2(260.0 + 3.0 * i as f32, 200.0), Vec2::ZERO, 1.0);
        }
        assert_eq!(s.hand.unwrap().r, r);
    }

    /// Passe le pointeur le long du bord, de `from` à `to` (écran).
    fn sweep(s: &mut Snow, from: f32, to: f32) {
        for i in 0..40 {
            let x = |i: i32| from + (to - from) * i as f32 / 40.0;
            s.trail(pos2(x(i), 297.0), pos2(x(i + 1), 297.0), 1.0);
        }
    }

    #[test]
    fn the_pointer_rolls_a_ball_along_the_edge() {
        let mut s = yard();
        sweep(&mut s, 100.0, 220.0);
        assert_eq!(s.balls.len(), 1);
        let small = s.balls[0].r;
        assert!(small > 6.0 && (s.balls[0].at.x - 220.0).abs() < 1.0, "sous le pointeur : {small}");
        sweep(&mut s, 220.0, 500.0);
        assert!(s.balls.len() == 1 && s.balls[0].r > BURIES && s.balls[0].r <= LARGE);
        assert!(s.drift.depth(300.0) < 1.5, "le chemin est déblayé");
        // Elle s'arrête contre la créature, qui est en 540.
        sweep(&mut s, 500.0, 550.0);
        assert!((s.balls[0].at.x - (540.0 - HER - s.balls[0].r)).abs() < 0.1, "{}", s.balls[0].at.x);
        // Saisie là où elle est.
        let (at, r) = (s.balls[0].at, s.balls[0].r);
        s.scoop(at, 600.0 - at.x, 1.0);
        assert!(s.balls.is_empty() && s.hand.is_some_and(|h| h.r == r));

        // Descendre vers la saisie ne laisse rien derrière soi.
        let mut s = yard();
        for i in 0..5 {
            s.trail(pos2(200.0 + 4.0 * i as f32, 290.0 + 5.0 * i as f32), pos2(204.0 + 4.0 * i as f32, 295.0 + 5.0 * i as f32), 1.0);
        }
        assert!(s.balls.is_empty());
    }

    #[test]
    fn two_balls_make_one_unless_they_are_too_big() {
        let mut s = yard();
        s.drift.h.fill(0.0);
        let mut put = |x: f32, r: f32| {
            s.launch(pos2(600.0 - x, 295.0), Vec2::ZERO, r, false, f64::INFINITY);
            s.balls.last_mut().unwrap().rest = Some((x, 1.0));
        };
        put(500.0, 5.0);
        put(400.0, 4.0);
        put(300.0, 11.0);
        sweep(&mut s, 95.0, 240.0);
        assert!(s.balls.len() == 2 && s.balls.iter().any(|b| (b.r - 5.0f32.hypot(4.0)).abs() < 0.01), "fondues en une");
        sweep(&mut s, 240.0, 292.0);
        assert!(s.balls.len() == 2 && s.balls.iter().any(|b| b.r == 11.0 && b.speed.x > 0.0), "chassée");
    }

    #[test]
    fn a_big_ball_buries_her_however_it_lands() {
        for (at, speed) in [(pos2(540.0, 230.0), Vec2::ZERO), (pos2(300.0, 270.0), vec2(1000.0, -60.0))] {
            for (r, big) in [(BURIES + 1.0, true), (BURIES - 2.0, false)] {
                let mut s = yard();
                s.hand = Some(Hand { at, r, turn: 0.0, speed });
                s.let_go();
                settle(&mut s);
                assert_eq!(s.hit.map(|h| h.big), Some(big), "de {at}, rayon {r}");
            }
        }
    }

    #[test]
    fn a_throw_carries_the_pointer_speed() {
        let throw = |y: f32, speed: Vec2| {
            let mut s = yard();
            s.hand = Some(Hand { at: pos2(250.0, y), r: 5.0, turn: 0.0, speed });
            s.let_go();
            settle(&mut s);
            s
        };
        let hard = throw(240.0, vec2(900.0, 0.0));
        assert_eq!(hard.hit, Some(Hit { dir: 1.0, hard: true, big: false }), "en pleine figure");
        let short = throw(240.0, vec2(500.0, 0.0));
        assert!(short.hit.is_none() && short.balls.is_empty(), "trop court : elle éclate dans la neige");
        assert!(short.drift.h.iter().any(|h| *h > 5.0), "et y laisse un tas");
        let away = throw(240.0, vec2(-3000.0, -400.0));
        assert!(away.hit.is_none() && away.balls.is_empty(), "sortie de l'écran");
        // Même très rapide, elle ne la traverse pas.
        assert!(throw(268.0, vec2(9000.0, 0.0)).hit.is_some());
    }

    #[test]
    fn a_gentle_ball_stays_and_two_make_a_snowman() {
        let mut s = yard();
        let drop = |s: &mut Snow, at: Pos2, r: f32| {
            s.hand = Some(Hand { at, r, turn: 0.0, speed: Vec2::ZERO });
            s.let_go();
            settle(s);
        };
        drop(&mut s, pos2(300.0, 270.0), 6.0);
        assert!(s.balls.len() == 1 && s.balls[0].resting() && s.men.is_empty());
        // De haut, elle éclate.
        drop(&mut s, pos2(150.0, 60.0), 6.0);
        assert_eq!(s.balls.len(), 1);
        drop(&mut s, pos2(301.0, 268.0), 4.0);
        let man = *s.men.first().expect("un bonhomme");
        assert!(man.built == STACKED && (man.x - 300.0).abs() < 1.0 && s.balls.is_empty());
        // Une boule lancée le fait tomber.
        s.hand = Some(Hand { at: pos2(200.0, 285.0), r: 4.0, turn: 0.0, speed: vec2(900.0, -40.0) });
        s.let_go();
        settle(&mut s);
        assert!(s.men.is_empty() && s.felled);
    }

    #[test]
    fn she_pushes_a_ball_and_it_falls_off_the_end() {
        let mut s = yard();
        s.launch(pos2(500.0, 285.0), Vec2::ZERO, 5.0, false, f64::INFINITY);
        settle(&mut s);
        for i in 0..60 {
            s.buddy = Some((130.0 - 2.0 * i as f32, 270.0));
            let now = s.stepped_at + 0.016;
            s.step(now);
            if let Some((x, _)) = s.balls.first().and_then(|b| b.rest) {
                assert!((x - s.buddy.unwrap().0).abs() >= HER + 4.9, "elle ne la traverse pas");
            }
        }
        assert!(s.balls.first().is_none_or(|b| !b.resting()), "poussée au-delà du bout, elle tombe");
    }

    #[test]
    fn a_resting_ball_melts() {
        let mut s = yard();
        s.launch(pos2(300.0, 285.0), Vec2::ZERO, 5.0, false, f64::INFINITY);
        settle(&mut s);
        let now = s.stepped_at;
        assert!(s.balls[0].shown(now + LIFE) < s.balls[0].shown(now) * 0.5);
        s.step(now + LIFE + 1.0);
        assert!(s.balls.is_empty());
    }
}
