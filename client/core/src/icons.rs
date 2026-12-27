//! Icônes de l'interface (géométrie Lucide, licence ISC), identiques à celles de
//! l'ancienne interface : des SVG à traits blancs, rastérisés par egui_extras à la
//! taille demandée puis teintés de la couleur du texte.

use egui::{Color32, Image, ImageSource, Rect, Response, Sense, Ui, Vec2, load::Bytes};

use crate::icons_data::ICONS;

/// Icônes ajoutées après le retrait de l'ancienne interface (`icons_data.rs` est
/// généré depuis `Icon.jsx`, qui n'existe plus) : même géométrie Lucide, même forme.
const EXTRA: &[(&str, &str)] = &[
    // Visionneuse d'images et de vidéos.
    (
        "pause",
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="14" y="4" width="4" height="16" rx="1" /> <rect x="6" y="4" width="4" height="16" rx="1" /></svg>"##,
    ),
    (
        "volume",
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M11 4.702a.705.705 0 0 0-1.203-.498L6.413 7.587A1.4 1.4 0 0 1 5.416 8H3a1 1 0 0 0-1 1v6a1 1 0 0 0 1 1h2.416a1.4 1.4 0 0 1 .997.413l3.383 3.384A.705.705 0 0 0 11 19.298z" /> <path d="M16 9a5 5 0 0 1 0 6" /> <path d="M19.364 18.364a9 9 0 0 0 0-12.728" /></svg>"##,
    ),
    (
        "volume-off",
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M11 4.702a.705.705 0 0 0-1.203-.498L6.413 7.587A1.4 1.4 0 0 1 5.416 8H3a1 1 0 0 0-1 1v6a1 1 0 0 0 1 1h2.416a1.4 1.4 0 0 1 .997.413l3.383 3.384A.705.705 0 0 0 11 19.298z" /> <path d="M22 9l-6 6" /> <path d="M16 9l6 6" /></svg>"##,
    ),
    (
        "maximize",
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M8 3H5a2 2 0 0 0-2 2v3" /> <path d="M21 8V5a2 2 0 0 0-2-2h-3" /> <path d="M3 16v3a2 2 0 0 0 2 2h3" /> <path d="M16 21h3a2 2 0 0 0 2-2v-3" /></svg>"##,
    ),
    (
        "minimize",
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M8 3v3a2 2 0 0 1-2 2H3" /> <path d="M21 8h-3a2 2 0 0 1-2-2V3" /> <path d="M3 16h3a2 2 0 0 1 2 2v3" /> <path d="M16 21v-3a2 2 0 0 1 2-2h3" /></svg>"##,
    ),
    (
        "minus",
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M5 12h14" /></svg>"##,
    ),
    (
        "chevron-left",
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="m15 18-6-6 6-6" /></svg>"##,
    ),
    (
        "film",
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect width="18" height="18" x="3" y="3" rx="2" /> <path d="M7 3v18" /> <path d="M3 7.5h4" /> <path d="M3 12h18" /> <path d="M3 16.5h4" /> <path d="M17 3v18" /> <path d="M17 7.5h4" /> <path d="M17 16.5h4" /></svg>"##,
    ),
    (
        "scan",
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M3 7V5a2 2 0 0 1 2-2h2" /> <path d="M17 3h2a2 2 0 0 1 2 2v2" /> <path d="M21 17v2a2 2 0 0 1-2 2h-2" /> <path d="M7 21H5a2 2 0 0 1-2-2v-2" /> <rect width="10" height="8" x="7" y="8" rx="1" /></svg>"##,
    ),
    // Tâches planifiées du chat.
    (
        "clock",
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="10" /> <path d="M12 6v6l4 2" /></svg>"##,
    ),
    // Instructions personnalisées (onglet des réglages).
    (
        "scroll-text",
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M15 12h-5" /> <path d="M15 8h-5" /> <path d="M19 17V5a2 2 0 0 0-2-2H4" /> <path d="M8 21h12a2 2 0 0 0 2-2v-1a1 1 0 0 0-1-1H11a1 1 0 0 0-1 1v1a2 2 0 1 1-4 0V5a2 2 0 1 0-4 0v2a1 1 0 0 0 1 1h3" /></svg>"##,
    ),
    // Mentions « @ » : applications et fenêtres ouvertes.
    (
        "layout-grid",
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect width="7" height="7" x="3" y="3" rx="1" /> <rect width="7" height="7" x="14" y="3" rx="1" /> <rect width="7" height="7" x="14" y="14" rx="1" /> <rect width="7" height="7" x="3" y="14" rx="1" /></svg>"##,
    ),
    (
        "app-window",
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="2" y="4" width="20" height="16" rx="2" /> <path d="M10 4v4" /> <path d="M2 8h20" /> <path d="M6 4v4" /></svg>"##,
    ),
    // Raisonnement du modèle (sélecteur de l'en-tête du chat).
    (
        "brain",
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M12 5a3 3 0 1 0-5.997.125 4 4 0 0 0-2.526 5.77 4 4 0 0 0 .556 6.588A4 4 0 1 0 12 18Z" /> <path d="M12 5a3 3 0 1 1 5.997.125 4 4 0 0 1 2.526 5.77 4 4 0 0 1-.556 6.588A4 4 0 1 1 12 18Z" /> <path d="M15 13a4.5 4.5 0 0 1-3-4 4.5 4.5 0 0 1-3 4" /> <path d="M17.599 6.5a3 3 0 0 0 .399-1.375" /> <path d="M6.003 5.125A3 3 0 0 0 6.401 6.5" /> <path d="M3.477 10.896a4 4 0 0 1 .585-.396" /> <path d="M19.938 10.5a4 4 0 0 1 .585.396" /> <path d="M6 18a4 4 0 0 1-1.967-.516" /> <path d="M19.967 17.484A4 4 0 0 1 18 18" /></svg>"##,
    ),
    // Connecteurs (réglages, menu des outils du chat, demandes d'accord).
    (
        "plug",
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M12 22v-5" /> <path d="M9 8V2" /> <path d="M15 8V2" /> <path d="M18 8v5a4 4 0 0 1-4 4h-4a4 4 0 0 1-4-4V8Z" /></svg>"##,
    ),
    // Répondre à une partie d'un message (citation de l'extrait sélectionné).
    (
        "reply",
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M20 18v-2a4 4 0 0 0-4-4H4" /> <path d="m9 17-5-5 5-5" /></svg>"##,
    ),
    // Fichiers joints au chat (puces de la saisie et des messages), selon leur format.
    (
        "file",
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M15 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V7Z" /> <path d="M14 2v4a2 2 0 0 0 2 2h4" /></svg>"##,
    ),
    (
        "file-text",
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M15 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V7Z" /> <path d="M14 2v4a2 2 0 0 0 2 2h4" /> <path d="M10 9H8" /> <path d="M16 13H8" /> <path d="M16 17H8" /></svg>"##,
    ),
    (
        "file-spreadsheet",
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M15 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V7Z" /> <path d="M14 2v4a2 2 0 0 0 2 2h4" /> <path d="M8 13h2" /> <path d="M14 13h2" /> <path d="M8 17h2" /> <path d="M14 17h2" /></svg>"##,
    ),
    (
        "presentation",
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M2 3h20" /> <path d="M21 3v11a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V3" /> <path d="m7 21 5-5 5 5" /></svg>"##,
    ),
    (
        "file-archive",
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M10 12v-1" /> <path d="M10 18v-2" /> <path d="M10 7V6" /> <path d="M14 2v4a2 2 0 0 0 2 2h4" /> <path d="M15.5 22H18a2 2 0 0 0 2-2V7l-5-5H6a2 2 0 0 0-2 2v16a2 2 0 0 0 .274 1.01" /> <circle cx="10" cy="20" r="2" /></svg>"##,
    ),
    (
        "mail",
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect width="20" height="16" x="2" y="4" rx="2" /> <path d="m22 7-8.97 5.7a1.94 1.94 0 0 1-2.06 0L2 7" /></svg>"##,
    ),
    (
        "book-open",
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M12 7v14" /> <path d="M3 18a1 1 0 0 1-1-1V4a1 1 0 0 1 1-1h5a4 4 0 0 1 4 4 4 4 0 0 1 4-4h5a1 1 0 0 1 1 1v13a1 1 0 0 1-1 1h-6a3 3 0 0 0-3 3 3 3 0 0 0-3-3z" /></svg>"##,
    ),
    (
        "music",
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M9 18V5l12-2v13" /> <circle cx="6" cy="18" r="3" /> <circle cx="18" cy="16" r="3" /></svg>"##,
    ),
    (
        "video",
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="m16 13 5.223 3.482a.5.5 0 0 0 .777-.416V7.87a.5.5 0 0 0-.752-.432L16 10.5" /> <rect x="2" y="6" width="14" height="12" rx="2" /></svg>"##,
    ),
    // Saisie vocale : dicter un message.
    (
        "mic",
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M12 19v3" /> <path d="M19 10v2a7 7 0 0 1-14 0v-2" /> <rect x="9" y="2" width="6" height="13" rx="3" /></svg>"##,
    ),
    // Navigateur intégré d'Hector Code : page suivante.
    (
        "arrow-right",
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M5 12h14" /> <path d="m12 5 7 7-7 7" /></svg>"##,
    ),
    // Terminal intégré d'Hector Code : effacer l'historique.
    (
        "eraser",
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="m7 21-4.3-4.3c-1-1-1-2.5 0-3.4l9.6-9.6c1-1 2.5-1 3.4 0l5.6 5.6c1 1 1 2.5 0 3.4L13 21" /> <path d="M22 21H7" /> <path d="m5 11 9 9" /></svg>"##,
    ),
    // Questions à côté d'Hector Code (« /btw »).
    (
        "message-circle-question",
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M7.9 20A9 9 0 1 0 4 16.1L2 22Z" /> <path d="M9.09 9a3 3 0 0 1 5.83 1c0 2-3 3-3 3" /> <path d="M12 17h.01" /></svg>"##,
    ),
    // Panneau « Git » d'Hector Code.
    (
        "arrow-down",
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M12 5v14" /> <path d="m19 12-7 7-7-7" /></svg>"##,
    ),
    (
        "git-commit",
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="3" /> <path d="M3 12h6" /> <path d="M15 12h6" /></svg>"##,
    ),
    (
        "git-merge",
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="18" cy="18" r="3" /> <circle cx="6" cy="6" r="3" /> <path d="M6 21V9a9 9 0 0 0 9 9" /></svg>"##,
    ),
    (
        "git-pull-request",
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="18" cy="18" r="3" /> <circle cx="6" cy="6" r="3" /> <path d="M13 6h3a2 2 0 0 1 2 2v7" /> <path d="M6 9v12" /></svg>"##,
    ),
    (
        "undo",
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#ffffff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M9 14 4 9l5-5" /> <path d="M4 9h10.5a5.5 5.5 0 0 1 5.5 5.5a5.5 5.5 0 0 1-5.5 5.5H11" /></svg>"##,
    ),
];

fn all() -> impl Iterator<Item = &'static (&'static str, &'static str)> {
    ICONS.iter().chain(EXTRA.iter())
}

/// Noms d'icônes disponibles (pour les tests).
pub fn names() -> impl Iterator<Item = &'static str> {
    all().map(|(n, _)| *n)
}

fn svg(name: &str) -> Option<&'static str> {
    all().find(|(n, _)| *n == name).map(|(_, s)| *s)
}

/// Image d'une icône (None si le nom est inconnu).
pub fn image(name: &str) -> Option<Image<'static>> {
    let data = svg(name);
    debug_assert!(data.is_some(), "icône inconnue : {name}");
    let data = data?;
    Some(Image::new(ImageSource::Bytes { uri: format!("bytes://icon/{name}.svg").into(), bytes: Bytes::Static(data.as_bytes()) }))
}

/// Affiche une icône carrée de `size` points, teintée de `color`.
pub fn show(ui: &mut Ui, name: &str, size: f32, color: impl Into<Color32>) -> Response {
    let color: Color32 = color.into();
    match image(name) {
        Some(img) => ui.add(img.tint(color).fit_to_exact_size(Vec2::splat(size)).sense(Sense::hover())),
        None => ui.allocate_response(Vec2::splat(size), Sense::hover()),
    }
}

/// Dessine une icône dans un rectangle (widgets dessinés à la main).
pub fn paint(ui: &Ui, rect: Rect, name: &str, color: impl Into<Color32>) {
    let color: Color32 = color.into();
    if let Some(img) = image(name) {
        img.tint(color).paint_at(ui, rect);
    }
}

/// Dessine une icône centrée sur `center`, tournée de `angle` radians (chevrons qui
/// pivotent à l'ouverture).
pub fn paint_rotated(ui: &Ui, center: egui::Pos2, size: f32, name: &str, color: impl Into<Color32>, angle: f32) {
    let color: Color32 = color.into();
    if let Some(img) = image(name) {
        img.tint(color).rotate(angle, Vec2::splat(0.5)).paint_at(ui, Rect::from_center_size(center, Vec2::splat(size)));
    }
}

/// Chevron d'un dépliable, qui pivote en douceur quand il s'ouvre ou se ferme : vers la
/// droite fermé, vers le bas ouvert (`down_up` : vers le bas fermé, vers le haut ouvert).
/// `id` : celui de la zone cliquable (l'état du pivot y est gardé).
pub fn chevron(ui: &Ui, id: egui::Id, center: egui::Pos2, size: f32, open: bool, down_up: bool, color: impl Into<Color32>) {
    let t = crate::motion::toward_eased(ui.ctx(), id.with("chevron-turn"), open, crate::motion::BASE, crate::motion::firm);
    let (name, quarter) = if down_up { ("chevron-down", std::f32::consts::PI) } else { ("chevron-right", std::f32::consts::FRAC_PI_2) };
    paint_rotated(ui, center, size, name, color, quarter * t);
}

/// Dessine une icône centrée sur `center`.
pub fn paint_centered(ui: &Ui, center: egui::Pos2, size: f32, name: &str, color: impl Into<Color32>) {
    let color: Color32 = color.into();
    paint(ui, Rect::from_center_size(center, Vec2::splat(size)), name, color);
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_icon_is_a_complete_svg() {
        let mut count = 0;
        for (name, svg) in super::all() {
            assert!(svg.starts_with("<svg") && svg.ends_with("</svg>"), "{name}");
            assert!(!svg.contains("currentColor"), "{name}");
            count += 1;
        }
        assert!(count >= 50);
    }

    #[test]
    fn extra_icons_do_not_shadow_generated_ones() {
        for (name, _) in super::EXTRA {
            assert!(super::ICONS.iter().all(|(n, _)| n != name), "{name} existe déjà");
        }
        assert!(super::names().any(|n| n == "clock"));
    }
}
