//! Images et vidéos : ce que l'IA rend (fichiers remis, captures, liens vers un média),
//! montré en vignettes et dans la visionneuse (`viewer.rs`).
//!
//! - **Images** : décodées ici, sur un fil de travail (PNG, JPEG avec son orientation EXIF,
//!   GIF et WebP animés, APNG, BMP, SVG). Les autres formats que Windows sait lire (HEIC,
//!   AVIF, TIFF…) passent par ses aperçus.
//! - **Vidéos** : lues par le système (Media Foundation), derrière les traits [`Backend`] et
//!   [`Player`] que la coquille installe au démarrage (`platform::WinMedia`) ; sans eux
//!   (tests, autres systèmes), la visionneuse propose d'ouvrir le fichier ailleurs.
//! - **Vignettes** ([`tile`]) : gardées par contexte egui, faites une seule fois ; leur place
//!   est fixe dès la première image, rien ne bouge quand elles arrivent.
//!
//! Vie privée : aucune adresse distante n'est jamais chargée. Un média vient d'un fichier de
//! cette machine, du serveur local (`/api/…`) ou d'octets déjà reçus.

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use egui::{Color32, ColorImage, CornerRadius, CursorIcon, Id, Rect, Response, Role, Sense, Stroke, StrokeKind, TextureHandle, TextureOptions, Ui, Vec2, WidgetInfo, pos2, vec2};
use image::{AnimationDecoder, DynamicImage, ImageDecoder, ImageFormat, ImageReader};
use parking_lot::Mutex;

use crate::theme::*;
use crate::widgets::focus_ring;
use crate::{Api, icons, motion};

// ---------------------------------------------------------------------------
// Médias

/// Nature d'un média.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Image,
    Video,
}

/// Formats décodés par l'application.
const IMAGE_EXT: &[&str] = &["png", "apng", "jpg", "jpeg", "jfif", "gif", "webp", "bmp", "svg"];
/// Formats laissés aux aperçus de Windows.
const SYSTEM_IMAGE_EXT: &[&str] = &["avif", "heic", "heif", "tif", "tiff", "ico"];
/// `.ts` n'y est pas : c'est du TypeScript bien plus souvent qu'un flux MPEG.
const VIDEO_EXT: &[&str] = &["mp4", "m4v", "mov", "webm", "mkv", "avi", "wmv", "mpg", "mpeg", "3gp", "m2ts", "mts"];

fn extension(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
    base.rsplit_once('.').map(|(_, e)| e.trim().to_ascii_lowercase()).unwrap_or_default()
}

/// Nature d'un fichier d'après son extension (None : ni image ni vidéo).
pub fn kind_of(name: &str) -> Option<Kind> {
    let e = extension(name);
    if IMAGE_EXT.contains(&e.as_str()) || SYSTEM_IMAGE_EXT.contains(&e.as_str()) {
        Some(Kind::Image)
    } else if VIDEO_EXT.contains(&e.as_str()) {
        Some(Kind::Video)
    } else {
        None
    }
}

/// D'où vient un média.
#[derive(Clone)]
pub enum Source {
    /// Fichier de cette machine.
    File(PathBuf),
    /// Fichier servi par le serveur local (`/api/artifacts/…`).
    Server { api: Api, path: String },
    /// Octets déjà en mémoire (image reçue en data URL).
    Bytes(Arc<[u8]>),
}

/// Média à montrer.
#[derive(Clone)]
pub struct Item {
    pub name: String,
    pub kind: Kind,
    pub source: Source,
    /// Taille du fichier, si elle est connue.
    pub size: Option<u64>,
}

impl Item {
    /// Fichier de cette machine ; None si ce n'est ni une image ni une vidéo.
    pub fn file(path: impl Into<PathBuf>, size: Option<u64>) -> Option<Item> {
        let path = path.into();
        let name = path.file_name()?.to_string_lossy().into_owned();
        Some(Item { kind: kind_of(&name)?, name, source: Source::File(path), size })
    }

    /// Fichier servi par le serveur local ; None si ce n'est ni une image ni une vidéo.
    pub fn server(api: &Api, path: impl Into<String>, name: impl Into<String>, size: Option<u64>) -> Option<Item> {
        let (path, name) = (path.into(), name.into());
        if !path.starts_with("/api/") {
            return None;
        }
        Some(Item { kind: kind_of(&name)?, name, source: Source::Server { api: api.clone(), path }, size })
    }

    /// Image déjà reçue.
    pub fn image_bytes(name: impl Into<String>, bytes: Arc<[u8]>) -> Item {
        Item { name: name.into(), kind: Kind::Image, size: Some(bytes.len() as u64), source: Source::Bytes(bytes) }
    }

    /// Fichier sur cette machine (ouvrir ailleurs, montrer dans l'explorateur).
    pub fn path(&self) -> Option<&Path> {
        match &self.source {
            Source::File(p) => Some(p),
            _ => None,
        }
    }

    /// Clé des caches. La taille en fait partie : un fichier réécrit au même endroit a une
    /// nouvelle vignette, et l'ancienne carte garde la sienne.
    pub fn key(&self) -> u64 {
        let mut h = DefaultHasher::new();
        match &self.source {
            Source::File(p) => (0u8, p, self.size).hash(&mut h),
            Source::Server { path, .. } => (1u8, path, self.size).hash(&mut h),
            Source::Bytes(b) => (2u8, b).hash(&mut h),
        }
        h.finish()
    }

    /// Octets du média (bloquant : fil de travail).
    pub fn bytes(&self) -> Result<Arc<[u8]>, String> {
        self.bytes_max(u64::MAX)
    }

    /// Comme [`Item::bytes`], refusé au-delà de `max` octets, d'où que vienne le média. La
    /// lecture elle-même est bornée : la taille annoncée peut manquer ou être fausse.
    fn bytes_max(&self, max: u64) -> Result<Arc<[u8]>, String> {
        let too_big = || format!("{TOO_BIG}.");
        if self.size.is_some_and(|n| n > max) {
            return Err(too_big());
        }
        match &self.source {
            Source::File(p) => read_file(p, max).map_err(|e| unreadable(&e))?.map(Arc::from).ok_or_else(too_big),
            Source::Server { api, path } => api.get_bytes_max(path, max).map(Arc::from).map_err(|e| e.message),
            Source::Bytes(b) if b.len() as u64 > max => Err(too_big()),
            Source::Bytes(b) => Ok(b.clone()),
        }
    }

    /// Fichier local de ce média (bloquant) : une vidéo se lit depuis un fichier. Celle du
    /// serveur est copiée une fois dans le dossier temporaire.
    pub fn local_file(&self) -> Result<PathBuf, String> {
        if let Source::File(p) = &self.source {
            return std::fs::metadata(p).map(|_| p.clone()).map_err(|e| unreadable(&e));
        }
        let dir = temp_dir();
        std::fs::create_dir_all(&dir).map_err(|e| format!("Dossier temporaire indisponible : {e}"))?;
        let file = dir.join(format!("{:016x}.{}", self.key(), extension(&self.name)));
        if std::fs::metadata(&file).is_ok_and(|m| m.len() > 0) {
            return Ok(file);
        }
        let bytes = self.bytes_max(if self.kind == Kind::Image { DECODED_MAX } else { u64::MAX })?;
        // Écrit à côté puis renommé : une copie interrompue n'est jamais prise pour le fichier.
        let part = file.with_extension(format!("part{}", std::process::id()));
        std::fs::write(&part, &bytes).map_err(|e| format!("Copie impossible : {e}"))?;
        std::fs::rename(&part, &file).map_err(|e| format!("Copie impossible : {e}"))?;
        Ok(file)
    }
}

/// Fichier entier, ou None s'il dépasse `max` octets (jamais plus d'un octet de trop lu).
fn read_file(path: &Path, max: u64) -> std::io::Result<Option<Vec<u8>>> {
    use std::io::Read;
    let mut out = Vec::new();
    std::fs::File::open(path)?.take(max.saturating_add(1)).read_to_end(&mut out)?;
    Ok((out.len() as u64 <= max).then_some(out))
}

fn unreadable(e: &std::io::Error) -> String {
    if e.kind() == std::io::ErrorKind::NotFound { "Ce fichier n’existe plus.".into() } else { format!("Fichier illisible : {e}") }
}

const TEMP_PREFIX: &str = "hectorllm-media-";

/// Copies locales des vidéos du serveur (un dossier par processus).
fn temp_dir() -> PathBuf {
    std::env::temp_dir().join(format!("{TEMP_PREFIX}{}", std::process::id()))
}

/// Efface les copies locales de ce processus (fermeture de l'application). Une vidéo que le
/// système tient encore reste sur place : [`sweep`] l'efface au lancement suivant.
pub fn clean_up() {
    let _ = std::fs::remove_dir_all(temp_dir());
}

/// Efface les copies de plus d'un jour laissées par d'anciens lancements (bloquant).
pub fn sweep() {
    let Ok(dir) = std::fs::read_dir(std::env::temp_dir()) else { return };
    for e in dir.flatten().filter(|e| e.file_name().to_string_lossy().starts_with(TEMP_PREFIX)) {
        let old = e.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|age| age > Duration::from_secs(86_400));
        if old {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

// ---------------------------------------------------------------------------
// Lecture des vidéos par le système

/// Demande au lecteur.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Command {
    Play,
    Pause,
    /// Position en secondes.
    Seek(f64),
    /// 0 à 1.
    Volume(f32),
    Muted(bool),
    /// Vitesse (1 : normale).
    Rate(f64),
    Loop(bool),
    /// Taille de l'image à l'écran, en pixels : le lecteur réduit lui-même ses images.
    Fit(u32, u32),
}

/// État du lecteur.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PlayerStatus {
    /// Durée, taille et pistes connues.
    pub ready: bool,
    pub playing: bool,
    pub ended: bool,
    pub seeking: bool,
    pub position: f64,
    pub duration: f64,
    /// Taille de la vidéo, en pixels.
    pub size: Option<(u32, u32)>,
    pub has_audio: bool,
    pub error: Option<String>,
}

/// Lecteur d'une vidéo ouverte. Fermé (son coupé, fichier libéré) quand il est lâché.
pub trait Player: Send {
    fn command(&self, c: Command);
    fn status(&self) -> PlayerStatus;
    /// Dernière image décodée, si elle a changé depuis l'appel précédent.
    fn take_frame(&self) -> Option<ColorImage>;
}

/// Aperçu d'un fichier fait par le système.
#[derive(Clone)]
pub struct Poster {
    pub image: ColorImage,
    /// Durée d'une vidéo, en secondes.
    pub duration: Option<f64>,
    /// Taille du média, en pixels.
    pub size: Option<(u32, u32)>,
}

/// Accès du système aux médias.
pub trait Backend: Send + Sync {
    /// Ouvre une vidéo ; `wake` est appelé quand l'image ou l'état change.
    fn open(&self, path: &Path, wake: Arc<dyn Fn() + Send + Sync>) -> Result<Box<dyn Player>, String>;
    /// Aperçu d'une image ou d'une vidéo, au plus `max` pixels de côté (bloquant).
    fn poster(&self, path: &Path, max: u32) -> Result<Poster, String>;
}

static BACKEND: OnceLock<Box<dyn Backend>> = OnceLock::new();

/// Installe la lecture par le système (une fois, au démarrage de l'application).
pub fn install(backend: Box<dyn Backend>) {
    let _ = BACKEND.set(backend);
}

/// Lecture des vidéos dans l'application (None : à ouvrir ailleurs).
pub fn backend() -> Option<&'static dyn Backend> {
    BACKEND.get().map(|b| b.as_ref())
}

// ---------------------------------------------------------------------------
// Décodage des images

/// Image décodée : une image, ou celles d'une animation avec leur durée.
pub struct Decoded {
    pub frames: Vec<(ColorImage, Duration)>,
    /// Taille d'origine (les images peuvent être réduites, ou agrandies pour un SVG).
    pub size: (u32, u32),
    /// Des pixels sont transparents.
    pub alpha: bool,
}

/// Mémoire qu'une image décodée peut prendre. La taille vient de l'en-tête du fichier : sans
/// borne, quelques octets annonçant 60 000 × 60 000 feraient réserver des gigaoctets et
/// emporteraient l'application (un échec d'allocation ne se rattrape pas).
pub const DECODED_MAX: u64 = 512 * 1024 * 1024;
/// Taille d'un fichier SVG au plus : du texte, qui devient bien plus lourd une fois analysé.
const SVG_MAX: u64 = 32 * 1024 * 1024;
/// Formats décodés ici : jamais confiés au système, même en cas d'échec. Windows ne reçoit
/// que ceux que l'application ne sait pas lire.
const DECODED_HERE: &[ImageFormat] = &[ImageFormat::Png, ImageFormat::Jpeg, ImageFormat::Gif, ImageFormat::WebP, ImageFormat::Bmp];
/// Pixels gardés au plus pour une animation (4 octets chacun).
const ANIMATION_BUDGET: u64 = 64_000_000;
/// Pixels décodés au plus pour une animation, à sa taille d'origine : borne le temps de calcul.
const ANIMATION_WORK: u64 = 2_000_000_000;
/// Images au plus dans une animation : celles d'un pixel ne coûtent rien aux deux budgets.
const ANIMATION_FRAMES: usize = 3000;
/// Temps de décodage au plus d'une animation. Les pixels comptés sont ceux de la toile ; une
/// image de GIF peut la dépasser de beaucoup, et seul le temps mesure ce travail-là.
const ANIMATION_TIME: Duration = Duration::from_secs(10);
/// Côté d'une animation réduite pour tenir dans ce budget.
const ANIMATION_SIDE: u32 = 960;

/// Décode un média image, réduit à `max` pixels de côté (bloquant : fil de travail).
pub fn decode(item: &Item, max: u32, animated: bool) -> Result<Decoded, String> {
    let ext = extension(&item.name);
    if SYSTEM_IMAGE_EXT.contains(&ext.as_str()) {
        return decode_by_system(item, max);
    }
    if ext == "svg" {
        let folder = item.path().and_then(Path::parent);
        return decode_svg(&item.bytes_max(SVG_MAX)?, max, folder);
    }
    let bytes = item.bytes_max(DECODED_MAX)?;
    // Le contenu décide, pas l'erreur : un fichier d'un format connu mais refusé ou abîmé ne va
    // jamais au système, qui le décoderait sans borne connue.
    match image::guess_format(&bytes) {
        Ok(f) if DECODED_HERE.contains(&f) => decode_bytes(&bytes, max, animated),
        // Extension trompeuse (HEIC nommé « .jpg »…).
        _ => decode_by_system(item, max).map_err(|_| UNREADABLE.to_owned()),
    }
}

const TOO_BIG: &str = "Image trop grande pour être ouverte ici";
const UNREADABLE: &str = "Image illisible : le fichier est abîmé ou d’un format inconnu.";

/// Erreur d'un décodeur, en clair.
fn refusal(e: image::ImageError) -> String {
    if matches!(e, image::ImageError::Limits(_)) { format!("{TOO_BIG}.") } else { UNREADABLE.to_owned() }
}

/// Mémoire que prendra une image décodée, d'après son en-tête. Tout finit en RGBA, 4 octets
/// par pixel ; un format à 16 bits en prend davantage.
fn weight(decoder: &impl ImageDecoder) -> u64 {
    let (w, h) = decoder.dimensions();
    (w as u64 * h as u64).saturating_mul(4).max(decoder.total_bytes())
}

/// Refuse une image dont l'en-tête annonce plus que [`DECODED_MAX`], avant toute réservation.
fn check_size(decoder: &impl ImageDecoder) -> Result<(), String> {
    let (w, h) = decoder.dimensions();
    if weight(decoder) > DECODED_MAX { Err(format!("{TOO_BIG} ({w} × {h}).")) } else { Ok(()) }
}

/// Image que les chargeurs d'egui ne doivent pas recevoir : ils réservent sans borne la taille
/// que l'en-tête annonce.
pub fn too_big(bytes: &[u8]) -> bool {
    ImageReader::new(Cursor::new(bytes)).with_guessed_format().ok().and_then(|r| r.into_decoder().ok()).is_some_and(|d| check_size(&d).is_err())
}

/// Mêmes bornes pour ce que les décodeurs réservent eux-mêmes en chemin.
fn limits() -> image::Limits {
    let mut l = image::Limits::default();
    l.max_alloc = Some(DECODED_MAX);
    l
}

fn decode_by_system(item: &Item, max: u32) -> Result<Decoded, String> {
    let backend = backend().ok_or("Ce format d’image ne se lit pas ici.")?;
    let p = backend.poster(&item.local_file()?, max.min(2560))?;
    let size = p.size.unwrap_or((p.image.size[0] as u32, p.image.size[1] as u32));
    let alpha = has_alpha(&p.image);
    Ok(Decoded { frames: vec![(p.image, Duration::ZERO)], size, alpha })
}

fn has_alpha(img: &ColorImage) -> bool {
    img.pixels.iter().any(|p| p.a() < 255)
}

/// Taille réduite à `max` de côté, proportions gardées (jamais agrandie).
pub fn fit(w: u32, h: u32, max: u32) -> (u32, u32) {
    if w <= max && h <= max {
        return (w, h);
    }
    let k = (max as f64 / w as f64).min(max as f64 / h as f64);
    (((w as f64 * k).round() as u32).max(1), ((h as f64 * k).round() as u32).max(1))
}

fn to_color(img: &DynamicImage, max: u32) -> ColorImage {
    let (w, h) = (img.width(), img.height());
    let (tw, th) = fit(w, h, max);
    let rgba = if (tw, th) == (w, h) { img.to_rgba8() } else { img.resize_exact(tw, th, image::imageops::FilterType::Triangle).to_rgba8() };
    ColorImage::from_rgba_unmultiplied([tw as usize, th as usize], rgba.as_raw())
}

/// Image en mémoire (hors SVG).
fn decode_bytes(bytes: &[u8], max: u32, animated: bool) -> Result<Decoded, String> {
    let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format().map_err(|_| UNREADABLE.to_owned())?;
    let format = reader.format();
    reader.limits(limits());
    let mut decoder = reader.into_decoder().map_err(refusal)?;
    // Vaut aussi pour les animations : la même toile, lue dans le même en-tête.
    check_size(&decoder)?;
    if animated {
        let frames = match format {
            // Une image d'un GIF peut dépasser sa toile : le décodeur garde ses propres bornes.
            Some(ImageFormat::Gif) => image::codecs::gif::GifDecoder::new(Cursor::new(bytes))
                .and_then(|mut d| d.set_limits(limits()).map(|()| d))
                .ok()
                .map(|d| animation(d.into_frames(), max, ANIMATION_TIME)),
            Some(ImageFormat::WebP) => image::codecs::webp::WebPDecoder::new(Cursor::new(bytes)).ok().filter(|d| d.has_animation()).map(|d| animation(d.into_frames(), max, ANIMATION_TIME)),
            Some(ImageFormat::Png) => image::codecs::png::PngDecoder::with_limits(Cursor::new(bytes), limits())
                .ok()
                .filter(|d| d.is_apng().unwrap_or(false))
                .and_then(|d| d.apng().ok())
                .map(|d| animation(d.into_frames(), max, ANIMATION_TIME)),
            _ => None,
        };
        if let Some((frames, size)) = frames.filter(|(f, _)| f.len() > 1) {
            let alpha = has_alpha(&frames[0].0);
            return Ok(Decoded { frames, size, alpha });
        }
    }
    let orientation = decoder.orientation().unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut img = DynamicImage::from_decoder(decoder).map_err(refusal)?;
    img.apply_orientation(orientation);
    let size = (img.width(), img.height());
    let frame = to_color(&img, max);
    let alpha = img.color().has_alpha() && has_alpha(&frame);
    Ok(Decoded { frames: vec![(frame, Duration::ZERO)], size, alpha })
}

/// Images d'une animation, réduites et bornées : une longue animation est coupée plutôt que
/// de remplir la mémoire ou d'occuper le fil plus de `time`.
fn animation(frames: image::Frames<'_>, max: u32, time: Duration) -> (Vec<(ColorImage, Duration)>, (u32, u32)) {
    let start = std::time::Instant::now();
    let mut out = Vec::new();
    let mut size = (0, 0);
    let (mut spent, mut work) = (0u64, 0u64);
    for frame in frames {
        // Fichier tronqué : ce qui a été lu se joue quand même.
        let Ok(frame) = frame else { break };
        let (num, den) = frame.delay().numer_denom_ms();
        // Comme les navigateurs : une durée nulle ou infime vaut 100 ms.
        let ms = num as f64 / den.max(1) as f64;
        let delay = Duration::from_secs_f64(if ms < 11.0 { 0.1 } else { ms / 1000.0 });
        let img = DynamicImage::ImageRgba8(frame.into_buffer());
        size = (img.width(), img.height());
        let color = to_color(&img, max.min(ANIMATION_SIDE));
        spent += (color.size[0] * color.size[1]) as u64;
        work += size.0 as u64 * size.1 as u64;
        out.push((color, delay));
        if spent > ANIMATION_BUDGET || work > ANIMATION_WORK || out.len() >= ANIMATION_FRAMES || start.elapsed() > time {
            break;
        }
    }
    (out, size)
}

/// Polices du système, lues une seule fois (texte des SVG).
fn svg_fonts() -> Arc<resvg::usvg::fontdb::Database> {
    static FONTS: OnceLock<Arc<resvg::usvg::fontdb::Database>> = OnceLock::new();
    FONTS
        .get_or_init(|| {
            let mut db = resvg::usvg::fontdb::Database::new();
            db.load_system_fonts();
            db.set_sans_serif_family("Segoe UI");
            db.set_serif_family("Georgia");
            db.set_monospace_family("Consolas");
            Arc::new(db)
        })
        .clone()
}

/// Image liée d'un SVG acceptée : chemin relatif, sans remonter. Ni adresse, ni chemin absolu,
/// ni partage réseau (`\\serveur\…`, que Windows contacterait avec les identifiants de session).
fn svg_href_allowed(href: &str) -> bool {
    use std::path::Component;
    !href.contains(':') && Path::new(href).components().all(|c| matches!(c, Component::Normal(_) | Component::CurDir))
}

/// Ce que les images incorporées ou liées d'un SVG peuvent encore coûter, ensemble. Un dessin
/// peut citer mille fois le même fichier : chaque citation compte.
struct SvgBudget {
    /// Octets lus et décodés.
    bytes: u64,
    images: usize,
}

/// Images au plus dans un SVG : au-delà, elles ne sont plus dessinées.
const SVG_IMAGES: usize = 256;
/// Mémoire que prend un SVG analysé, par octet de texte (ordre de grandeur prudent).
const SVG_WEIGHT: u64 = 16;

impl SvgBudget {
    fn new() -> SvgBudget {
        SvgBudget { bytes: DECODED_MAX, images: SVG_IMAGES }
    }

    fn spend(&mut self, cost: u64) -> bool {
        let rest = self.bytes.checked_sub(cost);
        self.bytes = rest.unwrap_or(self.bytes);
        rest.is_some()
    }

    /// Image de plus dans le dessin ; faux s'il y en a déjà trop.
    fn count(&mut self) -> bool {
        let ok = self.images > 0;
        self.images = self.images.saturating_sub(1);
        ok
    }

    /// Image acceptée si ce qu'elle coûtera tient dans le reste : une image entière, ou un SVG
    /// non compressé (qui ne charge lui-même aucune image).
    fn accept(&mut self, data: &[u8]) -> bool {
        if image::guess_format(data).is_err() {
            return !is_gzip(data) && self.spend((data.len() as u64).saturating_mul(SVG_WEIGHT));
        }
        let decoder = ImageReader::new(Cursor::new(data)).with_guessed_format().ok().and_then(|r| r.into_decoder().ok());
        decoder.is_some_and(|d| self.spend(weight(&d)))
    }

    /// Fichier voisin, lu dans la limite du reste ; la lecture compte même si l'image est
    /// refusée ensuite.
    fn read(&mut self, file: &Path) -> Option<Vec<u8>> {
        if !self.count() {
            return None;
        }
        let bytes = read_file(file, self.bytes).ok()?;
        // Trop gros pour le reste : il a été lu jusque-là, il n'y a plus rien à dépenser.
        self.spend(bytes.as_ref().map_or(self.bytes, |b| b.len() as u64));
        bytes.filter(|b| self.accept(b))
    }
}

/// Un SVG compressé (SVGZ) se déplie sans borne : quelques kilo-octets peuvent en donner des
/// milliards. Il est refusé partout.
fn is_gzip(data: &[u8]) -> bool {
    data.starts_with(&[0x1f, 0x8b])
}

/// SVG rendu net pour la visionneuse. Ses images liées ne sont lues que dans le dossier d'un
/// fichier de cette machine ; jamais d'adresse distante.
fn decode_svg(bytes: &[u8], max: u32, folder: Option<&Path>) -> Result<Decoded, String> {
    use resvg::usvg::{ImageHrefResolver, Options, Transform, Tree};
    if is_gzip(bytes) {
        return Err("SVG compressé : il ne s’ouvre pas ici.".into());
    }
    let (from_data, from_file) = (ImageHrefResolver::default_data_resolver(), ImageHrefResolver::default_data_resolver());
    let budget = Arc::new(Mutex::new(SvgBudget::new()));
    let (left, dir) = (budget.clone(), folder.map(Path::to_path_buf));
    let opt = Options {
        resources_dir: folder.map(Path::to_path_buf),
        font_family: "Segoe UI".into(),
        fontdb: svg_fonts(),
        image_href_resolver: ImageHrefResolver {
            resolve_data: Box::new(move |mime, bytes, opt| {
                let ok = {
                    let mut left = budget.lock();
                    left.count() && left.accept(&bytes)
                };
                if ok { from_data(mime, bytes, opt) } else { None }
            }),
            resolve_string: Box::new(move |href, opt| {
                let file = dir.as_ref().filter(|_| svg_href_allowed(href))?.join(href);
                let bytes = left.lock().read(&file)?;
                // « text/plain » : la nature du fichier se lit dans son contenu.
                from_file("text/plain", Arc::new(bytes), opt)
            }),
        },
        ..Default::default()
    };
    let tree = Tree::from_data(bytes, &opt).map_err(|e| format!("SVG illisible : {e}"))?;
    let (w, h) = (tree.size().width(), tree.size().height());
    // Vectoriel : agrandi jusqu'à rester net une fois zoomé.
    let longest = w.max(h).max(1.0);
    let target = (longest * 2.0).max(1600.0).min(max as f32);
    let k = target / longest;
    let (tw, th) = (((w * k).round() as u32).max(1), ((h * k).round() as u32).max(1));
    let mut pixmap = resvg::tiny_skia::Pixmap::new(tw, th).ok_or("SVG trop grand.")?;
    resvg::render(&tree, Transform::from_scale(tw as f32 / w, th as f32 / h), &mut pixmap.as_mut());
    let pixels: Vec<Color32> = pixmap.data().chunks_exact(4).map(|p| Color32::from_rgba_premultiplied(p[0], p[1], p[2], p[3])).collect();
    let img = ColorImage::new([tw as usize, th as usize], pixels);
    let alpha = has_alpha(&img);
    Ok(Decoded { frames: vec![(img, Duration::ZERO)], size: ((w.round() as u32).max(1), (h.round() as u32).max(1)), alpha })
}

// ---------------------------------------------------------------------------
// Vignettes

/// Côté des vignettes, en pixels.
const THUMB_SIDE: u32 = 720;
/// Vignettes gardées au plus.
const THUMB_MAX: usize = 160;
/// Vidéo du serveur : copiée pour son aperçu jusqu'à cette taille ; au-delà, à l'ouverture.
const POSTER_COPY_MAX: u64 = 64 * 1024 * 1024;

struct Thumb {
    image: ColorImage,
    size: (u32, u32),
    duration: Option<f64>,
}

enum ThumbState {
    Loading,
    Ready { texture: TextureHandle, size: (u32, u32), duration: Option<f64> },
    Failed(String),
}

struct ThumbStore {
    map: HashMap<u64, (ThumbState, u64)>,
    clock: u64,
    tx: Sender<(u64, Result<Thumb, String>)>,
    rx: Receiver<(u64, Result<Thumb, String>)>,
}

impl Default for ThumbStore {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        ThumbStore { map: HashMap::new(), clock: 0, tx, rx }
    }
}

type Job = Box<dyn FnOnce() + Send>;

/// Deux fils pour toutes les vignettes : vingt fichiers remis d'un coup ne lancent pas vingt
/// décodages à la fois.
fn pool() -> &'static Mutex<Sender<Job>> {
    static POOL: OnceLock<Mutex<Sender<Job>>> = OnceLock::new();
    POOL.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<Job>();
        let rx = Arc::new(Mutex::new(rx));
        for i in 0..2 {
            let rx = rx.clone();
            let _ = std::thread::Builder::new().name(format!("hector-vignettes-{i}")).spawn(move || {
                loop {
                    let job = rx.lock().recv();
                    match job {
                        // Un fichier piégé ne doit pas emporter le fil.
                        Ok(job) => drop(std::panic::catch_unwind(std::panic::AssertUnwindSafe(job))),
                        Err(_) => break,
                    }
                }
            });
        }
        Mutex::new(tx)
    })
}

fn make_thumb(item: &Item) -> Result<Thumb, String> {
    match item.kind {
        Kind::Image => {
            let mut d = decode(item, THUMB_SIDE, false)?;
            let (image, _) = d.frames.pop().ok_or("Image vide.")?;
            Ok(Thumb { image, size: d.size, duration: None })
        }
        Kind::Video => {
            let backend = backend().ok_or("Aperçu indisponible.")?;
            if item.path().is_none() && item.size.unwrap_or(0) > POSTER_COPY_MAX {
                return Err("Vidéo trop longue à copier pour un aperçu.".into());
            }
            let p = backend.poster(&item.local_file()?, THUMB_SIDE)?;
            let size = p.size.unwrap_or((p.image.size[0] as u32, p.image.size[1] as u32));
            Ok(Thumb { image: p.image, size, duration: p.duration })
        }
    }
}

fn store(ctx: &egui::Context) -> Arc<Mutex<ThumbStore>> {
    ctx.data_mut(|d| d.get_temp_mut_or_default::<Arc<Mutex<ThumbStore>>>(Id::unique("hector-media-thumbs")).clone())
}

/// Vignette prête à dessiner.
#[derive(Clone)]
pub enum Preview {
    Loading,
    Ready { texture: TextureHandle, size: (u32, u32), duration: Option<f64> },
    Failed(String),
}

/// Vignette d'un média (demandée au premier appel, faite en arrière-plan).
pub fn preview(ctx: &egui::Context, item: &Item) -> Preview {
    let key = item.key();
    let store = store(ctx);
    let mut s = store.lock();
    s.clock += 1;
    let clock = s.clock;
    while let Ok((k, r)) = s.rx.try_recv() {
        let state = match r {
            Ok(t) => ThumbState::Ready { texture: ctx.load_texture(format!("vignette-{k:x}"), t.image, TextureOptions::LINEAR), size: t.size, duration: t.duration },
            Err(e) => ThumbState::Failed(e),
        };
        s.map.insert(k, (state, clock));
    }
    if !s.map.contains_key(&key) {
        s.map.insert(key, (ThumbState::Loading, clock));
        let (tx, item, ctx) = (s.tx.clone(), item.clone(), ctx.clone());
        let job: Job = Box::new(move || {
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| make_thumb(&item))).unwrap_or_else(|_| Err("Aperçu impossible.".into()));
            let _ = tx.send((key, r));
            ctx.request_repaint();
        });
        let _ = pool().lock().send(job);
    }
    // Les moins récentes partent : une longue session ne garde pas toutes ses images.
    if s.map.len() > THUMB_MAX {
        let mut ages: Vec<(u64, u64)> = s.map.iter().filter(|(_, (st, _))| !matches!(st, ThumbState::Loading)).map(|(k, (_, t))| (*t, *k)).collect();
        ages.sort_unstable();
        for (_, k) in ages.into_iter().take(THUMB_MAX / 4) {
            s.map.remove(&k);
        }
    }
    let Some((state, seen)) = s.map.get_mut(&key) else { return Preview::Loading };
    *seen = clock;
    match state {
        ThumbState::Loading => Preview::Loading,
        ThumbState::Ready { texture, size, duration } => Preview::Ready { texture: texture.clone(), size: *size, duration: *duration },
        ThumbState::Failed(e) => Preview::Failed(e.clone()),
    }
}

/// « 1:05 », « 1:02:09 ».
pub fn clock(seconds: f64) -> String {
    let s = if seconds.is_finite() { seconds.max(0.0) as u64 } else { 0 };
    let (h, m, s) = (s / 3600, s / 60 % 60, s % 60);
    if h > 0 { format!("{h}:{m:02}:{s:02}") } else { format!("{m}:{s:02}") }
}

/// Rectangle d'un contenu `size` posé au centre de `area`, proportions gardées.
pub fn contain(area: Rect, size: Vec2) -> Rect {
    if size.x <= 0.0 || size.y <= 0.0 {
        return Rect::from_center_size(area.center(), Vec2::ZERO);
    }
    let k = (area.width() / size.x).min(area.height() / size.y);
    Rect::from_center_size(area.center(), size * k)
}

/// Place d'un média dans sa vignette, et la partie montrée. Un format proche de celui de la
/// vignette la remplit (un cinquième rogné au plus) ; sinon le média est montré entier. Une
/// petite image garde sa taille, sauf une vidéo (`grow`).
fn place(rect: Rect, natural: Vec2, grow: bool) -> (Rect, Rect) {
    let all = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
    let whole = contain(rect, natural);
    if !grow && whole.width() > natural.x {
        return (Rect::from_center_size(rect.center(), natural), all);
    }
    let part = vec2(whole.width() / rect.width(), whole.height() / rect.height());
    if part.x.min(part.y) >= 0.8 {
        // L'axe trop court remplit la vignette ; l'autre déborde d'autant et se rogne.
        return (rect, Rect::from_center_size(all.center(), vec2(part.y, part.x)));
    }
    (whole, all)
}

/// Bouton rond de lecture posé sur une image.
pub(crate) fn play_badge(ui: &Ui, center: egui::Pos2, radius: f32, lit: f32) {
    let r = radius * (1.0 + 0.06 * lit);
    ui.painter().circle_filled(center, r, motion::mix(MEDIA_BADGE, ACCENT, lit));
    let c = motion::mix(ON_COLOR, ON_ACCENT, lit);
    // Triangle un peu à droite du centre : son poids optique est à gauche.
    let k = r * 0.42;
    let o = center + vec2(k * 0.22, 0.0);
    ui.painter().add(egui::Shape::convex_polygon(vec![o + vec2(-k * 0.75, -k), o + vec2(k, 0.0), o + vec2(-k * 0.75, k)], c, Stroke::NONE));
}

/// Vignette cliquable d'un média, de taille fixe `size` : l'image entière sur fond neutre, le
/// bouton de lecture et la durée d'une vidéo. `caption` : nom écrit au bas (grille).
pub fn tile(ui: &mut Ui, id: Id, item: &Item, size: Vec2, caption: bool) -> Response {
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let resp = ui.interact(rect, id, Sense::click());
    let what = if item.kind == Kind::Video { "Lire la vidéo" } else { "Voir l’image" };
    let label = format!("{what} {}", item.name);
    resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, &label));
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    if ui.is_rect_visible(rect) {
        let lit = motion::hover(ui.ctx(), resp.id, resp.hovered() || resp.has_focus());
        let radius = CornerRadius::same(RADIUS_SM);
        let state = preview(ui.ctx(), item);
        ui.painter().rect_filled(rect, radius, BG_ELEV_2);
        let mut duration = None;
        match &state {
            Preview::Loading => {
                let time = ui.input(|i| i.time);
                motion::paint_spinner(ui.painter(), rect.center(), 9.0, *MUTED, time);
                motion::ambient(ui.ctx());
            }
            Preview::Ready { texture, size, duration: d } => {
                duration = *d;
                let natural = vec2(size.0 as f32, size.1 as f32);
                let (at, uv) = place(rect, natural, item.kind == Kind::Video);
                let t = motion::appear(ui.ctx(), resp.id.with("arrivée"), 0.0, 0.3);
                egui::Image::from_texture((texture.id(), at.size()))
                    .uv(uv)
                    .tint(ON_COLOR.gamma_multiply(motion::ease::out_cubic(t)))
                    .corner_radius(if at == rect { radius } else { CornerRadius::ZERO })
                    .paint_at(ui, at);
            }
            Preview::Failed(_) => {
                icons::paint_centered(ui, rect.center() - vec2(0.0, if item.kind == Kind::Video { 0.0 } else { 6.0 }), 26.0, if item.kind == Kind::Video { "film" } else { "image" }, MUTED);
            }
        }
        if item.kind == Kind::Video && !matches!(state, Preview::Loading) {
            play_badge(ui, rect.center(), (rect.height() * 0.15).clamp(16.0, 26.0), lit);
        }
        if let Some(d) = duration.filter(|d| *d > 0.0) {
            let g = ui.fonts_mut(|f| f.layout_no_wrap(clock(d), strong(11.0), *ON_COLOR));
            let pad = vec2(6.0, 2.0);
            let r = Rect::from_min_size(pos2(rect.right() - 6.0 - g.size().x - pad.x * 2.0, rect.top() + 6.0), g.size() + pad * 2.0);
            ui.painter().rect_filled(r, CornerRadius::same(RADIUS_XS), MEDIA_BADGE);
            ui.painter().galley(r.min + pad, g, *ON_COLOR);
        }
        if caption {
            let bar = Rect::from_min_max(pos2(rect.left(), rect.bottom() - 26.0), rect.max);
            let bottom = CornerRadius { nw: 0, ne: 0, sw: RADIUS_SM, se: RADIUS_SM };
            ui.painter().rect_filled(bar, bottom, MEDIA_BADGE);
            let mut job = egui::text::LayoutJob::simple_singleline(item.name.clone(), body(12.0), *ON_COLOR);
            job.wrap = egui::text::TextWrapping::truncate_at_width(rect.width() - 16.0);
            let g = ui.fonts_mut(|f| f.layout_job(job));
            ui.painter().galley(pos2(rect.left() + 8.0, bar.center().y - g.size().y / 2.0), g, *ON_COLOR);
        }
        ui.painter().rect_stroke(rect, radius, Stroke::new(1.0, motion::mix(BORDER, ACCENT_HOVER, lit)), StrokeKind::Inside);
        focus_ring(ui, &resp, RADIUS_SM);
    }
    resp
}

/// Vignettes d'un groupe de médias : une grande pour un seul, une grille sinon. Un clic ouvre
/// la visionneuse sur tout le groupe. `salt` : identifiant stable du groupe ; `named` : écrire
/// aussi le nom sur un média seul (il est toujours écrit dans une grille).
pub fn gallery(ui: &mut Ui, salt: impl Hash + std::fmt::Debug, items: &[Item], named: bool) {
    let base = Id::unique(("hector-media-gallery", salt));
    let avail = ui.available_width();
    let mut clicked = None;
    if let [one] = items {
        if tile(ui, base.with(0usize), one, single_size(avail), named).clicked() {
            clicked = Some(0);
        }
    } else {
        const GAP: f32 = 8.0;
        let per_row = (((avail + GAP) / (200.0 + GAP)).floor() as usize).clamp(1, 4);
        let w = ((avail - GAP * (per_row - 1) as f32) / per_row as f32).min(260.0);
        let size = vec2(w.floor(), (w * 0.66).floor());
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing = Vec2::splat(GAP);
            for (r, row) in items.chunks(per_row).enumerate() {
                ui.horizontal(|ui| {
                    for (c, item) in row.iter().enumerate() {
                        let i = r * per_row + c;
                        if tile(ui, base.with(i), item, size, true).clicked() {
                            clicked = Some(i);
                        }
                    }
                });
            }
        });
    }
    if let Some(i) = clicked {
        crate::viewer::open(ui.ctx(), items.to_vec(), i);
    }
}

/// Taille de la vignette d'un média seul.
pub fn single_size(avail: f32) -> Vec2 {
    let w = avail.clamp(120.0, 440.0).floor();
    vec2(w, (w * 0.58).floor())
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Delay, Frame, Rgba, RgbaImage};

    fn png(w: u32, h: u32, px: [u8; 4]) -> Vec<u8> {
        let mut out = Vec::new();
        RgbaImage::from_pixel(w, h, Rgba(px)).write_to(&mut Cursor::new(&mut out), ImageFormat::Png).unwrap();
        out
    }

    #[test]
    fn kinds_follow_the_extension() {
        for n in ["rendu.png", r"C:\p\Photo.JPG", "a/b/logo.svg", "x.webp", "scan.tiff"] {
            assert_eq!(kind_of(n), Some(Kind::Image), "{n}");
        }
        for n in ["clip.mp4", "démo.WEBM", "x.mov"] {
            assert_eq!(kind_of(n), Some(Kind::Video), "{n}");
        }
        // `.ts` : du TypeScript ; un dossier « .png » sans nom, un fichier sans extension : rien.
        for n in ["main.ts", "rapport.pdf", "LISEZMOI", "dossier.png/notes", "son.mp3"] {
            assert_eq!(kind_of(n), None, "{n}");
        }
        assert!(Item::file("C:\\p\\notes.txt", None).is_none());
        assert!(Item::server(&Api::local(1), "https://exemple.fr/a.png", "a.png", None).is_none(), "jamais d'adresse distante");
    }

    #[test]
    fn a_rewritten_file_gets_a_new_key() {
        let k = |size| Item::file("C:\\p\\a.png", size).unwrap().key();
        assert_eq!(k(Some(10)), k(Some(10)));
        assert_ne!(k(Some(10)), k(Some(11)));
    }

    #[test]
    fn still_images_are_reduced_and_know_their_alpha() {
        let d = decode_bytes(&png(400, 200, [10, 20, 30, 255]), 100, true).unwrap();
        assert_eq!((d.size, d.frames.len(), d.frames[0].0.size, d.alpha), ((400, 200), 1, [100, 50], false));
        assert!(decode_bytes(&png(8, 8, [10, 20, 30, 90]), 100, true).unwrap().alpha);
        assert!(decode_bytes(b"pas une image", 100, true).is_err());
    }

    /// PNG de quelques octets dont l'en-tête annonce cette taille (RGBA), sans aucun pixel.
    fn hollow_png(w: u32, h: u32) -> Vec<u8> {
        let chunk = |kind: &[u8], data: &[u8]| {
            let body = [kind, data].concat();
            let crc = !body.iter().fold(!0u32, |c, b| (0..8).fold(c ^ *b as u32, |c, _| (c >> 1) ^ (0xedb8_8320 & (c & 1).wrapping_neg())));
            [&(data.len() as u32).to_be_bytes()[..], &body, &crc.to_be_bytes()].concat()
        };
        let head = [&w.to_be_bytes()[..], &h.to_be_bytes(), &[8, 6, 0, 0, 0]].concat();
        [&b"\x89PNG\r\n\x1a\n"[..], &chunk(b"IHDR", &head), &chunk(b"IDAT", &[0x78, 0x9c, 3, 0, 0, 0, 0, 1]), &chunk(b"IEND", b"")].concat()
    }

    /// GIF d'une image `frame`, sur une toile `canvas`, sans pixels.
    fn hollow_gif(canvas: u16, frame: u16) -> Vec<u8> {
        let (c, f) = (canvas.to_le_bytes(), frame.to_le_bytes());
        [&b"GIF89a"[..], &c, &c, &[0x80, 0, 0, 0, 0, 0, 255, 255, 255, 0x2c, 0, 0, 0, 0], &f, &f, &[0, 2, 1, 0x2c, 0, 0x3b]].concat()
    }

    /// Système simulé : compte les aperçus demandés, n'en rend aucun.
    struct Spy;
    static SPIED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

    impl Backend for Spy {
        fn open(&self, _: &Path, _: Arc<dyn Fn() + Send + Sync>) -> Result<Box<dyn Player>, String> {
            Err("simulé".into())
        }
        fn poster(&self, _: &Path, _: u32) -> Result<Poster, String> {
            SPIED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            Err("simulé".into())
        }
    }

    #[test]
    fn a_header_cannot_reserve_gigabytes() {
        // 60 000 × 60 000 en RGBA : 14 Go annoncés par moins de cent octets.
        let bomb = hollow_png(60_000, 60_000);
        assert!(bomb.len() < 100);
        let e = decode_bytes(&bomb, 720, true).err().unwrap();
        assert_eq!(e, "Image trop grande pour être ouverte ici (60000 × 60000).");
        // GIF : toile immense, ou toile minuscule et image immense (bornes du décodeur).
        let (canvas, frame) = (hollow_gif(65_535, 65_535), hollow_gif(10, 65_535));
        for gif in [&canvas, &frame] {
            assert!(decode_bytes(gif, 720, true).err().unwrap().starts_with(TOO_BIG));
        }
        // Rien de tout cela n'est confié au système, quelle que soit l'erreur du décodeur (un BMP
        // de plus de 65 535 pixels de côté passe pour abîmé). Un format inconnu, si.
        let mut bmp = b"BM".to_vec();
        for n in [54u32, 0, 54, 40, 70_000, 70_000, 1 | 24 << 16, 0, 0, 0, 0, 0, 0] {
            bmp.extend(n.to_le_bytes());
        }
        let cut = &png(8, 8, [1, 2, 3, 255])[..40];
        install(Box::new(Spy));
        let open = |name: &str, bytes: &[u8]| decode(&Item { name: name.into(), kind: Kind::Image, source: Source::Bytes(Arc::from(bytes)), size: None }, 720, true).err().unwrap();
        for (name, bytes) in [("bombe.png", &bomb), ("toile.gif", &canvas), ("image.gif", &frame)] {
            assert!(open(name, bytes).starts_with(TOO_BIG), "{name}");
        }
        assert_eq!((open("bombe.bmp", &bmp), open("coupee.png", cut)), (UNREADABLE.to_owned(), UNREADABLE.to_owned()));
        assert!(too_big(&bomb) && !too_big(&png(8, 8, [1, 2, 3, 255])) && !too_big(b"autre chose"), "garde des chargeurs d'egui");
        assert_eq!(SPIED.load(std::sync::atomic::Ordering::Relaxed), 0, "jamais donné au système");
        assert!(open("abimee.png", b"pas une image").starts_with("Image illisible"));
        assert_eq!(SPIED.load(std::sync::atomic::Ordering::Relaxed), 1);
        // La borne laisse passer les grandes images réelles (11 585 × 11 585 pixels).
        let head = |w, h| check_size(&ImageReader::with_format(Cursor::new(hollow_png(w, h)), ImageFormat::Png).into_decoder().unwrap());
        assert!(head(11_585, 11_585).is_ok() && head(11_586, 11_586).is_err());

        // La même, incorporée à un SVG : ignorée, le reste du dessin est rendu.
        use base64::Engine;
        let embed = |b: &[u8]| {
            let data = base64::engine::general_purpose::STANDARD.encode(b);
            let svg = format!(r##"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"><rect width="10" height="10" fill="#0000ff"/><image href="data:image/png;base64,{data}" width="10" height="10"/></svg>"##);
            let d = decode_svg(svg.as_bytes(), 1600, None).unwrap();
            d.frames[0].0.pixels[800 * 1600 + 800]
        };
        assert_eq!(embed(&bomb), Color32::from_rgb(0, 0, 255));
        assert_eq!(embed(&[0x1f, 0x8b, 8, 0]), Color32::from_rgb(0, 0, 255), "SVGZ incorporé ignoré");
        assert!(decode_svg(&[0x1f, 0x8b, 8, 0], 1600, None).err().unwrap().starts_with("SVG compressé"));
        // Le budget est commun à toutes les images d'un dessin.
        let mut budget = SvgBudget::new();
        let half = hollow_png(9000, 9000);
        assert_eq!([(); 3].map(|()| budget.accept(&half)), [true, false, false]);
        assert_eq!(embed(&png(4, 4, [255, 0, 0, 255])), Color32::from_rgb(255, 0, 0), "image ordinaire gardée");
    }

    #[test]
    fn a_drawing_pays_for_every_image_it_cites() {
        let dir = std::env::temp_dir().join(format!("hector-svg-budget-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = |name: &str, bytes: &[u8]| {
            std::fs::write(dir.join(name), bytes).unwrap();
            dir.join(name)
        };
        // Un SVG voisin compte à chaque citation, lecture et analyse comprises.
        let inner = file("petit.svg", br##"<svg xmlns="http://www.w3.org/2000/svg" width="1" height="1"/>"##);
        let len = std::fs::metadata(&inner).unwrap().len();
        let mut b = SvgBudget::new();
        assert!(b.read(&inner).is_some() && b.read(&inner).is_some());
        assert_eq!(b.bytes, DECODED_MAX - 2 * len * (1 + SVG_WEIGHT));
        // Presque épuisé : le fichier n'est plus lu au-delà du reste, et rien ne passe ensuite.
        b.bytes = len - 1;
        assert!(b.read(&inner).is_none());
        assert_eq!(b.bytes, 0);
        // Un fichier refusé a coûté sa lecture ; un fichier absent compte dans le nombre.
        let mut b = SvgBudget::new();
        let gz = file("comprime.svg", &[0x1f, 0x8b, 8, 0]);
        assert!(b.read(&gz).is_none() && b.read(&dir.join("absent.png")).is_none());
        assert_eq!((b.bytes, b.images), (DECODED_MAX - 4, SVG_IMAGES - 2));

        // Mille citations d'un carré vert : les premières se dessinent, le reste est ignoré.
        file("vert.png", &png(4, 4, [0, 255, 0, 255]));
        let cite: String = (0..1000).map(|i| format!(r#"<image href="vert.png" x="{i}" width="1" height="1"/>"#)).collect();
        let d = decode_svg(format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="1000" height="1">{cite}</svg>"#).as_bytes(), 1000, Some(&dir)).unwrap();
        let drawn = d.frames[0].0.pixels.iter().filter(|p| p.a() > 0).count();
        assert_eq!((d.frames[0].0.size, drawn), ([1000, 1], SVG_IMAGES));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn reading_stops_at_the_limit_whatever_the_source() {
        use std::io::{Read, Write};
        let path = std::env::temp_dir().join(format!("hector-lecture-{}.png", std::process::id()));
        std::fs::write(&path, [7u8; 100]).unwrap();
        let file = |size| Item { name: "a.png".into(), kind: Kind::Image, source: Source::File(path.clone()), size };
        assert_eq!(file(None).bytes_max(100).unwrap().len(), 100);
        assert!(file(None).bytes_max(99).unwrap_err().starts_with(TOO_BIG), "taille inconnue");
        assert!(file(Some(5)).bytes_max(99).unwrap_err().starts_with(TOO_BIG), "taille annoncée fausse");
        assert!(file(Some(500)).bytes_max(100).unwrap_err().starts_with(TOO_BIG), "refusé sans lire");
        let _ = std::fs::remove_file(&path);
        let bytes = Item::image_bytes("a.png", Arc::from([7u8; 100].as_slice()));
        assert!(bytes.bytes_max(100).is_ok() && bytes.bytes_max(99).is_err());

        // Serveur qui n'annonce pas de taille et n'en finit pas d'écrire.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let api = Api::local(listener.local_addr().unwrap().port());
        let server = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let _ = s.read(&mut [0u8; 1024]);
            let _ = s.write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n");
            let mut sent = 0u64;
            while sent < 200_000_000 && s.write_all(&[7u8; 64 * 1024]).is_ok() {
                sent += 64 * 1024;
            }
            sent
        });
        let item = Item::server(&api, "/api/artifacts/x", "a.png", None).unwrap();
        assert!(item.bytes_max(1_000_000).unwrap_err().contains("trop volumineux"));
        assert!(server.join().unwrap() < 100_000_000, "connexion coupée à la limite");
    }

    #[test]
    fn an_endless_animation_stops() {
        let endless = std::iter::repeat_with(|| Ok(Frame::new(RgbaImage::new(1, 1))));
        let (frames, size) = animation(image::Frames::new(Box::new(endless)), 720, Duration::from_secs(60));
        assert_eq!((frames.len(), size), (ANIMATION_FRAMES, (1, 1)));
        // Images lentes à décoder dont la toile ne dit rien : arrêtées par le temps.
        let slow = std::iter::repeat_with(|| {
            std::thread::sleep(Duration::from_millis(10));
            Ok(Frame::new(RgbaImage::new(1, 1)))
        });
        let (frames, _) = animation(image::Frames::new(Box::new(slow)), 720, Duration::from_millis(100));
        assert!((1..=11).contains(&frames.len()), "{}", frames.len());
    }

    #[test]
    fn animated_gifs_keep_their_frames_and_delays() {
        let mut out = Vec::new();
        {
            let mut enc = image::codecs::gif::GifEncoder::new(&mut out);
            for (i, ms) in [(0u8, 200u32), (120, 0), (240, 50)] {
                let img = RgbaImage::from_pixel(20, 10, Rgba([i, 0, 0, 255]));
                enc.encode_frame(Frame::from_parts(img, 0, 0, Delay::from_numer_denom_ms(ms, 1))).unwrap();
            }
        }
        let d = decode_bytes(&out, 1000, true).unwrap();
        assert_eq!(d.size, (20, 10));
        assert_eq!(d.frames.iter().map(|f| f.1.as_millis()).collect::<Vec<_>>(), [200, 100, 50], "durée nulle : 100 ms");
        assert_eq!(decode_bytes(&out, 1000, false).unwrap().frames.len(), 1, "vignette : première image");
    }

    #[test]
    fn svg_is_drawn_sharp_and_never_reads_outside() {
        let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="50"><rect width="50" height="50" fill="#ff0000"/><image href="C:\\Windows\\Web\\x.png" width="9" height="9"/></svg>"##;
        let d = decode_svg(svg, 4096, None).unwrap();
        assert_eq!((d.size, d.frames[0].0.size), ((100, 50), [1600, 800]));
        assert!(d.alpha, "moitié droite vide");
        let img = &d.frames[0].0;
        assert_eq!(img.pixels[400 * 1600 + 200], Color32::from_rgb(255, 0, 0));
        assert_eq!(img.pixels[400 * 1600 + 1500].a(), 0);
        assert!(decode_svg(b"<svg", 100, None).is_err());

        // Image liée : seulement à côté du fichier.
        for no in ["https://exemple.fr/a.png", "file:///C:/a.png", "C:\\a.png", "\\\\serveur\\partage\\a.png", "//serveur/a.png", "../a.png", "/a.png"] {
            assert!(!svg_href_allowed(no), "{no}");
        }
        let dir = std::env::temp_dir().join(format!("hector-svg-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("vert.png"), png(4, 4, [0, 255, 0, 255])).unwrap();
        let linked = br##"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"><image href="vert.png" width="10" height="10"/></svg>"##;
        let center = |folder| {
            let d = decode_svg(linked, 1600, folder).unwrap();
            d.frames[0].0.pixels[800 * 1600 + 800]
        };
        assert_eq!(center(Some(dir.as_path())), Color32::from_rgb(0, 255, 0));
        assert_eq!(center(None).a(), 0);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn clocks_and_containment() {
        assert_eq!((clock(0.0), clock(65.9), clock(3729.0), clock(f64::NAN)), ("0:00".into(), "1:05".into(), "1:02:09".into(), "0:00".into()));
        let area = Rect::from_min_size(pos2(10.0, 10.0), vec2(200.0, 100.0));
        assert_eq!(contain(area, vec2(100.0, 100.0)), Rect::from_min_size(pos2(60.0, 10.0), vec2(100.0, 100.0)));
        assert_eq!(contain(area, vec2(400.0, 100.0)).size(), vec2(200.0, 50.0));
        assert_eq!(fit(4000, 1000, 1000), (1000, 250));
    }

    #[test]
    fn thumbnails_fill_only_when_little_is_lost() {
        let rect = Rect::from_min_size(pos2(0.0, 0.0), vec2(300.0, 200.0));
        let whole = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
        // 16:9 dans du 3:2 : remplie, un peu rognée à gauche et à droite.
        let (at, uv) = place(rect, vec2(1600.0, 900.0), false);
        assert_eq!(at, rect);
        assert!((uv.width() - 0.84375).abs() < 1e-4 && uv.height() == 1.0, "{uv:?}");
        // Proportions gardées : ce qui est montré a le format de la vignette.
        assert!((uv.width() * 1600.0 / (uv.height() * 900.0) - 1.5).abs() < 1e-3);
        // Portrait : montré entier.
        let (at, uv) = place(rect, vec2(600.0, 1000.0), false);
        assert_eq!((at.size(), uv), (vec2(120.0, 200.0), whole));
        // Petite image à sa taille ; petite vidéo agrandie.
        assert_eq!(place(rect, vec2(30.0, 20.0), false), (Rect::from_center_size(rect.center(), vec2(30.0, 20.0)), whole));
        assert_eq!(place(rect, vec2(30.0, 20.0), true).0, rect);
    }

    #[test]
    fn bytes_become_a_local_file_once() {
        let item = Item { name: "clip.mp4".into(), kind: Kind::Video, source: Source::Bytes(Arc::from(&b"video"[..])), size: None };
        let p = item.local_file().unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"video");
        assert_eq!(p.extension().unwrap(), "mp4");
        assert_eq!(item.local_file().unwrap(), p);
        assert!(Item::file(p.with_file_name("absent.mp4"), None).unwrap().local_file().unwrap_err().contains("n’existe plus"));
        let _ = std::fs::remove_file(p);
    }
}
