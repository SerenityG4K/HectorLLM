//! Images jointes à une demande (`CodeComposer.jsx`) : collées, déposées ou
//! choisies, elles sont redimensionnées (1568 px au plus), posées sur du blanc et
//! encodées en JPEG qualité 0,85, en data URL. Les miniatures sont décodées une
//! fois et gardées en cache.

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::Path;
use std::sync::Arc;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use egui::load::Bytes;
use image::codecs::jpeg::JpegEncoder;
use image::{ImageReader, Rgb, RgbImage, RgbaImage};

/// Côté maximal après redimensionnement.
pub const MAX_DIM: u32 = 1568;
/// Qualité JPEG (0,85).
pub const JPEG_QUALITY: u8 = 85;
/// Images jointes au plus à une demande.
pub const MAX_IMAGES: usize = 6;

/// Taille cible en gardant les proportions (jamais agrandie).
pub fn fit(width: u32, height: u32, max: u32) -> (u32, u32) {
    if width <= max && height <= max {
        return (width, height);
    }
    let scale = (max as f64 / width as f64).min(max as f64 / height as f64);
    (((width as f64 * scale).round() as u32).max(1), ((height as f64 * scale).round() as u32).max(1))
}

/// Redimensionne et encode en data URL JPEG (transparence posée sur du blanc).
pub fn encode_rgba(img: &RgbaImage) -> Result<String, String> {
    let (w, h) = img.dimensions();
    if w == 0 || h == 0 {
        return Err("Image vide".into());
    }
    let (tw, th) = fit(w, h, MAX_DIM);
    let resized = if (tw, th) == (w, h) { img.clone() } else { image::imageops::resize(img, tw, th, image::imageops::FilterType::Triangle) };
    let mut rgb = RgbImage::new(tw, th);
    for (x, y, p) in resized.enumerate_pixels() {
        let a = p[3] as u32;
        let blend = |c: u8| ((c as u32 * a + 255 * (255 - a)) / 255) as u8;
        rgb.put_pixel(x, y, Rgb([blend(p[0]), blend(p[1]), blend(p[2])]));
    }
    let mut out = Vec::new();
    JpegEncoder::new_with_quality(&mut out, JPEG_QUALITY).encode_image(&rgb).map_err(|e| e.to_string())?;
    Ok(format!("data:image/jpeg;base64,{}", STANDARD.encode(out)))
}

/// Image collée depuis le presse-papiers (egui) → image RGBA.
pub fn from_color_image(c: &egui::ColorImage) -> RgbaImage {
    let [w, h] = c.size;
    let mut img = RgbaImage::new(w as u32, h as u32);
    for (i, px) in c.pixels.iter().enumerate() {
        let [r, g, b, a] = px.to_srgba_unmultiplied();
        img.put_pixel((i % w.max(1)) as u32, (i / w.max(1)) as u32, image::Rgba([r, g, b, a]));
    }
    img
}

/// Lit un fichier image et prépare la pièce jointe (sur un fil de travail).
pub fn load_file(path: &Path) -> Result<String, String> {
    let img = ImageReader::open(path).map_err(|e| e.to_string())?.with_guessed_format().map_err(|e| e.to_string())?.decode().map_err(|_| "Image illisible".to_owned())?;
    encode_rgba(&img.to_rgba8())
}

/// Le fichier a-t-il une extension d'image ?
pub fn is_image_path(p: &Path) -> bool {
    p.extension().and_then(|e| e.to_str()).is_some_and(|e| ["png", "jpg", "jpeg", "gif", "webp", "bmp"].contains(&e.to_ascii_lowercase().as_str()))
}

/// Octets d'une data URL d'image (`data:image/…;base64,…`).
pub fn decode_data_url(url: &str) -> Option<Vec<u8>> {
    let rest = url.strip_prefix("data:")?;
    let (meta, data) = rest.split_once(',')?;
    if !meta.starts_with("image/") || !meta.ends_with(";base64") {
        return None;
    }
    STANDARD.decode(data.trim()).ok()
}

fn hash_of(s: &str) -> u64 {
    let mut h = DefaultHasher::new();
    s.hash(&mut h);
    h.finish()
}

/// Miniatures décodées (clé : empreinte de la data URL).
#[derive(Default)]
pub struct Thumbs {
    map: HashMap<u64, Option<Arc<[u8]>>>,
}

impl Thumbs {
    /// Source egui d'une data URL (None si elle est illisible).
    pub fn source(&mut self, url: &str) -> Option<(String, Bytes)> {
        let key = hash_of(url);
        let bytes = self.map.entry(key).or_insert_with(|| decode_data_url(url).map(Arc::from)).clone()?;
        if self.map.len() > 64 {
            self.map.retain(|k, _| *k == key);
        }
        Some((format!("bytes://code-attachment/{key:x}.jpg"), Bytes::Shared(bytes)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fits_inside_the_max_side() {
        assert_eq!(fit(800, 600, MAX_DIM), (800, 600));
        assert_eq!(fit(3136, 1000, MAX_DIM), (1568, 500));
        assert_eq!(fit(10, 4000, MAX_DIM), (4, 1568));
    }

    #[test]
    fn encodes_transparent_images_on_white() {
        let mut img = RgbaImage::new(4, 2);
        img.put_pixel(0, 0, image::Rgba([255, 0, 0, 255]));
        let url = encode_rgba(&img).unwrap();
        assert!(url.starts_with("data:image/jpeg;base64,"));
        let bytes = decode_data_url(&url).unwrap();
        let back = image::load_from_memory(&bytes).unwrap().to_rgb8();
        assert_eq!(back.dimensions(), (4, 2));
        let px = back.get_pixel(3, 1);
        assert!(px[0] > 230 && px[1] > 230 && px[2] > 230, "transparent → blanc : {px:?}");
        assert!(encode_rgba(&RgbaImage::new(0, 0)).is_err());
    }

    #[test]
    fn pasted_images_keep_their_size() {
        let c = egui::ColorImage::new([3, 2], vec![egui::Color32::from_rgb(10, 20, 30); 6]);
        let img = from_color_image(&c);
        assert_eq!(img.dimensions(), (3, 2));
        assert_eq!(img.get_pixel(2, 1).0, [10, 20, 30, 255]);
    }

    #[test]
    fn data_urls_and_paths() {
        assert!(decode_data_url("data:text/plain;base64,AAAA").is_none());
        assert!(decode_data_url("https://exemple.fr/a.png").is_none());
        assert!(is_image_path(Path::new("C:\\a\\B.PNG")));
        assert!(!is_image_path(Path::new("notes.txt")));
        let mut t = Thumbs::default();
        assert!(t.source("data:image/png;base64,!!").is_none());
    }
}
