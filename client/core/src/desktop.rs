//! Fenêtres ouvertes du bureau, pour les mentions « @ » des zones de saisie : liste et
//! capture. L'implémentation (API Windows, donc `unsafe`) vit dans la coquille
//! (`app/src/platform/`), qui l'installe au démarrage ; sans elle (tests, autres
//! systèmes), la liste est vide.

use std::io::Cursor;
use std::sync::OnceLock;

use base64::Engine;

/// Fenêtre de premier niveau visible.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WindowInfo {
    /// Identifiant système (HWND) : valable tant que la fenêtre existe.
    pub id: u64,
    pub title: String,
    /// Nom de l'exécutable (« Code.exe »).
    pub app: String,
    /// Chemin complet de l'exécutable, s'il est lisible.
    pub path: Option<String>,
    /// Réduite dans la barre des tâches (pas de capture possible).
    pub minimized: bool,
}

/// Accès aux fenêtres du bureau.
pub trait Desktop: Send + Sync {
    /// Fenêtres visibles, dans l'ordre d'empilement (la plus haute d'abord), sans celles de HectorLLM.
    fn windows(&self) -> Vec<WindowInfo>;
    /// Capture d'une fenêtre : (largeur, hauteur, pixels RGBA). Message en français si impossible.
    fn capture(&self, id: u64) -> Result<(u32, u32, Vec<u8>), String>;
}

static DESKTOP: OnceLock<Box<dyn Desktop>> = OnceLock::new();

/// Installe l'implémentation (une fois, au démarrage de l'application).
pub fn install(desktop: Box<dyn Desktop>) {
    let _ = DESKTOP.set(desktop);
}

/// Les fenêtres sont-elles accessibles ?
pub fn available() -> bool {
    DESKTOP.get().is_some()
}

/// Fenêtres ouvertes (vide sans implémentation). Appel bref, mais à faire hors du fil
/// d'interface si possible.
pub fn windows() -> Vec<WindowInfo> {
    DESKTOP.get().map(|d| d.windows()).unwrap_or_default()
}

/// Plus grand côté d'une capture jointe à un message (taille utile aux modèles qui voient).
pub const MAX_SIDE: u32 = 1568;

/// Capture d'une fenêtre en JPEG (data URL), réduite si besoin à [`MAX_SIDE`]. À appeler sur
/// un fil de travail.
pub fn capture_data_url(id: u64) -> Result<String, String> {
    let d = DESKTOP.get().ok_or("Capture des fenêtres indisponible sur ce système.")?;
    let (w, h, rgba) = d.capture(id)?;
    encode_jpeg(w, h, rgba)
}

/// RGBA → JPEG (qualité 85) en data URL, réduit à [`MAX_SIDE`].
pub fn encode_jpeg(w: u32, h: u32, rgba: Vec<u8>) -> Result<String, String> {
    let img = image::RgbaImage::from_raw(w, h, rgba).ok_or("Capture invalide.")?;
    let mut rgb = image::DynamicImage::ImageRgba8(img).to_rgb8();
    let longest = w.max(h);
    if longest > MAX_SIDE {
        let scale = MAX_SIDE as f32 / longest as f32;
        let (nw, nh) = (((w as f32 * scale).round() as u32).max(1), ((h as f32 * scale).round() as u32).max(1));
        rgb = image::imageops::resize(&rgb, nw, nh, image::imageops::FilterType::Triangle);
    }
    let mut out = Cursor::new(Vec::new());
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 85).encode_image(&rgb).map_err(|e| format!("Encodage de la capture impossible : {e}"))?;
    Ok(format!("data:image/jpeg;base64,{}", base64::engine::general_purpose::STANDARD.encode(out.into_inner())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jpeg_is_scaled_down_to_the_maximum_side() {
        let (w, h) = (3136u32, 100u32);
        let url = encode_jpeg(w, h, vec![200; (w * h * 4) as usize]).unwrap();
        assert!(url.starts_with("data:image/jpeg;base64,"));
        let bytes = base64::engine::general_purpose::STANDARD.decode(&url[23..]).unwrap();
        let img = image::load_from_memory(&bytes).unwrap();
        assert_eq!((img.width(), img.height()), (MAX_SIDE, 50));
        assert!(encode_jpeg(2, 2, vec![0; 3]).is_err());
    }

    #[test]
    fn no_desktop_means_no_windows() {
        // Aucune implémentation installée dans les tests de ce crate.
        assert!(windows().is_empty());
    }
}
