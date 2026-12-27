//! Hector Buddy (`hector_core::buddy`), la créature posée sur la zone de saisie.
//!
//! - seule, sans serveur : ses humeurs et ses gestes (planches agrandies avec
//!   `HECTOR_CAPTURE`), le sommeil qui ne demande plus aucune image, les animations réduites ;
//! - dans l'application, contre le vrai serveur : présente dans le Chat et dans Hector Code,
//!   caressée d'un clic, déplacée, masquée par son menu et remontrée par les réglages.

mod support;

use std::time::Duration;

use egui::accesskit::Role;
use egui::{Id, Rect, Stroke, Theme, pos2, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use hector_core::buddy::{self, Buddy, End, Mood, Scene};
use hector_core::motion::{self, MotionPref};
use hector_core::theme::*;
use hector_core::{Request, SettingsTab};
use hectorllm::HectorApp;
use support::*;

const SIZE: egui::Vec2 = vec2(1280.0, 820.0);

/// Préférences globales au processus : remises en place en fin de test.
struct Restore(egui::Context);

impl Drop for Restore {
    fn drop(&mut self) {
        motion::set_pref(&self.0, MotionPref::System);
        buddy::set_shown(&self.0, true);
    }
}

// ---------------------------------------------------------------------------
// Seule

const CELL: egui::Vec2 = vec2(96.0, 66.0);
const COLUMNS: usize = 5;

/// Planche : une créature par case, chacune sur un bout de carte.
struct Sheet {
    cells: Vec<(Buddy, Mood, End)>,
}

impl Sheet {
    fn new(moods: &[Mood]) -> Self {
        Sheet { cells: moods.iter().map(|m| (Buddy::default(), *m, End::Stopped)).collect() }
    }

    fn card(i: usize) -> Rect {
        let origin = pos2((i % COLUMNS) as f32 * CELL.x, (i / COLUMNS) as f32 * CELL.y);
        Rect::from_min_size(origin + vec2(6.0, 40.0), vec2(CELL.x - 12.0, 22.0))
    }

    fn ui(&mut self, ui: &mut egui::Ui) {
        ui.painter().rect_filled(ui.ctx().content_rect(), 0.0, *BG);
        for (i, (b, mood, end)) in self.cells.iter_mut().enumerate() {
            let card = Self::card(i);
            ui.painter().rect(card, RADIUS, *INPUT_BG, Stroke::new(1.0, BORDER), egui::StrokeKind::Inside);
            b.show(ui, card, Id::unique(("sheet", i)), &Scene { key: Some("s"), mood: *mood, end: *end });
        }
    }
}

fn sheet(moods: &[Mood], theme: Theme, scale: f32, dt: f32) -> Harness<'static, Sheet> {
    // La fenêtre dépasse la planche : sous une certaine hauteur, la créature s'efface.
    let mut h = Harness::builder()
        .allow_missing_glyphs()
        .with_size(vec2(CELL.x * COLUMNS as f32, 540.0))
        .with_pixels_per_point(scale)
        .with_step_dt(dt)
        .with_theme(theme)
        .wgpu()
        .build_ui_state(|ui, s: &mut Sheet| s.ui(ui), Sheet::new(moods));
    hector_core::install(&h.ctx);
    apply_theme(&h.ctx, theme);
    motion::set_pref(&h.ctx, MotionPref::Full);
    h.step();
    h
}

/// Enregistre la planche, réduite aux rangées utiles.
fn save(h: &mut Harness<'_, Sheet>, name: &str) {
    let Some(dir) = std::env::var_os("HECTOR_CAPTURE") else { return };
    std::fs::create_dir_all(&dir).unwrap();
    let mut image = h.render().expect("rendu");
    let rows = h.state().cells.len().div_ceil(COLUMNS) as f32;
    let height = (rows * CELL.y * h.ctx.pixels_per_point()) as u32;
    let width = image.width();
    image::imageops::crop(&mut image, 0, 0, width, height).to_image().save(std::path::PathBuf::from(dir).join(format!("{name}.png"))).unwrap();
}

/// Délai avant la prochaine image demandée.
fn next_image(h: &Harness<'_, Sheet>) -> Duration {
    h.output().viewport_output.values().map(|v| v.repaint_delay).min().unwrap_or(Duration::MAX)
}

#[test]
fn every_mood_has_its_look() {
    let _gpu = gpu();
    let moods = [Mood::Idle, Mood::Thinking, Mood::Working, Mood::Waiting, Mood::Listening, Mood::Off, Mood::Working, Mood::Working, Mood::Idle, Mood::Idle];
    for (theme, tag) in [(Theme::Light, "clair"), (Theme::Dark, "sombre")] {
        let mut h = sheet(&moods, theme, 4.0, 0.05);
        let _restore = Restore(h.ctx.clone());
        for _ in 0..8 {
            h.step();
        }
        // Fin d'un tour réussi, fin d'un tour en échec, caresse.
        h.state_mut().cells[6] = (std::mem::take(&mut h.state_mut().cells[6].0), Mood::Idle, End::Done);
        h.state_mut().cells[7] = (std::mem::take(&mut h.state_mut().cells[7].0), Mood::Idle, End::Failed);
        let pat = Sheet::card(8);
        for pressed in [true, false] {
            let pos = pos2(pat.right() - 40.0, pat.top() - 12.0);
            h.input_mut().events.push(egui::Event::PointerMoved(pos));
            h.input_mut().events.push(egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE });
            h.step();
        }
        for i in 0..24 {
            h.step();
            // (egui redessine de lui-même à l'image qui suit un clic.)
            assert!(i < 2 || next_image(&h) > Duration::ZERO, "une image n'est jamais demandée sans délai : {i}, {:?}", h.ctx.repaint_causes());
            if i % 4 == 0 {
                save(&mut h, &format!("buddy-{tag}-{:02}", i / 4));
            }
        }
    }
}

#[test]
fn it_falls_asleep_and_stops_asking_for_images() {
    let _gpu = gpu();
    let mut h = sheet(&[Mood::Idle], Theme::Light, 4.0, 0.1);
    let _restore = Restore(h.ctx.clone());
    // Au repos : des gestes courts, séparés par des attentes.
    let mut waits = 0;
    for _ in 0..400 {
        h.step();
        waits += (next_image(&h) > Duration::from_millis(200)) as usize;
    }
    assert!(waits > 100, "elle passe l'essentiel de son temps sans rien demander : {waits} images sur 400");
    for _ in 0..200 {
        h.step();
    }
    assert_eq!(next_image(&h), Duration::MAX, "endormie, elle ne demande plus rien");
    save(&mut h, "buddy-endormie");

    // Le pointeur qui s'approche la réveille.
    let card = Sheet::card(0);
    h.input_mut().events.push(egui::Event::PointerMoved(pos2(card.right() - 60.0, card.top() - 20.0)));
    h.step();
    h.step();
    assert!(next_image(&h) < Duration::from_secs(5), "réveillée");
}

#[test]
fn reduced_motion_keeps_it_still() {
    let _gpu = gpu();
    let mut h = sheet(&[Mood::Thinking, Mood::Working, Mood::Waiting, Mood::Idle], Theme::Light, 4.0, 0.05);
    let _restore = Restore(h.ctx.clone());
    motion::set_pref(&h.ctx, MotionPref::Reduced);
    for _ in 0..4 {
        h.step();
    }
    let shapes = |h: &Harness<'_, Sheet>| format!("{:?}", h.output().shapes);
    let first = shapes(&h);
    for _ in 0..60 {
        h.step();
        assert_eq!(shapes(&h), first, "rien ne bouge");
    }
    assert!(next_image(&h) > Duration::from_secs(5), "aucune animation demandée");
    save(&mut h, "buddy-reduite");
}

// ---------------------------------------------------------------------------
// Dans l'application

fn present(h: &Harness<'_, HectorApp>) -> bool {
    h.query_by_label(buddy::LABEL).is_some()
}

fn at(h: &Harness<'_, HectorApp>) -> Rect {
    h.get_by_role_and_label(Role::Image, buddy::LABEL).rect()
}

fn pointer(h: &mut Harness<'_, HectorApp>, pos: egui::Pos2, button: egui::PointerButton, pressed: bool) {
    h.input_mut().events.push(egui::Event::PointerMoved(pos));
    h.input_mut().events.push(egui::Event::PointerButton { pos, button, pressed, modifiers: egui::Modifiers::NONE });
    h.step();
}

#[test]
fn it_lives_on_the_composer_and_can_be_hidden() {
    let _gpu = gpu();
    let server = FixtureServer::start("buddy_chat", "demo");
    let mut h = harness(&server, SIZE);
    let _restore = Restore(h.ctx.clone());
    motion::set_pref(&h.ctx, MotionPref::Full);
    settle(&mut h, "discussion chargée", |h| has_text(h, "Question rapide") && present(h));
    h.run();
    capture(&mut h, "buddy-chat");

    // Posée juste au-dessus de la zone de texte.
    let field = h.get_by_label("Votre message").rect();
    let r = at(&h);
    assert!(r.bottom() <= field.top() && field.top() - r.bottom() < 20.0, "{r:?} au-dessus de {field:?}");

    // La touche Tab ne s'arrête pas sur elle.
    h.get_by_label("Votre message").focus();
    h.step();
    for _ in 0..12 {
        h.key_press(egui::Key::Tab);
        h.step();
        assert!(!h.get_by_label(buddy::LABEL).is_focused(), "c'est un décor");
    }

    // Une caresse, puis un déplacement le long de la carte.
    pointer(&mut h, r.center(), egui::PointerButton::Primary, true);
    pointer(&mut h, r.center(), egui::PointerButton::Primary, false);
    for _ in 0..8 {
        h.step();
    }
    capture_now(&mut h, "buddy-chat-caresse");
    let from = at(&h).center();
    pointer(&mut h, from, egui::PointerButton::Primary, true);
    for i in 1..=10 {
        h.input_mut().events.push(egui::Event::PointerMoved(from - vec2(20.0 * i as f32, 0.0)));
        h.step();
    }
    capture_now(&mut h, "buddy-chat-deplacee");
    pointer(&mut h, from - vec2(200.0, 0.0), egui::PointerButton::Primary, false);
    h.step();
    let moved = from.x - at(&h).center().x;
    assert!((150.0..=210.0).contains(&moved), "déplacée de {moved}");

    // Une réponse : elle réfléchit, travaille, puis fête la fin ; rien ne tourne ensuite.
    h.get_by_label("Votre message").focus();
    h.step();
    h.get_by_label("Votre message").type_text("Bonjour Hector, réfléchis puis réponds lentement");
    h.step();
    h.key_press(egui::Key::Enter);
    for i in 0..60 {
        h.step();
        std::thread::sleep(Duration::from_millis(20));
        if i % 20 == 19 {
            capture_now(&mut h, &format!("buddy-chat-reponse-{}", i / 20));
        }
    }
    settle(&mut h, "réponse terminée", |h| h.query_all_by_label("Envoyer").next().is_some() && has_text(h, "modèle de test."));
    capture_now(&mut h, "buddy-chat-fete");
    h.run();

    // Clic droit : « Masquer », puis retour par les réglages.
    let r = at(&h).center();
    pointer(&mut h, r, egui::PointerButton::Secondary, true);
    pointer(&mut h, r, egui::PointerButton::Secondary, false);
    for _ in 0..6 {
        h.step();
    }
    capture_now(&mut h, "buddy-menu");
    h.get_by_label("Masquer Hector Buddy").click();
    for _ in 0..6 {
        h.step();
    }
    assert!(!present(&h), "masquée");
    assert!(has_text(&h, "Hector Buddy est masqué"), "on dit où la retrouver");
    assert_eq!(h.state_mut().shared_mut().unwrap().prefs.bool(buddy::PREF_KEY), Some(false));
    let without = h.get_by_label("Votre message").rect();
    h.state_mut().shared_mut().unwrap().request(Request::OpenSettings(SettingsTab::Appearance));
    settle(&mut h, "réglage", |h| h.query_all_by_role_and_label(Role::Switch, "Hector Buddy").next().is_some());
    capture(&mut h, "buddy-reglage");
    h.get_by_role_and_label(Role::Switch, "Hector Buddy").click();
    for _ in 0..6 {
        h.step();
    }
    assert_eq!(h.state_mut().shared_mut().unwrap().prefs.bool(buddy::PREF_KEY), Some(true));
    h.get_by_label("Annuler").click();
    settle(&mut h, "revenue", |h| h.query_all_by_role_and_label(Role::Image, buddy::LABEL).next().is_some());
    assert!((h.get_by_label("Votre message").rect().bottom() - without.bottom()).abs() < 1.0, "la saisie n'a pas bougé : seule sa place est prise au-dessus");
    assert_no_panic(&h);
}

#[test]
fn it_waits_with_hector_code() {
    let _gpu = gpu();
    let server = FixtureServer::start("buddy_code", "demo");
    let mut h = harness(&server, SIZE);
    let _restore = Restore(h.ctx.clone());
    motion::set_pref(&h.ctx, MotionPref::Full);
    settle(&mut h, "mode Chat", |h| h.query_all_by_label("Nouvelle discussion").next().is_some());
    h.get_by_label("Code").click();
    settle(&mut h, "mode Code", |h| h.query_all_by_label("Session sans dossier").next().is_some() || present(h));
    if !present(&h) {
        h.query_all_by_label("Session sans dossier").next().unwrap().click();
    }
    settle(&mut h, "session ouverte", present);
    h.run();
    capture(&mut h, "buddy-code");

    // Fenêtre basse : la place revient à la transcription.
    h.set_size(vec2(1280.0, 480.0));
    for _ in 0..4 {
        h.step();
    }
    assert!(!present(&h), "pas de place pour elle");
    assert_no_panic(&h);
}
