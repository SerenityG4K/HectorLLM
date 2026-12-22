//! Lecteur vidéo de la visionneuse (`platform::WinMedia`, Media Foundation) sur une vraie
//! vidéo : trois secondes en 320 × 180, rouge puis bleue à 1,5 s, avec du son (toujours
//! coupé ici). Vérifie les images reçues, pas seulement l'état.
#![cfg(windows)]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use egui::ColorImage;
use hector_core::media::{Backend, Command, Player};
use hectorllm::platform::WinMedia;

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/media/deux-couleurs.mp4")
}

/// Dossier jetable d'un test.
fn scratch(tag: &str) -> PathBuf {
    let d = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("video_{tag}_{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn until<T>(what: &str, mut f: impl FnMut() -> Option<T>) -> T {
    let end = Instant::now() + Duration::from_secs(15);
    loop {
        if let Some(v) = f() {
            return v;
        }
        assert!(Instant::now() < end, "délai dépassé : {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Couleur du centre d'une image : « rouge », « bleu » ou autre.
fn hue(img: &ColorImage) -> &'static str {
    let [w, h] = img.size;
    let p = img.pixels[h / 2 * w + w / 2];
    match (p.r(), p.b()) {
        (r, b) if r > 150 && b < 90 => "rouge",
        (r, b) if b > 150 && r < 90 => "bleu",
        _ => "autre",
    }
}

fn open(path: &Path, wakes: &Arc<AtomicUsize>) -> Box<dyn Player> {
    let w = wakes.clone();
    let p = WinMedia.open(path, Arc::new(move || {
        w.fetch_add(1, Ordering::Relaxed);
    })).unwrap();
    p.command(Command::Muted(true));
    p
}

#[test]
fn a_video_plays_pauses_seeks_and_ends() {
    let dir = scratch("lecture");
    // Un nom que lirait mal une adresse : le fichier passe par un flux d'octets.
    let path = dir.join("démo #1 à 100%.mp4");
    std::fs::copy(fixture(), &path).unwrap();
    let wakes = Arc::new(AtomicUsize::new(0));
    let p = open(&path, &wakes);

    let st = until("vidéo prête", || Some(p.status()).filter(|s| s.ready || s.error.is_some()));
    assert_eq!(st.error, None);
    assert_eq!((st.size, st.has_audio, st.playing), (Some((320, 180)), true, false));
    assert!((st.duration - 3.0).abs() < 0.2, "{}", st.duration);
    let first = until("première image", || p.take_frame());
    assert_eq!((first.size, hue(&first)), ([320, 180], "rouge"));

    // Lecture : la position avance, les images arrivent et réveillent l'interface.
    let before = wakes.load(Ordering::Relaxed);
    p.command(Command::Play);
    until("lecture", || (p.status().position > 0.4).then_some(()));
    assert!(p.status().playing);
    assert!(wakes.load(Ordering::Relaxed) > before + 2, "l'interface est réveillée");
    let blue = until("seconde moitié", || p.take_frame().filter(|f| hue(f) == "bleu"));
    assert_eq!(blue.size, [320, 180]);

    // Pause, puis recherche en pause : l'image suit.
    p.command(Command::Pause);
    until("pause", || (!p.status().playing).then_some(()));
    let _ = p.take_frame();
    p.command(Command::Seek(0.5));
    let red = until("recherche", || p.take_frame().filter(|f| hue(f) == "rouge"));
    assert_eq!(red.size, [320, 180]);
    assert!((p.status().position - 0.5).abs() < 0.2, "{}", p.status().position);

    // Taille à l'écran : réduite par Windows, même en pause ; jamais agrandie.
    p.command(Command::Fit(160, 90));
    assert_eq!(until("image réduite", || p.take_frame().filter(|f| f.size[0] != 320)).size, [160, 90]);
    p.command(Command::Fit(1920, 1080));
    assert_eq!(until("taille réelle", || p.take_frame().filter(|f| f.size[0] != 160)).size, [320, 180]);

    // Fin, puis relecture ; deux fois plus vite.
    p.command(Command::Rate(2.0));
    p.command(Command::Seek(2.4));
    p.command(Command::Play);
    let end = until("fin", || Some(p.status()).filter(|s| s.ended));
    assert!(!end.playing);
    p.command(Command::Seek(0.0));
    p.command(Command::Play);
    until("relecture", || Some(p.status()).filter(|s| s.playing && s.position < 1.0));

    // En boucle, elle ne finit plus.
    p.command(Command::Loop(true));
    p.command(Command::Seek(2.7));
    until("retour au début", || Some(p.status()).filter(|s| s.playing && s.position < 1.0));

    // Fermée : le fichier est libéré.
    drop(p);
    until("fichier libéré", || std::fs::remove_file(&path).ok());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn unreadable_videos_say_why() {
    let dir = scratch("illisible");
    let wakes = Arc::new(AtomicUsize::new(0));
    let fake = dir.join("fausse.mp4");
    std::fs::write(&fake, "ceci n'est pas une vidéo").unwrap();
    let p = open(&fake, &wakes);
    let e = until("erreur", || p.status().error);
    assert!(e.contains("codec") || e.contains("lue"), "{e}");
    let p = open(&dir.join("absente.mp4"), &wakes);
    let e = until("erreur", || p.status().error);
    assert!(e.contains("pas lisible"), "{e}");
    assert!(wakes.load(Ordering::Relaxed) >= 2);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn posters_come_with_duration_and_size() {
    let p = WinMedia.poster(&fixture(), 200).unwrap();
    assert!(p.image.size[0] <= 200 && p.image.size[0] >= 90, "{:?}", p.image.size);
    assert_ne!(hue(&p.image), "autre");
    assert_eq!(p.size, Some((320, 180)));
    assert!(p.duration.is_some_and(|d| (d - 3.0).abs() < 0.2), "{:?}", p.duration);
    assert!(WinMedia.poster(Path::new("C:\\absent\\x.png"), 100).is_err());
}

/// Formats que cette machine sait lire, avec leur cadence : `HECTOR_VIDEO_DIR=<dossier> cargo
/// test -p hectorllm --test video_windows formats -- --ignored --nocapture`. Dépend des codecs
/// installés : un relevé, pas une vérification.
#[test]
#[ignore = "relevé manuel : dépend des codecs de la machine"]
fn formats_of_this_machine() {
    let dir = std::env::var_os("HECTOR_VIDEO_DIR").expect("HECTOR_VIDEO_DIR");
    let mut files: Vec<_> = std::fs::read_dir(dir).unwrap().flatten().map(|e| e.path()).collect();
    files.sort();
    for path in files {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let t = Instant::now();
        let poster = WinMedia.poster(&path, 720);
        let shot = match &poster {
            Ok(p) => format!("aperçu {:?} {:?} s en {} ms", p.image.size, p.duration, t.elapsed().as_millis()),
            Err(e) => format!("aperçu impossible ({e})"),
        };
        let p = open(&path, &Arc::new(AtomicUsize::new(0)));
        let t = Instant::now();
        let st = until("vidéo prête", || Some(p.status()).filter(|s| s.ready || s.error.is_some()));
        if let Some(e) = st.error {
            println!("{name:12} {e} · {shot}");
            continue;
        }
        let ready = t.elapsed().as_millis();
        p.command(Command::Play);
        until("lecture", || (p.status().position > 0.3).then_some(()));
        let (t, mut n) = (Instant::now(), 0);
        while t.elapsed() < Duration::from_millis(1500) {
            n += p.take_frame().is_some() as u32;
            std::thread::sleep(Duration::from_millis(2));
        }
        println!("{name:12} prête en {ready} ms · {:.1} images/s · {:?} · son {} · {shot}", n as f64 / t.elapsed().as_secs_f64(), st.size, st.has_audio);
    }
}
