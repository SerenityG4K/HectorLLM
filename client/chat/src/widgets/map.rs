//! Carte des lieux (widget `map`). L'ancienne interface affichait Leaflet avec les
//! tuiles d'OpenStreetMap ; ici, un plan dessiné (projection de Mercator, comme
//! les cartes web) : lieux, tracé, quadrillage et échelle, sans télécharger de
//! fond de carte. Le bouton « Ouvrir dans OpenStreetMap » montre la même zone
//! sur la carte complète, dans le navigateur.

use std::f64::consts::PI;

use egui::epaint::PathShape;
use egui::{Align2, CornerRadius, Rect, Role, Sense, Stroke, StrokeKind, Ui, WidgetInfo, pos2, vec2};
use hector_core::JsonExt;
use hector_core::theme::*;
use hector_core::widgets::Btn;
use serde_json::Value;

const EARTH_RADIUS: f64 = 6_378_137.0;

#[derive(Clone, Debug, PartialEq)]
pub struct Place {
    pub name: String,
    pub lat: f64,
    pub lon: f64,
    pub address: String,
}

pub fn places(data: &Value) -> Vec<Place> {
    data.arr_of("places")
        .iter()
        .filter_map(|p| {
            let (lat, lon) = (p.f64_of("latitude")?, p.f64_of("longitude")?);
            (lat.is_finite() && lon.is_finite()).then(|| Place { name: p.str_of("name").to_owned(), lat: lat.clamp(-85.0, 85.0), lon, address: p.str_of("address").to_owned() })
        })
        .collect()
}

pub fn route(data: &Value) -> Vec<(f64, f64)> {
    data.arr_of("route").iter().filter_map(|p| Some((p.f64_of("latitude")?.clamp(-85.0, 85.0), p.f64_of("longitude")?))).collect()
}

/// Projection de Mercator normalisée (0..1 sur chaque axe, y vers le bas).
pub fn project(lat: f64, lon: f64) -> (f64, f64) {
    let x = (lon + 180.0) / 360.0;
    let r = lat.to_radians();
    let y = (1.0 - (r.tan() + 1.0 / r.cos()).ln() / PI) / 2.0;
    (x, y)
}

pub fn unproject(x: f64, y: f64) -> (f64, f64) {
    let lon = x * 360.0 - 180.0;
    let lat = (PI * (1.0 - 2.0 * y)).sinh().atan().to_degrees();
    (lat, lon)
}

/// Vue : centre (coordonnées normalisées) et étendue visible par pixel.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct View {
    pub cx: f64,
    pub cy: f64,
    /// Unités normalisées par pixel.
    pub per_px: f64,
}

impl View {
    /// Cadre tous les points dans `w × h` pixels (marge 25 px, zoom 15 au plus,
    /// zoom 12 pour un seul point, comme Leaflet dans l'ancienne interface).
    pub fn fit(points: &[(f64, f64)], w: f64, h: f64) -> Option<View> {
        let proj: Vec<(f64, f64)> = points.iter().map(|(lat, lon)| project(*lat, *lon)).collect();
        let (x0, x1) = proj.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), p| (a.min(p.0), b.max(p.0)));
        let (y0, y1) = proj.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), p| (a.min(p.1), b.max(p.1)));
        if !x0.is_finite() {
            return None;
        }
        let zoom_px = |z: f64| 1.0 / (256.0 * 2f64.powf(z));
        let per_px = if proj.len() == 1 {
            zoom_px(12.0)
        } else {
            let (iw, ih) = ((w - 50.0).max(10.0), (h - 50.0).max(10.0));
            ((x1 - x0) / iw).max((y1 - y0) / ih).max(zoom_px(15.0))
        };
        Some(View { cx: (x0 + x1) / 2.0, cy: (y0 + y1) / 2.0, per_px })
    }

    /// Niveau de zoom équivalent d'une carte web.
    pub fn zoom(&self) -> f64 {
        (1.0 / (256.0 * self.per_px)).log2().clamp(1.0, 19.0)
    }

    /// Mètres par pixel au centre.
    pub fn meters_per_px(&self) -> f64 {
        let (lat, _) = unproject(self.cx, self.cy);
        self.per_px * lat.to_radians().cos() * 2.0 * PI * EARTH_RADIUS
    }
}

/// Lien vers la même zone sur openstreetmap.org.
pub fn osm_url(view: &View, single: Option<(f64, f64)>) -> String {
    let (lat, lon) = unproject(view.cx, view.cy);
    let z = view.zoom().round() as i64;
    match single {
        Some((mlat, mlon)) => format!("https://www.openstreetmap.org/?mlat={mlat:.5}&mlon={mlon:.5}#map={z}/{lat:.5}/{lon:.5}"),
        None => format!("https://www.openstreetmap.org/#map={z}/{lat:.5}/{lon:.5}"),
    }
}

/// Longueur « ronde » de l'échelle (1, 2, 5 × 10ⁿ mètres) pour environ `target` mètres.
pub fn nice_length(target: f64) -> f64 {
    if target <= 0.0 || !target.is_finite() {
        return 1.0;
    }
    let p = 10f64.powf(target.log10().floor());
    let m = target / p;
    let n = if m >= 5.0 {
        5.0
    } else if m >= 2.0 {
        2.0
    } else {
        1.0
    };
    n * p
}

pub fn format_length(m: f64) -> String {
    if m >= 1000.0 { format!("{} km", hector_core::util::format_dec(m / 1000.0, 0)) } else { format!("{} m", m.round() as i64) }
}

/// Pas du quadrillage en degrés pour environ quatre à huit lignes.
fn grid_step(span_deg: f64) -> f64 {
    const STEPS: [f64; 17] = [0.0005, 0.001, 0.002, 0.005, 0.01, 0.02, 0.05, 0.1, 0.2, 0.5, 1.0, 2.0, 5.0, 10.0, 15.0, 30.0, 45.0];
    STEPS.iter().copied().find(|s| span_deg / s <= 8.0).unwrap_or(90.0)
}

pub fn show(ui: &mut Ui, data: &Value) {
    let list = places(data);
    let path = route(data);
    let mut all: Vec<(f64, f64)> = list.iter().map(|p| (p.lat, p.lon)).collect();
    all.extend(&path);
    let width = ui.available_width();
    let height = 300.0;
    let Some(view) = View::fit(&all, width as f64, height) else { return };
    let (rect, resp) = ui.allocate_exact_size(vec2(width, height as f32), Sense::hover());
    let title = data.str_of("title").to_owned();
    resp.widget_info(|| WidgetInfo::labeled(Role::Image, true, &title));
    let to_screen = |lat: f64, lon: f64| {
        let (x, y) = project(lat, lon);
        pos2(rect.center().x + ((x - view.cx) / view.per_px) as f32, rect.center().y + ((y - view.cy) / view.per_px) as f32)
    };
    let painter = ui.painter().with_clip_rect(rect);
    painter.rect(rect, CornerRadius::same(RADIUS), BG_ELEV_2, Stroke::NONE, StrokeKind::Inside);
    // Quadrillage (méridiens et parallèles).
    let (top_lat, left_lon) = unproject(view.cx - rect.width() as f64 / 2.0 * view.per_px, view.cy - rect.height() as f64 / 2.0 * view.per_px);
    let (bottom_lat, right_lon) = unproject(view.cx + rect.width() as f64 / 2.0 * view.per_px, view.cy + rect.height() as f64 / 2.0 * view.per_px);
    let step = grid_step((right_lon - left_lon).abs().max((top_lat - bottom_lat).abs()));
    let grid = Stroke::new(1.0, BORDER);
    let mut lon = (left_lon / step).floor() * step;
    while lon <= right_lon {
        let x = to_screen(top_lat, lon).x;
        painter.line_segment([pos2(x, rect.top()), pos2(x, rect.bottom())], grid);
        lon += step;
    }
    let mut lat = (bottom_lat / step).floor() * step;
    while lat <= top_lat {
        let y = to_screen(lat, left_lon).y;
        painter.line_segment([pos2(rect.left(), y), pos2(rect.right(), y)], grid);
        lat += step;
    }
    // Tracé.
    if path.len() > 1 {
        let pts: Vec<_> = path.iter().map(|(la, lo)| to_screen(*la, *lo)).collect();
        painter.add(PathShape::line(pts, Stroke::new(4.0, CHART_SERIES[1].gamma_multiply(0.9))));
    }
    // Lieux.
    let pointer = resp.hover_pos();
    let mut tip = None;
    for p in &list {
        let c = to_screen(p.lat, p.lon);
        painter.circle(c, 7.0, CHART_SERIES[0].gamma_multiply(0.8), Stroke::new(2.0, CHART_SERIES[0]));
        if !p.name.is_empty() {
            let galley = painter.layout_no_wrap(p.name.clone(), body(12.0), *TEXT);
            let r = Rect::from_min_size(pos2(c.x + 11.0, c.y - galley.size().y / 2.0 - 2.0), galley.size() + vec2(10.0, 4.0));
            painter.rect_filled(r, CornerRadius::same(RADIUS_XS), SURFACE.gamma_multiply(0.88));
            painter.galley(r.min + vec2(5.0, 2.0), galley, *TEXT);
        }
        if pointer.is_some_and(|pos| pos.distance(c) < 12.0) {
            tip = Some(if p.address.is_empty() { p.name.clone() } else { format!("{}\n{}", p.name, p.address) });
        }
    }
    // Échelle.
    let mpp = view.meters_per_px();
    let len = nice_length(mpp * 90.0);
    let px = (len / mpp) as f32;
    let base = pos2(rect.left() + 12.0, rect.bottom() - 12.0);
    let bar = Stroke::new(2.0, TEXT_DIM);
    painter.line_segment([base, base + vec2(px, 0.0)], bar);
    painter.line_segment([base, base - vec2(0.0, 5.0)], bar);
    painter.line_segment([base + vec2(px, 0.0), base + vec2(px, -5.0)], bar);
    painter.text(base + vec2(px + 6.0, -2.0), Align2::LEFT_CENTER, format_length(len), body(11.5), *TEXT_DIM);
    painter.rect_stroke(rect, CornerRadius::same(RADIUS), Stroke::new(1.0, BORDER), StrokeKind::Inside);
    if let Some(t) = tip {
        resp.on_hover_text(t);
    }
    ui.add_space(10.0);
    ui.horizontal_wrapped(|ui| {
        let single = (list.len() == 1 && path.is_empty()).then(|| (list[0].lat, list[0].lon));
        let url = osm_url(&view, single);
        if Btn::ghost("Ouvrir dans OpenStreetMap").icon("external-link").small().tooltip(&url).show(ui).clicked() {
            ui.ctx().open_url(egui::OpenUrl::new_tab(url.clone()));
        }
        ui.label(egui::RichText::new("Plan simplifié, sans fond de carte.").size(12.5).color(MUTED));
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mercator_round_trip() {
        let (x, y) = project(48.846, 2.337);
        assert!((x - 0.50649).abs() < 1e-4);
        let (lat, lon) = unproject(x, y);
        assert!((lat - 48.846).abs() < 1e-9 && (lon - 2.337).abs() < 1e-9);
        assert_eq!(project(0.0, 0.0), (0.5, 0.5));
    }

    #[test]
    fn fit_frames_points_like_leaflet() {
        let single = View::fit(&[(48.846, 2.337)], 600.0, 300.0).unwrap();
        assert!((single.zoom() - 12.0).abs() < 1e-9);
        let close = View::fit(&[(48.846, 2.337), (48.8462, 2.3464)], 600.0, 300.0).unwrap();
        assert!((close.zoom() - 15.0).abs() < 1e-6, "zoom 15 au plus : {}", close.zoom());
        let far = View::fit(&[(48.85, 2.35), (43.3, 5.37)], 600.0, 300.0).unwrap();
        assert!(far.zoom() < 8.0);
        assert!(View::fit(&[], 600.0, 300.0).is_none());
    }

    #[test]
    fn openstreetmap_link_and_scale() {
        let v = View::fit(&[(48.846, 2.337)], 600.0, 300.0).unwrap();
        assert_eq!(osm_url(&v, Some((48.846, 2.337))), "https://www.openstreetmap.org/?mlat=48.84600&mlon=2.33700#map=12/48.84600/2.33700");
        assert_eq!(nice_length(730.0), 500.0);
        assert_eq!(nice_length(2400.0), 2000.0);
        assert_eq!(nice_length(0.9), 0.5);
        assert_eq!(format_length(500.0), "500 m");
        assert_eq!(format_length(2000.0), "2 km");
    }

    #[test]
    fn reads_places_and_route() {
        let data = serde_json::json!({"places": [{"name": "A", "latitude": 1.5, "longitude": 2}, {"name": "sans coordonnées"}], "route": [{"latitude": 1, "longitude": 2}, {"latitude": 3, "longitude": 4}]});
        assert_eq!(places(&data).len(), 1);
        assert_eq!(route(&data), vec![(1.0, 2.0), (3.0, 4.0)]);
    }
}
