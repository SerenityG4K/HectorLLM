//! Mentions « @ » d'Hector Code contre le vrai serveur (scénario `demo+code`) :
//!  - un fichier hors du projet, dans un dossier dont le nom contient un blanc (« @" » ouvre
//!    la requête entre guillemets, Tab entre dans le dossier, Entrée choisit le fichier) ;
//!  - une conversation du chat ;
//!  - une fenêtre ouverte, capturée à l'envoi et jointe en image.
//!
//! Le serveur reçoit les mentions et transmet leur contexte au modèle ; le message affiché
//! garde le texte tapé.
//!
//! La fenêtre est un formulaire WinForms ouvert pour l'occasion, hors de l'écran : le test ne
//! touche à aucune application de l'utilisateur.
//!
//! `HECTOR_CAPTURE=<dossier> cargo test -p hectorllm --test ui_mentions`

#![cfg(windows)]

mod support;

use std::os::windows::process::CommandExt as _;
use std::path::PathBuf;
use std::time::{Duration, Instant};

// Sans console : une console visible prendrait le premier plan à l’utilisateur (et le
// formulaire avec elle, PowerShell devenant le processus au premier plan).
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

use egui::Key;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use hector_core::JsonExt;
use hectorllm::HectorApp;
use serde_json::Value;
use support::*;

const SIZE: egui::Vec2 = egui::vec2(1280.0, 820.0);
const COMPOSER: &str = "Message pour Hector";
const WINDOW_TITLE: &str = "hector-mention-test";

const WINDOW_SCRIPT: &str = "Add-Type -AssemblyName System.Windows.Forms; Add-Type -AssemblyName System.Drawing; \
$f = New-Object System.Windows.Forms.Form; $f.Text = 'hector-mention-test'; $f.Width = 640; $f.Height = 360; \
$f.BackColor = [System.Drawing.Color]::LightSkyBlue; $f.StartPosition = 'Manual'; $f.Location = New-Object System.Drawing.Point(-20000, -20000); \
$l = New-Object System.Windows.Forms.Label; $l.Text = 'Fenetre mentionnee'; $l.AutoSize = $true; \
$l.Font = New-Object System.Drawing.Font('Segoe UI', 18); $f.Controls.Add($l); [void]$f.ShowDialog()";

/// Fenêtre de test (fermée à la fin).
struct TestWindow(std::process::Child);

impl TestWindow {
    fn open() -> Self {
        let child = std::process::Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", WINDOW_SCRIPT])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .expect("PowerShell");
        let w = TestWindow(child);
        let deadline = Instant::now() + Duration::from_secs(20);
        while !hector_core::desktop::windows().iter().any(|x| x.title == WINDOW_TITLE) {
            assert!(Instant::now() < deadline, "fenêtre de test introuvable");
            std::thread::sleep(Duration::from_millis(200));
        }
        w
    }
}

impl Drop for TestWindow {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Supprime les dossiers jetables à la fin du test.
struct Cleanup(PathBuf);

impl Drop for Cleanup {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn label_exists(h: &Harness<'_, HectorApp>, label: &str) -> bool {
    h.query_all_by_label(label).next().is_some()
}

fn click(h: &mut Harness<'_, HectorApp>, label: &str) {
    h.query_all_by_label(label).next().unwrap_or_else(|| panic!("« {label} » introuvable")).scroll_to_me();
    for _ in 0..3 {
        h.step();
    }
    h.query_all_by_label(label).next().unwrap().click();
    h.step();
}

fn composer_text(h: &Harness<'_, HectorApp>) -> String {
    h.get_by_label(COMPOSER).value().unwrap_or_default()
}

fn type_in(h: &mut Harness<'_, HectorApp>, text: &str) {
    h.get_by_label(COMPOSER).type_text(text);
    h.step();
}

fn session(server: &FixtureServer, id: &str) -> Value {
    server.api().get(&format!("/api/code/sessions/{id}")).expect("session")
}

fn until_server(h: &mut Harness<'_, HectorApp>, what: &str, ok: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !ok() {
        assert!(Instant::now() < deadline, "délai dépassé : {what}");
        h.step();
        std::thread::sleep(Duration::from_millis(30));
    }
    for _ in 0..6 {
        h.step();
    }
}

#[test]
fn code_mentions_reach_the_model() {
    let _gpu = gpu();
    // Fenêtres du bureau : implémentation Windows, installée comme au démarrage de l'application.
    hector_core::desktop::install(Box::new(hectorllm::platform::WinDesktop));
    let _window = TestWindow::open();

    let base = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("ui_mentions_files_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let _cleanup = Cleanup(base.clone());
    let root = base.join("projet");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("LISEZMOI.md"), "# Projet\n").unwrap();
    let shared = base.join("Dossier partagé");
    std::fs::create_dir_all(&shared).unwrap();
    std::fs::write(shared.join("notes.txt"), "Le mot secret est girafe.\n").unwrap();

    let server = FixtureServer::start("mentions", "demo+code");
    let mut h = harness(&server, SIZE);
    settle(&mut h, "mode Chat", |h| label_exists(h, "Nouvelle discussion"));
    h.get_by_label("Code").click();
    settle(&mut h, "accueil du mode Code", |h| label_exists(h, "Ouvrir un dossier") && has_text(h, "Hector Code"));
    click(&mut h, "Ouvrir un dossier");
    settle(&mut h, "boîte « Nouvelle session »", |h| label_exists(h, "Créer la session") && label_exists(h, "Dossier"));
    h.get_by_role_and_label(egui::Role::TextInput, "Dossier").focus();
    h.step();
    h.get_by_role_and_label(egui::Role::TextInput, "Dossier").type_text(&root.display().to_string());
    h.step();
    h.step();
    click(&mut h, "Créer la session");
    settle(&mut h, "session ouverte", |h| !label_exists(h, "Créer la session") && label_exists(h, COMPOSER) && label_exists(h, "Mode de permission : Normal"));
    let id = server.api().get("/api/code/sessions").unwrap().as_array().unwrap()[0].str_of("id").to_owned();

    // --- Dossier hors du projet : « @" » puis Tab pour y entrer, Entrée sur le fichier --
    h.get_by_label(COMPOSER).focus();
    h.step();
    type_in(&mut h, &format!("Lis @\"{}\\Dossier par", base.display()));
    settle(&mut h, "dossier proposé", |h| label_exists(h, "Mentions") && label_exists(h, "Dossier : Dossier partagé"));
    capture(&mut h, "mentions-01-dossier");
    h.key_press(Key::Tab);
    settle(&mut h, "contenu du dossier", |h| label_exists(h, "Fichier : notes.txt"));
    assert_eq!(composer_text(&h), format!("Lis @\"{}\\", shared.display()), "Tab : on entre dans le dossier");
    capture(&mut h, "mentions-02-contenu-du-dossier");
    h.key_press(Key::Enter);
    let file_token = format!("@\"{}\" ", shared.join("notes.txt").display());
    settle(&mut h, "fichier mentionné", |h| composer_text(h) == format!("Lis {file_token}") && !label_exists(h, "Mentions"));

    // --- Conversation du chat ----------------------------------------------------------
    type_in(&mut h, "et @rapide");
    settle(&mut h, "conversation proposée", |h| label_exists(h, "Conversation : Question rapide"));
    capture(&mut h, "mentions-03-conversation");
    h.key_press(Key::Enter);
    settle(&mut h, "conversation mentionnée", |h| composer_text(h).ends_with("et @conversation:\"Question rapide\" "));

    // --- Fenêtre ouverte ---------------------------------------------------------------
    type_in(&mut h, "puis @mention-test");
    let window_label = format!("Fenêtre : {WINDOW_TITLE}");
    settle(&mut h, "fenêtre proposée", |h| label_exists(h, &window_label));
    capture(&mut h, "mentions-04-fenetre");
    h.key_press(Key::Enter);
    settle(&mut h, "fenêtre mentionnée", |h| composer_text(h).ends_with(&format!("puis @fenêtre:{WINDOW_TITLE} ")));
    let typed = composer_text(&h);

    // --- Envoi : capture de la fenêtre, contexte transmis au modèle ----------------------
    h.key_press(Key::Enter);
    until_server(&mut h, "tour terminé", || {
        let s = session(&server, &id);
        !s.bool_of("busy") && s.arr_of("messages").len() >= 2
    });
    let s = session(&server, &id);
    let first = &s.arr_of("messages")[0];
    let content = first.str_of("content");
    assert_eq!(first.str_of("display").trim(), typed.trim(), "la bulle garde le texte tapé");
    assert!(content.contains("<mentions>"), "{content}");
    assert!(content.contains("notes.txt") && content.contains("girafe"), "fichier hors du projet recopié : {content}");
    assert!(content.contains("<mentioned_conversation title=\"Question rapide\">") && content.contains("Tokyo"), "{content}");
    assert!(content.contains(&format!("<mentioned_window title=\"{WINDOW_TITLE}\" app=\"powershell.exe\">")), "{content}");
    assert!(content.contains("A screenshot of this window is attached"), "{content}");
    let images = first.arr_of("attachments");
    assert_eq!(images.len(), 1, "capture jointe : {images:?}");
    settle(&mut h, "message affiché", |h| has_text(h, "Lis @"));
    capture(&mut h, "mentions-05-envoye");
    assert_no_panic(&h);
}

/// Chat : une conversation et une fenêtre mentionnées ; le message garde le texte tapé, le
/// serveur enregistre les mentions et la capture jointe.
#[test]
fn chat_mentions_reach_the_server() {
    let _gpu = gpu();
    hector_core::desktop::install(Box::new(hectorllm::platform::WinDesktop));
    let _window = TestWindow::open();
    let server = FixtureServer::start("mentions_chat", "demo");
    let mut h = harness(&server, SIZE);
    settle(&mut h, "mode Chat", |h| label_exists(h, "Nouvelle discussion") && label_exists(h, "Votre message"));

    h.get_by_label("Votre message").focus();
    h.step();
    h.get_by_label("Votre message").type_text("Résume @rapide");
    h.step();
    settle(&mut h, "conversation proposée", |h| label_exists(h, "Mentions") && label_exists(h, "Conversation : Question rapide"));
    capture(&mut h, "mentions-chat-01-conversation");
    h.key_press(Key::Enter);
    let value = |h: &Harness<'_, HectorApp>| h.get_by_label("Votre message").value().unwrap_or_default();
    settle(&mut h, "conversation mentionnée", |h| value(h) == "Résume @conversation:\"Question rapide\" " && !label_exists(h, "Mentions"));
    h.get_by_label("Votre message").type_text("et @mention-test");
    h.step();
    let window_label = format!("Fenêtre : {WINDOW_TITLE}");
    settle(&mut h, "fenêtre proposée", |h| label_exists(h, &window_label));
    capture(&mut h, "mentions-chat-02-fenetre");
    h.key_press(Key::Enter);
    settle(&mut h, "fenêtre mentionnée", |h| value(h).ends_with(&format!("et @fenêtre:{WINDOW_TITLE} ")));
    let typed = value(&h);

    h.key_press(Key::Enter);
    // La démo ouvre la conversation épinglée « Question rapide » : le message y part.
    let api = server.api();
    let wanted = typed.trim().to_owned();
    let find = || -> Option<Value> {
        let c = api.get("/api/conversations/c-court").ok()?;
        let msgs = c.arr_of("messages");
        let i = msgs.iter().position(|m| m.str_of("role") == "user" && m.str_of("content") == wanted)?;
        msgs.get(i + 1).is_some_and(|a| a.str_of("role") == "assistant" && !a.bool_of("pending") && !a.str_of("content").is_empty()).then_some(c)
    };
    until_server(&mut h, "message enregistré", || find().is_some());
    let c = find().expect("conversation");
    let user = c.arr_of("messages").iter().find(|m| m.str_of("role") == "user" && m.str_of("content") == wanted).cloned().expect("message de l'utilisateur");
    assert_eq!(user.str_of("content"), typed.trim(), "la bulle garde le texte tapé");
    let kinds: Vec<String> = user.arr_of("mentions").iter().map(|m| m.str_of("kind").to_owned()).collect();
    assert_eq!(kinds, ["conversation", "window"], "{user}");
    let atts = user.arr_of("attachments");
    assert_eq!(atts.len(), 1, "capture jointe : {atts:?}");
    assert_eq!(atts[0].str_of("name"), format!("Fenêtre — {WINDOW_TITLE}.jpg"));
    assert!(atts[0].str_of("dataUrl").starts_with("data:image/jpeg;base64,"));
    settle(&mut h, "message affiché", |h| has_text(h, "Résume @conversation"));
    capture(&mut h, "mentions-chat-03-envoye");
    assert_no_panic(&h);
}
