//! Images du chat : préparation des pièces jointes (redimensionnement à 1280 px
//! au plus, JPEG qualité 0,85, en data URL, comme `Composer.jsx`) et cache des
//! octets à afficher (pièces jointes, images servies par le serveur local).
//!
//! Vie privée : aucune image distante n'est jamais chargée.

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::Path;
use std::sync::Arc;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use egui::load::Bytes;
use hector_core::{Api, Task};
use image::codecs::jpeg::JpegEncoder;
use image::{DynamicImage, GenericImageView, ImageReader, Rgb, RgbImage};

use crate::model::Attachment;

/// Côté maximal après redimensionnement.
pub const MAX_DIM: u32 = 1280;
/// Qualité JPEG (0,85).
pub const JPEG_QUALITY: u8 = 85;

/// Taille cible en gardant les proportions (jamais agrandie).
pub fn fit(width: u32, height: u32, max: u32) -> (u32, u32) {
    if width <= max && height <= max {
        return (width, height);
    }
    let scale = (max as f64 / width as f64).min(max as f64 / height as f64);
    (((width as f64 * scale).round() as u32).max(1), ((height as f64 * scale).round() as u32).max(1))
}

/// Redimensionne et encode une image en data URL JPEG. La transparence est
/// posée sur du blanc (le JPEG n'a pas de canal alpha).
pub fn encode_attachment(img: &DynamicImage) -> Result<String, String> {
    let (w, h) = img.dimensions();
    let (tw, th) = fit(w, h, MAX_DIM);
    let resized = if (tw, th) == (w, h) { img.clone() } else { img.resize_exact(tw, th, image::imageops::FilterType::Triangle) };
    let rgba = resized.to_rgba8();
    let mut rgb = RgbImage::new(tw, th);
    for (x, y, p) in rgba.enumerate_pixels() {
        let a = p[3] as u32;
        let blend = |c: u8| ((c as u32 * a + 255 * (255 - a)) / 255) as u8;
        rgb.put_pixel(x, y, Rgb([blend(p[0]), blend(p[1]), blend(p[2])]));
    }
    let mut out = Vec::new();
    JpegEncoder::new_with_quality(&mut out, JPEG_QUALITY).encode_image(&rgb).map_err(|e| e.to_string())?;
    Ok(format!("data:image/jpeg;base64,{}", STANDARD.encode(out)))
}

/// Image collée depuis le presse-papiers (egui) → image RGBA.
pub fn from_color_image(c: &egui::ColorImage) -> image::RgbaImage {
    let [w, h] = c.size;
    let mut img = image::RgbaImage::new(w as u32, h as u32);
    for (i, px) in c.pixels.iter().enumerate() {
        let [r, g, b, a] = px.to_srgba_unmultiplied();
        img.put_pixel((i % w.max(1)) as u32, (i / w.max(1)) as u32, image::Rgba([r, g, b, a]));
    }
    img
}

/// Lit un fichier image et prépare la pièce jointe (sur un fil de travail).
pub fn load_attachment(path: &Path) -> Result<Attachment, String> {
    let img = ImageReader::open(path).map_err(|e| e.to_string())?.with_guessed_format().map_err(|e| e.to_string())?.decode().map_err(|_| "Image illisible".to_owned())?;
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "image.jpg".into());
    Ok(Attachment::image(name, encode_attachment(&img)?))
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

enum Remote {
    Loading(Task<Option<Arc<[u8]>>>),
    Ready(Option<Arc<[u8]>>),
}

/// Cache des images affichées.
#[derive(Default)]
pub struct ImageCache {
    data: HashMap<u64, Option<(Arc<[u8]>, Option<(u32, u32)>)>>,
    local: HashMap<String, Remote>,
}

/// Image prête pour `egui::Image::from_bytes`.
pub struct Source {
    pub uri: String,
    pub bytes: Bytes,
    /// Dimensions lues dans l'en-tête du fichier.
    pub size: Option<(u32, u32)>,
}

impl Source {
    /// Octets partagés, pour la visionneuse.
    pub fn shared_bytes(&self) -> Arc<[u8]> {
        match &self.bytes {
            Bytes::Shared(b) => b.clone(),
            Bytes::Static(b) => Arc::from(*b),
        }
    }
}

/// Dimensions d'une image, lues dans son en-tête (sans la décoder).
pub fn dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format().ok()?.into_dimensions().ok()
}

/// Taille d'affichage dans un carré de `max` points (jamais agrandie).
pub fn display_size(size: Option<(u32, u32)>, max: f32) -> egui::Vec2 {
    match size {
        Some((w, h)) if w > 0 && h > 0 => {
            let (tw, th) = fit(w, h, max as u32);
            egui::vec2(tw as f32, th as f32)
        }
        _ => egui::vec2(max, max),
    }
}

/// Image du serveur local, lue jusqu'à `max` octets et refusée si elle est démesurée.
fn fetch(api: &Api, path: &str, max: u64) -> Option<Arc<[u8]>> {
    api.get_bytes_max(path, max).ok().filter(|b| !hector_core::media::too_big(b)).map(Arc::from)
}

impl ImageCache {
    /// Image d'une data URL (décodée une seule fois).
    pub fn data_url(&mut self, url: &str) -> Option<Source> {
        let key = hash_of(url);
        let (bytes, size) = self
            .data
            .entry(key)
            .or_insert_with(|| {
                let raw = decode_data_url(url).filter(|b| !hector_core::media::too_big(b))?;
                let size = dimensions(&raw);
                Some((Arc::from(raw), size))
            })
            .clone()?;
        Some(Source { uri: format!("bytes://chat/attachment-{key:x}"), bytes: Bytes::Shared(bytes), size })
    }

    /// Image servie par le serveur local (`/api/artifacts/…`), chargée en tâche de fond.
    pub fn local(&mut self, api: &Api, ctx: &egui::Context, path: &str) -> Option<Source> {
        if !path.starts_with("/api/") {
            return None;
        }
        let entry = self.local.entry(path.to_owned()).or_insert_with(|| {
            let (api, p) = (api.clone(), path.to_owned());
            Remote::Loading(Task::spawn(ctx, move || fetch(&api, &p, hector_core::media::DECODED_MAX)))
        });
        if let Remote::Loading(task) = entry {
            match task.take() {
                Some(v) => *entry = Remote::Ready(v),
                None if !task.is_pending() => *entry = Remote::Ready(None),
                None => return None,
            }
        }
        match entry {
            Remote::Ready(Some(bytes)) => Some(Source { uri: format!("bytes://chat/local-{:x}", hash_of(path)), size: dimensions(bytes), bytes: Bytes::Shared(bytes.clone()) }),
            _ => None,
        }
    }
}

/// Décode une image en mémoire (tests).
#[cfg(test)]
pub fn read_image(bytes: &[u8]) -> Option<DynamicImage> {
    ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format().ok()?.decode().ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgba, RgbaImage};

    #[test]
    fn fit_keeps_ratio_and_never_upscales() {
        assert_eq!(fit(800, 600, 1280), (800, 600));
        assert_eq!(fit(2560, 1440, 1280), (1280, 720));
        assert_eq!(fit(1000, 4000, 1280), (320, 1280));
    }

    #[test]
    fn attachment_is_a_resized_jpeg_data_url() {
        let mut img = RgbaImage::new(2000, 1000);
        for (x, _, p) in img.enumerate_pixels_mut() {
            *p = if x < 1000 { Rgba([200, 30, 30, 255]) } else { Rgba([0, 0, 0, 0]) };
        }
        let url = encode_attachment(&DynamicImage::ImageRgba8(img)).unwrap();
        assert!(url.starts_with("data:image/jpeg;base64,"));
        let decoded = read_image(&decode_data_url(&url).unwrap()).unwrap();
        assert_eq!(decoded.dimensions(), (1280, 640));
        // La partie transparente devient blanche.
        let px = decoded.to_rgb8().get_pixel(1200, 300).0;
        assert!(px.iter().all(|c| *c > 230), "{px:?}");
    }

    #[test]
    fn display_size_reads_the_header() {
        let url = encode_attachment(&DynamicImage::ImageRgba8(RgbaImage::new(640, 320))).unwrap();
        let raw = decode_data_url(&url).unwrap();
        assert_eq!(dimensions(&raw), Some((640, 320)));
        assert_eq!(display_size(Some((640, 320)), 260.0), egui::vec2(260.0, 130.0));
        assert_eq!(display_size(Some((100, 50)), 260.0), egui::vec2(100.0, 50.0));
        assert_eq!(display_size(None, 260.0), egui::vec2(260.0, 260.0));
    }

    #[test]
    fn server_images_stop_at_the_limit() {
        use std::io::{Read, Write};
        // Serveur qui répond `body` à chaque demande, sans annoncer de taille.
        let serve = |body: Vec<u8>| {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let api = Api::local(listener.local_addr().unwrap().port());
            std::thread::spawn(move || {
                for s in listener.incoming().take(2) {
                    let Ok(mut s) = s else { return };
                    let _ = s.read(&mut [0u8; 1024]);
                    let _ = s.write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n").and_then(|()| s.write_all(&body));
                }
            });
            api
        };
        let mut png = Vec::new();
        DynamicImage::ImageRgba8(RgbaImage::new(8, 8)).write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
        let len = png.len() as u64;
        let api = serve(png);
        assert_eq!(fetch(&api, "/api/artifacts/x", len).map(|b| b.len() as u64), Some(len));
        assert!(fetch(&api, "/api/artifacts/x", len - 1).is_none(), "un octet de trop");
    }

    #[test]
    fn data_urls_are_validated() {
        assert_eq!(decode_data_url("data:image/png;base64,AAEC"), Some(vec![0, 1, 2]));
        assert_eq!(decode_data_url("data:text/html;base64,AAEC"), None);
        assert_eq!(decode_data_url("https://exemple.fr/a.png"), None);
    }
}
