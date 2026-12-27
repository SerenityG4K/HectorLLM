//! Son et images d'un fichier audio ou vidéo, pour l'outil Read d'Hector Code (contrat
//! `docs/contrat-voix.md` §3). Le serveur lance l'application elle-même, sans fenêtre :
//!
//! `HectorLLM.exe --media-extract <entrée> <dossier> [--start s] [--end s] [--frames n] [--no-audio]`
//!
//! Écrit `audio.wav` (16 kHz, mono, 16 bits) et `frame-NN.jpg` dans le dossier, puis un objet
//! JSON sur la sortie standard. Windows décode (`platform::media_extract`) ; ici, tout ce qui
//! ne demande pas de code natif : arguments, instants des images, écriture des fichiers.
//! Les messages d'erreur sont en anglais : le serveur les donne au modèle.

use std::fs::File;
use std::io::{BufWriter, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use image::RgbImage;
use serde::Serialize;

/// Premier argument qui demande une extraction.
pub const ARG: &str = "--media-extract";
/// Son écrit pour la reconnaissance vocale.
pub const SAMPLE_RATE: u32 = 16_000;
/// Côté long d'une image, en pixels.
pub const FRAME_SIDE: u32 = 1024;
const JPEG_QUALITY: u8 = 80;
/// Images d'un appel, au plus ; écart minimal entre deux images, en secondes.
const MAX_FRAMES: usize = 60;
const MIN_FRAME_GAP: f64 = 0.5;

/// Ce que le serveur demande.
#[derive(Clone, Debug, PartialEq)]
pub struct Request {
    pub input: PathBuf,
    pub dir: PathBuf,
    /// Extrait, en secondes ; sans fin : jusqu'au bout.
    pub start: f64,
    pub end: Option<f64>,
    pub frames: usize,
    pub audio: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Frame {
    pub file: String,
    pub time_ms: u64,
}

/// Résultat, écrit tel quel en JSON.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    /// Durée du fichier entier ; `null` quand rien ne la donne.
    pub duration_ms: Option<u64>,
    pub has_audio: bool,
    pub has_video: bool,
    /// Taille affichée : rotation et pixels rectangulaires compris.
    pub width: u32,
    pub height: u32,
    pub frames: Vec<Frame>,
    /// Durée du son écrit dans `audio.wav`.
    pub audio_ms: u64,
    /// Piste présente mais illisible (codec manquant) : le reste est quand même rendu.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audio_error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub video_error: Option<String>,
}

/// Arguments qui suivent `--media-extract`.
pub fn parse(args: &[String]) -> Result<Request, String> {
    const USAGE: &str = "usage: --media-extract <input> <directory> [--start s] [--end s] [--frames n] [--no-audio]";
    let [input, dir, rest @ ..] = args else { return Err(USAGE.into()) };
    let mut r = Request { input: input.into(), dir: dir.into(), start: 0.0, end: None, frames: 0, audio: true };
    let mut it = rest.iter();
    while let Some(name) = it.next() {
        if name == "--no-audio" {
            r.audio = false;
            continue;
        }
        let value = it.next().ok_or_else(|| format!("{name} needs a value; {USAGE}"))?;
        let number = value.parse::<f64>().ok().filter(|n| n.is_finite() && *n >= 0.0).ok_or_else(|| format!("invalid {name}: {value}"))?;
        match name.as_str() {
            "--start" => r.start = number,
            "--end" => r.end = Some(number),
            "--frames" => r.frames = (number as usize).min(MAX_FRAMES),
            _ => return Err(format!("unknown option {name}; {USAGE}")),
        }
    }
    if r.end.is_some_and(|e| e <= r.start) {
        return Err("--end must be after --start".into());
    }
    Ok(r)
}

/// Point d'entrée du processus d'extraction.
pub fn main(args: &[String]) -> ExitCode {
    let (json, code) = match parse(args).and_then(|r| run(&r)) {
        Ok(report) => (serde_json::to_string(&report), ExitCode::SUCCESS),
        Err(error) => (serde_json::to_string(&serde_json::json!({ "error": error })), ExitCode::FAILURE),
    };
    let mut out = std::io::stdout().lock();
    let sent = writeln!(out, "{}", json.unwrap_or_default()).and_then(|()| out.flush());
    if sent.is_err() { ExitCode::FAILURE } else { code }
}

/// Extrait ce qui est demandé dans `request.dir`, qui doit exister.
pub fn run(request: &Request) -> Result<Report, String> {
    #[cfg(windows)]
    {
        crate::platform::extract_media(request)
    }
    #[cfg(not(windows))]
    {
        let _ = request;
        Err("this build cannot decode audio or video files".into())
    }
}

/// Instants des images d'un extrait, régulièrement répartis. Depuis le début du fichier : au
/// milieu de chaque tranche, la toute première image étant souvent noire ; sinon dès le
/// début de l'extrait, l'instant demandé.
pub fn frame_times(start: f64, end: f64, wanted: usize) -> Vec<f64> {
    if wanted == 0 {
        return Vec::new();
    }
    let span = (end - start).max(0.0);
    let n = wanted.min((span / MIN_FRAME_GAP).ceil().max(1.0) as usize);
    let step = span / n as f64;
    let lead = if start > 0.0 { 0.0 } else { step / 2.0 };
    (0..n).map(|i| start + lead + step * i as f64).collect()
}

/// Fichier WAV écrit au fil du décodage ; les tailles de l'en-tête sont posées à la fin.
pub struct WavWriter {
    out: BufWriter<File>,
    samples: u64,
}

impl WavWriter {
    pub fn create(path: &Path) -> std::io::Result<WavWriter> {
        let mut out = BufWriter::with_capacity(1 << 16, File::create(path)?);
        out.write_all(&wav_header(0))?;
        Ok(WavWriter { out, samples: 0 })
    }

    /// Échantillons écrits.
    pub fn len(&self) -> u64 {
        self.samples
    }

    pub fn is_empty(&self) -> bool {
        self.samples == 0
    }

    /// Échantillons 16 bits petit-boutistes ; un octet isolé à la fin est ignoré.
    pub fn write(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        let whole = &bytes[..bytes.len() / 2 * 2];
        self.samples += whole.len() as u64 / 2;
        self.out.write_all(whole)
    }

    pub fn silence(&mut self, samples: u64) -> std::io::Result<()> {
        let zeros = [0u8; 8192];
        let mut left = samples * 2;
        while left > 0 {
            let n = left.min(zeros.len() as u64) as usize;
            self.out.write_all(&zeros[..n])?;
            left -= n as u64;
        }
        self.samples += samples;
        Ok(())
    }

    pub fn finish(mut self) -> std::io::Result<()> {
        self.out.seek(SeekFrom::Start(0))?;
        self.out.write_all(&wav_header(self.samples * 2))?;
        self.out.flush()
    }
}

fn wav_header(data: u64) -> [u8; 44] {
    let data = data.min(u32::MAX as u64 - 36) as u32;
    let mut h = [0u8; 44];
    h[..4].copy_from_slice(b"RIFF");
    h[4..8].copy_from_slice(&(data + 36).to_le_bytes());
    h[8..16].copy_from_slice(b"WAVEfmt ");
    h[16..20].copy_from_slice(&16u32.to_le_bytes());
    h[20..22].copy_from_slice(&1u16.to_le_bytes());
    h[22..24].copy_from_slice(&1u16.to_le_bytes());
    h[24..28].copy_from_slice(&SAMPLE_RATE.to_le_bytes());
    h[28..32].copy_from_slice(&(SAMPLE_RATE * 2).to_le_bytes());
    h[32..34].copy_from_slice(&2u16.to_le_bytes());
    h[34..36].copy_from_slice(&16u16.to_le_bytes());
    h[36..40].copy_from_slice(b"data");
    h[40..44].copy_from_slice(&data.to_le_bytes());
    h
}

/// Image décodée : 32 bits par pixel, bleu d'abord, une ligne tous les `stride` octets
/// (négatif : lignes de bas en haut). None si les tailles ne vont pas ensemble.
pub fn picture(bytes: &[u8], width: u32, height: u32, stride: i32) -> Option<RgbImage> {
    let (w, h, step) = (width as usize, height as usize, stride.unsigned_abs() as usize);
    if w == 0 || h == 0 || step < w * 4 || bytes.len() < step.checked_mul(h - 1)? + w * 4 {
        return None;
    }
    Some(RgbImage::from_fn(width, height, |x, y| {
        let row = if stride < 0 { h - 1 - y as usize } else { y as usize };
        let p = &bytes[row * step + x as usize * 4..][..3];
        image::Rgb([p[2], p[1], p[0]])
    }))
}

/// Enregistre une image, réduite à [`FRAME_SIDE`] si elle dépasse encore.
pub fn save_frame(img: RgbImage, path: &Path) -> Result<(), String> {
    let (w, h) = hector_core::media::fit(img.width(), img.height(), FRAME_SIDE);
    let img = if (w, h) == img.dimensions() { img } else { image::imageops::resize(&img, w, h, image::imageops::FilterType::Triangle) };
    let write = || -> Result<(), Box<dyn std::error::Error>> {
        let mut out = BufWriter::new(File::create(path)?);
        img.write_with_encoder(image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, JPEG_QUALITY))?;
        Ok(out.flush()?)
    };
    write().map_err(|e| format!("cannot write {}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn reads_its_arguments() {
        let r = parse(&args(&["C:/a b.mp4", "C:/tmp", "--start", "60", "--end", "210.5", "--frames", "8"])).unwrap();
        assert_eq!(r, Request { input: "C:/a b.mp4".into(), dir: "C:/tmp".into(), start: 60.0, end: Some(210.5), frames: 8, audio: true });
        assert!(!parse(&args(&["a", "b", "--no-audio"])).unwrap().audio);
        assert_eq!(parse(&args(&["a", "b", "--frames", "9000"])).unwrap().frames, MAX_FRAMES);
        for bad in [&["a"][..], &["a", "b", "--start"], &["a", "b", "--start", "-1"], &["a", "b", "--end", "nan"], &["a", "b", "--start", "9", "--end", "9"], &["a", "b", "--what", "1"]] {
            assert!(parse(&args(bad)).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn frames_are_spread_and_never_crowded() {
        assert_eq!(frame_times(0.0, 60.0, 4), [7.5, 22.5, 37.5, 52.5]);
        assert_eq!(frame_times(60.0, 90.0, 3), [60.0, 70.0, 80.0]);
        // Deux images par seconde au plus, une au moins.
        assert_eq!(frame_times(0.0, 1.0, 20).len(), 2);
        assert_eq!(frame_times(5.0, 5.0, 20), [5.0]);
        assert!(frame_times(0.0, 60.0, 0).is_empty());
    }

    #[test]
    fn reads_pixels_line_by_line() {
        // Deux pixels côte à côte, rouge puis bleu, avec quatre octets de remplissage.
        let row = [0, 0, 255, 0, 255, 0, 0, 0, 9, 9, 9, 9];
        let (red, blue) = (image::Rgb([255, 0, 0]), image::Rgb([0, 0, 255]));
        let img = picture(&row, 2, 1, 12).unwrap();
        assert_eq!((*img.get_pixel(0, 0), *img.get_pixel(1, 0)), (red, blue));
        // Lignes de bas en haut.
        let two = [[0, 0, 255, 0], [255, 0, 0, 0]].concat();
        assert_eq!(*picture(&two, 1, 2, -4).unwrap().get_pixel(0, 0), blue);
        // Tampon trop court : refusé, jamais lu au-delà.
        assert!(picture(&row, 2, 2, 12).is_none());
        assert!(picture(&row, 2, 1, 4).is_none());
    }
}
