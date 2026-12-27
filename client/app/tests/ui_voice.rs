//! Saisie vocale (docs/contrat-voix.md §2), application entière contre le vrai serveur et un
//! faux `/api/speech` (`seeds/speech.js`). Le micro est SIMULÉ : aucun appareil n'est ouvert,
//! aucun son n'est joué. Il compte ses ouvertures : chaque scénario vérifie qu'il est relâché.
//!
//! `HECTOR_CAPTURE=<dossier> cargo test -p hectorllm --test ui_voice`

mod support;

use std::path::PathBuf;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use egui::{Key, Modifiers, Role, Vec2, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use hector_core::speech::{self, Capture, Device, MicError, Microphone, SAMPLE_RATE};
use hector_core::{JsonExt, Request, SettingsTab};
use hectorllm::HectorApp;
use parking_lot::Mutex;
use serde_json::{Value, json};
use support::*;

const SIZE: Vec2 = vec2(1280.0, 820.0);
const NARROW: Vec2 = vec2(720.0, 640.0);
const CHAT: &str = "Votre message";
const CODE: &str = "Message pour Hector";

// ---------------------------------------------------------------------------
// Micro simulé

#[derive(Clone, Debug, PartialEq)]
enum Behavior {
    /// Une voix : des syllabes, plus ou moins fortes.
    Voice,
    /// Ouvert, mais il ne transmet que des zéros.
    Muted,
    Refuses(MicError),
    /// Débranché au bout de tant d'échantillons.
    LostAfter(usize),
    Panics,
    /// Un enregistrement, à la vitesse réelle, puis du silence.
    Plays(std::sync::Arc<Vec<i16>>),
}

struct Mic {
    behavior: Behavior,
    /// Échantillons donnés par milliseconde (16 : la vitesse réelle).
    speed: usize,
    device: Option<String>,
    samples: usize,
}

fn mic() -> &'static Mutex<Mic> {
    static MIC: OnceLock<Mutex<Mic>> = OnceLock::new();
    MIC.get_or_init(|| Mutex::new(Mic { behavior: Behavior::Voice, speed: 48, device: None, samples: 0 }))
}

/// Micros ouverts en ce moment, et ouvertures depuis le début du test.
static OPEN: AtomicUsize = AtomicUsize::new(0);
static OPENED: AtomicUsize = AtomicUsize::new(0);

struct FakeMic;

struct Held;

impl Drop for Held {
    fn drop(&mut self) {
        OPEN.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Une voix de synthèse : syllabes de 180 ms, phrases entrecoupées de silences.
fn voice(i: usize) -> i16 {
    let t = i as f32 / SAMPLE_RATE as f32;
    let syllable = (t * 5.5 * std::f32::consts::PI).sin().abs();
    let phrase = if (t % 2.4) < 1.9 { 0.35 + 0.65 * (t * 1.7).sin().abs() } else { 0.015 };
    ((t * 180.0 * std::f32::consts::TAU).sin() * syllable * phrase * 9000.0) as i16 + 12
}

impl Microphone for FakeMic {
    fn devices(&self) -> Result<Vec<Device>, MicError> {
        if mic().lock().behavior == Behavior::Refuses(MicError::Missing) {
            return Ok(Vec::new());
        }
        Ok(vec![
            Device { id: "interne".into(), name: "Réseau de microphones".into(), default: true },
            Device { id: "casque".into(), name: "Micro du casque (Casque sans fil d’essai au nom très long)".into(), default: false },
        ])
    }

    fn record(&self, device: Option<&str>, capture: &Capture) -> Result<(), MicError> {
        let (behavior, speed) = {
            let mut m = mic().lock();
            m.device = device.map(str::to_owned);
            m.samples = 0;
            (m.behavior.clone(), m.speed)
        };
        if let Behavior::Refuses(e) = behavior {
            return Err(e);
        }
        OPEN.fetch_add(1, Ordering::SeqCst);
        OPENED.fetch_add(1, Ordering::SeqCst);
        let _held = Held;
        capture.opened();
        let (mut n, began) = (0, Instant::now());
        while capture.running() {
            if behavior == Behavior::Panics {
                panic!("incident simulé du micro (attendu)");
            }
            std::thread::sleep(Duration::from_millis(5));
            let chunk: Vec<i16> = match &behavior {
                Behavior::Muted => vec![0; speed * 5],
                Behavior::Plays(sound) => (n..began.elapsed().as_millis() as usize * SAMPLE_RATE / 1000).map(|i| sound.get(i).copied().unwrap_or(0)).collect(),
                _ => (n..n + speed * 5).map(voice).collect(),
            };
            capture.push(&chunk);
            n += chunk.len();
            mic().lock().samples = n;
            if matches!(behavior, Behavior::LostAfter(max) if n >= max) {
                return Err(MicError::Lost);
            }
        }
        Ok(())
    }
}

fn set_mic(behavior: Behavior) {
    speech::install(Box::new(FakeMic));
    let mut m = mic().lock();
    m.behavior = behavior;
    m.speed = 48;
}

fn open_now() -> usize {
    OPEN.load(Ordering::SeqCst)
}

// ---------------------------------------------------------------------------
// Aides

fn exists(h: &Harness<'_, HectorApp>, label: &str) -> bool {
    h.query_all_by_label(label).next().is_some()
}

fn button(h: &Harness<'_, HectorApp>, label: &str) -> bool {
    h.query_all_by_role_and_label(Role::Button, label).next().is_some()
}

fn click(h: &mut Harness<'_, HectorApp>, label: &str) {
    h.query_all_by_role_and_label(Role::Button, label).next().unwrap_or_else(|| panic!("bouton « {label} » introuvable")).click();
    h.step();
}

fn text(h: &Harness<'_, HectorApp>, field: &str) -> String {
    h.get_by_label(field).value().unwrap_or_default()
}

fn write(h: &mut Harness<'_, HectorApp>, field: &str, s: &str) {
    h.get_by_label(field).focus();
    h.step();
    h.step();
    h.get_by_label(field).type_text(s);
    h.step();
    h.step();
}

fn shortcut(h: &mut Harness<'_, HectorApp>) {
    h.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::D);
    h.step();
}

fn fixture(server: &FixtureServer, patch: Value) {
    server.api().post("/fixture/speech", &patch).expect("pilotage du faux serveur");
}

fn seen(server: &FixtureServer) -> Value {
    server.api().get("/fixture/speech").expect("état du faux serveur")
}

/// Laisse parler pendant `ms` millisecondes de vrai temps.
fn talk(h: &mut Harness<'_, HectorApp>, ms: u64) {
    let until = Instant::now() + Duration::from_millis(ms);
    while Instant::now() < until {
        h.step();
        std::thread::sleep(Duration::from_millis(15));
    }
}

fn listening(h: &mut Harness<'_, HectorApp>) {
    settle(h, "écoute en cours", |h| button(h, "Terminer la dictée") && has_text(h, "Dictée en cours") && open_now() == 1);
}

fn released(h: &mut Harness<'_, HectorApp>) {
    settle(h, "micro relâché", |_| open_now() == 0);
}

/// Chat ouvert, reconnaissance installée ou non.
fn chat(tag: &str, ready: bool, size: Vec2) -> (FixtureServer, Harness<'static, HectorApp>) {
    set_mic(Behavior::Voice);
    OPENED.store(0, Ordering::SeqCst);
    let server = FixtureServer::start(tag, "demo+speech");
    if ready {
        fixture(&server, json!({ "ready": true }));
    }
    let mut h = harness(&server, size);
    settle(&mut h, "mode Chat", |h| exists(h, "Nouvelle discussion") && exists(h, CHAT) && button(h, "Dicter"));
    settle(&mut h, "modèle choisi", |h| !h.get_by_role_and_label(Role::Button, "Dicter").accesskit_node().is_disabled());
    // Discussion ouverte : son arrivée est un changement de discussion, qui annule la dictée.
    settle(&mut h, "discussion chargée", |h| has_text(h, "Quelle heure est-il à Tokyo"));
    (server, h)
}

struct Cleanup(PathBuf);

impl Drop for Cleanup {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Session Code ouverte.
fn code(tag: &str, size: Vec2) -> (FixtureServer, Harness<'static, HectorApp>, Cleanup) {
    set_mic(Behavior::Voice);
    OPENED.store(0, Ordering::SeqCst);
    let server = FixtureServer::start(tag, "demo+code+speech");
    fixture(&server, json!({ "ready": true }));
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("ui_voice_{tag}_{}", std::process::id())).join("projet");
    std::fs::create_dir_all(&root).unwrap();
    let cleanup = Cleanup(root.parent().unwrap().to_path_buf());
    let mut h = harness(&server, size);
    settle(&mut h, "mode Chat", |h| exists(h, "Nouvelle discussion"));
    h.get_by_label("Code").click();
    settle(&mut h, "accueil du mode Code", |h| exists(h, "Ouvrir un dossier"));
    h.query_all_by_label("Ouvrir un dossier").next().unwrap().click();
    settle(&mut h, "boîte « Nouvelle session »", |h| button(h, "Créer la session"));
    h.get_by_role_and_label(Role::TextInput, "Dossier").focus();
    h.step();
    h.get_by_role_and_label(Role::TextInput, "Dossier").type_text(&root.display().to_string());
    h.step();
    h.step();
    click(&mut h, "Créer la session");
    settle(&mut h, "session ouverte", |h| !button(h, "Créer la session") && exists(h, CODE) && button(h, "Dicter"));
    (server, h, cleanup)
}

fn inside(h: &Harness<'_, HectorApp>, labels: &[&str], size: Vec2) {
    let mut seen: Vec<(String, egui::Rect)> = Vec::new();
    for l in labels {
        let r = h.query_all_by_role_and_label(Role::Button, l).next().unwrap_or_else(|| panic!("« {l} » absent")).rect();
        assert!(r.left() >= 0.0 && r.right() <= size.x + 0.5 && r.bottom() <= size.y + 0.5, "« {l} » sort de la fenêtre : {r:?}");
        for (other, o) in &seen {
            assert!(!r.shrink(0.5).intersects(*o), "« {l} » {r:?} recouvre « {other} » {o:?}");
        }
        seen.push(((*l).to_owned(), r));
    }
}

// ---------------------------------------------------------------------------
// Chat

/// Première utilisation : choix du modèle, installation suivie, puis première dictée.
#[test]
fn first_use_installs_then_dictates() {
    let _gpu = gpu();
    let (server, mut h) = chat("voice_first", false, SIZE);
    fixture(&server, json!({ "hold": 0.45 }));
    capture(&mut h, "voix-01-repos");

    click(&mut h, "Dicter");
    settle(&mut h, "panneau d'installation", |h| button(h, "Installer (190 Mo)"));
    assert!(has_text(&h, "Tout reste sur votre ordinateur"));
    assert_eq!(OPENED.load(Ordering::SeqCst), 0, "rien n'écoute avant l'installation");
    let light = h.get_by_role_and_label(Role::RadioButton, "Whisper Small · 181,3 Mo · le plus léger");
    assert!(light.accesskit_node().is_selected() == Some(true) || light.accesskit_node().toggled().is_some(), "le plus léger est déjà choisi");
    capture(&mut h, "voix-02-pas-installe");

    // Un autre modèle : la taille annoncée suit.
    h.query_all_by_label_contains("Parakeet v3").next().unwrap().click();
    settle(&mut h, "autre modèle", |h| button(h, "Installer (405,1 Mo)"));
    h.query_all_by_label_contains("Whisper Small").next().unwrap().click();
    settle(&mut h, "retour au plus léger", |h| button(h, "Installer (190 Mo)"));

    click(&mut h, "Installer (190 Mo)");
    settle(&mut h, "téléchargement", |h| has_text(h, "Téléchargement de Whisper Small… 85,5 Mo sur 190 Mo"));
    assert!(button(&h, "Annuler l’installation"));
    capture(&mut h, "voix-03-installation");

    fixture(&server, json!({ "hold": 1 }));
    settle(&mut h, "installé", |h| button(h, "Commencer à dicter"));
    capture(&mut h, "voix-04-pret");
    click(&mut h, "Commencer à dicter");
    listening(&mut h);
    talk(&mut h, 700);
    capture_now(&mut h, "voix-05-ecoute");
    assert!(!button(&h, "Envoyer"), "la barre remplace les boutons");

    fixture(&server, json!({ "delay": 600 }));
    click(&mut h, "Terminer la dictée");
    settle(&mut h, "transcription", |h| has_text(h, "Transcription…"));
    released(&mut h);
    capture_now(&mut h, "voix-06-transcription");
    settle(&mut h, "texte reçu", |h| text(h, CHAT) == "Bonjour, ceci est un essai.");
    assert!(button(&h, "Envoyer") && button(&h, "Dicter"));
    capture(&mut h, "voix-07-texte");

    let s = seen(&server);
    let last = &s["last"];
    assert_eq!((last["rate"].as_u64(), last["channels"].as_u64(), last["bits"].as_u64()), (Some(16_000), Some(1), Some(16)));
    assert!(last["seconds"].as_f64().unwrap() > 1.0 && last["peak"].as_u64().unwrap() > 1000, "{last}");
    assert_eq!(last.str_of("language"), "auto");
    let list = server.api().get("/api/conversations").unwrap();
    assert_eq!(list.as_array().unwrap().len(), 3, "rien n'est envoyé tout seul");
    assert_no_panic(&h);
}

/// Au clavier : au curseur, espace comprise, en une seule étape d'annulation.
#[test]
fn the_shortcut_inserts_at_the_cursor_and_undoes_in_one_step() {
    let _gpu = gpu();
    let (server, mut h) = chat("voice_cursor", true, SIZE);
    fixture(&server, json!({ "text": "très grand" }));
    write(&mut h, CHAT, "Un chat");
    for _ in 0..5 {
        h.key_press(Key::ArrowLeft);
        h.step();
    }
    shortcut(&mut h);
    listening(&mut h);
    talk(&mut h, 200);
    shortcut(&mut h);
    settle(&mut h, "texte au curseur", |h| text(h, CHAT) == "Un très grand chat");
    released(&mut h);
    // Le curseur suit le texte dicté.
    h.get_by_label(CHAT).type_text(" et beau");
    h.step();
    h.step();
    assert_eq!(text(&h, CHAT), "Un très grand et beau chat");
    for _ in 0..2 {
        h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
        h.step();
        h.step();
    }
    assert_eq!(text(&h, CHAT), "Un chat", "la dictée s'annule d'un coup");

    // Entrée pendant l'écoute la termine : elle n'envoie pas un message sans son texte.
    shortcut(&mut h);
    listening(&mut h);
    talk(&mut h, 200);
    h.key_press(Key::Enter);
    h.step();
    settle(&mut h, "terminée par Entrée", |h| text(h, CHAT).contains("très grand"));
    assert_eq!(server.api().get("/api/conversations").unwrap().as_array().unwrap().len(), 3);
    assert_no_panic(&h);
}

/// Une touche tenue se répète (Windows, après une demi-seconde) : elle ne compte qu'une fois.
#[test]
fn a_held_shortcut_starts_one_dictation_only() {
    let _gpu = gpu();
    let (server, mut h) = chat("voice_held", true, SIZE);
    let hold = |h: &mut Harness<'_, HectorApp>| {
        for _ in 0..8 {
            h.key_down_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::D);
            h.step();
            talk(h, 40);
        }
        h.key_up(Key::D);
        h.step();
    };
    hold(&mut h);
    listening(&mut h);
    assert_eq!((OPENED.load(Ordering::SeqCst), seen(&server)["requests"].as_u64()), (1, Some(0)), "la dictée continue");
    talk(&mut h, 200);
    hold(&mut h);
    settle(&mut h, "texte reçu", |h| text(h, CHAT) == "Bonjour, ceci est un essai.");
    talk(&mut h, 200);
    assert_eq!((OPENED.load(Ordering::SeqCst), open_now()), (1, 0), "elle ne reprend pas toute seule");
    assert_no_panic(&h);
}

/// Annuler, changer de discussion ou de mode : le micro est relâché, rien n'est transcrit.
#[test]
fn leaving_or_cancelling_releases_the_microphone() {
    let _gpu = gpu();
    let (server, mut h) = chat("voice_leave", true, SIZE);
    write(&mut h, CHAT, "Brouillon");

    shortcut(&mut h);
    listening(&mut h);
    h.key_press(Key::Escape);
    h.step();
    released(&mut h);
    settle(&mut h, "annulée par Échap", |h| button(h, "Dicter"));
    h.get_by_label(CHAT).type_text(" gardé");
    h.step();
    h.step();
    assert_eq!(text(&h, CHAT), "Brouillon gardé", "la saisie garde le focus et son texte");

    click(&mut h, "Dicter");
    listening(&mut h);
    click(&mut h, "Annuler la dictée");
    released(&mut h);

    click(&mut h, "Dicter");
    listening(&mut h);
    h.get_by_label("Réponse riche en Markdown").click();
    h.step();
    released(&mut h);
    settle(&mut h, "autre discussion, sans dictée", |h| has_text(h, "Plan proposé") && button(h, "Dicter"));

    click(&mut h, "Dicter");
    listening(&mut h);
    h.get_by_label("Code").click();
    released(&mut h);
    h.get_by_label("Chat").click();
    settle(&mut h, "retour au Chat", |h| exists(h, CHAT) && button(h, "Dicter"));

    assert_eq!(seen(&server)["requests"], 0, "rien n'est transcrit");
    assert_eq!(OPENED.load(Ordering::SeqCst), 4);
    assert_eq!(text(&h, CHAT), "Brouillon gardé");
    assert_no_panic(&h);
}

/// Pendant la transcription : l'annuler arrête le moteur ; changer de discussion ne la perd pas.
/// Le texte s'écrit pendant qu'on parle, se corrige, puis la fin le remplace : une seule étape
/// d'annulation. Échap rend la saisie d'avant.
#[test]
fn the_text_appears_while_speaking() {
    let _gpu = gpu();
    let (server, mut h) = chat("voice_live", true, SIZE);
    write(&mut h, CHAT, "Voici : fin");
    for _ in 0..4 {
        h.key_press(Key::ArrowLeft);
        h.step();
    }
    fixture(&server, json!({ "text": "Un très grand chat qui dort.", "live": [{ "text": "Un très" }, { "min": 2.0, "text": "Un très grand chat qui…" }] }));
    shortcut(&mut h);
    settle(&mut h, "premier aperçu", |h| text(h, CHAT) == "Voici : Un très fin");
    assert!(open_now() == 1 && button(&h, "Terminer la dictée") && !button(&h, "Envoyer"), "l'écoute continue");
    settle(&mut h, "aperçu suivant", |h| text(h, CHAT) == "Voici : Un très grand chat qui fin");
    capture_now(&mut h, "voix-30-en-direct");
    h.key_press(Key::Enter);
    h.step();
    settle(&mut h, "texte final", |h| text(h, CHAT) == "Voici : Un très grand chat qui dort. fin");
    released(&mut h);
    settle(&mut h, "au repos", |h| button(h, "Dicter"));
    let s = seen(&server);
    assert!(s["previews"].as_u64().unwrap() >= 2 && s["warmed"] == 1 && s["last"]["live"] == "final", "{s}");
    h.get_by_label(CHAT).type_text(" Vraiment.");
    h.step();
    h.step();
    assert_eq!(text(&h, CHAT), "Voici : Un très grand chat qui dort. Vraiment. fin");
    for _ in 0..2 {
        h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
        h.step();
        h.step();
    }
    assert_eq!(text(&h, CHAT), "Voici : fin", "les aperçus ne sont pas des étapes d'annulation");

    fixture(&server, json!({ "live": [{ "text": "À oublier" }] }));
    shortcut(&mut h);
    settle(&mut h, "aperçu", |h| text(h, CHAT).contains("À oublier"));
    h.key_press(Key::Escape);
    h.step();
    released(&mut h);
    settle(&mut h, "saisie rendue", |h| text(h, CHAT) == "Voici : fin" && button(h, "Dicter"));
    assert_eq!(seen(&server)["requests"], 1);
    assert_no_panic(&h);
}

/// Ce que l'utilisateur corrige pendant qu'il parle est à lui : la suite vient après.
#[test]
fn correcting_while_speaking_is_kept() {
    let _gpu = gpu();
    let (server, mut h) = chat("voice_correct", true, SIZE);
    fixture(&server, json!({ "text": "et la suite.", "live": [{ "text": "Un chas" }] }));
    shortcut(&mut h);
    settle(&mut h, "aperçu", |h| text(h, CHAT) == "Un chas");
    fixture(&server, json!({ "live": [{ "text": "et la" }] }));
    // L'aperçu a pu se répéter entre-temps : le texte est le même.
    h.key_press(Key::Backspace);
    settle(&mut h, "la suite, après la correction", |h| text(h, CHAT) == "Un cha et la");
    h.get_by_label(CHAT).type_text("t");
    settle(&mut h, "la frappe reste où l'on corrige", |h| text(h, CHAT) == "Un chat et la");
    click(&mut h, "Terminer la dictée");
    settle(&mut h, "fin", |h| text(h, CHAT) == "Un chat et la suite." && button(h, "Dicter"));
    released(&mut h);
    assert_no_panic(&h);
}

/// Longue dictée : les phrases finies se figent, et la fin ne transcrit que le reste. Si elle
/// échoue, seul ce reste est à transcrire à nouveau.
#[test]
fn a_long_dictation_settles_its_sentences() {
    let _gpu = gpu();
    let (server, mut h) = chat("voice_long", true, SIZE);
    let long = json!([{ "text": "Une phrase" }, { "min": 8.2, "segments": [{ "start": 0.0, "end": 5.0, "text": "Une phrase finie." }, { "start": 5.4, "end": 8.2, "text": "Et la" }] }, { "text": "Et la suite" }]);
    fixture(&server, json!({ "live": long, "text": "Et la suite, entière." }));
    shortcut(&mut h);
    settle(&mut h, "phrase figée", |h| text(h, CHAT) == "Une phrase finie. Et la suite");
    capture_now(&mut h, "voix-31-longue");
    talk(&mut h, 200);
    let total = mic().lock().samples as f64 / f64::from(SAMPLE_RATE as u32);
    shortcut(&mut h);
    settle(&mut h, "fin", |h| text(h, CHAT) == "Une phrase finie. Et la suite, entière.");
    let sent = seen(&server)["last"]["seconds"].as_f64().unwrap();
    assert!(sent < total - 4.5, "{sent} s envoyées sur {total}");
    released(&mut h);

    settle(&mut h, "au repos", |h| button(h, "Dicter"));
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.key_press(Key::Backspace);
    h.step();
    h.step();
    assert_eq!(text(&h, CHAT), "");
    fixture(&server, json!({ "live": long, "fail": "transcribe" }));
    shortcut(&mut h);
    settle(&mut h, "phrase figée", |h| text(h, CHAT) == "Une phrase finie. Et la suite");
    shortcut(&mut h);
    settle(&mut h, "échec", |h| button(h, "Transcrire à nouveau"));
    assert_eq!(text(&h, CHAT), "Une phrase finie.", "ce qui est sûr reste");
    fixture(&server, json!({ "fail": null }));
    click(&mut h, "Transcrire à nouveau");
    settle(&mut h, "le reste", |h| text(h, CHAT) == "Une phrase finie. Et la suite, entière.");
    assert_no_panic(&h);
}

#[test]
fn a_transcription_can_be_cancelled_and_survives_a_change_of_conversation() {
    let _gpu = gpu();
    let (server, mut h) = chat("voice_transcribe", true, SIZE);
    fixture(&server, json!({ "delay": 20_000 }));
    shortcut(&mut h);
    listening(&mut h);
    talk(&mut h, 200);
    shortcut(&mut h);
    settle(&mut h, "reçu par le serveur", |_| seen(&server)["requests"] == 1);
    click(&mut h, "Annuler la dictée");
    settle(&mut h, "moteur arrêté", |_| seen(&server)["aborted"] == 1);
    settle(&mut h, "au repos", |h| button(h, "Dicter"));

    fixture(&server, json!({ "delay": 900 }));
    shortcut(&mut h);
    listening(&mut h);
    talk(&mut h, 200);
    shortcut(&mut h);
    settle(&mut h, "deuxième envoi", |_| seen(&server)["requests"] == 2);
    h.get_by_label("Réponse riche en Markdown").click();
    settle(&mut h, "texte gardé", |h| has_text(h, "Plan proposé") && text(h, CHAT) == "Bonjour, ceci est un essai.");
    assert_no_panic(&h);
}

/// Chaque échec se dit en une phrase, avec ce qu'il faut faire.
#[test]
fn failures_say_what_to_do() {
    let _gpu = gpu();
    let (server, mut h) = chat("voice_errors", true, SIZE);

    set_mic(Behavior::Refuses(MicError::Denied));
    click(&mut h, "Dicter");
    settle(&mut h, "accès refusé", |h| has_text(h, "Paramètres › Confidentialité › Microphone") && button(h, "Ouvrir les paramètres de Windows"));
    capture(&mut h, "voix-10-acces-refuse");

    set_mic(Behavior::Refuses(MicError::Missing));
    shortcut(&mut h);
    settle(&mut h, "aucun micro", |h| has_text(h, "Aucun micro trouvé. Branchez-en un"));
    capture(&mut h, "voix-11-aucun-micro");
    // La frappe reprend : le panneau s'efface.
    h.get_by_label(CHAT).type_text("a");
    h.step();
    settle(&mut h, "panneau effacé", |h| !has_text(h, "Aucun micro trouvé"));
    h.key_press(Key::Backspace);
    h.step();
    h.step();
    assert_eq!(text(&h, CHAT), "");

    set_mic(Behavior::Muted);
    shortcut(&mut h);
    listening(&mut h);
    talk(&mut h, 300);
    shortcut(&mut h);
    settle(&mut h, "micro coupé", |h| has_text(h, "Le micro n’a transmis aucun son"));
    assert_eq!(seen(&server)["requests"], 0, "un silence n'est pas envoyé");

    // Débranché en route : ce qu'il a entendu est transcrit.
    set_mic(Behavior::LostAfter(SAMPLE_RATE));
    shortcut(&mut h);
    settle(&mut h, "débranché", |h| text(h, CHAT) == "Bonjour, ceci est un essai." && has_text(h, "Ce qu’il avait entendu a été gardé"));
    let secs = seen(&server)["last"]["seconds"].as_f64().unwrap();
    assert!((1.0..1.2).contains(&secs), "{secs}");
    capture(&mut h, "voix-12-debranche");

    set_mic(Behavior::Panics);
    shortcut(&mut h);
    settle(&mut h, "panique du fil du micro", |h| has_text(h, "Le micro n’a pas démarré"));
    assert_eq!(open_now(), 0, "relâché même après une panique");

    set_mic(Behavior::Voice);
    fixture(&server, json!({ "fail": "transcribe" }));
    shortcut(&mut h);
    listening(&mut h);
    talk(&mut h, 200);
    shortcut(&mut h);
    settle(&mut h, "moteur arrêté", |h| has_text(h, "Le moteur de reconnaissance vocale s’est arrêté"));
    capture(&mut h, "voix-13-erreur-moteur");

    // Rien à redire : l'enregistrement est gardé, même si le panneau se ferme.
    let sent = seen(&server)["last"]["seconds"].clone();
    h.get_by_label(CHAT).type_text(" ");
    h.step();
    settle(&mut h, "panneau fermé", |h| !button(h, "Transcrire à nouveau"));
    shortcut(&mut h);
    settle(&mut h, "dictée gardée", |h| has_text(h, "Votre dernière dictée n’a pas encore été transcrite"));
    fixture(&server, json!({ "fail": null, "text": "Encore." }));
    click(&mut h, "Transcrire à nouveau");
    settle(&mut h, "transcrite au second essai", |h| text(h, CHAT) == "Bonjour, ceci est un essai. Encore.");
    assert_eq!(seen(&server)["last"]["seconds"], sent, "le même enregistrement");

    // Et on peut la jeter.
    fixture(&server, json!({ "fail": "transcribe" }));
    shortcut(&mut h);
    listening(&mut h);
    talk(&mut h, 200);
    shortcut(&mut h);
    settle(&mut h, "second échec", |h| button(h, "Jeter la dictée"));
    click(&mut h, "Jeter la dictée");
    settle(&mut h, "jetée", |h| !button(h, "Jeter la dictée"));

    fixture(&server, json!({ "fail": null, "text": "" }));
    shortcut(&mut h);
    listening(&mut h);
    talk(&mut h, 200);
    shortcut(&mut h);
    settle(&mut h, "aucune parole", |h| has_text(h, "Aucune parole reconnue"));
    click(&mut h, "Réglages de la voix");
    settle(&mut h, "réglages ouverts", |h| h.query_all_by_role_and_label(Role::Tab, "Voix").next().is_some() && has_text(h, "Micro à utiliser"));
    assert_eq!(text(&h, CHAT), "Bonjour, ceci est un essai. Encore.");
    released(&mut h);
    assert_no_panic(&h);
}

/// Dix minutes : la dictée s'arrête d'elle-même et se transcrit.
#[test]
fn a_dictation_stops_by_itself_after_ten_minutes() {
    let _gpu = gpu();
    let (server, mut h) = chat("voice_max", true, SIZE);
    // 5 s de son par tour : dix minutes en 120 tours (une pause de 5 ms peut en durer 16).
    mic().lock().speed = SAMPLE_RATE;
    shortcut(&mut h);
    settle(&mut h, "texte reçu", |h| text(h, CHAT) == "Bonjour, ceci est un essai.");
    assert_eq!(seen(&server)["last"]["seconds"], 600.0);
    released(&mut h);
    assert_no_panic(&h);
}

/// Fenêtre plus dessinée (réduite, cachée) : le micro se ferme seul, la dictée n'est pas perdue.
#[test]
fn a_window_that_stops_drawing_closes_the_microphone() {
    let _gpu = gpu();
    let (server, mut h) = chat("voice_unseen", true, SIZE);
    shortcut(&mut h);
    listening(&mut h);
    let limit = Instant::now() + speech::UNSEEN + Duration::from_secs(3);
    while open_now() > 0 {
        assert!(Instant::now() < limit, "le micro reste ouvert sans fenêtre");
        std::thread::sleep(Duration::from_millis(30));
    }
    assert_eq!(seen(&server)["requests"], 0);
    settle(&mut h, "transcrit au retour", |h| text(h, CHAT) == "Bonjour, ceci est un essai.");
    assert_no_panic(&h);
}

/// Installation impossible, annulée, ou ordinateur non pris en charge.
#[test]
fn an_installation_can_fail_or_be_cancelled() {
    let _gpu = gpu();
    let (server, mut h) = chat("voice_install", false, SIZE);
    fixture(&server, json!({ "fail": "install" }));
    click(&mut h, "Dicter");
    settle(&mut h, "panneau", |h| button(h, "Installer (190 Mo)"));
    click(&mut h, "Installer (190 Mo)");
    settle(&mut h, "échec dit", |h| has_text(h, "Téléchargement interrompu") && button(h, "Installer (190 Mo)"));
    capture(&mut h, "voix-14-installation-echouee");

    fixture(&server, json!({ "fail": null, "hold": 0.3 }));
    click(&mut h, "Installer (190 Mo)");
    settle(&mut h, "en cours", |h| button(h, "Annuler l’installation"));
    // Panneau fermé : l'installation continue, le bouton le dit et le rouvre.
    h.key_press(Key::Escape);
    h.step();
    settle(&mut h, "panneau fermé", |h| !button(h, "Annuler l’installation"));
    click(&mut h, "Dicter");
    settle(&mut h, "panneau rouvert", |h| button(h, "Annuler l’installation"));
    click(&mut h, "Annuler l’installation");
    settle(&mut h, "annulée", |h| button(h, "Installer (190 Mo)"));
    click(&mut h, "Annuler");
    settle(&mut h, "fermé", |h| !button(h, "Installer (190 Mo)"));

    fixture(&server, json!({ "supported": false, "reason": "La reconnaissance vocale demande un Windows 64 bits." }));
    click(&mut h, "Dicter");
    settle(&mut h, "non pris en charge", |h| has_text(h, "demande un Windows 64 bits"));
    assert_eq!(OPENED.load(Ordering::SeqCst), 0);
    assert_no_panic(&h);
}

/// Le vrai routeur du serveur (rien d'installé, rien de téléchargé) : même contrat.
#[test]
fn the_real_server_speaks_the_same_contract() {
    let _gpu = gpu();
    set_mic(Behavior::Voice);
    let server = FixtureServer::start("voice_real", "demo");
    let status = speech::Status::from_json(&server.api().get("/api/speech/status").expect("état"));
    assert!(status.supported && !status.ready && status.download.is_none(), "{status:?}");
    assert!(status.models.len() > 1 && status.models[0].lightest && status.models[0].id == status.model);
    assert!(status.models.iter().all(|m| !m.label.is_empty() && !m.description.is_empty() && m.size > 0));
    let mut h = harness(&server, SIZE);
    settle(&mut h, "mode Chat", |h| button(h, "Dicter"));
    settle(&mut h, "modèle choisi", |h| !h.get_by_role_and_label(Role::Button, "Dicter").accesskit_node().is_disabled());
    settle(&mut h, "discussion chargée", |h| has_text(h, "Quelle heure est-il à Tokyo"));
    click(&mut h, "Dicter");
    settle(&mut h, "panneau d'installation", |h| has_text(h, "le plus léger") && has_text(h, "Installer ("));
    capture(&mut h, "voix-15-vrai-serveur");
    assert_no_panic(&h);
}

/// Le vrai routeur et le vrai découpage du serveur, avec le faux moteur de ses tests : le texte
/// revient, annuler tue le processus, et « pas installé » ramène le panneau d'installation.
#[test]
fn dictates_through_the_real_server() {
    let _gpu = gpu();
    let (server, mut h) = chat("voice_through", true, SIZE);
    let tmp = server.data.join("speech").join("tmp");
    let working = || std::fs::read_dir(&tmp).map_or(0, |d| d.count());
    fixture(&server, json!({ "engine": "fake" }));
    let status = speech::Status::from_json(&server.api().get("/api/speech/status").expect("état"));
    assert!(status.ready && status.engine_installed && status.models.iter().all(|m| m.installed), "{status:?}");
    shortcut(&mut h);
    listening(&mut h);
    talk(&mut h, 500);
    shortcut(&mut h);
    // (un aperçu donne déjà ce texte : la fin est le retour du bouton)
    settle(&mut h, "texte du vrai serveur", |h| button(h, "Dicter") && text(h, CHAT) == "Bonjour, ceci est un essai. L’été, il fait très chaud !");
    assert_eq!((seen(&server)["requests"].as_u64(), working()), (Some(0), 0), "le faux routeur n'a rien vu, rien ne reste sur le disque");

    fixture(&server, json!({ "engine": "fake", "delay": 30_000 }));
    shortcut(&mut h);
    listening(&mut h);
    talk(&mut h, 500);
    shortcut(&mut h);
    settle(&mut h, "moteur au travail", |_| working() > 0);
    click(&mut h, "Annuler la dictée");
    settle(&mut h, "moteur tué, voix effacée", |_| working() == 0);

    fixture(&server, json!({ "engine": "none" }));
    shortcut(&mut h);
    listening(&mut h);
    talk(&mut h, 500);
    shortcut(&mut h);
    settle(&mut h, "panneau d'installation", |h| has_text(h, "Installer ("));
    assert_eq!(text(&h, CHAT), "Bonjour, ceci est un essai. L’été, il fait très chaud !");
    released(&mut h);
    assert_no_panic(&h);
}

// ---------------------------------------------------------------------------
// Hector Code

#[test]
fn dictates_in_hector_code() {
    let _gpu = gpu();
    let (server, mut h, _cleanup) = code("voice_code", SIZE);
    fixture(&server, json!({ "text": "Corrige le test.", "delay": 500 }));
    capture(&mut h, "voix-20-code-repos");
    write(&mut h, CODE, "S’il te plaît :");
    click(&mut h, "Dicter");
    listening(&mut h);
    talk(&mut h, 700);
    capture_now(&mut h, "voix-21-code-ecoute");
    assert!(!button(&h, "Envoyer") && !button(&h, "Joindre un fichier"));
    click(&mut h, "Terminer la dictée");
    settle(&mut h, "transcription", |h| has_text(h, "Transcription…"));
    capture_now(&mut h, "voix-22-code-transcription");
    settle(&mut h, "texte reçu", |h| text(h, CODE) == "S’il te plaît : Corrige le test.");
    released(&mut h);

    // Échap annule la dictée sans effacer la saisie ; Échap Échap reste le retour en arrière.
    shortcut(&mut h);
    listening(&mut h);
    h.key_press(Key::Escape);
    h.step();
    released(&mut h);
    settle(&mut h, "au repos", |h| button(h, "Dicter"));
    assert_eq!(text(&h, CODE), "S’il te plaît : Corrige le test.");
    // Entrée envoie de nouveau.
    h.key_press(Key::Enter);
    h.step();
    settle(&mut h, "demande envoyée", |h| text(h, CODE).is_empty());
    assert_no_panic(&h);
}

/// Dans Hector Code aussi, et la fin d'un long texte reste en vue.
#[test]
fn the_text_appears_while_speaking_in_hector_code() {
    let _gpu = gpu();
    let (server, mut h, _cleanup) = code("voice_code_live", SIZE);
    let long = "Regarde le fichier de configuration du serveur et dis-moi pourquoi il refuse de démarrer. ".repeat(14);
    fixture(&server, json!({ "text": "Corrige le test.", "live": [{ "text": "Corrige" }, { "min": 2.0, "text": long.trim() }] }));
    write(&mut h, CODE, "S’il te plaît :");
    shortcut(&mut h);
    settle(&mut h, "premier aperçu", |h| text(h, CODE) == "S’il te plaît : Corrige");
    capture_now(&mut h, "voix-32-code-en-direct");
    settle(&mut h, "long aperçu", |h| text(h, CODE).len() > 1000);
    talk(&mut h, 400);
    capture_now(&mut h, "voix-33-code-long");
    let (field, bar) = (h.get_by_label(CODE).rect(), h.query_all_by_role_and_label(Role::Button, "Terminer la dictée").next().unwrap().rect());
    assert!(field.bottom() < bar.bottom() + 40.0, "la fin du texte est en vue : {field:?}, {bar:?}");
    shortcut(&mut h);
    settle(&mut h, "fin", |h| text(h, CODE) == "S’il te plaît : Corrige le test." && button(h, "Dicter"));
    released(&mut h);

    fixture(&server, json!({ "live": [{ "text": "À oublier" }] }));
    shortcut(&mut h);
    settle(&mut h, "aperçu", |h| text(h, CODE).contains("À oublier"));
    h.key_press(Key::Escape);
    h.step();
    released(&mut h);
    settle(&mut h, "saisie rendue", |h| text(h, CODE) == "S’il te plaît : Corrige le test." && button(h, "Dicter"));
    assert_no_panic(&h);
}

/// Échap annule la dictée et rien d'autre : tenue une demi-seconde, elle se répète, et Hector ne
/// doit pas y voir l'ordre d'interrompre son tour.
#[test]
fn holding_escape_cancels_the_dictation_only() {
    let _gpu = gpu();
    let (server, mut h, _cleanup) = code("voice_escape", SIZE);
    write(&mut h, CODE, "Réponds lentement");
    h.key_press(Key::Enter);
    h.step();
    settle(&mut h, "tour en cours", |h| button(h, "Mettre en file") && has_text(h, "Bien reçu"));
    shortcut(&mut h);
    listening(&mut h);
    for _ in 0..8 {
        h.key_down(Key::Escape);
        h.step();
        talk(&mut h, 30);
    }
    h.key_up(Key::Escape);
    h.step();
    released(&mut h);
    settle(&mut h, "réponse entière", |h| has_text(h, "Ceci est une réponse du modèle de test.") && !button(h, "Mettre en file"));
    // La saisie a gardé le clavier.
    h.get_by_label(CODE).type_text("la suite");
    h.step();
    h.step();
    assert_eq!(text(&h, CODE), "la suite");
    h.key_press(Key::Enter);
    h.step();
    settle(&mut h, "envoyée", |h| text(h, CODE).is_empty());
    assert_no_panic(&h);
    // Le serveur d'abord : son dernier tour tient encore le dossier du projet.
    drop(h);
    drop(server);
}

// ---------------------------------------------------------------------------
// Fenêtre étroite

#[test]
fn narrow_windows_keep_everything_reachable() {
    let _gpu = gpu();
    let (_server, mut h) = chat("voice_narrow", true, NARROW);
    write(&mut h, CHAT, "Une phrase assez longue pour passer à la ligne dans une fenêtre étroite, avec la barre de dictée.");
    inside(&h, &["Joindre des fichiers", "Dicter", "Envoyer"], NARROW);
    capture(&mut h, "voix-30-etroit-repos");
    let before = h.get_by_label(CHAT).rect();
    shortcut(&mut h);
    listening(&mut h);
    talk(&mut h, 500);
    inside(&h, &["Annuler la dictée", "Terminer la dictée"], NARROW);
    assert_eq!(h.get_by_label(CHAT).rect(), before, "la barre prend la place des boutons, la saisie ne bouge pas");
    capture_now(&mut h, "voix-31-etroit-ecoute");
    h.key_press(Key::Escape);
    h.step();
    released(&mut h);
    set_mic(Behavior::Refuses(MicError::Denied));
    shortcut(&mut h);
    settle(&mut h, "accès refusé", |h| button(h, "Ouvrir les paramètres de Windows"));
    inside(&h, &["Ouvrir les paramètres de Windows"], NARROW);
    capture(&mut h, "voix-32-etroit-erreur");
    assert_no_panic(&h);
    drop(h);

    let (server, mut h) = chat("voice_narrow_install", false, NARROW);
    fixture(&server, json!({ "hold": 0.45 }));
    click(&mut h, "Dicter");
    settle(&mut h, "panneau", |h| button(h, "Installer (190 Mo)"));
    inside(&h, &["Installer (190 Mo)", "Annuler"], NARROW);
    let top = h.get_by_role_and_label(Role::RadioButton, "Whisper Small · 181,3 Mo · le plus léger").rect().top();
    assert!(top > 40.0, "le panneau tient au-dessus de la saisie ({top})");
    capture(&mut h, "voix-33-etroit-installation");
    assert_no_panic(&h);
    drop(h);

    let (_server, mut h, _cleanup) = code("voice_narrow_code", NARROW);
    write(&mut h, CODE, "Explique la fonction principale de ce projet.");
    inside(&h, &["Joindre un fichier", "Dicter", "Envoyer"], NARROW);
    capture(&mut h, "voix-34-etroit-code");
    shortcut(&mut h);
    listening(&mut h);
    talk(&mut h, 500);
    inside(&h, &["Annuler la dictée", "Terminer la dictée"], NARROW);
    capture_now(&mut h, "voix-35-etroit-code-ecoute");
    h.key_press(Key::Escape);
    h.step();
    released(&mut h);
    assert_no_panic(&h);
}

// ---------------------------------------------------------------------------
// Réglages

fn pick(h: &mut Harness<'_, HectorApp>, combo: &str, option: &str) {
    let node = h.query_all_by_role(Role::ComboBox).find(|n| {
        let a = n.accesskit_node();
        a.label().unwrap_or_default().contains(combo) || a.value().unwrap_or_default().contains(combo)
    });
    node.unwrap_or_else(|| panic!("liste « {combo} » introuvable")).click();
    h.step();
    h.step();
    settle(h, option, |h| has_text(h, option));
    h.query_all_by_label(option).last().unwrap().click();
    h.step();
    h.step();
}

#[test]
fn the_settings_tab_manages_models_language_and_microphone() {
    let _gpu = gpu();
    let (server, mut h) = chat("voice_settings", true, SIZE);
    h.state_mut().shared_mut().unwrap().request(Request::OpenSettings(SettingsTab::Voice));
    settle(&mut h, "onglet Voix", |h| has_text(h, "Micro à utiliser") && has_text(h, "Utilisé") && has_text(h, "Par défaut (Réseau de microphones)"));
    capture(&mut h, "voix-40-reglages");

    // Langue et micro : appliqués aussitôt.
    pick(&mut h, "Automatique", "Français");
    settle(&mut h, "langue enregistrée", |_| seen(&server)["status"]["language"] == "fr");
    h.get_by_role_and_label(Role::Button, "Essayer le micro").scroll_to_me();
    talk(&mut h, 300);
    pick(&mut h, "Par défaut (", "Micro du casque (Casque sans fil d’essai au nom très long)");
    assert_eq!(h.state().shared().unwrap().prefs.str(speech::DEVICE_PREF), Some("casque"));

    // Essai : niveau, puis ce qui a été compris.
    click(&mut h, "Essayer le micro");
    settle(&mut h, "essai", |h| button(h, "Terminer l’essai") && open_now() == 1);
    talk(&mut h, 600);
    capture_now(&mut h, "voix-41-reglages-essai");
    assert_eq!(mic().lock().device.as_deref(), Some("casque"));
    click(&mut h, "Terminer l’essai");
    settle(&mut h, "compris", |h| has_text(h, "Compris : « Bonjour, ceci est un essai. »"));
    released(&mut h);
    assert_eq!(seen(&server)["last"]["language"], "fr");
    capture(&mut h, "voix-42-reglages-compris");

    // Quitter l'onglet referme le micro de l'essai.
    click(&mut h, "Essayer le micro");
    settle(&mut h, "nouvel essai", |_| open_now() == 1);
    h.get_by_role_and_label(Role::Tab, "Apparence").click();
    h.step();
    released(&mut h);
    h.get_by_role_and_label(Role::Tab, "Voix").click();
    settle(&mut h, "retour", |h| has_text(h, "Micro à utiliser"));

    // Installer un autre modèle, le suivre, puis supprimer l'ancien.
    fixture(&server, json!({ "hold": 0.6 }));
    click(&mut h, "Installer (396,4 Mo)");
    settle(&mut h, "téléchargement", |h| has_text(h, "Téléchargement de Parakeet v3… 237,8 Mo sur 396,4 Mo"));
    capture(&mut h, "voix-43-reglages-installation");
    fixture(&server, json!({ "hold": 1 }));
    settle(&mut h, "installé et choisi", |h| button(h, "Supprimer Parakeet v3") && button(h, "Utiliser"));
    capture(&mut h, "voix-43b-reglages-deux-modeles");
    assert_eq!(seen(&server)["status"]["model"], "parakeet-v3-q4k");
    h.get_by_role_and_label(Role::Button, "Utiliser").scroll_to_me();
    talk(&mut h, 400);
    click(&mut h, "Utiliser");
    settle(&mut h, "l'autre est choisi", |_| seen(&server)["status"]["model"] == "whisper-small-q5");
    settle(&mut h, "au repos", |h| !h.get_by_role_and_label(Role::Button, "Supprimer Parakeet v3").accesskit_node().is_disabled());
    click(&mut h, "Supprimer Parakeet v3");
    settle(&mut h, "confirmation", |h| has_text(h, "Son fichier sera effacé de cet ordinateur"));
    capture(&mut h, "voix-44-reglages-supprimer");
    // (la discussion, dessous, a aussi un bouton « Supprimer »)
    h.query_all_by_role_and_label(Role::Button, "Supprimer").last().unwrap().click();
    h.step();
    settle(&mut h, "supprimé", |h| !button(h, "Supprimer Parakeet v3") && button(h, "Installer (396,4 Mo)"));
    assert_no_panic(&h);
}

/// Le vrai moteur et un enregistrement à soi, joué à la vitesse réelle dans le micro simulé.
/// `HECTOR_VOICE_ENGINE` : copie d'un dossier `<données>/speech` où Parakeet est installé ;
/// `HECTOR_VOICE_WAV` : WAV 16 kHz mono, 16 bits. Lancer avec `--ignored --nocapture`.
#[test]
#[ignore = "demande un moteur installé et un enregistrement"]
fn a_real_recording_appears_while_it_plays() {
    let _gpu = gpu();
    let engine = PathBuf::from(std::env::var("HECTOR_VOICE_ENGINE").expect("HECTOR_VOICE_ENGINE"));
    let wav = std::fs::read(std::env::var("HECTOR_VOICE_WAV").expect("HECTOR_VOICE_WAV")).unwrap();
    let sound: Vec<i16> = wav[44..].chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect();
    let secs = sound.len() as f32 / SAMPLE_RATE as f32;
    set_mic(Behavior::Plays(sound.into()));
    let server = FixtureServer::start("voice_engine", "demo");
    // Des liens vers les fichiers : effacer les données de l'essai n'efface pas la copie.
    let mut dirs = vec![PathBuf::new()];
    while let Some(dir) = dirs.pop() {
        std::fs::create_dir_all(server.data.join("speech").join(&dir)).unwrap();
        for e in std::fs::read_dir(engine.join(&dir)).unwrap().flatten() {
            let to = dir.join(e.file_name());
            if e.path().is_dir() { dirs.push(to) } else { std::fs::hard_link(e.path(), server.data.join("speech").join(to)).unwrap() }
        }
    }
    server.api().patch("/api/speech", &json!({ "model": "parakeet-v3-q4k" })).unwrap();
    let mut h = harness(&server, SIZE);
    settle(&mut h, "mode Chat", |h| exists(h, CHAT) && button(h, "Dicter"));
    settle(&mut h, "modèle choisi", |h| !h.get_by_role_and_label(Role::Button, "Dicter").accesskit_node().is_disabled());
    settle(&mut h, "discussion chargée", |h| has_text(h, "Quelle heure est-il à Tokyo"));
    shortcut(&mut h);
    listening(&mut h);
    let (began, mut shown, mut changes) = (Instant::now(), String::new(), 0);
    let mut follow = |h: &Harness<'_, HectorApp>| {
        let now = text(h, CHAT);
        if now != shown {
            changes += 1;
            eprintln!("{:5.1} s  {now}", began.elapsed().as_secs_f32());
            shown = now;
        }
        changes
    };
    while began.elapsed().as_secs_f32() < secs + 0.3 {
        h.step();
        std::thread::sleep(Duration::from_millis(15));
        follow(&h);
    }
    let live = follow(&h);
    let end = Instant::now();
    shortcut(&mut h);
    settle(&mut h, "fin", |h| button(h, "Dicter"));
    follow(&h);
    eprintln!("{live} aperçus en {secs:.1} s ; fin en {:.2} s", end.elapsed().as_secs_f32());
    assert!(live as f32 >= secs / 4.0, "le texte avance pendant la parole");
    assert!(!text(&h, CHAT).is_empty());
    released(&mut h);
    assert_no_panic(&h);
}

/// Micros de cette machine : la liste seulement, aucun n'est ouvert.
#[cfg(windows)]
#[test]
fn lists_the_real_devices_without_opening_them() {
    let list = hectorllm::platform::WinMicrophone.devices().expect("liste des micros");
    assert!(list.iter().all(|d| !d.id.is_empty() && !d.name.trim().is_empty()));
    assert!(list.iter().filter(|d| d.default).count() <= 1);
    assert!(list.is_empty() || list.iter().any(|d| d.default), "un micro branché, donc un micro par défaut");
    eprintln!("{} micro(s) actif(s)", list.len());
}
