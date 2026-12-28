//! Dessin de la créature et de ses tenues. Tout est tracé dans son repère (pieds en (0, 0), y
//! vers le bas, taille 1), puis agrandi avant la tessellation : net à toutes les tailles.

use std::f32::consts::{PI, TAU};

use egui::emath::TSTransform;
use egui::{Color32, Painter, Pos2, Shape, Stroke, Vec2, pos2, vec2};

use super::pose::{Extra, Eyes, Mouth, Pose, TOSSED, ZZZ, arc, between};
use super::season::Season;
use crate::motion::{self, ease};
use crate::theme::*;

/// Demi-largeur du corps.
pub(super) const HALF: f32 = 13.0;

type Pt = (f32, f32);

/// Pinceau : place et agrandit ce qu'on dessine dans le repère de la créature.
pub(super) struct Ink<'a> {
    p: &'a Painter,
    to: TSTransform,
}

impl<'a> Ink<'a> {
    pub fn new(p: &'a Painter, at: Pos2, size: f32) -> Self {
        Ink { p, to: TSTransform::new(at.to_vec2(), size) }
    }

    fn add(&self, mut shape: Shape) {
        shape.transform(self.to);
        self.p.add(shape);
    }

    pub fn dot(&self, c: Pos2, r: f32, color: impl Into<Color32>) {
        self.add(Shape::circle_filled(c, r, color));
    }

    fn poly(&self, pts: impl IntoIterator<Item = Pt>, color: impl Into<Color32>) {
        self.add(Shape::convex_polygon(pts.into_iter().map(|(x, y)| pos2(x, y)).collect(), color, Stroke::NONE));
    }

    /// Surface pleine entre deux lignes de même longueur, d'un seul tenant : dessinée tranche
    /// par tranche, elle montrerait ses coutures.
    fn band(&self, over: &[Pt], under: &[Pt], color: impl Into<Color32>) {
        let color = color.into();
        let mut mesh = egui::Mesh::default();
        for ((ax, ay), (bx, by)) in over.iter().zip(under) {
            let i = mesh.vertices.len() as u32;
            mesh.colored_vertex(pos2(*ax, *ay), color);
            mesh.colored_vertex(pos2(*bx, *by), color);
            if i > 0 {
                mesh.add_triangle(i - 2, i - 1, i);
                mesh.add_triangle(i - 1, i, i + 1);
            }
        }
        self.add(Shape::mesh(mesh));
    }

    /// Nappe de plusieurs lignes de même longueur, chaque point avec sa couleur : elles se
    /// fondent l'une dans l'autre.
    pub fn sheet(&self, rows: &[Vec<(Pos2, Color32)>]) {
        let mut mesh = egui::Mesh::default();
        for row in rows {
            for (p, color) in row {
                mesh.colored_vertex(*p, *color);
            }
        }
        let n = rows.first().map_or(0, Vec::len) as u32;
        for row in 1..rows.len() as u32 {
            for i in 1..n {
                let (a, b) = ((row - 1) * n + i, row * n + i);
                mesh.add_triangle(a - 1, a, b);
                mesh.add_triangle(a - 1, b, b - 1);
            }
        }
        self.add(Shape::mesh(mesh));
    }

    /// Trait à bouts ronds.
    fn line(&self, pts: impl IntoIterator<Item = Pt>, width: f32, color: impl Into<Color32>) {
        let color = color.into();
        let pts: Vec<Pos2> = pts.into_iter().map(|(x, y)| pos2(x, y)).collect();
        for end in [pts.first(), pts.last()].into_iter().flatten() {
            self.dot(*end, width / 2.0, color);
        }
        self.add(Shape::line(pts, Stroke::new(width, color)));
    }

    /// Trait à bouts francs.
    fn stroke(&self, a: Pos2, b: Pos2, width: f32, color: impl Into<Color32>) {
        self.add(Shape::line_segment([a, b], Stroke::new(width, color)));
    }
}

/// Milieu du corps, autour duquel elle tourne.
const MIDDLE: f32 = -12.0;

/// Repère du corps : penché, écrasé, soulevé, retourné.
struct Body<'a> {
    ink: &'a Ink<'a>,
    at: Pos2,
    scale: Vec2,
    sin: f32,
    cos: f32,
    spin: (f32, f32),
}

impl<'a> Body<'a> {
    fn new(ink: &'a Ink<'a>, p: &Pose) -> Self {
        let (sin, cos) = p.lean.sin_cos();
        Body { ink, at: pos2(p.shake, -p.lift), scale: vec2(1.0 + p.squash * 0.8, 1.0 - p.squash), sin, cos, spin: p.spin.sin_cos() }
    }

    fn at(&self, (x, y): Pt) -> Pt {
        let (x, y) = (x * self.scale.x, y * self.scale.y);
        let p = vec2(x * self.cos - y * self.sin, x * self.sin + y * self.cos - MIDDLE);
        let (sin, cos) = self.spin;
        let p = self.at + vec2(p.x * cos - p.y * sin, p.x * sin + p.y * cos + MIDDLE);
        (p.x, p.y)
    }

    fn fill(&self, pts: impl IntoIterator<Item = Pt>, color: impl Into<Color32>) {
        self.ink.poly(pts.into_iter().map(|p| self.at(p)), color);
    }

    fn line(&self, pts: impl IntoIterator<Item = Pt>, width: f32, color: impl Into<Color32>) {
        self.ink.line(pts.into_iter().map(|p| self.at(p)), width, color);
    }
}

fn ellipse(cx: f32, cy: f32, rx: f32, ry: f32) -> impl Iterator<Item = Pt> {
    // Assez de côtés pour rester ronde, agrandie comme petite.
    let n = if rx.max(ry) > 4.0 { 40 } else { 20 };
    (0..n).map(move |i| {
        let (s, c) = (i as f32 / n as f32 * TAU).sin_cos();
        (cx + rx * c, cy + ry * s)
    })
}

/// Rectangle arrondi (`r` : rayon), dans le sens des aiguilles d'une montre.
fn slab(left: f32, top: f32, right: f32, bottom: f32, r: f32) -> Vec<Pt> {
    let corners = [(right - r, top + r, -0.25), (right - r, bottom - r, 0.0), (left + r, bottom - r, 0.25), (left + r, top + r, 0.5)];
    corners
        .into_iter()
        .flat_map(|(cx, cy, turn)| {
            (0..=10).map(move |i| {
                let (s, c) = ((turn + i as f32 / 40.0) * TAU).sin_cos();
                (cx + r * c, cy + r * s)
            })
        })
        .collect()
}

/// Arc de cercle aplati : `up` vrai pour « ∩ », faux pour « ∪ ».
fn bow(cx: f32, cy: f32, rx: f32, ry: f32, up: bool) -> impl Iterator<Item = Pt> {
    let n = if rx > 4.0 { 20 } else { 8 };
    (0..=n).map(move |i| {
        let a = PI * i as f32 / n as f32;
        (cx - rx * a.cos(), if up { cy - ry * a.sin() } else { cy + ry * a.sin() })
    })
}

/// Fait tourner un tracé de `turn` radians autour d'un point.
fn turned(pts: impl IntoIterator<Item = Pt>, (cx, cy): Pt, turn: f32) -> Vec<Pt> {
    let (sin, cos) = turn.sin_cos();
    pts.into_iter().map(|(x, y)| (cx + (x - cx) * cos - (y - cy) * sin, cy + (x - cx) * sin + (y - cy) * cos)).collect()
}

/// Bout de sa patte levée, du côté `s`, dans son repère.
pub(super) fn palm(pose: &Pose, s: f32) -> Pt {
    let (sin, cos) = pose.sway.sin_cos();
    let (x, y) = (s * 3.6, -10.5 * pose.hands[(s > 0.0) as usize]);
    (s * 11.2 + x * cos - y * sin, -6.6 + x * sin + y * cos)
}

/// Dessine la créature ; `side` : côté de sa queue (-1 à 1) ; `cap` : neige sur son bonnet (0 à
/// 1).
pub(super) fn creature(ink: &Ink<'_>, pose: &Pose, side: f32, season: Season, cap: f32) {
    let b = Body::new(ink, pose);
    let (skin, edge, ink_color) = (*ACCENT, *ACCENT_EDGE, *ON_ACCENT);
    let (winter, summer) = (season == Season::Winter, season == Season::Summer);
    // Endormie depuis… : ce qui l'entoure s'installe avec le sommeil.
    let asleep = if let Extra::Zzz(t) = pose.extra { Some(ease::out_cubic((t / ZZZ * 2.5).min(1.0))) } else { None };

    if let (Some(t), true) = (asleep, summer) {
        towel(ink, t);
    }
    if let Extra::Wave { dir, force, secs } = pose.extra {
        wave(ink, dir, force, secs);
    }
    if let Extra::Sled { dir, force, secs } = pose.extra {
        sled(ink, dir, force, secs);
    }

    // Queue : derrière le corps, relevée au bout.
    let sway = pose.tail * 3.2;
    let tail = (0..=10).map(|i| {
        let t = i as f32 / 10.0;
        let u = 1.0 - t;
        let (x1, y1, x2, y2) = (HALF + 6.5, -3.0, HALF + 5.5 + sway, -15.0);
        (side * (u * u * (HALF - 3.0) + 2.0 * u * t * x1 + t * t * x2), u * u * -5.5 + 2.0 * u * t * y1 + t * t * y2)
    });
    b.line(tail, 3.0, edge);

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
        b.fill([ear(-4.4, 2.4), ear(-0.5, -5.2), ear(0.4, -6.2), ear(1.5, -6.4), ear(2.4, -5.6), ear(3.6, 2.6)], skin);
        b.fill([ear(-1.7, 0.0), ear(0.6, -4.0), ear(1.4, -4.1), ear(2.4, 0.0)], edge);
    }

    // Pieds.
    for (i, s) in [-1.0f32, 1.0].into_iter().enumerate() {
        b.fill(ellipse(s * 6.4, -1.6 - pose.feet[i], 3.6, 2.0), edge);
    }

    // Corps : la face d'une touche sur sa tranche.
    b.fill(slab(-HALF, -18.6, HALF, -2.2, 6.0), edge);
    b.fill(slab(-HALF, -21.6, HALF, -4.8, 6.0), skin);
    let (l, r) = (b.at((-HALF + 6.0, -21.0)), b.at((HALF - 6.0, -21.0)));
    ink.stroke(pos2(l.0, l.1), pos2(r.0, r.1), 1.0, SHEEN);

    // Visage : il glisse un peu dans le sens du regard (moins vers le bas, sur l'écharpe).
    let (fx, mut fy) = (pose.look.x * 1.9, pose.look.y * 1.3);
    if winter {
        fy = fy.min(0.2);
    }
    for s in [-1.0f32, 1.0] {
        b.fill(ellipse(s * 8.6 + fx * 0.6, -9.6 + fy * 0.6, 2.0, 1.3), ACCENT_HOVER.gamma_multiply(0.75));
        let (x, y) = (s * 4.9 + fx, -13.0 + fy);
        match pose.eyes {
            Eyes::Open(o) if o > 0.25 => {
                b.fill(ellipse(x, y, 1.75 * o.max(1.0), 2.5 * o), ink_color);
                if o > 0.6 {
                    b.fill(ellipse(x + 0.55, y - 0.95 * o, 0.62, 0.62), *ON_COLOR);
                }
            }
            Eyes::Open(_) => b.line([(x - 1.7, y + 0.4), (x + 1.7, y + 0.4)], 1.2, ink_color),
            Eyes::Happy => b.line(bow(x, y + 0.9, 2.1, 2.2, true), 1.4, ink_color),
            Eyes::Closed => b.line(bow(x, y + 0.3, 2.0, 1.4, false), 1.3, ink_color),
            Eyes::Dizzy(turn) => b.line(
                (0..=18).map(|i| {
                    let (sin, cos) = (s * (turn + i as f32 * 0.62)).sin_cos();
                    let r = 0.2 + i as f32 * 0.135;
                    (x + r * cos, y + r * sin)
                }),
                0.9,
                ink_color,
            ),
        }
    }
    // L'hiver, la bouche remonte d'un rien : l'écharpe passe juste dessous.
    let (mx, my) = (fx, -9.2 + fy - if winter { 0.5 } else { 0.0 });
    match pose.mouth {
        Mouth::Cat => {
            b.line(bow(mx - 1.35, my, 1.35, 1.2, false), 1.0, ink_color);
            b.line(bow(mx + 1.35, my, 1.35, 1.2, false), 1.0, ink_color);
        }
        Mouth::Flat => b.line([(mx - 1.3, my + 0.5), (mx + 1.3, my + 0.5)], 1.1, ink_color),
        Mouth::Round(r) => b.fill(ellipse(mx, my + 0.6, r * 0.9, r), ink_color),
        Mouth::Sad => b.line(bow(mx, my + if winter { 1.0 } else { 1.4 }, 1.9, 1.4, true), 1.1, ink_color),
    }

    // Tenue.
    match season {
        Season::Plain => {}
        Season::Winter => {
            match asleep {
                Some(t) => blanket(&b, t),
                None => scarf(&b, pose, side),
            }
            beanie(&b, pose, asleep.unwrap_or(0.0).max(cap));
        }
        Season::Summer => straw_hat(&b, pose),
    }
    let shades = if summer { asleep.unwrap_or(pose.shades) } else { pose.shades };
    if shades > 0.0 {
        sunglasses(&b, (fx, fy), shades, pose.glint);
    }

    // Ce qu'elle tient passe derrière ses pattes.
    match pose.extra {
        Extra::Mug { held, raise, secs } => mug(&b, held, raise, secs),
        Extra::Cone { held, raise, lick } => cone(&b, held, raise, lick),
        Extra::Paper(t) => sheet(&b, t),
        Extra::Book { held, turn } => {
            spectacles(&b, (fx, fy), held);
            book(&b, held, turn);
        }
        Extra::Console { held, raise, secs, glee } => console(&b, held, raise, secs, glee),
        Extra::Shovel { side, held, swing } => shovel(&b, side, held, swing),
        Extra::Splat(left) => splat(&b, left),
        _ => {}
    }

    // Pattes avant, qui tapotent le bord de la carte ; en hiver, des moufles.
    let (top, under) = if winter { (*BUDDY_WOOL, *BUDDY_WOOL_EDGE) } else { (skin, edge) };
    if let Some(taps) = pose.paws {
        // Autour de ce qu'elle tient, elles s'écartent.
        let apart = match pose.extra {
            Extra::Mug { held, .. } => 4.6 + 2.0 * held,
            Extra::Book { held, .. } => 4.6 + 4.4 * held,
            Extra::Console { held, .. } => 4.6 + 8.0 * held,
            _ => 4.6,
        };
        for (i, s) in [-1.0f32, 1.0].into_iter().enumerate() {
            let y = -2.4 - taps[i];
            b.fill(ellipse(s * apart, y + 0.9, 2.9, 2.1), under);
            b.fill(ellipse(s * apart, y, 2.9, 2.0), top);
        }
    }
    // Pattes levées.
    for (i, s) in [-1.0f32, 1.0].into_iter().enumerate() {
        if pose.hands[i] < 0.02 {
            continue;
        }
        let (x, y) = palm(pose, s);
        // Une manche courte, puis la patte.
        b.line([(s * 11.2, -6.6), (x, y)], 4.2 * pose.hands[i].min(1.0), under);
        b.fill(ellipse(x, y + 0.6, 3.2, 3.2), under);
        b.fill(ellipse(x, y, 2.9, 2.9), top);
        let held = b.at((x, y - 4.4));
        match pose.extra {
            Extra::Snowball(size) => snowball(ink, pos2(held.0, held.1), 3.2 * size),
            Extra::Plane { t, dir } if t < TOSSED && dir == s => plane(ink, pos2(held.0, held.1), dir, 0.35, (t * 8.0).min(1.0)),
            _ => {}
        }
    }
    extra(ink, pose.extra, side, season);
}

// ---------------------------------------------------------------------------
// Hiver

/// Bonnet à pompon, un peu de travers ; `snow` : la neige qui s'y pose pendant le sommeil.
fn beanie(b: &Body<'_>, pose: &Pose, snow: f32) {
    let tilt = |pts: Vec<Pt>| turned(pts, (0.0, -19.0), 0.07);
    // Pompon : il traîne derrière les mouvements.
    let (px, py) = (0.9 - pose.lean * 14.0 - pose.tail * 0.5 + pose.shake * 0.4, -28.9 + pose.squash * 5.0);
    // Ombré : crème sur le fond crème, il disparaîtrait en petit.
    b.fill(ellipse(px, py, 3.3, 3.2), *BUDDY_CREAM_EDGE);
    b.fill(ellipse(px - 0.35, py - 0.3, 2.35, 2.25), *BUDDY_CREAM);
    b.fill(tilt(bow(0.0, -19.6, 7.8, 8.0, true).collect()), *BUDDY_WOOL);
    for x in [-2.6f32, 2.6] {
        b.line(tilt(vec![(x * 1.15, -21.6), (x, -24.0), (x * 0.62, -26.0)]), 0.8, *BUDDY_WOOL_EDGE);
    }
    b.fill(tilt(slab(-9.2, -21.0, 9.2, -17.4, 1.7)), *BUDDY_CREAM_EDGE);
    b.fill(tilt(slab(-9.2, -21.6, 9.2, -18.0, 1.7)), *BUDDY_CREAM);
    for i in -3..=3 {
        let x = i as f32 * 2.4;
        b.line(tilt(vec![(x, -20.6), (x, -19.0)]), 0.6, BUDDY_CREAM_EDGE.gamma_multiply(0.8));
    }
    if snow > 0.0 {
        let h = 1.9 * snow;
        b.fill(tilt(bow(-1.6, -25.4, 4.6 * snow, h, true).chain([(3.2 * snow, -24.6), (-6.4 * snow, -24.4)]).collect()), *BUDDY_SNOW);
    }
}

/// Écharpe nouée sous le menton ; son pan pend du côté opposé à la queue.
fn scarf(b: &Body<'_>, pose: &Pose, side: f32) {
    let s = -side.clamp(-1.0, 1.0);
    let swing = pose.tail * 1.1 - pose.lean * 9.0 + pose.shake * 0.5;
    // Pan.
    let end = |y: f32| s * 7.6 + swing * (y + 5.0) / 6.0;
    let w = 2.1;
    b.fill([(end(-5.0) - w, -5.0), (end(-5.0) + w, -5.0), (end(1.4) + w, 1.4), (end(1.4) - w, 1.4)], *BUDDY_WOOL_EDGE);
    b.fill([(end(-5.0) - w, -5.4), (end(-5.0) + w, -5.4), (end(0.8) + w, 0.8), (end(0.8) - w, 0.8)], *BUDDY_WOOL);
    b.fill([(end(-1.6) - w, -1.6), (end(-1.6) + w, -1.6), (end(-0.4) + w, -0.4), (end(-0.4) - w, -0.4)], *BUDDY_CREAM);
    // Tour de cou.
    b.fill(slab(-HALF - 0.7, -6.6, HALF + 0.7, -2.7, 1.9), *BUDDY_WOOL_EDGE);
    b.fill(slab(-HALF - 0.7, -7.2, HALF + 0.7, -3.6, 1.8), *BUDDY_WOOL);
    for x in [-9.4f32, -3.4, 2.6, 8.6] {
        // La rayure sous le nœud serait cachée.
        if (x - s * 7.6).abs() > 2.6 {
            b.fill([(x, -7.1), (x + 1.3, -7.1), (x + 0.9, -3.7), (x - 0.4, -3.7)], *BUDDY_CREAM);
        }
    }
    // Nœud.
    b.fill(slab(s * 7.6 - 2.7, -7.5, s * 7.6 + 2.7, -3.2, 1.7), *BUDDY_WOOL_EDGE);
    b.fill(slab(s * 7.6 - 2.5, -7.6, s * 7.6 + 2.5, -3.8, 1.6), *BUDDY_WOOL);
}

/// Plaid remonté jusqu'au menton, et un peu de neige autour ; `t` : installation (0 à 1).
fn blanket(b: &Body<'_>, t: f32) {
    let top = -7.8 * t;
    let (l, r) = (-HALF - 1.6, HALF + 1.6);
    b.fill(slab(l, top, r, 0.8, 2.6 * t.max(0.2)), *BUDDY_WOOL_EDGE);
    b.fill(slab(l, top, r, 0.0, 2.6 * t.max(0.2)), *BUDDY_WOOL);
    if t > 0.5 {
        for x in [-9.0f32, -3.0, 3.0, 9.0] {
            b.line([(x, top + 1.9), (x, -0.6)], 0.8, BUDDY_CREAM.gamma_multiply(0.75));
        }
        b.line([(l + 1.0, top * 0.36), (r - 1.0, top * 0.36)], 0.8, BUDDY_CREAM.gamma_multiply(0.75));
        b.fill(slab(l, top, r, top + 1.7, 0.85), *BUDDY_CREAM);
    }
    // Congères.
    for (x, w, h) in [(-HALF - 3.5, 7.5, 3.0), (HALF + 3.5, 8.5, 2.5)] {
        let pts = bow(x, 0.7, w * t, h * t, true);
        b.fill(pts, *BUDDY_SNOW_EDGE);
        b.fill(bow(x, 0.7, (w - 0.6) * t, (h - 0.7) * t, true), *BUDDY_SNOW);
    }
}

/// Tasse de chocolat chaud, tenue à deux pattes ; `raise` : elle monte à la bouche.
fn mug(b: &Body<'_>, held: f32, raise: f32, secs: f32) {
    let (w, h) = (5.2 * held, 6.4 * held);
    let bottom = -0.7 - raise;
    let top = bottom - h;
    b.fill(slab(-w - 0.4, top - 0.4, w + 0.4, bottom + 0.7, 1.7 * held), *BUDDY_CREAM_EDGE);
    b.fill(slab(-w, top, w, bottom, 1.5 * held), *BUDDY_CREAM);
    // Un petit cœur dessus, le chocolat au ras du bord.
    let (cy, r) = (top + h * 0.62, 1.5 * held);
    b.fill([(-r, cy - r * 0.3), (-r * 0.5, cy - r * 0.85), (0.0, cy - r * 0.35), (r * 0.5, cy - r * 0.85), (r, cy - r * 0.3), (0.0, cy + r)], *DANGER);
    b.fill(ellipse(0.0, top + 0.7, w * 0.86, 1.0 * held), *ON_ACCENT);
    // Vapeur : deux volutes qui montent.
    for (i, x) in [-2.4f32, 2.2].into_iter().enumerate() {
        let u = (secs * 0.55 + 0.5 * i as f32).fract();
        let y = top - 1.0 - 9.0 * u;
        let pts = (0..=8).map(|k| {
            let v = k as f32 / 8.0;
            (x + 0.7 * (v * TAU + secs * 2.0).sin(), y - 4.2 * v)
        });
        b.line(pts, 0.8, BUDDY_CREAM.gamma_multiply(0.6 * held * (u * PI).sin()));
    }
}

/// Luge de bois sous ses pieds, et la neige qu'elle soulève.
fn sled(ink: &Ink<'_>, dir: f32, force: f32, secs: f32) {
    if force <= 0.0 {
        return;
    }
    let k = force;
    // Patin, relevé à l'avant, et ses deux montants.
    for (y, w, color) in [(0.0f32, 1.7f32, *BUDDY_STRAW_EDGE), (-0.4, 1.0, *BUDDY_STRAW)] {
        let skid = [(-17.0f32, 0.0f32), (12.0, 0.0), (16.0, -0.9), (18.6, -3.0), (19.2, -5.6)];
        ink.line(skid.map(|(x, dy)| (dir * x * k, y + dy * k)), w, color);
    }
    for x in [-10.0f32, 9.0] {
        ink.stroke(pos2(dir * x * k, -3.0 * k), pos2(dir * x * k, 0.0), 1.3, *BUDDY_STRAW_EDGE);
    }
    ink.poly(slab(-16.0 * k, -3.9 * k, 16.0 * k, -1.7 * k, 1.0 * k), *BUDDY_STRAW_EDGE);
    ink.poly(slab(-16.0 * k, -4.4 * k, 16.0 * k, -2.5 * k, 0.9 * k), *BUDDY_STRAW);
    for i in 0..6 {
        let u = (secs * 2.2 + i as f32 * 0.19).fract();
        let c = pos2(-dir * (16.0 + 14.0 * u), -0.6 - (5.0 + 1.3 * i as f32) * arc(u));
        ink.dot(c, 1.4 * (1.0 - u) + 0.3, BUDDY_FLAKE.gamma_multiply(k * (1.0 - u * 0.7)));
    }
}

/// Pelle à deux pattes, du côté `side` : elle s'enfonce, puis jette.
fn shovel(b: &Body<'_>, side: f32, held: f32, swing: f32) {
    let push = arc(between(swing, 0.0, 0.5));
    let toss = arc(between(swing, 0.42, 0.95));
    let (sin, cos) = (0.3 - 0.95 * toss).sin_cos();
    // Le long du manche, puis en travers.
    let at = |along: f32, across: f32| (side * (3.0 + held * (along * cos + across * sin)), -5.0 + held * (along * sin - across * cos));
    let end = 12.5 + 3.5 * push;
    b.line([at(-7.0, 0.0), at(end, 0.0)], 1.5, *BUDDY_STRAW_EDGE);
    b.fill([at(end, -3.1), at(end + 5.4, -2.7), at(end + 6.4, 0.0), at(end + 5.4, 2.7), at(end, 3.1)], *BUDDY_WOOL_EDGE);
    b.fill([at(end + 0.7, -2.4), at(end + 5.0, -2.0), at(end + 5.0, 2.0), at(end + 0.7, 2.4)], *BUDDY_WOOL);
    if (0.26..0.6).contains(&swing) {
        let (x, y) = at(end + 2.8, 2.6);
        b.fill(ellipse(x, y, 3.7, 2.7), *BUDDY_SNOW_EDGE);
        b.fill(ellipse(x, y - 0.3, 3.2, 2.2), *BUDDY_SNOW);
    }
}

/// Neige reçue en pleine figure ; `left` : ce qu'il en reste.
fn splat(b: &Body<'_>, left: f32) {
    if left <= 0.0 {
        return;
    }
    let blobs = [(-4.6f32, -13.6f32, 3.4f32), (3.4, -12.2, 3.9), (-0.6, -16.4, 3.1), (7.4, -15.6, 1.9), (-8.6, -10.6, 1.7), (0.2, -9.8, 2.6)];
    let k = left.sqrt();
    for (grow, color) in [(0.7f32, *BUDDY_SNOW_EDGE), (0.0, *BUDDY_SNOW)] {
        for (x, y, r) in blobs {
            // Elle coule en fondant.
            b.fill(ellipse(x, y + 3.4 * (1.0 - left), (r + grow) * k, (r + grow) * k), color);
        }
    }
}

/// Une boule de neige.
pub(super) fn snowball(ink: &Ink<'_>, c: Pos2, r: f32) {
    if r > 0.7 {
        ink.dot(c, r, *BUDDY_SNOW_EDGE);
        ink.dot(c - vec2(0.25, 0.3), r - 0.65, *BUDDY_SNOW);
    }
}

/// Une boule qui a roulé : sur une grosse, quelques creux tournent avec elle.
pub(super) fn rolled(ink: &Ink<'_>, c: Pos2, r: f32, turn: f32) {
    snowball(ink, c, r);
    if r > 4.0 {
        for (k, far) in [(0.0f32, 0.62), (2.3, 0.48), (4.1, 0.66)] {
            ink.dot(c + r * far * Vec2::angled(turn + k), 0.11 * r, BUDDY_SNOW_EDGE.gamma_multiply(0.55));
        }
    }
}

/// Profil d'un tas de neige, de 1 au milieu à 0 ; `d` : distance au milieu, en demi-largeurs.
pub(super) fn mound(d: f32) -> f32 {
    (-d.abs().powf(2.4)).exp()
}

/// Un tas de neige seul, haut de `height` (planches des tests).
pub(super) fn heap(ink: &Ink<'_>, height: f32, half: f32) {
    let row = |up: f32, color: Color32| -> Vec<(Pos2, Color32)> {
        (-20..=20).map(|i| i as f32 / 9.0).map(|d| (pos2(d * half, -(height * mound(d) + up).max(0.0)), color)).collect()
    };
    ink.sheet(&[row(0.4, *BUDDY_SNOW_EDGE), row(-0.8, *BUDDY_SNOW), row(-height - 1.0, *BUDDY_SNOW)]);
}

/// Le bonhomme de neige qu'elle a fait, posé en `at` ; `built` : avancement (0 à 1).
pub(super) fn snowman(ink: &Ink<'_>, at: Pos2, size: f32, built: f32) {
    let step = |from: f32, to: f32| ease::out_cubic(between(built, from, to));
    let (low, high, face, arms) = (step(0.0, 0.42), step(0.42, 0.7), step(0.74, 0.8), step(0.86, 0.92));
    let p = |x: f32, y: f32| at + vec2(x, y) * size;
    for s in [-1.0f32, 1.0] {
        if arms > 0.0 {
            let (a, c) = (p(s * 4.0, -7.4), p(s * (4.0 + 4.6 * arms), -7.4 - 3.4 * arms));
            ink.stroke(a, c, 0.9, *ACCENT_EDGE);
            ink.stroke(c - vec2(s * 1.5, -1.1) * size, c + vec2(s * 0.3, -1.7) * size, 0.8, *ACCENT_EDGE);
        }
    }
    snowball(ink, p(0.0, -4.7 * low), 5.4 * low * size);
    if high > 0.0 {
        snowball(ink, p(0.0, -12.0 - 2.5 * (1.0 - high)), 3.9 * high * size);
    }
    if face > 0.0 {
        for s in [-1.0f32, 1.0] {
            ink.dot(p(s * 1.35, -13.0), 0.62 * face * size, *ON_ACCENT);
        }
        let nose = [p(-0.5, -12.4), p(3.2 * face, -11.5), p(-0.5, -11.0)];
        ink.poly(nose.map(|q| (q.x, q.y)), *METER_WARN);
        // Un bout de laine en écharpe.
        let neck = [p(-3.1, -9.2), p(0.0, -8.5), p(3.1, -9.2)];
        ink.line(neck.map(|q| (q.x, q.y)), 1.5 * size, *BUDDY_WOOL);
        let end = [p(2.0, -8.9), p(2.6, -5.9)];
        ink.line(end.map(|q| (q.x, q.y)), 1.4 * size, *BUDDY_WOOL);
    }
}

/// Un flocon à six branches de rayon `r`.
pub(super) fn flake(ink: &Ink<'_>, c: Pos2, r: f32, turn: f32, color: Color32) {
    for i in 0..3 {
        let v = Vec2::angled(turn + i as f32 * PI / 3.0) * r;
        ink.stroke(c - v, c + v, (r * 0.42).max(0.8), color);
    }
    if r > 2.0 {
        ink.dot(c, r * 0.28, color);
    }
}

// ---------------------------------------------------------------------------
// Été

/// Chapeau de paille à ruban ; les oreilles dépassent du bord.
fn straw_hat(b: &Body<'_>, pose: &Pose) {
    let bob = pose.squash * 3.0;
    let tilt = |pts: Vec<Pt>| turned(pts, (0.0, -20.0), -0.06 - pose.lean * 0.25);
    let y = -19.9 + bob;
    b.fill(tilt(ellipse(0.0, y + 0.9, 14.2, 2.4).collect()), *BUDDY_STRAW_EDGE);
    b.fill(tilt(ellipse(0.0, y, 14.2, 2.4).collect()), *BUDDY_STRAW);
    b.fill(tilt(bow(0.0, y - 0.2, 7.6, 7.4, true).collect()), *BUDDY_STRAW);
    // Tressage.
    for (dy, w) in [(-4.6f32, 6.0f32), (-6.1, 4.3)] {
        b.line(tilt(bow(0.0, y + dy + 0.7, w, 0.7, false).collect()), 0.6, BUDDY_STRAW_EDGE.gamma_multiply(0.7));
    }
    let band: Vec<Pt> = vec![(-7.5, y - 0.6), (-7.2, y - 2.9), (7.2, y - 2.9), (7.5, y - 0.6)];
    b.fill(tilt(band), *BUDDY_SEA);
    b.line(tilt(bow(0.0, y - 0.7, 7.5, 1.1, false).collect()), 0.8, *BUDDY_STRAW_EDGE);
}

/// Lunettes de soleil ; `t` : de 0 (au-dessus de la tête) à 1 (sur le nez).
fn sunglasses(b: &Body<'_>, (fx, fy): Pt, t: f32, glint: f32) {
    let y = -13.0 + fy * 0.7 - 24.0 * (1.0 - t);
    let x = fx * 0.7;
    let color = ON_ACCENT.gamma_multiply((t * 2.5).clamp(0.0, 1.0));
    b.line([(x - 11.6, y - 1.6), (x + 11.6, y - 1.6)], 1.0, color);
    for s in [-1.0f32, 1.0] {
        let c = x + s * 5.1;
        // Plus étroits en bas.
        b.fill([(c - 4.2, y - 2.2), (c + 4.2, y - 2.2), (c + 4.0, y + 0.6), (c + 2.2, y + 2.7), (c - 2.2, y + 2.7), (c - 4.0, y + 0.6)], color);
        let shine = ON_COLOR.gamma_multiply(0.42 * (t * 2.0 - 1.0).clamp(0.0, 1.0));
        b.line([(c - 2.4, y + 0.5), (c - 0.9, y - 1.3)], 0.8, shine);
        if glint > 0.0 && glint < 1.0 {
            let gx = c - 5.2 + 10.4 * glint;
            let k = |dx: f32| (gx + dx).clamp(c - 3.7, c + 3.7);
            b.fill([(k(0.5), y - 2.0), (k(2.1), y - 2.0), (k(0.5), y + 1.6), (k(-1.1), y + 1.6)], ON_COLOR.gamma_multiply(0.75 * (glint * PI).sin()));
        }
    }
}

/// Serviette rayée sous la dormeuse ; `t` : elle se déroule.
fn towel(ink: &Ink<'_>, t: f32) {
    let w = 25.0 * t;
    ink.poly(slab(-w, -1.0, w, 1.9, 1.2), *BUDDY_CREAM_EDGE);
    ink.poly(slab(-w, -1.4, w, 1.2, 1.2), *BUDDY_CREAM);
    for x in [-21.0f32, -15.0, -9.0, -3.0, 3.0, 9.0, 15.0, 21.0] {
        if x.abs() + 1.4 < w {
            ink.poly([(x - 1.4, -1.4), (x + 1.4, -1.4), (x + 1.4, 1.2), (x - 1.4, 1.2)], *BUDDY_SEA);
        }
    }
}

/// Cornet à deux boules, tenu à deux pattes ; `raise` : il monte à la bouche.
fn cone(b: &Body<'_>, held: f32, raise: f32, lick: bool) {
    let k = held;
    let y = |v: f32| 0.6 - raise + v * k;
    b.fill([(-3.0 * k, y(-4.2)), (3.0 * k, y(-4.2)), (0.4 * k, y(0.8)), (-0.4 * k, y(0.8))], *BUDDY_STRAW_EDGE);
    b.fill([(-3.0 * k, y(-4.6)), (3.0 * k, y(-4.6)), (0.4 * k, y(0.2)), (-0.4 * k, y(0.2))], *BUDDY_STRAW);
    b.fill(ellipse(0.0, y(-5.2), 3.4 * k, 2.3 * k), *BUDDY_SEA);
    b.fill(ellipse(0.0, y(-7.1), 2.7 * k, 2.0 * k), *BUDDY_CREAM_EDGE);
    b.fill(ellipse(0.0, y(-7.4), 2.6 * k, 1.9 * k), *BUDDY_CREAM);
    if lick {
        b.fill(ellipse(0.0, -8.1, 1.1, 1.4), *DANGER);
    }
}

/// Planche de surf et vague qui la pousse.
fn wave(ink: &Ink<'_>, dir: f32, force: f32, secs: f32) {
    if force <= 0.0 {
        return;
    }
    // Vague : une bosse derrière elle, sa crête d'écume.
    let crest = |u: f32| {
        // u : -1 (loin derrière) à 1 (devant).
        let bump = (-(u + 0.45).powi(2) * 7.0).exp() * 9.5 + (-(u - 0.35).powi(2) * 9.0).exp() * 3.2;
        (dir * u * 34.0, 0.6 - force * (bump + 0.5 * (u * 9.0 - secs * 7.0).sin() + 0.6) * (1.0 - u.powi(4)))
    };
    let top: Vec<Pt> = (0..=30).map(|i| crest(-1.0 + i as f32 / 15.0)).collect();
    let sea: Vec<Pt> = top.iter().map(|p| (p.0, 0.9)).collect();
    ink.band(&top, &sea, BUDDY_SEA.gamma_multiply(0.92 * force));
    // Écume, cernée pour se voir aussi sur un fond clair.
    ink.line(top.iter().copied(), 1.9, BUDDY_SEA.gamma_multiply(0.92 * force));
    ink.line(top.iter().map(|p| (p.0, p.1 + 0.4)), 1.0, BUDDY_CREAM.gamma_multiply(force));
    // Embruns.
    for i in 0..5 {
        let u = (secs * 1.3 + i as f32 * 0.21).fract();
        let (x, y) = crest(-0.45 + 0.06 * i as f32);
        ink.dot(pos2(x - dir * (3.0 + 10.0 * u), y - 5.0 * arc(u) - 1.0), 1.1 * (1.0 - u) + 0.3, BUDDY_SEA.gamma_multiply(force * (1.0 - u)));
    }
    // Planche.
    let y = -2.2 * force - 0.9 * force * (secs * TAU * 1.1).sin();
    let tilt = -0.07 * dir * force;
    ink.poly(turned(ellipse(dir * 2.0, y + 0.8, 20.0 * force, 1.9), (0.0, y), tilt), *BUDDY_STRAW_EDGE);
    ink.poly(turned(ellipse(dir * 2.0, y, 20.0 * force, 1.8), (0.0, y), tilt), *BUDDY_STRAW);
    ink.line(turned([(dir * 2.0 - 16.0 * force, y), (dir * 2.0 + 16.0 * force, y)], (0.0, y), tilt), 0.9, *BUDDY_CREAM);
}

/// Ballon de plage, centre `c`.
fn ball(ink: &Ink<'_>, c: Pos2, spin: f32, alpha: f32) {
    let r = 5.4;
    ink.dot(c + vec2(0.0, 0.6), r, BUDDY_CREAM_EDGE.gamma_multiply(alpha));
    ink.dot(c, r, BUDDY_CREAM.gamma_multiply(alpha));
    for (i, color) in [*BUDDY_SEA, *BUDDY_STRAW, *DANGER].into_iter().enumerate() {
        let from = (spin + i as f32 / 3.0) * TAU;
        let sector = std::iter::once((c.x, c.y)).chain((0..=6).map(|k| {
            let v = Vec2::angled(from + k as f32 / 6.0 * TAU / 6.0) * r;
            (c.x + v.x, c.y + v.y)
        }));
        ink.poly(sector, color.gamma_multiply(alpha));
    }
    ink.dot(c, 1.2, BUDDY_CREAM.gamma_multiply(alpha));
}

// ---------------------------------------------------------------------------
// Papier

/// La feuille qu'elle attrape, lit, puis range.
fn sheet(b: &Body<'_>, t: f32) {
    let fall = between(t, 0.0, 0.26);
    let gone = between(t, 0.82, 0.92);
    let k = 1.0 - gone;
    if k <= 0.0 {
        return;
    }
    let (x, y) = (5.0 * (1.0 - fall) * (fall * 11.0).sin(), -48.0 * (1.0 - fall) - 2.3);
    let turn = 0.5 * (1.0 - fall) * (fall * 11.0).cos();
    let page = |w: f32, h: f32, dy: f32| turned(slab(x - w * k, y - h * k + dy, x + w * k, y + h * k + dy, 0.9 * k), (x, y), turn);
    b.fill(page(5.6, 4.1, 0.5), *BUDDY_CREAM_EDGE);
    b.fill(page(5.2, 3.7, 0.0), *BUDDY_CREAM);
    for (i, w) in [3.2f32, 3.6, 2.2].into_iter().enumerate() {
        let ly = y + (-1.9 + 1.7 * i as f32) * k;
        b.line(turned([(x - 3.5 * k, ly), (x + (w - 0.2) * k, ly)], (x, y), turn), 0.6, MUTED.gamma_multiply(0.7 * k));
    }
}

/// Livre ouvert, dont on voit la couverture ; `turn` : une page qui se tourne (0 à 1).
fn book(b: &Body<'_>, held: f32, turn: f32) {
    if held < 0.05 {
        return;
    }
    let (w, h) = (10.2 * held, 7.2 * held);
    let (top, bottom) = (0.2 - h, 0.2);
    if turn > 0.0 {
        // Elle passe d'un côté à l'autre, au-dessus de la reliure.
        let (sin, cos) = (turn * PI).sin_cos();
        let (x, y) = (w * 0.86 * cos, top - 0.4 - 5.0 * sin);
        b.fill([(0.0, top + 0.4), (x, y), (x, y + 2.6), (0.0, top + 2.6)], *BUDDY_CREAM);
        b.line([(0.0, top + 0.4), (x, y)], 0.7, *BUDDY_CREAM_EDGE);
    }
    for s in [-1.0f32, 1.0] {
        // La reliure est plus basse que les bords : il est à demi refermé vers elle.
        let panel = |up: f32, down: f32, w: f32| [(0.0, top + 1.3 + up), (s * w, top + up), (s * w * 0.97, bottom - 1.0 + down), (0.0, bottom + down)];
        b.fill(panel(-1.5, -2.0, w * 0.93), *BUDDY_CREAM_EDGE);
        b.fill(panel(-1.2, -2.0, w * 0.91), *BUDDY_CREAM);
        b.fill(panel(0.0, 0.7, w), *BUDDY_FIR_EDGE);
        b.fill(panel(0.0, 0.0, w), *BUDDY_FIR);
    }
    b.line([(0.0, top + 1.7), (0.0, bottom)], 0.9, *BUDDY_FIR_EDGE);
    // Un poisson en couverture.
    let (x, y, k) = (-w * 0.42, (top + bottom) / 2.0 + 0.2, held);
    b.fill([(x + 1.2 * k, y), (x + 3.0 * k, y - 1.3 * k), (x + 3.0 * k, y + 1.3 * k)], *BUDDY_STRAW);
    b.fill(ellipse(x, y, 2.1 * k, 1.25 * k), *BUDDY_STRAW);
}

/// Petites lunettes rondes, pour lire ; `on` : présence.
fn spectacles(b: &Body<'_>, (fx, fy): Pt, on: f32) {
    let color = ON_ACCENT.gamma_multiply(0.85 * on);
    let y = -13.0 + fy;
    for s in [-1.0f32, 1.0] {
        let x = s * 4.9 + fx;
        let ring: Vec<Pt> = ellipse(x, y, 3.5, 3.5).collect();
        b.line(ring.iter().chain(ring.first()).copied(), 0.8, color);
        b.line([(x + s * 3.5, y - 0.4), (s * (HALF - 0.6), y - 1.4)], 0.8, color);
    }
    b.line(bow(fx, y - 0.4, 1.4, 0.9, true), 0.8, color);
}

/// Console portable tenue à deux pattes, vue de dos : une manette de chaque côté ; `glee` :
/// partie gagnée.
fn console(b: &Body<'_>, held: f32, raise: f32, secs: f32, glee: f32) {
    if held < 0.05 {
        return;
    }
    let (w, h) = (14.2 * held, 6.5 * held);
    let bottom = -0.2 - raise;
    let top = bottom - h;
    // La lueur de l'écran sur son museau.
    let glow = 0.15 + 0.06 * (secs * 7.3).sin() * (secs * 3.1).cos();
    b.fill(ellipse(0.0, top + 0.6, 9.0 * held, 3.0 * held), ON_COLOR.gamma_multiply(glow * held));
    b.fill(slab(-w, top + 0.7, w, bottom + 0.8, 2.3 * held), *ON_ACCENT);
    for (s, color) in [(-1.0f32, *DANGER), (1.0, *BUDDY_SEA)] {
        let (a, c) = (s * w * 0.4, s * w);
        b.fill(slab(a.min(c), top, a.max(c), bottom, 2.3 * held), color);
    }
    b.fill(slab(-w * 0.55, top, w * 0.55, bottom, 0.5 * held), *ON_ACCENT);
    // Une petite tête de chat au dos.
    let (y, k) = ((top + bottom) / 2.0 + 0.5 * held, 1.5 * held);
    let mark = BUDDY_CREAM.gamma_multiply(0.8);
    b.fill([(-k, y - k * 1.3), (-k * 0.3, y - k * 0.6), (k * 0.3, y - k * 0.6), (k, y - k * 1.3), (k, y + k * 0.7), (-k, y + k * 0.7)], mark);
    // Des pixels s'échappent du jeu.
    for i in 0..6 {
        let late = i as f32 * 0.29;
        let u = (secs * (0.45 + 0.35 * glee) + late).fract();
        let s = if i % 2 == 0 { -1.0 } else { 1.0 };
        let force = if i < 2 { 1.0 } else { glee };
        let (x, y, r) = (s * (w + 1.0 + (2.0 + i as f32) * u), top - 1.5 - 13.0 * u, 0.95);
        let color = [*METER_WARN, *BUDDY_SEA, *DANGER][i % 3].gamma_multiply((u * PI).sin() * held * force);
        b.fill([(x - r, y - r), (x + r, y - r), (x + r, y + r), (x - r, y + r)], color);
    }
}

/// Avion de papier, le nez du côté `dir` ; `turn` : il monte.
fn plane(ink: &Ink<'_>, c: Pos2, dir: f32, turn: f32, alpha: f32) {
    let at = |pts: [Pt; 3]| turned(pts.map(|(x, y)| (c.x + dir * x, c.y + y)), (c.x, c.y), -dir * turn);
    ink.poly(at([(6.4, -0.2), (-5.4, -3.4), (-3.2, 0.4)]), BUDDY_CREAM.gamma_multiply(alpha));
    ink.poly(at([(6.4, -0.2), (-3.2, 0.4), (-4.4, 3.0)]), BUDDY_CREAM_EDGE.gamma_multiply(alpha));
    // Cerné, pour se voir sur le fond crème.
    let mut round = at([(6.4, -0.2), (-5.4, -3.4), (-4.4, 3.0)]);
    round.push(round[0]);
    ink.line(round, 0.7, MUTED.gamma_multiply(0.75 * alpha));
}

// ---------------------------------------------------------------------------
// Autour d'elle

/// Points, « ! », « z », étincelles, cœurs… : à côté d'elle, du côté opposé à la queue.
fn extra(ink: &Ink<'_>, extra: Extra, side: f32, season: Season) {
    let s = if side < 0.0 { 1.0 } else { -1.0 };
    let beside = |x: f32, y: f32| pos2(s * (HALF + x), y);
    match extra {
        Extra::None | Extra::Mug { .. } | Extra::Cone { .. } | Extra::Wave { .. } => {}
        Extra::Snowball(_) | Extra::Splat(_) | Extra::Sled { .. } | Extra::Shovel { .. } | Extra::Paper(_) | Extra::Book { .. } | Extra::Console { .. } => {}
        Extra::Morsel(t) => {
            let fall = between(t, 0.06, 0.62);
            if fall > 0.0 && fall < 1.0 {
                let c = pos2(9.0 * (1.0 - fall) * (fall * 8.0).sin(), -56.0 + 46.6 * fall);
                flake(ink, c, 2.6 - 0.8 * between(fall, 0.9, 1.0), fall * 2.2, BUDDY_FLAKE.gamma_multiply((fall * 6.0).min(1.0)));
                ink.dot(c, 0.9, *BUDDY_SNOW);
            }
        }
        Extra::Stars { secs, alpha } => {
            for i in 0..4 {
                let (sin, cos) = (secs * 4.2 + i as f32 * TAU / 4.0).sin_cos();
                // Plus petites quand elles passent derrière.
                let near = 0.5 + 0.5 * sin;
                let (c, r) = (pos2(19.0 * cos, -27.0 + 4.6 * sin), 1.7 + 1.1 * near);
                let color = METER_WARN.gamma_multiply(alpha * (0.45 + 0.55 * near));
                ink.stroke(c - vec2(r, 0.0), c + vec2(r, 0.0), 1.3, color);
                ink.stroke(c - vec2(0.0, r), c + vec2(0.0, r), 1.3, color);
            }
        }
        Extra::Plane { t, dir } => {
            let u = between(t, TOSSED, 1.0);
            if u > 0.0 && u < 1.0 {
                // Il file, puis se cabre.
                let c = pos2(dir * (17.0 + 74.0 * ease::out_cubic(u)), -22.0 - 30.0 * u * u - 5.0 * (u * PI).sin());
                plane(ink, c, dir, 0.12 + 0.65 * u, ((1.0 - u) * 3.5).min(1.0));
            }
        }
        Extra::Dots(phase) => {
            for i in 0..3 {
                let lit = (phase - i as f32).clamp(0.0, 1.0) * (4.0 - phase).clamp(0.0, 1.0);
                ink.dot(beside(5.0 + 4.4 * i as f32, -15.0 - 2.6 * i as f32), 1.3 + 0.35 * i as f32, MUTED.gamma_multiply(0.3 + 0.7 * lit));
            }
        }
        Extra::Mark(t) => {
            let e = motion::firm(t);
            let c = STATUS_WAIT.gamma_multiply((t * 2.0).min(1.0));
            let y = -9.0 + 4.0 * (1.0 - e);
            ink.stroke(beside(7.0, y - 11.0 * e), beside(7.0, y - 3.4), 2.8, c);
            ink.dot(beside(7.0, y - 11.0 * e), 1.4, c);
            ink.dot(beside(7.0, y - 3.4), 1.4, c);
            ink.dot(beside(7.0, y + 1.0), 1.6, c);
        }
        Extra::Zzz(t) => {
            for i in 0..2 {
                let u = (t / 2.0 + 0.3 + i as f32 * 0.45).fract();
                let size = 1.9 + 1.6 * u;
                let c = beside(3.0 + 9.0 * u, -12.0 - 12.0 * u);
                let w = [vec2(-size, -size), vec2(size, -size), vec2(-size, size), vec2(size, size)].map(|v| c + v);
                ink.add(Shape::line(w.to_vec(), Stroke::new(1.3, MUTED.gamma_multiply((u * PI).sin().max(0.0)))));
            }
        }
        Extra::Sparks(t) => {
            // Des étincelles ; en hiver des flocons, en été des gouttes et de petits soleils.
            for i in 0..6 {
                let u = ((t - 0.06 * i as f32) * 2.0).clamp(0.0, 1.0);
                if u <= 0.0 || u >= 1.0 {
                    continue;
                }
                let a = PI * (0.06 + 0.176 * i as f32);
                let lift = if season == Season::Plain { 0.85 } else { 1.05 };
                let c = pos2(0.0, -11.0) + vec2(-a.cos() * 1.35, -a.sin() * lift) * (15.0 + 9.0 * ease::out_cubic(u));
                let r = 2.6 * (u * PI).sin();
                match season {
                    Season::Winter => flake(ink, c, r * 1.15, 0.3 * i as f32 + u, *BUDDY_FLAKE),
                    Season::Summer if i % 2 == 0 => {
                        ink.dot(c, r * 0.72, *BUDDY_SEA);
                        ink.poly([(c.x - r * 0.62, c.y - r * 0.36), (c.x, c.y - r * 1.5), (c.x + r * 0.62, c.y - r * 0.36)], *BUDDY_SEA);
                    }
                    Season::Summer => {
                        ink.dot(c, r * 0.62, *METER_WARN);
                        for k in 0..4 {
                            let v = Vec2::angled(k as f32 * PI / 4.0 + u) * r * 1.25;
                            ink.stroke(c - v, c + v, 0.8, *METER_WARN);
                        }
                    }
                    Season::Plain => {
                        let color = if i % 2 == 0 { *METER_WARN } else { *ACCENT_HOVER };
                        ink.stroke(c - vec2(r, 0.0), c + vec2(r, 0.0), 1.4, color);
                        ink.stroke(c - vec2(0.0, r), c + vec2(0.0, r), 1.4, color);
                    }
                }
            }
        }
        Extra::Hearts(t) => {
            for (i, x) in [-19.0f32, 18.0, -23.0].into_iter().enumerate() {
                let u = (t * 1.5 - 0.22 * i as f32).clamp(0.0, 1.0);
                if u > 0.0 && u < 1.0 {
                    heart(ink, pos2(x + 1.5 * (u * TAU).sin(), -9.0 - 15.0 * ease::out_cubic(u)), 2.6 + 0.5 * i as f32, DANGER.gamma_multiply((4.0 * (1.0 - u)).min(1.0)));
                }
            }
        }
        Extra::Puff(t) => {
            if t > 0.0 && t < 1.0 {
                let fade = MUTED.gamma_multiply(0.5 * (1.0 - t) * (t * 8.0).min(1.0));
                let e = ease::out_cubic(t);
                for (dx, dy, r) in [(0.0f32, 0.0f32, 1.9f32), (3.0, -1.2, 2.5), (5.8, 0.2, 1.7)] {
                    ink.dot(beside(1.5 + dx * (0.6 + 0.6 * e) + 5.0 * e, -9.0 + dy - 3.5 * e), r * (0.5 + 0.8 * e), fade);
                }
            }
        }
        Extra::Flakes(t) => {
            // Place de départ, retard, taille. Le dernier se pose sur le nez.
            for (i, (x, late, r)) in [(-27.0f32, 0.0f32, 2.2f32), (22.0, 0.07, 2.6), (-13.0, 0.16, 1.9), (31.0, 0.22, 1.8), (-34.0, 0.27, 2.5), (12.0, 0.33, 2.0), (-21.0, 0.42, 2.3), (26.0, 0.47, 2.0)].into_iter().enumerate() {
                let u = (t - late) / 0.5;
                if u > 0.0 && u < 1.0 {
                    let y = -42.0 + 41.0 * u;
                    let color = BUDDY_FLAKE.gamma_multiply((u * 5.0).min((1.0 - u) * 5.0).min(1.0));
                    flake(ink, pos2(x + 2.6 * (u * TAU + i as f32).sin(), y), r, u * 2.4 + i as f32, color);
                }
            }
            let fall = ((t - 0.24) / 0.38).clamp(0.0, 1.0);
            let gone = ((t - 0.8) / 0.12).clamp(0.0, 1.0);
            if fall > 0.0 && gone < 1.0 {
                let c = pos2(3.0 * (1.0 - fall) * (fall * 9.0).sin(), -44.0 + 32.8 * fall) + vec2(16.0, -5.0) * gone;
                flake(ink, c, 2.0, fall * 2.0 + gone * 5.0, BUDDY_FLAKE.gamma_multiply((fall * 6.0).min(1.0) * (1.0 - gone)));
                // Un cœur clair, pour le voir sur son museau.
                if fall >= 1.0 {
                    ink.dot(c, 0.9, BUDDY_SNOW.gamma_multiply(1.0 - gone));
                }
            }
        }
        Extra::Ball { height, spin, alpha } => ball(ink, pos2(1.2 * (spin * TAU).sin(), -32.6 - height), spin, alpha),
        Extra::Ice { dir, force, secs } => {
            let back = |x: f32, y: f32| pos2(-dir * (HALF + x), y);
            // La trace des patins, puis des éclats.
            ink.stroke(back(-6.0, 0.2), back(4.0 + 22.0 * force, 0.2), 1.2, BUDDY_FLAKE.gamma_multiply(0.8 * force));
            for i in 0..5 {
                let u = (secs * 2.4 + i as f32 * 0.23).fract();
                let c = back(1.0 + 13.0 * u, -0.6 - (4.5 + 1.2 * i as f32) * arc(u));
                ink.dot(c, 1.2 * (1.0 - u) + 0.3, BUDDY_FLAKE.gamma_multiply(force * (1.0 - u * 0.7)));
            }
        }
    }
}

/// Un cœur de demi-largeur `r`.
fn heart(ink: &Ink<'_>, c: Pos2, r: f32, color: Color32) {
    let n = 22;
    let at = |i: usize| {
        let a = i as f32 / n as f32 * TAU;
        let (s, co) = a.sin_cos();
        let y = 13.0 * co - 5.0 * (2.0 * a).cos() - 2.0 * (3.0 * a).cos() - (4.0 * a).cos();
        let p = c + vec2(16.0 * s * s * s, -y) * (r / 16.0);
        (p.x, p.y)
    };
    // Forme creuse en haut : deux moitiés convexes autour du creux.
    for half in [0..=n / 2, n / 2..=n] {
        ink.poly(half.map(at), color);
    }
}

// ---------------------------------------------------------------------------
// Sol des accueils

/// Demi-largeur de l'îlot sur lequel elle se tient quand rien ne la porte.
pub(super) const ISLAND: f32 = 40.0;

/// Îlot : une ombre toute l'année, une congère et un sapin l'hiver, une plage et un parasol
/// l'été.
pub(super) fn island(ink: &Ink<'_>, season: Season) {
    let mound = |w: f32, h: f32, face: Color32, edge: Color32| {
        ink.poly(ellipse(0.0, 2.4, w, h), edge);
        ink.poly(ellipse(0.0, 1.5, w - 0.4, h - 0.3), face);
    };
    match season {
        Season::Plain => {
            for (w, a) in [(22.0f32, 14u8), (17.0, 16), (12.0, 18)] {
                ink.poly(ellipse(0.0, 0.6, w, w * 0.1), shadow(a));
            }
        }
        Season::Winter => {
            fir(ink, -29.0, 1.0);
            fir(ink, 32.0, 0.68);
            mound(ISLAND, 4.6, *BUDDY_SNOW, *BUDDY_SNOW_EDGE);
            for (x, w, h) in [(-27.0f32, 11.0f32, 3.2f32), (27.0, 13.0, 2.6)] {
                ink.poly(bow(x, 1.2, w, h, true), *BUDDY_SNOW);
            }
        }
        Season::Summer => {
            parasol(ink, -32.0);
            mound(ISLAND, 4.4, *BUDDY_SAND, *BUDDY_SAND_EDGE);
            // Un coquillage et une étoile de mer.
            ink.poly(bow(27.0, 2.6, 2.6, 2.7, true), *BUDDY_CREAM);
            for x in [-1.2f32, 0.0, 1.2] {
                ink.stroke(pos2(27.0 + x * 0.3, 2.4), pos2(27.0 + x * 1.3, 0.7), 0.5, *BUDDY_CREAM_EDGE);
            }
            for k in 0..5 {
                let v = Vec2::angled(k as f32 * TAU / 5.0 - PI / 2.0) * 2.4;
                ink.line([(-16.0, 3.2), (-16.0 + v.x, 3.2 + v.y * 0.62)], 1.3, *DANGER);
            }
        }
    }
}

/// Un petit sapin sous la neige, planté en `x`.
fn fir(ink: &Ink<'_>, x: f32, k: f32) {
    let at = |dx: f32, y: f32| (x + dx * k, 1.0 + y * k);
    ink.poly([at(-1.4, 0.0), at(1.4, 0.0), at(1.4, -5.0), at(-1.4, -5.0)], *ACCENT_EDGE);
    for (y, w, h) in [(-4.0f32, 9.4f32, 10.0f32), (-10.5, 7.6, 9.0), (-16.5, 5.6, 8.0)] {
        ink.poly([at(-w, y), at(w, y), at(0.0, y - h)], *BUDDY_FIR_EDGE);
        ink.poly([at(-w, y - 0.9), at(w, y - 0.9), at(0.0, y - h)], *BUDDY_FIR);
        ink.poly([at(-w * 0.42, y - h * 0.62), at(-w * 0.12, y - h * 0.48), at(w * 0.16, y - h * 0.6), at(w * 0.4, y - h * 0.62), at(0.0, y - h - 0.4)], *BUDDY_SNOW);
    }
}

/// Un parasol planté en `x`.
fn parasol(ink: &Ink<'_>, x: f32) {
    let lean = |pts: Vec<Pt>| turned(pts, (x, 1.0), 0.13);
    ink.line(lean(vec![(x, 1.0), (x, -34.0)]), 1.4, *BUDDY_CREAM_EDGE);
    let (w, h, y) = (15.5, 11.0, -26.5);
    ink.poly(lean(bow(x, y + 0.9, w, h, true).collect()), *BUDDY_CREAM_EDGE);
    ink.poly(lean(bow(x, y, w, h, true).collect()), *BUDDY_CREAM);
    // Quartiers : entre deux méridiens de la toile.
    for (a, c) in [(-1.0f32, -0.62f32), (-0.22, 0.22), (0.62, 1.0)] {
        let arc_to = |k: f32| (0..=10).map(move |i| {
            let v = i as f32 / 10.0 * PI / 2.0;
            (x + w * k * v.cos(), y - h * v.sin())
        });
        let sides = [a, c].map(|v| lean(arc_to(v).collect()));
        ink.band(&sides[0], &sides[1], *BUDDY_SEA);
        // Le trait lisse les bords de la surface.
        sides.into_iter().for_each(|side| ink.line(side, 0.6, *BUDDY_SEA));
    }
    ink.line(lean(vec![(x - w, y + 0.4), (x + w, y + 0.4)]), 0.9, *BUDDY_CREAM_EDGE);
    let top = lean(vec![(x, y - h - 0.6)])[0];
    ink.dot(pos2(top.0, top.1), 1.2, *BUDDY_CREAM_EDGE);
}
