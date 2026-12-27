//! L'icône de l'application : Hector Buddy, dessiné par le même code que dans l'interface
//! (`hector_core::buddy::portrait`), sans tenue de saison.
//!
//! Après un changement de son dessin ou de l'accent, la refaire :
//! `cargo test -p hectorllm --test icon -- --ignored`.

use std::path::{Path, PathBuf};

use egui::{Color32, Rect, Theme, pos2, vec2};
use egui_kittest::Harness;
use hector_core::{buddy, theme};
use image::{Rgba, RgbaImage};

/// Tailles demandées par Windows (barre des tâches, explorateur, bureau, à toutes les échelles).
const SIZES: [u32; 11] = [16, 20, 24, 32, 40, 48, 64, 72, 96, 128, 256];
/// Points calculés par point de l'icône, dans chaque direction.
const FINE: u32 = 8;

fn asset(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("assets").join(name)
}

/// La créature sur un fond uni.
fn painted(size: u32, back: Color32) -> RgbaImage {
    let side = (size * FINE) as f32;
    let mut h = Harness::builder().with_size(vec2(side, side)).with_pixels_per_point(1.0).with_theme(Theme::Light).wgpu().build_ui(move |ui| {
        ui.painter().rect_filled(Rect::from_min_size(pos2(0.0, 0.0), vec2(side, side)), 0.0, back);
        // Petite, elle perd sa queue : le visage prend toute la place. Le corps fait 26 points
        // de large ; du bout des oreilles aux pieds, 26,8.
        let tail = size >= 48;
        let (wide, left, tall) = if tail { (33.6, 13.4, 27.4) } else { (26.6, 13.3, 27.0) };
        let k = side / f32::max(wide, tall);
        let at = pos2((side - wide * k) / 2.0 + left * k, (side + tall * k) / 2.0 - 0.3 * k);
        buddy::portrait(ui.painter(), at, k, tail);
    });
    theme::set_appearance(&h.ctx, theme::Appearance::Light);
    h.run();
    h.render().expect("rendu")
}

/// L'icône à cette taille : la transparence se déduit de deux fonds, puis chaque point est la
/// moyenne des points calculés.
fn icon(size: u32) -> RgbaImage {
    let (black, white) = (painted(size, Color32::BLACK), painted(size, Color32::WHITE));
    RgbaImage::from_fn(size, size, |x, y| {
        let (mut color, mut alpha) = ([0.0f32; 3], 0.0f32);
        for dy in 0..FINE {
            for dx in 0..FINE {
                let (b, w) = (black.get_pixel(x * FINE + dx, y * FINE + dy), white.get_pixel(x * FINE + dx, y * FINE + dy));
                let gap: f32 = (0..3).map(|c| (w[c] as f32 - b[c] as f32) / 255.0).sum::<f32>() / 3.0;
                alpha += (1.0 - gap).clamp(0.0, 1.0);
                // Sur fond noir, la couleur est déjà multipliée par la transparence.
                (0..3).for_each(|c| color[c] += b[c] as f32);
            }
        }
        if alpha < 0.01 {
            return Rgba([0; 4]);
        }
        let n = (FINE * FINE) as f32;
        let [r, g, b] = color.map(|c| (c / alpha).round().clamp(0.0, 255.0) as u8);
        Rgba([r, g, b, (alpha / n * 255.0).round() as u8])
    })
}

fn png(image: &RgbaImage) -> Vec<u8> {
    let mut out = std::io::Cursor::new(Vec::new());
    image.write_to(&mut out, image::ImageFormat::Png).unwrap();
    out.into_inner()
}

/// Fichier .ico : un répertoire, puis chaque taille. Les petites en BMP, comme les attendent
/// les outils anciens ; à partir de 256 points, en PNG.
fn ico(images: &[RgbaImage]) -> Vec<u8> {
    let bodies: Vec<Vec<u8>> = images.iter().map(|i| if i.width() >= 256 { png(i) } else { dib(i) }).collect();
    let mut out = Vec::new();
    [0u16, 1, images.len() as u16].iter().for_each(|v| out.extend(v.to_le_bytes()));
    let mut offset = 6 + 16 * images.len() as u32;
    for (i, body) in images.iter().zip(&bodies) {
        let side = if i.width() >= 256 { 0 } else { i.width() as u8 };
        out.extend([side, side, 0, 0]);
        [1u16, 32].iter().for_each(|v| out.extend(v.to_le_bytes()));
        [body.len() as u32, offset].iter().for_each(|v| out.extend(v.to_le_bytes()));
        offset += body.len() as u32;
    }
    bodies.iter().for_each(|b| out.extend(b));
    out
}

/// Image BMP d'une icône : 32 bits, de bas en haut, suivie du masque des points vides.
fn dib(i: &RgbaImage) -> Vec<u8> {
    let (w, h) = i.dimensions();
    let mut out = Vec::new();
    [40u32, w, h * 2].iter().for_each(|v| out.extend(v.to_le_bytes()));
    [1u16, 32].iter().for_each(|v| out.extend(v.to_le_bytes()));
    out.extend([0u8; 24]);
    for y in (0..h).rev() {
        for x in 0..w {
            let Rgba([r, g, b, a]) = *i.get_pixel(x, y);
            out.extend([b, g, r, a]);
        }
    }
    for y in (0..h).rev() {
        let mut row = vec![0u8; w.div_ceil(32) as usize * 4];
        for x in (0..w).filter(|x| i.get_pixel(*x, y)[3] == 0) {
            row[x as usize / 8] |= 0x80 >> (x % 8);
        }
        out.extend(row);
    }
    out
}

#[test]
#[ignore = "écrit assets/icon.ico et assets/icon.png"]
fn draw_the_icon() {
    let images: Vec<RgbaImage> = SIZES.iter().map(|s| icon(*s)).collect();
    std::fs::write(asset("icon.ico"), ico(&images)).unwrap();
    std::fs::write(asset("icon.png"), png(images.last().unwrap())).unwrap();
    // Planche de contrôle : chaque taille, sur une barre des tâches claire et une sombre.
    let Some(dir) = std::env::var_os("HECTOR_CAPTURE") else { return };
    let width: u32 = SIZES.iter().map(|s| s + 12).sum();
    let mut sheet = RgbaImage::new(width, 2 * 276);
    for (row, back) in [Rgba([238, 238, 238, 255]), Rgba([28, 28, 28, 255])].into_iter().enumerate() {
        let top = row as i64 * 276;
        image::imageops::replace(&mut sheet, &RgbaImage::from_pixel(width, 276, back), 0, top);
        let mut x = 6;
        for i in &images {
            image::imageops::overlay(&mut sheet, i, x, top + 266 - i.height() as i64);
            x += i.width() as i64 + 12;
        }
    }
    std::fs::create_dir_all(&dir).unwrap();
    sheet.save(PathBuf::from(dir).join("icone.png")).unwrap();
}

/// L'exécutable la porte à toutes les tailles, et la fenêtre sait la lire.
#[test]
fn the_icon_has_every_size() {
    let bytes = std::fs::read(asset("icon.ico")).expect("assets/icon.ico");
    let sizes: Vec<u32> = (0..u16::from_le_bytes([bytes[4], bytes[5]]) as usize).map(|i| if bytes[6 + 16 * i] == 0 { 256 } else { bytes[6 + 16 * i] as u32 }).collect();
    assert_eq!(sizes, SIZES);
    let window = hectorllm::window_icon();
    assert_eq!((window.width, window.height), (256, 256));
    let clear = window.rgba.chunks(4).filter(|p| p[3] == 0).count();
    assert!(clear > 256 * 256 / 10, "le fond est transparent");
}
