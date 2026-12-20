//! Caractères de tracé de cadres (U+2500–U+257F) et éléments de bloc (U+2580–U+259F)
//! dessinés par le client, comme le fait Alacritty : un glyphe de police ne remplit pas
//! toujours la cellule (hauteur de ligne, police de repli), les cadres seraient alors
//! hachés. Ici chaque trait part du bord de sa cellule et se raccorde au centre.

use egui::{Color32, CornerRadius, Pos2, Rect, Shape, Stroke, pos2};

/// Branches d'un caractère de cadre : haut, droite, bas, gauche ; 0 aucune, 1 fine,
/// 2 épaisse, 3 double. Pointillés ramenés à des traits pleins.
const ARMS: [[u8; 4]; 0x71] = [
    [0, 1, 0, 1], [0, 2, 0, 2], [1, 0, 1, 0], [2, 0, 2, 0], // ─ ━ │ ┃
    [0, 1, 0, 1], [0, 2, 0, 2], [1, 0, 1, 0], [2, 0, 2, 0], // ┄ ┅ ┆ ┇
    [0, 1, 0, 1], [0, 2, 0, 2], [1, 0, 1, 0], [2, 0, 2, 0], // ┈ ┉ ┊ ┋
    [0, 1, 1, 0], [0, 2, 1, 0], [0, 1, 2, 0], [0, 2, 2, 0], // ┌ ┍ ┎ ┏
    [0, 0, 1, 1], [0, 0, 1, 2], [0, 0, 2, 1], [0, 0, 2, 2], // ┐ ┑ ┒ ┓
    [1, 1, 0, 0], [1, 2, 0, 0], [2, 1, 0, 0], [2, 2, 0, 0], // └ ┕ ┖ ┗
    [1, 0, 0, 1], [1, 0, 0, 2], [2, 0, 0, 1], [2, 0, 0, 2], // ┘ ┙ ┚ ┛
    [1, 1, 1, 0], [1, 2, 1, 0], [2, 1, 1, 0], [1, 1, 2, 0], // ├ ┝ ┞ ┟
    [2, 1, 2, 0], [2, 2, 1, 0], [1, 2, 2, 0], [2, 2, 2, 0], // ┠ ┡ ┢ ┣
    [1, 0, 1, 1], [1, 0, 1, 2], [2, 0, 1, 1], [1, 0, 2, 1], // ┤ ┥ ┦ ┧
    [2, 0, 2, 1], [2, 0, 1, 2], [1, 0, 2, 2], [2, 0, 2, 2], // ┨ ┩ ┪ ┫
    [0, 1, 1, 1], [0, 1, 1, 2], [0, 2, 1, 1], [0, 2, 1, 2], // ┬ ┭ ┮ ┯
    [0, 1, 2, 1], [0, 1, 2, 2], [0, 2, 2, 1], [0, 2, 2, 2], // ┰ ┱ ┲ ┳
    [1, 1, 0, 1], [1, 1, 0, 2], [1, 2, 0, 1], [1, 2, 0, 2], // ┴ ┵ ┶ ┷
    [2, 1, 0, 1], [2, 1, 0, 2], [2, 2, 0, 1], [2, 2, 0, 2], // ┸ ┹ ┺ ┻
    [1, 1, 1, 1], [1, 1, 1, 2], [1, 2, 1, 1], [1, 2, 1, 2], // ┼ ┽ ┾ ┿
    [2, 1, 1, 1], [1, 1, 2, 1], [2, 1, 2, 1], [2, 1, 1, 2], // ╀ ╁ ╂ ╃
    [2, 2, 1, 1], [1, 1, 2, 2], [1, 2, 2, 1], [2, 2, 1, 2], // ╄ ╅ ╆ ╇
    [1, 2, 2, 2], [2, 1, 2, 2], [2, 2, 2, 1], [2, 2, 2, 2], // ╈ ╉ ╊ ╋
    [0, 1, 0, 1], [0, 2, 0, 2], [1, 0, 1, 0], [2, 0, 2, 0], // ╌ ╍ ╎ ╏
    [0, 3, 0, 3], [3, 0, 3, 0], [0, 3, 1, 0], [0, 1, 3, 0], // ═ ║ ╒ ╓
    [0, 3, 3, 0], [0, 0, 1, 3], [0, 0, 3, 1], [0, 0, 3, 3], // ╔ ╕ ╖ ╗
    [1, 3, 0, 0], [3, 1, 0, 0], [3, 3, 0, 0], [1, 0, 0, 3], // ╘ ╙ ╚ ╛
    [3, 0, 0, 1], [3, 0, 0, 3], [1, 3, 1, 0], [3, 1, 3, 0], // ╜ ╝ ╞ ╟
    [3, 3, 3, 0], [1, 0, 1, 3], [3, 0, 3, 1], [3, 0, 3, 3], // ╠ ╡ ╢ ╣
    [0, 3, 1, 3], [0, 1, 3, 1], [0, 3, 3, 3], [1, 3, 0, 3], // ╤ ╥ ╦ ╧
    [3, 1, 0, 1], [3, 3, 0, 3], [1, 3, 1, 3], [3, 1, 3, 1], // ╨ ╩ ╪ ╫
    [3, 3, 3, 3], [0, 1, 1, 0], [0, 0, 1, 1], [1, 0, 0, 1], // ╬ ╭ ╮ ╯
    [1, 1, 0, 0], // ╰
];

/// Branches des demi-traits U+2574–U+257F.
const HALVES: [[u8; 4]; 12] = [
    [0, 0, 0, 1], [1, 0, 0, 0], [0, 1, 0, 0], [0, 0, 1, 0], // ╴ ╵ ╶ ╷
    [0, 0, 0, 2], [2, 0, 0, 0], [0, 2, 0, 0], [0, 0, 2, 0], // ╸ ╹ ╺ ╻
    [0, 2, 0, 1], [1, 0, 2, 0], [0, 1, 0, 2], [2, 0, 1, 0], // ╼ ╽ ╾ ╿
];

/// Le client dessine-t-il ce caractère lui-même ?
pub fn handles(c: char) -> bool {
    matches!(c as u32, 0x2500..=0x259F)
}

/// Formes de `c` dans la cellule `cell` (ajoutées à `out`) ; renvoie faux si le
/// caractère n'est pas pris en charge (il est alors dessiné avec la police).
pub fn paint(out: &mut Vec<Shape>, cell: Rect, c: char, color: Color32, ppp: f32) -> bool {
    let code = c as u32;
    match code {
        0x2500..=0x2570 => {
            let arms = ARMS[(code - 0x2500) as usize];
            if (0x256D..=0x2570).contains(&code) {
                arc(out, cell, code, color, ppp);
            } else {
                lines(out, cell, arms, color, ppp);
            }
            true
        }
        0x2571..=0x2573 => {
            let stroke = Stroke::new(light(cell, ppp), color);
            if code != 0x2572 {
                out.push(Shape::line_segment([cell.left_bottom(), cell.right_top()], stroke));
            }
            if code != 0x2571 {
                out.push(Shape::line_segment([cell.left_top(), cell.right_bottom()], stroke));
            }
            true
        }
        0x2574..=0x257F => {
            lines(out, cell, HALVES[(code - 0x2574) as usize], color, ppp);
            true
        }
        0x2580..=0x259F => {
            block(out, cell, code, color, ppp);
            true
        }
        _ => false,
    }
}

/// Valeur arrondie au pixel physique.
fn snap(v: f32, ppp: f32) -> f32 {
    (v * ppp).round() / ppp
}

/// Épaisseur d'un trait fin (un pixel au moins).
fn light(cell: Rect, ppp: f32) -> f32 {
    (snap(cell.height() * 0.065, ppp)).max(1.0 / ppp)
}

fn fill(out: &mut Vec<Shape>, r: Rect, color: Color32, ppp: f32) {
    let r = Rect::from_min_max(pos2(snap(r.left(), ppp), snap(r.top(), ppp)), pos2(snap(r.right(), ppp), snap(r.bottom(), ppp)));
    if r.width() > 0.0 && r.height() > 0.0 {
        out.push(Shape::rect_filled(r, CornerRadius::ZERO, color));
    }
}

/// Traits droits (fins, épais, doubles) raccordés au centre de la cellule.
fn lines(out: &mut Vec<Shape>, cell: Rect, [up, right, down, left]: [u8; 4], color: Color32, ppp: f32) {
    let t1 = light(cell, ppp);
    let thick = |w: u8| if w == 2 { t1 * 2.0 } else { t1 };
    let c = Pos2::new(snap(cell.center().x, ppp), snap(cell.center().y, ppp));
    // Écart des deux traits d'une ligne double.
    let d = (t1 * 1.5).max(1.5 / ppp).min(cell.width() / 3.0);
    let vdouble = up == 3 || down == 3;
    let hdouble = left == 3 || right == 3;
    // Demi-largeur occupée par les branches verticales et horizontales au centre.
    let v_half = if vdouble { d + t1 / 2.0 } else { [up, down].iter().map(|w| if *w > 0 { thick(*w) / 2.0 } else { 0.0 }).fold(0.0, f32::max) };
    let h_half = if hdouble { d + t1 / 2.0 } else { [left, right].iter().map(|w| if *w > 0 { thick(*w) / 2.0 } else { 0.0 }).fold(0.0, f32::max) };
    let (x0, x1, y0, y1) = (cell.left(), cell.right(), cell.top(), cell.bottom());

    // Branche horizontale de x_a à x_b (centrée sur y).
    let hseg = |out: &mut Vec<Shape>, xa: f32, xb: f32, y: f32, t: f32| fill(out, Rect::from_min_max(pos2(xa.min(xb), y - t / 2.0), pos2(xa.max(xb), y + t / 2.0)), color, ppp);
    let vseg = |out: &mut Vec<Shape>, ya: f32, yb: f32, x: f32, t: f32| fill(out, Rect::from_min_max(pos2(x - t / 2.0, ya.min(yb)), pos2(x + t / 2.0, ya.max(yb))), color, ppp);

    for (w, toward_right) in [(right, true), (left, false)] {
        if w == 0 {
            continue;
        }
        let edge = if toward_right { x1 } else { x0 };
        let s = if toward_right { 1.0 } else { -1.0 };
        if w == 3 {
            // Ligne double : chaque trait s'arrête sur le trait vertical qui lui fait face.
            for (y, side_has_double) in [(c.y - d, up == 3), (c.y + d, down == 3)] {
                let start = if vdouble {
                    if side_has_double { c.x + s * d - s * t1 / 2.0 } else { c.x - s * d - s * t1 / 2.0 }
                } else if up > 0 || down > 0 {
                    c.x - s * v_half
                } else {
                    c.x - s * d
                };
                hseg(out, start, edge, y, t1);
            }
        } else {
            hseg(out, c.x - s * v_half, edge, c.y, thick(w));
        }
    }
    for (w, toward_down) in [(down, true), (up, false)] {
        if w == 0 {
            continue;
        }
        let edge = if toward_down { y1 } else { y0 };
        let s = if toward_down { 1.0 } else { -1.0 };
        if w == 3 {
            for (x, side_has_double) in [(c.x - d, left == 3), (c.x + d, right == 3)] {
                let start = if hdouble {
                    if side_has_double { c.y + s * d - s * t1 / 2.0 } else { c.y - s * d - s * t1 / 2.0 }
                } else if left > 0 || right > 0 {
                    c.y - s * h_half
                } else {
                    c.y - s * d
                };
                vseg(out, start, edge, x, t1);
            }
        } else {
            vseg(out, c.y - s * h_half, edge, c.x, thick(w));
        }
    }
}

/// Coins arrondis ╭ ╮ ╯ ╰ : quart de cercle raccordé aux milieux des bords.
fn arc(out: &mut Vec<Shape>, cell: Rect, code: u32, color: Color32, ppp: f32) {
    let t = light(cell, ppp);
    let c = Pos2::new(snap(cell.center().x, ppp), snap(cell.center().y, ppp));
    let r = (cell.width() / 2.0).min(cell.height() / 2.0);
    // Sens des branches : (horizontale vers la droite ?, verticale vers le bas ?).
    let (right, down) = match code {
        0x256D => (true, true),
        0x256E => (false, true),
        0x256F => (false, false),
        _ => (true, false),
    };
    let sx = if right { 1.0 } else { -1.0 };
    let sy = if down { 1.0 } else { -1.0 };
    let center = pos2(c.x + sx * r, c.y + sy * r);
    let mut pts = Vec::with_capacity(12);
    pts.push(pos2(if right { cell.right() } else { cell.left() }, c.y));
    for i in 0..=8 {
        let a = std::f32::consts::FRAC_PI_2 * i as f32 / 8.0;
        pts.push(pos2(center.x - sx * r * a.sin(), center.y - sy * r * a.cos()));
    }
    pts.push(pos2(c.x, if down { cell.bottom() } else { cell.top() }));
    out.push(Shape::line(pts, Stroke::new(t, color)));
}

/// Éléments de bloc : demi, huitièmes, quarts et ombrages.
fn block(out: &mut Vec<Shape>, cell: Rect, code: u32, color: Color32, ppp: f32) {
    let (x0, y0, w, h) = (cell.left(), cell.top(), cell.width(), cell.height());
    let rect = |fx0: f32, fy0: f32, fx1: f32, fy1: f32| Rect::from_min_max(pos2(x0 + w * fx0, y0 + h * fy0), pos2(x0 + w * fx1, y0 + h * fy1));
    let mut c = color;
    let r = match code {
        0x2580 => rect(0.0, 0.0, 1.0, 0.5),
        0x2581..=0x2588 => {
            let n = (code - 0x2580) as f32 / 8.0;
            rect(0.0, 1.0 - n, 1.0, 1.0)
        }
        0x2589..=0x258F => {
            let n = (0x2590 - code) as f32 / 8.0;
            rect(0.0, 0.0, n, 1.0)
        }
        0x2590 => rect(0.5, 0.0, 1.0, 1.0),
        0x2591..=0x2593 => {
            // Ombrages : la couleur du texte, plus ou moins couvrante.
            c = color.gamma_multiply((code - 0x2590) as f32 * 0.25);
            cell
        }
        0x2594 => rect(0.0, 0.0, 1.0, 0.125),
        0x2595 => rect(0.875, 0.0, 1.0, 1.0),
        _ => {
            // Quadrants : haut gauche, haut droit, bas gauche, bas droit.
            let q: [bool; 4] = match code {
                0x2596 => [false, false, true, false],
                0x2597 => [false, false, false, true],
                0x2598 => [true, false, false, false],
                0x2599 => [true, false, true, true],
                0x259A => [true, false, false, true],
                0x259B => [true, true, true, false],
                0x259C => [true, true, false, true],
                0x259D => [false, true, false, false],
                0x259E => [false, true, true, false],
                _ => [false, true, true, true],
            };
            for (i, on) in q.iter().enumerate() {
                if *on {
                    let (fx, fy) = ((i % 2) as f32 * 0.5, (i / 2) as f32 * 0.5);
                    fill(out, rect(fx, fy, fx + 0.5, fy + 0.5), color, ppp);
                }
            }
            return;
        }
    };
    fill(out, r, c, ppp);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_matches_unicode_names() {
        let arms = |c: char| ARMS[(c as u32 - 0x2500) as usize];
        assert_eq!(arms('─'), [0, 1, 0, 1]);
        assert_eq!(arms('┌'), [0, 1, 1, 0]);
        assert_eq!(arms('┘'), [1, 0, 0, 1]);
        assert_eq!(arms('┼'), [1, 1, 1, 1]);
        assert_eq!(arms('┣'), [2, 2, 2, 0]);
        assert_eq!(arms('╋'), [2, 2, 2, 2]);
        assert_eq!(arms('═'), [0, 3, 0, 3]);
        assert_eq!(arms('╔'), [0, 3, 3, 0]);
        assert_eq!(arms('╝'), [3, 0, 0, 3]);
        assert_eq!(arms('╬'), [3, 3, 3, 3]);
        assert_eq!(arms('╰'), [1, 1, 0, 0]);
        assert_eq!(HALVES[('╿' as u32 - 0x2574) as usize], [2, 0, 1, 0]);
        assert!(handles('█') && handles('│') && !handles('a') && !handles('■'));
    }
}
