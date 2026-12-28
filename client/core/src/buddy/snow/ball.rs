//! Les boules de neige et leur petite physique. L'utilisateur enfonce le bouton dans la neige et
//! prend une poignée ; roulée dans la couche, elle grossit ; lâchée, elle part avec l'élan du
//! pointeur. Une boule vive éclate sur ce qu'elle touche, une boule douce se pose et roule. Une
//! boule posée sur une autre fait un bonhomme, que la créature vient finir. Les siennes suivent
//! les mêmes lois.

use egui::{Context, CursorIcon, Id, Pos2, Rect, Role, Sense, Ui, Vec2, WidgetInfo, pos2, vec2};

use super::{Snow, draw, with};
use crate::motion;

/// Pesanteur des boules (points par seconde, chaque seconde).
const WEIGHT: f32 = 700.0;
/// Rayon d'une poignée, et de la plus grosse boule.
const HANDFUL: f32 = 3.2;
const LARGE: f32 = 7.5;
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
/// Demi-largeur de la créature.
const HER: f32 = 12.5;

/// Libellé d'une boule posée (lecteurs d'écran, tests).
pub const LABEL: &str = "Boule de neige";

pub(super) struct Ball {
    key: u32,
    pub at: Pos2,
    pub speed: Vec2,
    pub r: f32,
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
    speed: Vec2,
}

/// Comment une boule l'a touchée.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::buddy) struct Hit {
    /// Côté de l'écran où elle allait.
    pub dir: f32,
    /// Lancée, et non posée doucement sur sa tête.
    pub hard: bool,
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
        self.balls.push(Ball { key: self.count, at, speed, r, hers, fuse, rest: None });
    }

    /// Un clic à la distance `x` : une boule part toute seule vers la créature.
    pub(super) fn user_ball(&mut self, x: f32, now: f64) {
        let Some(from) = self.surface(x) else { return };
        self.drift.press(x, 4.0, 0.8);
        if motion::enabled() {
            self.burst(from, 5, 0.6, 0.0, now);
            self.lob(from, HANDFUL);
        }
    }

    /// Lance une boule de `from` sur la créature, ou plus loin dans la neige si elle n'est pas là.
    fn lob(&mut self, from: Pos2, r: f32) {
        let Some((edge, _)) = self.ledge else { return };
        let to = match self.buddy {
            Some((x, top)) => pos2(edge.right() - x, top + 14.0),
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

    // --- En main ---

    /// Prend une poignée à la distance `x`.
    fn scoop(&mut self, at: Pos2, x: f32, now: f64) {
        self.drift.press(x, 4.0, 0.8);
        self.burst(at, 3, 0.5, 0.0, now);
        self.hand = Some(Hand { at, r: HANDFUL, speed: Vec2::ZERO });
    }

    /// La poignée suit le pointeur ; au ras de la couche, elle roule et grossit.
    fn carry(&mut self, to: Pos2, speed: Vec2) {
        let (Some(mut hand), Some((edge, _))) = (self.hand, self.ledge) else { return };
        let moved = (to.x - hand.at.x).abs();
        let from = edge.right() - hand.at.x;
        (hand.at, hand.speed) = (to, speed);
        let low = (to.y - edge.top()).abs() < 11.0 && edge.x_range().contains(to.x);
        if low && moved > 0.5 {
            // Tout le chemin parcouru depuis l'image précédente.
            let steps = (moved / 6.0).ceil();
            let x = edge.right() - to.x;
            let taken: f32 = (1..=steps as usize).map(|i| self.drift.press(motion::lerp(from, x, i as f32 / steps), hand.r * 0.8, 0.9)).sum();
            hand.r = (hand.r * hand.r + STICKY * taken).sqrt().min(LARGE);
            hand.at.y = edge.top() - self.drift.depth(x).min(2.0) - hand.r * 0.8;
        }
        self.hand = Some(hand);
    }

    /// Lâche la poignée, avec l'élan du pointeur.
    fn let_go(&mut self) {
        let Some(hand) = self.hand.take() else { return };
        if motion::enabled() {
            let speed = hand.speed * (FASTEST / hand.speed.length().max(FASTEST));
            self.launch(hand.at, speed, hand.r, false, f64::INFINITY);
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
            b.speed.x *= (-3.0 * dt).exp();
            let taken = self.drift.press(x, b.r * 0.6, 1.4);
            b.r = (b.r * b.r + STICKY * taken).sqrt().min(LARGE);
            if b.speed.x.abs() < 5.0 {
                b.speed.x = 0.0;
            }
        }
        if let Some((her, _)) = self.buddy
            && (x - her).abs() < HER + b.r
        {
            x = her + (HER + b.r) * if x < her { -1.0 } else { 1.0 };
            b.speed.x = 0.0;
        }
        b.at = pos2(edge.right() - x, edge.top() - self.drift.depth(x).min(3.0) - b.r * 0.75);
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
                && (x - her).abs() < HER + b.r * 0.5
                && (top..edge.top()).contains(&b.at.y)
            {
                let dir = if b.speed.x.abs() > 40.0 { b.speed.x.signum() } else { (x - her).signum() };
                self.hit = Some(Hit { dir, hard: !gentle });
                self.cap = (self.cap + if gentle { 1.0 } else { 0.6 }).min(1.0);
                return self.splash(&b, now);
            }
            if let Some(i) = self.man_at(x, 4.5 + b.r * 0.5)
                && (edge.top() - 17.0..edge.top()).contains(&b.at.y)
            {
                self.fell_man(self.men[i].x, now);
                self.felled = true;
                return self.splash(&b, now);
            }
            if let Some(i) = self.balls.iter().position(|o| o.resting() && o.at.distance(b.at) < (o.r + b.r) * 0.85) {
                let Some((under, _)) = self.balls[i].rest else { continue };
                if gentle && b.at.y < self.balls[i].at.y && self.balls[i].r >= SOLID {
                    self.balls.remove(i);
                    self.stand(under, STACKED, now);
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
                self.drift.add(x, b.r * 0.55, 5.0);
                return self.splash(&b, now);
            }
        }
        let gone = b.at.y > edge.bottom() + 400.0 || (b.at.x - edge.center().x).abs() > edge.width() + 1200.0;
        (!gone).then_some(b)
    }

    /// Elle éclate : une gerbe d'autant plus forte qu'elle est grosse et rapide.
    fn splash(&mut self, b: &Ball, now: f64) -> Option<Ball> {
        let force = 0.55 + 0.35 * (b.speed.length() / 700.0).min(1.0);
        self.burst(b.at, (4.0 + 3.0 * b.r) as usize, force, -0.3 * b.speed.x.signum(), now);
        None
    }
}

/// La souris dans la neige, une fois la couche sous le pointeur connue. `snow` : la réponse de la
/// zone enneigée ; `edge` : le bord de la saisie.
pub(super) fn hold(ui: &Ui, id: Id, snow: Option<&egui::Response>, edge: Rect) {
    let ctx = ui.ctx();
    let now = motion::now(ctx);
    if with(ctx, |s| s.hand.is_some()) {
        // Où qu'aille le pointeur, jusqu'à ce que le bouton remonte.
        let (at, down, speed) = ctx.input(|i| (i.pointer.latest_pos(), i.pointer.primary_down(), i.pointer.velocity()));
        with(ctx, |s| match at {
            Some(p) if down => s.carry(p, speed),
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
    let resting: Vec<(u32, Pos2, f32)> = with(ctx, |s| s.balls.iter().filter(|b| b.resting()).map(|b| (b.key, b.at, b.r)).collect());
    for (key, at, r) in resting {
        let resp = ui.interact(Rect::from_center_size(at, Vec2::splat(2.0 * r + 3.0)), id.with(("ball", key)), Sense::CLICK | Sense::DRAG);
        resp.widget_info(|| WidgetInfo::labeled(Role::Image, true, LABEL));
        let resp = resp.on_hover_cursor(CursorIcon::Grab);
        if !resp.clicked() && !resp.drag_started() {
            continue;
        }
        with(ctx, |s| {
            s.balls.retain(|b| b.key != key);
            if resp.drag_started() {
                s.hand = Some(Hand { at, r, speed: Vec2::ZERO });
            } else if motion::enabled() {
                s.lob(at, r);
            }
        });
    }
}

impl Snow {
    /// Les boules posées et la poignée, sous la couche ; celles qui volent, devant.
    pub(super) fn paint_balls(&self, ink: &draw::Ink<'_>, resting: bool, now: f64) {
        for b in self.balls.iter().filter(|b| b.resting() == resting) {
            draw::snowball(ink, b.at, b.shown(now));
        }
        if let Some(hand) = self.hand.filter(|_| !resting) {
            draw::snowball(ink, hand.at, hand.r);
        }
    }
}

/// Une boule lancée par la créature.
pub(in crate::buddy) fn toss(ctx: &Context, from: Pos2, target: Option<Pos2>, x: f32) {
    let now = motion::now(ctx);
    with(ctx, |s| s.her_ball(from, target, x, now));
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
        let mut s = Snow { ledge: Some((EDGE, 0)), buddy: Some((60.0, 270.0)), stepped_at: 1.0, ..Snow::default() };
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
            s.carry(pos2(200.0 + 3.0 * i as f32, 297.0), vec2(180.0, 0.0));
        }
        let r = s.hand.unwrap().r;
        assert!(r > HANDFUL + 1.5 && r <= LARGE, "{r}");
        assert!(s.drift.depth(370.0) < 1.5 && s.drift.depth(500.0) > 3.9, "une trace là où elle a roulé");
        // Levée, elle ne ramasse plus rien.
        for i in 1..=20 {
            s.carry(pos2(260.0 + 3.0 * i as f32, 200.0), Vec2::ZERO);
        }
        assert_eq!(s.hand.unwrap().r, r);
    }

    #[test]
    fn a_throw_carries_the_pointer_speed() {
        let throw = |y: f32, speed: Vec2| {
            let mut s = yard();
            s.hand = Some(Hand { at: pos2(250.0, y), r: 5.0, speed });
            s.let_go();
            settle(&mut s);
            s
        };
        let hard = throw(240.0, vec2(900.0, 0.0));
        assert_eq!(hard.hit, Some(Hit { dir: 1.0, hard: true }), "en pleine figure");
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
            s.hand = Some(Hand { at, r, speed: Vec2::ZERO });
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
        s.hand = Some(Hand { at: pos2(200.0, 285.0), r: 4.0, speed: vec2(900.0, -40.0) });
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
