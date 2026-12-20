//! Graphique natif (ligne, barres, nuage de points), même géométrie que le SVG
//! 640 × 300 de `ChatWidget.jsx`, mis à l'échelle de la largeur disponible.

use egui::epaint::PathShape;
use egui::{Align2, CornerRadius, Id, Rect, RichText, Role, Sense, Stroke, Ui, WidgetInfo, pos2, vec2};
use hector_core::JsonExt;
use hector_core::theme::*;
use serde_json::Value;

use super::parts::{self, Cell};

/// Nombre lisible (deux décimales au plus, virgule française).
pub fn fmt_num(v: f64) -> String {
    let r = (v * 100.0).round() / 100.0;
    let mut s = format!("{r:.2}");
    while s.ends_with('0') {
        s.pop();
    }
    if s.ends_with('.') {
        s.pop();
    }
    if s == "-0" {
        s = "0".into();
    }
    s.replace('.', ",")
}

#[derive(Clone, Debug, PartialEq)]
pub struct Point {
    pub x: f64,
    pub y: f64,
    pub label: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Series {
    pub name: String,
    pub points: Vec<Point>,
}

pub fn series(data: &Value) -> Vec<Series> {
    data.arr_of("series")
        .iter()
        .map(|s| Series {
            name: s.str_of("name").to_owned(),
            points: s
                .arr_of("points")
                .iter()
                .filter_map(|p| Some(Point { x: p.f64_of("x")?, y: p.f64_of("y")?, label: p.opt_str("label").map(str::to_owned) }))
                .collect(),
        })
        .collect()
}

/// Bornes (x min, x max, y min, y max) ; l'axe Y inclut toujours 0.
pub fn bounds(series: &[Series]) -> Option<(f64, f64, f64, f64)> {
    let pts: Vec<&Point> = series.iter().flat_map(|s| &s.points).collect();
    if pts.is_empty() {
        return None;
    }
    let min_x = pts.iter().map(|p| p.x).fold(f64::INFINITY, f64::min);
    let max_x = pts.iter().map(|p| p.x).fold(f64::NEG_INFINITY, f64::max);
    let min_y = pts.iter().map(|p| p.y).fold(0.0, f64::min);
    let max_y = pts.iter().map(|p| p.y).fold(0.0, f64::max);
    Some((min_x, max_x, min_y, max_y))
}

pub fn show(ui: &mut Ui, data: &Value, id: Id) {
    let list = series(data);
    let Some((min_x, max_x, min_y, max_y)) = bounds(&list) else {
        parts::small(ui, "Aucune donnée.", TEXT_DIM);
        return;
    };
    let kind = data.str_of("kind");
    let width = ui.available_width();
    let height = (width * 300.0 / 640.0).min(360.0);
    let s = (width / 640.0).min(height / 300.0);
    let (rect, resp) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
    let title = data.str_of("title").to_owned();
    resp.widget_info(|| WidgetInfo::labeled(Role::Image, true, &title));
    let origin = pos2(rect.center().x - 320.0 * s, rect.top());
    let at = |x: f64, y: f64| pos2(origin.x + x as f32 * s, origin.y + y as f32 * s);
    let sx = |v: f64| 55.0 + (v - min_x) / if max_x - min_x == 0.0 { 1.0 } else { max_x - min_x } * 520.0;
    let sy = |v: f64| 245.0 - (v - min_y) / if max_y - min_y == 0.0 { 1.0 } else { max_y - min_y } * 210.0;
    let p = ui.painter();
    let label_font = body((11.0 * s).max(10.0));
    for i in 0..5 {
        let v = min_y + (max_y - min_y) * i as f64 / 4.0;
        p.line_segment([at(55.0, sy(v)), at(590.0, sy(v))], Stroke::new(1.0, BORDER));
        p.text(at(48.0, sy(v)), Align2::RIGHT_CENTER, fmt_num(v), label_font.clone(), *TEXT_DIM);
    }
    p.line_segment([at(55.0, sy(0.0)), at(590.0, sy(0.0))], Stroke::new(1.0, TEXT_DIM));
    let mut hover_tip: Option<String> = None;
    let pointer = resp.hover_pos();
    let n = list.len().max(1) as f64;
    for (si, serie) in list.iter().enumerate() {
        let color = CHART_SERIES[si % CHART_SERIES.len()];
        if kind == "line" && serie.points.len() > 1 {
            let pts: Vec<_> = serie.points.iter().map(|pt| at(sx(pt.x), sy(pt.y))).collect();
            p.add(PathShape::line(pts, Stroke::new(2.0 * s.max(0.75), color)));
        }
        for pt in &serie.points {
            let tip = format!("{} · {} : {}", serie.name, pt.label.clone().unwrap_or_else(|| fmt_num(pt.x)), fmt_num(pt.y));
            let hit = if kind == "bar" {
                let bw = (24.0 / n - 2.0).max(2.0);
                let x0 = sx(pt.x) - 12.0 + si as f64 * 24.0 / n;
                let (top, bottom) = (sy(pt.y).min(sy(0.0)), sy(pt.y).max(sy(0.0)));
                let h = (bottom - top).max(1.0);
                let r = Rect::from_min_max(at(x0, top), at(x0 + bw, top + h));
                p.rect_filled(r, CornerRadius::ZERO, color);
                r.expand(2.0)
            } else {
                let c = at(sx(pt.x), sy(pt.y));
                p.circle_filled(c, 3.0 * s.max(0.75), color);
                Rect::from_center_size(c, vec2(14.0, 14.0))
            };
            if pointer.is_some_and(|pos| hit.contains(pos)) {
                hover_tip = Some(tip);
            }
        }
    }
    let axis_font = body((12.0 * s).max(10.5));
    let x_label = data.opt_str("x_label").unwrap_or("X");
    let y_label = data.opt_str("y_label").unwrap_or("Y");
    p.text(at(310.0, 280.0), Align2::CENTER_CENTER, format!("{x_label} · {} — {}", fmt_num(min_x), fmt_num(max_x)), axis_font.clone(), *TEXT_DIM);
    p.text(at(55.0, 14.0), Align2::LEFT_CENTER, y_label, axis_font, *TEXT_DIM);
    if let Some(tip) = hover_tip {
        resp.on_hover_text(tip);
    }
    // Légende.
    ui.add_space(12.0);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 14.0;
        for (i, serie) in list.iter().enumerate() {
            ui.label(RichText::new(format!("● {}", serie.name)).size(13.0).color(CHART_SERIES[i % CHART_SERIES.len()]));
        }
    });
    ui.add_space(8.0);
    // Données brutes.
    let open_id = id.with("data");
    let open: bool = ui.data(|d| d.get_temp(open_id).unwrap_or(false));
    if super::summary(ui, "Données du graphique", open).clicked() {
        ui.data_mut(|d| d.insert_temp(open_id, !open));
    }
    if open {
        let rows: Vec<Vec<Cell>> = list
            .iter()
            .flat_map(|serie| serie.points.iter().map(|pt| vec![Cell::Text(serie.name.clone()), Cell::Text(pt.label.clone().unwrap_or_else(|| fmt_num(pt.x))), Cell::Text(fmt_num(pt.y))]))
            .collect();
        parts::table(ui, &[Cell::Text("Série".into()), Cell::Text("X".into()), Cell::Text("Y".into())], &rows);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn numbers_read_like_french() {
        assert_eq!(fmt_num(3.0), "3");
        assert_eq!(fmt_num(2.5), "2,5");
        assert_eq!(fmt_num(1.239), "1,24");
        assert_eq!(fmt_num(-0.001), "0");
    }

    #[test]
    fn bounds_include_zero() {
        let data = json!({"series": [{"name": "A", "points": [{"x": 1, "y": 3}, {"x": 3, "y": 12}]}, {"name": "B", "points": [{"x": 2, "y": "?"}]}]});
        let s = series(&data);
        assert_eq!(s[0].points.len(), 2);
        assert!(s[1].points.is_empty(), "point illisible ignoré");
        assert_eq!(bounds(&s), Some((1.0, 3.0, 0.0, 12.0)));
        assert_eq!(bounds(&[]), None);
    }
}
