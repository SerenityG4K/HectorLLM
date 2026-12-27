//! Extraction du son et des images (`HectorLLM.exe --media-extract`) : le vrai exécutable, lancé
//! comme par le serveur (sortie standard dans un tube, sans console), décode de petits
//! fichiers écrits ici. Rien ne s'affiche et aucun son n'est joué.
#![cfg(windows)]

use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::Value;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Dossier jetable d'un test, avec un nom qui piégerait une adresse ou une page de code.
fn folder(tag: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("média #{tag} 100% {}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("out")).unwrap();
    dir
}

/// Lance l'extraction ; rend sa réussite et son JSON.
fn extract(input: &Path, dir: &Path, options: &[&str]) -> (bool, Value) {
    let out = Command::new(env!("CARGO_BIN_EXE_HectorLLM"))
        .arg("--media-extract")
        .arg(input)
        .arg(dir.join("out"))
        .args(options)
        // Un plantage écrirait son journal ici, pas dans les données de l'utilisateur.
        .env("HECTOR_CLIENT_PREFS", dir.join("prefs.json"))
        .stdin(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    assert_eq!(text.lines().count(), 1, "une seule ligne : {text:?} {}", String::from_utf8_lossy(&out.stderr));
    (out.status.success(), serde_json::from_str(&text).unwrap())
}

/// WAV 16 bits : une sinusoïde de `hertz`, sur le canal de droite seulement s'il y en a deux.
fn tone(rate: u32, channels: u16, secs: f64, hertz: f64) -> Vec<u8> {
    let mut data = Vec::new();
    for i in 0..(rate as f64 * secs) as u32 {
        let v = ((i as f64 * hertz * std::f64::consts::TAU / rate as f64).sin() * 12000.0) as i16;
        for c in 0..channels {
            data.extend(if c + 1 == channels { v } else { 0 }.to_le_bytes());
        }
    }
    let block = channels * 2;
    let mut out = b"RIFF".to_vec();
    out.extend((36 + data.len() as u32).to_le_bytes());
    out.extend(b"WAVEfmt ");
    out.extend(16u32.to_le_bytes());
    out.extend(1u16.to_le_bytes());
    out.extend(channels.to_le_bytes());
    out.extend(rate.to_le_bytes());
    out.extend((rate * block as u32).to_le_bytes());
    out.extend(block.to_le_bytes());
    out.extend(16u16.to_le_bytes());
    out.extend(b"data");
    out.extend((data.len() as u32).to_le_bytes());
    out.extend(data);
    out
}

/// Échantillons de l'`audio.wav` rendu, dont l'en-tête doit annoncer 16 kHz, mono, 16 bits.
fn samples(dir: &Path) -> Vec<i16> {
    let b = std::fs::read(dir.join("out/audio.wav")).unwrap();
    let u32_at = |i: usize| u32::from_le_bytes(b[i..i + 4].try_into().unwrap());
    assert_eq!((&b[..4], &b[8..16], &b[36..40]), (&b"RIFF"[..], &b"WAVEfmt "[..], &b"data"[..]));
    assert_eq!((u32_at(4) as usize, u32_at(40) as usize), (b.len() - 8, b.len() - 44));
    assert_eq!((b[20], b[22], u32_at(24), b[34]), (1, 1, 16_000, 16));
    b[44..].as_chunks::<2>().0.iter().map(|c| i16::from_le_bytes(*c)).collect()
}

/// Fréquence d'une sinusoïde, d'après ses passages par zéro.
fn hertz(s: &[i16]) -> f64 {
    let ups = s.windows(2).filter(|w| w[0] < 0 && w[1] >= 0).count();
    ups as f64 * 16_000.0 / s.len() as f64
}

/// AVI sans compression : une couleur par seconde, `colors[i]` à 10 images par seconde.
fn avi(width: u32, height: u32, colors: &[[u8; 3]]) -> Vec<u8> {
    const FPS: u32 = 10;
    let chunk = |id: &[u8], body: &[u8]| [id, &(body.len() as u32).to_le_bytes(), body].concat();
    let list = |id: &[u8], body: &[u8]| chunk(b"LIST", &[id, body].concat());
    let words = |v: &[u32]| v.iter().flat_map(|n| n.to_le_bytes()).collect::<Vec<u8>>();
    let size = width * height * 3;
    let frames = colors.len() as u32 * FPS;
    let avih = words(&[1_000_000 / FPS, size * FPS, 0, 0x10, frames, 0, 1, size, width, height, 0, 0, 0, 0]);
    let mut strh = b"vidsDIB ".to_vec();
    strh.extend(words(&[0, 0, 0, 1, FPS, 0, frames, size, u32::MAX, 0]));
    strh.extend([0, 0, width as u16, height as u16].iter().flat_map(|n| n.to_le_bytes()));
    let mut strf = words(&[40, width, height]);
    strf.extend([1u16, 24].iter().flat_map(|n| n.to_le_bytes()));
    strf.extend(words(&[0, size, 0, 0, 0, 0]));
    let strl = list(b"strl", &[chunk(b"strh", &strh), chunk(b"strf", &strf)].concat());
    let (mut movi, mut index) = (Vec::new(), Vec::new());
    for [r, g, b] in colors {
        for _ in 0..FPS {
            index.extend(b"00db");
            index.extend(words(&[0x10, movi.len() as u32 + 4, size]));
            movi.extend(chunk(b"00db", &[*b, *g, *r].repeat((width * height) as usize)));
        }
    }
    chunk(b"RIFF", &[b"AVI ".to_vec(), list(b"hdrl", &[chunk(b"avih", &avih), strl].concat()), list(b"movi", &movi), chunk(b"idx1", &index)].concat())
}

fn middle(path: &Path) -> [u8; 3] {
    let img = image::open(path).unwrap().to_rgb8();
    img.get_pixel(img.width() / 2, img.height() / 2).0
}

fn close(a: [u8; 3], b: [u8; 3]) -> bool {
    a.iter().zip(b).all(|(x, y)| x.abs_diff(y) < 30)
}

#[test]
fn sound_becomes_16_khz_mono() {
    let dir = folder("son");
    let input = dir.join("voix droite.wav");
    std::fs::write(&input, tone(44_100, 2, 3.0, 440.0)).unwrap();
    let (ok, r) = extract(&input, &dir, &["--frames", "4"]);
    assert!(ok, "{r}");
    assert_eq!((r["hasAudio"].as_bool(), r["hasVideo"].as_bool(), r["frames"].as_array().map(Vec::len)), (Some(true), Some(false), Some(0)));
    assert_eq!((r["durationMs"].as_u64(), r["width"].as_u64()), (Some(3000), Some(0)));
    let s = samples(&dir);
    assert!(s.len().abs_diff(48_000) < 320, "{}", s.len());
    assert!((hertz(&s) - 440.0).abs() < 3.0, "{}", hertz(&s));
    // Un seul canal parlait : on l'entend toujours.
    assert!(s.iter().max().unwrap() > &3000);

    // Extrait : un peu de la fin, et la durée du fichier entier.
    let (ok, r) = extract(&input, &dir, &["--start", "2.5", "--end", "60"]);
    assert!(ok, "{r}");
    assert_eq!(r["durationMs"], 3000);
    assert!(samples(&dir).len().abs_diff(8_000) < 320);

    // Durée seule.
    std::fs::remove_file(dir.join("out/audio.wav")).unwrap();
    let (ok, r) = extract(&input, &dir, &["--no-audio"]);
    assert!(ok && r["durationMs"] == 3000 && r["audioMs"] == 0, "{r}");
    assert!(!dir.join("out/audio.wav").exists());
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Sans index ni durée, Windows devine l'une et l'autre d'après le débit du début : un MP3 à débit
/// variable est lu depuis son début, et sa durée mesurée.
#[test]
fn variable_mp3_is_measured_not_guessed() {
    let dir = folder("débit variable");
    let input = dir.join("note.mp3");
    // Trames muettes : 400 à 320 kbit/s, puis 3600 à 32. Durée devinée : 20 s ; vraie : 104,5 s.
    let frame = |rate: u8, size: usize| [vec![0xff, 0xfb, rate << 4, 0xc4], vec![0; size - 4]].concat();
    std::fs::write(&input, [frame(14, 1044).repeat(400), frame(1, 104).repeat(3600)].concat()).unwrap();
    for (options, audio) in [(&[][..], 104_490), (&["--start", "60", "--end", "90"], 30_000), (&["--no-audio"], 0)] {
        let (ok, r) = extract(&input, &dir, options);
        assert!(ok, "{r}");
        for (key, wanted) in [("durationMs", 104_490u64), ("audioMs", audio)] {
            assert!(r[key].as_u64().unwrap().abs_diff(wanted) < 100, "{options:?} {key} : {r}");
        }
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn pictures_are_taken_at_the_right_moment() {
    let dir = folder("images");
    let input = dir.join("couleurs.avi");
    let (red, green, blue) = ([220, 30, 30], [30, 200, 30], [30, 30, 220]);
    std::fs::write(&input, avi(320, 200, &[red, green, blue])).unwrap();
    let (ok, r) = extract(&input, &dir, &["--frames", "3"]);
    assert!(ok, "{r}");
    assert_eq!((r["hasAudio"].as_bool(), r["hasVideo"].as_bool(), r["durationMs"].as_u64()), (Some(false), Some(true), Some(3000)));
    assert_eq!((r["width"].as_u64(), r["height"].as_u64()), (Some(320), Some(200)));
    let frames = r["frames"].as_array().unwrap();
    let times: Vec<u64> = frames.iter().map(|f| f["timeMs"].as_u64().unwrap()).collect();
    assert_eq!(times, [500, 1500, 2500]);
    for (f, color) in frames.iter().zip([red, green, blue]) {
        let seen = middle(&dir.join("out").join(f["file"].as_str().unwrap()));
        assert!(close(seen, color), "{f} : {seen:?} au lieu de {color:?}");
    }
    assert!(!dir.join("out/audio.wav").exists(), "vidéo sans son");

    // Extrait : la première image est celle de l'instant demandé.
    let (_, r) = extract(&input, &dir, &["--start", "2", "--end", "3", "--frames", "1"]);
    assert_eq!(r["frames"].as_array().map(Vec::len), Some(1), "{r}");
    assert_eq!(r["frames"][0]["timeMs"], 2000);
    assert!(close(middle(&dir.join("out/frame-01.jpg")), blue));

    // Après la fin : rien, sans erreur ; la durée dit pourquoi.
    let (ok, r) = extract(&input, &dir, &["--start", "9", "--frames", "2"]);
    assert!(ok && r["frames"].as_array().is_some_and(Vec::is_empty) && r["durationMs"] == 3000, "{r}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn failures_are_told_in_json() {
    let dir = folder("échecs");
    let junk = dir.join("abîmé.mp4");
    std::fs::write(&junk, (0..40_000u32).map(|i| (i * 7919 >> 3) as u8).collect::<Vec<_>>()).unwrap();
    // Liste de lecture déguisée : jamais suivie.
    let list = dir.join("liste.mp4");
    std::fs::write(&list, "#EXTM3U\n#EXTINF:3,\nvoix.wav\n").unwrap();
    for input in [&junk, &list, &dir.join("absent.mp3")] {
        let (ok, r) = extract(input, &dir, &["--frames", "2"]);
        assert!(!ok, "{r}");
        assert!(r["error"].as_str().is_some_and(|e| e.contains("0x")), "{r}");
    }
    let (ok, r) = extract(&junk, &dir, &["--start", "tôt"]);
    assert!(!ok && r["error"] == "invalid --start: tôt", "{r}");
    std::fs::remove_dir_all(&dir).unwrap();
}
