//! Hector Buddy (`hector_core::buddy`), la créature posée sur la zone de saisie.
//!
//! - seule, sans serveur : ses humeurs et ses gestes (planches agrandies avec
//!   `HECTOR_CAPTURE`), le sommeil qui ne demande plus aucune image, les animations réduites ;
//! - ses tenues et ses gestes d'été et d'hiver, image par image ;
//! - dans l'application, contre le vrai serveur : présente dans le Chat et dans Hector Code,
//!   sur les fenêtres et les panneaux, une seule à la fois ; caressée d'un clic, déplacée,
//!   masquée par son menu et remontrée par les réglages.

mod support;

use std::time::Duration;

use egui::accesskit::Role;
use egui::{Id, Rect, Stroke, Theme, pos2, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use hector_core::buddy::{self, End, Mood, Scene, Season, Seat, Wardrobe};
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
        buddy::set_wardrobe(&self.0, Wardrobe::Plain);
    }
}

// ---------------------------------------------------------------------------
// Seule

const CELL: egui::Vec2 = vec2(96.0, 66.0);
const COLUMNS: usize = 5;

/// Planche : une créature par case, chacune sur un bout de carte.
struct Sheet {
    cells: Vec<(Mood, End)>,
}

impl Sheet {
    fn new(moods: &[Mood]) -> Self {
        Sheet { cells: moods.iter().map(|m| (*m, End::Stopped)).collect() }
    }

    fn card(i: usize) -> Rect {
        let origin = pos2((i % COLUMNS) as f32 * CELL.x, (i / COLUMNS) as f32 * CELL.y);
        Rect::from_min_size(origin + vec2(6.0, 40.0), vec2(CELL.x - 12.0, 22.0))
    }

    fn ui(&mut self, ui: &mut egui::Ui) {
        ui.painter().rect_filled(ui.ctx().content_rect(), 0.0, *BG);
        for (i, (mood, end)) in self.cells.iter().enumerate() {
            let card = Self::card(i);
            ui.painter().rect(card, RADIUS, *INPUT_BG, Stroke::new(1.0, BORDER), egui::StrokeKind::Inside);
            buddy::show(ui, Id::unique(("sheet", i)), Seat::free(card), &Scene { key: Some("s"), mood: *mood, end: *end });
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
    // Les tests ne dépendent pas du jour où on les lance.
    buddy::set_wardrobe(&h.ctx, Wardrobe::Plain);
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
    for (theme, theme_tag) in [(Theme::Light, "clair"), (Theme::Dark, "sombre")] {
        for (wardrobe, season_tag) in [(Wardrobe::Plain, "simple"), (Wardrobe::Winter, "hiver"), (Wardrobe::Summer, "ete")] {
            mood_sheet(theme, wardrobe, &format!("{season_tag}-{theme_tag}"));
        }
    }
}

fn mood_sheet(theme: Theme, wardrobe: Wardrobe, tag: &str) {
    let moods = [Mood::Idle, Mood::Thinking, Mood::Working, Mood::Waiting, Mood::Listening, Mood::Off, Mood::Working, Mood::Working, Mood::Idle, Mood::Idle];
    let mut h = sheet(&moods, theme, 4.0, 0.05);
    let _restore = Restore(h.ctx.clone());
    buddy::set_wardrobe(&h.ctx, wardrobe);
    for _ in 0..8 {
        h.step();
    }
    // Fin d'un tour réussi, fin d'un tour en échec, caresse.
    h.state_mut().cells[6] = (Mood::Idle, End::Done);
    h.state_mut().cells[7] = (Mood::Idle, End::Failed);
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

/// Chaque geste de saison, du début à la fin : une rangée par geste.
#[test]
fn seasonal_gestures_frame_by_frame() {
    let _gpu = gpu();
    const STEPS: usize = 9;
    let cell = vec2(92.0, 68.0);
    for (theme, tag) in [(Theme::Light, "clair"), (Theme::Dark, "sombre")] {
        for season in [Season::Winter, Season::Summer] {
            let rows: Vec<usize> = (0..buddy::PLATES.len()).filter(|i| buddy::PLATES[*i].1 == season).collect();
            let size = vec2(cell.x * STEPS as f32, cell.y * rows.len() as f32);
            let mut h = Harness::builder().allow_missing_glyphs().with_size(size).with_pixels_per_point(2.4).with_theme(theme).wgpu().build_ui(move |ui| {
                ui.painter().rect_filled(ui.ctx().content_rect(), 0.0, *BG);
                for (row, plate) in rows.iter().enumerate() {
                    for step in 0..STEPS {
                        let corner = pos2(step as f32 * cell.x, row as f32 * cell.y);
                        let card = Rect::from_min_size(corner + vec2(3.0, 54.0), vec2(cell.x - 6.0, 12.0));
                        ui.painter().rect(card, 5.0, *INPUT_BG, Stroke::new(1.0, BORDER), egui::StrokeKind::Inside);
                        let p = ui.painter().with_clip_rect(Rect::from_min_size(corner, cell));
                        buddy::plate(&p, card.center_top(), 1.0, *plate, (step as f32 + 0.5) / STEPS as f32);
                    }
                }
            });
            hector_core::install(&h.ctx);
            apply_theme(&h.ctx, theme);
            h.step();
            let Some(dir) = std::env::var_os("HECTOR_CAPTURE") else { continue };
            std::fs::create_dir_all(&dir).unwrap();
            let name = format!("buddy-gestes-{}-{tag}.png", if season == Season::Winter { "hiver" } else { "ete" });
            h.render().expect("rendu").save(std::path::PathBuf::from(dir).join(name)).unwrap();
        }
    }
}

/// Endormie, l'hiver sous son plaid, l'été sur sa serviette ; et sur son îlot.
#[test]
fn seasons_dress_its_sleep_and_its_island() {
    let _gpu = gpu();
    for (theme, tag) in [(Theme::Light, "clair"), (Theme::Dark, "sombre")] {
        for (wardrobe, name) in [(Wardrobe::Plain, "simple"), (Wardrobe::Winter, "hiver"), (Wardrobe::Summer, "ete")] {
            let mut h = Harness::builder().allow_missing_glyphs().with_size(vec2(480.0, 200.0)).with_pixels_per_point(2.0).with_step_dt(0.1).with_theme(theme).wgpu().build_ui(|ui| {
                ui.painter().rect_filled(ui.ctx().content_rect(), 0.0, *BG);
                ui.add_space(30.0);
                ui.horizontal(|ui| {
                    ui.add_space(20.0);
                    buddy::hero(ui, Id::unique("ilot"), 2.4, &Scene::default());
                });
                let card = Rect::from_min_size(pos2(260.0, 130.0), vec2(200.0, 40.0));
                ui.painter().rect(card, RADIUS, *INPUT_BG, Stroke::new(1.0, BORDER), egui::StrokeKind::Inside);
                buddy::show(ui, Id::unique("dort"), Seat::free(card), &Scene::of(Mood::Off));
            });
            let _restore = Restore(h.ctx.clone());
            hector_core::install(&h.ctx);
            apply_theme(&h.ctx, theme);
            motion::set_pref(&h.ctx, MotionPref::Full);
            buddy::set_wardrobe(&h.ctx, wardrobe);
            for i in 0..22 {
                h.step();
                if theme == Theme::Light && wardrobe == Wardrobe::Plain && matches!(i, 3 | 5 | 8) {
                    capture_ui(&mut h, &format!("buddy-arrivee-{i}"));
                }
            }
            capture_ui(&mut h, &format!("buddy-ilot-{name}-{tag}"));
        }
    }
}

fn capture_ui(h: &mut Harness<'_>, name: &str) {
    let Some(dir) = std::env::var_os("HECTOR_CAPTURE") else { return };
    std::fs::create_dir_all(&dir).unwrap();
    h.render().expect("rendu").save(std::path::PathBuf::from(dir).join(format!("{name}.png"))).unwrap();
}

// ---------------------------------------------------------------------------
// Dans l'application

/// Elle est là ; jamais deux à la fois (`query_by_label` refuse les doublons).
fn present(h: &Harness<'_, HectorApp>) -> bool {
    h.query_by_role_and_label(Role::Image, buddy::LABEL).is_some()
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
    buddy::set_wardrobe(&h.ctx, Wardrobe::Winter);
    settle(&mut h, "discussion chargée", |h| has_text(h, "Question rapide") && present(h));
    // Elle grimpe sur la carte, puis s'y tient.
    for _ in 0..60 {
        h.step();
    }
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
        assert!(!h.get_by_role_and_label(Role::Image, buddy::LABEL).is_focused(), "c'est un décor");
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
    capture(&mut h, "buddy-reglage-masquee");
    assert!(!has_text(&h, "Tenue de saison"), "rien à habiller");
    h.get_by_role_and_label(Role::Switch, "Hector Buddy").click();
    for _ in 0..40 {
        h.step();
    }
    assert_eq!(h.state_mut().shared_mut().unwrap().prefs.bool(buddy::PREF_KEY), Some(true));
    // Sa tenue se choisit, et l'aperçu la montre.
    for (label, pref, season) in [("Été", "summer", Season::Summer), ("Hiver", "winter", Season::Winter), ("Aucune", "none", Season::Plain)] {
        h.get_by_label(label).click();
        for _ in 0..12 {
            h.step();
        }
        assert_eq!(h.state_mut().shared_mut().unwrap().prefs.str(Wardrobe::PREF_KEY), Some(pref));
        assert_eq!(buddy::season(), season);
        assert!(present(&h), "l'aperçu est la seule créature à l'écran");
        h.get_by_label(label).scroll_to_me();
        h.step();
        capture_now(&mut h, &format!("buddy-reglage-{pref}"));
    }
    h.get_by_label("Annuler").click();
    settle(&mut h, "revenue", |h| h.query_all_by_role_and_label(Role::Image, buddy::LABEL).next().is_some());
    assert!((h.get_by_label("Votre message").rect().bottom() - without.bottom()).abs() < 1.0, "la saisie n'a pas bougé : seule sa place est prise au-dessus");
    assert_no_panic(&h);
}

/// Ni le bord du panneau de la saisie, ni la liste au-dessus (dessinée après) ne coupent son bonnet.
#[test]
fn its_hat_shows_over_the_page() {
    let _gpu = gpu();
    let server = FixtureServer::start("buddy_hat", "demo");
    let mut h = harness(&server, SIZE);
    let _restore = Restore(h.ctx.clone());
    // Sans mouvement : le pompon est toujours au même endroit.
    motion::set_pref(&h.ctx, MotionPref::Reduced);
    buddy::set_wardrobe(&h.ctx, Wardrobe::Winter);
    let pompon = |h: &mut Harness<'_, HectorApp>, screen: &str| {
        for _ in 0..12 {
            h.step();
        }
        let zone = at(h);
        let image = h.render().expect("rendu");
        let [r, g, b, _] = BUDDY_CREAM.to_array();
        let seen = (zone.center().x as u32 - 7..zone.center().x as u32 + 7)
            .flat_map(|x| (zone.top() as u32 - 8..zone.top() as u32).map(move |y| (x, y)))
            .filter(|(x, y)| image.get_pixel(*x, *y).0.iter().zip([r, g, b]).all(|(a, b)| a.abs_diff(b) <= 2))
            .count();
        assert!(seen >= 6, "{screen} : {seen} points du pompon");
    };
    settle(&mut h, "mode Chat", |h| h.query_all_by_label("Question rapide").next().is_some());
    h.query_all_by_label("Question rapide").next().unwrap().click();
    settle(&mut h, "fil court", |h| present(h) && h.query_all_by_label("Envoyer").next().is_some());
    pompon(&mut h, "Chat");
    // Fil défilé : son bas s'estompe juste derrière elle.
    h.query_all_by_label_contains("Réponse riche").next().unwrap().click();
    settle(&mut h, "fil long", |h| present(h) && h.query_all_by_label("Question rapide").next().is_some());
    for _ in 0..20 {
        h.step();
    }
    h.hover_at(egui::pos2(760.0, 300.0));
    h.event(egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: vec2(0.0, 300.0), phase: egui::TouchPhase::Move, source: egui::MouseWheelSource::Wheel, modifiers: egui::Modifiers::NONE });
    pompon(&mut h, "fil défilé");
    capture(&mut h, "buddy-fil-defile");
    h.get_by_label("Code").click();
    settle(&mut h, "mode Code", |h| h.query_all_by_label("Session sans dossier").next().is_some());
    h.query_all_by_label("Session sans dossier").next().unwrap().click();
    settle(&mut h, "session ouverte", |h| present(h) && h.query_all_by_label("Envoyer").next().is_some());
    pompon(&mut h, "Code");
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
    if let Some(new) = h.query_all_by_label("Session sans dossier").next() {
        new.click();
    }
    settle(&mut h, "session ouverte", |h| present(h) && h.query_all_by_label("Envoyer").next().is_some());
    for _ in 0..60 {
        h.step();
    }
    capture(&mut h, "buddy-code");

    // Fenêtre basse : la place revient à la transcription.
    h.set_size(vec2(1280.0, 480.0));
    for _ in 0..4 {
        h.step();
    }
    assert!(!present(&h), "pas de place pour elle");
    assert_no_panic(&h);
}

/// Elle suit l'utilisateur : sur la fenêtre qui s'ouvre, puis de retour sur la saisie.
#[test]
fn it_follows_the_user_and_is_never_doubled() {
    let _gpu = gpu();
    let server = FixtureServer::start("buddy_windows", "demo");
    let mut h = harness(&server, SIZE);
    let _restore = Restore(h.ctx.clone());
    motion::set_pref(&h.ctx, MotionPref::Full);
    buddy::set_wardrobe(&h.ctx, Wardrobe::Summer);
    settle(&mut h, "discussion chargée", |h| has_text(h, "Question rapide") && present(h));
    let home = at(&h);
    h.state_mut().shared_mut().unwrap().request(Request::OpenSettings(SettingsTab::Providers));
    settle(&mut h, "réglages ouverts", |h| has_text(h, "Réglages") && present(h) && at(h).center().distance(home.center()) > 40.0);
    for _ in 0..40 {
        h.step();
    }
    capture_now(&mut h, "buddy-fenetre");
    // Posée sur le bord haut de la fenêtre ; la caresser ne la ferme pas.
    let close = h.get_by_label("Fermer").rect();
    let r = at(&h);
    assert!(r.bottom() <= close.top() + 1.0 && close.top() - r.bottom() < 24.0, "{r:?} sur la fenêtre ({close:?})");
    pointer(&mut h, r.center(), egui::PointerButton::Primary, true);
    pointer(&mut h, r.center(), egui::PointerButton::Primary, false);
    for _ in 0..10 {
        h.step();
    }
    assert!(h.query_all_by_label("Fermer").next().is_some(), "la fenêtre reste ouverte");
    capture_now(&mut h, "buddy-fenetre-caresse");
    h.get_by_label("Fermer").click();
    settle(&mut h, "revenue sur la saisie", |h| present(h) && at(h).center().distance(home.center()) < 2.0);
    assert_no_panic(&h);
}

/// L'accueil d'Hector Code et l'assistant de premier démarrage.
/// Serveur injoignable : elle est désolée, à côté de l'explication.
#[test]
fn it_is_sorry_when_nothing_starts() {
    let _gpu = gpu();
    // Un port pris puis rendu : personne n'y répond.
    let port = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap().local_addr().unwrap().port();
    let mut h = Harness::builder().allow_missing_glyphs().with_size(SIZE).with_step_dt(0.05).with_theme(Theme::Light).wgpu().build_eframe(move |cc| {
        HectorApp::new(cc, hectorllm::ServerSource::Attach(hector_core::Api::local(port)), hector_core::prefs::Prefs::in_memory())
    });
    let _restore = Restore(h.ctx.clone());
    motion::set_pref(&h.ctx, MotionPref::Full);
    buddy::set_wardrobe(&h.ctx, Wardrobe::Winter);
    for _ in 0..12 {
        h.step();
    }
    capture_now(&mut h, "buddy-demarrage");
    settle(&mut h, "échec du démarrage", |h| has_text(h, "HectorLLM ne peut pas démarrer") && present(h));
    for _ in 0..40 {
        h.step();
    }
    capture_now(&mut h, "buddy-echec");
    buddy::set_shown(&h.ctx, false);
    for _ in 0..3 {
        h.step();
    }
    assert!(!present(&h), "masquée, l'écran se passe d'elle");
    assert!(has_text(&h, "Réessayer"));
}

#[test]
fn it_welcomes_the_user() {
    let _gpu = gpu();
    for (wardrobe, tag) in [(Wardrobe::Winter, "hiver"), (Wardrobe::Summer, "ete")] {
        let server = FixtureServer::start(&format!("buddy_first_{tag}"), "fresh");
        let mut h = harness(&server, SIZE);
        let _restore = Restore(h.ctx.clone());
        motion::set_pref(&h.ctx, MotionPref::Full);
        buddy::set_wardrobe(&h.ctx, wardrobe);
        settle(&mut h, "assistant", |h| has_text(h, "Bienvenue dans HectorLLM") && present(h));
        for _ in 0..50 {
            h.step();
        }
        capture_now(&mut h, &format!("buddy-assistant-{tag}"));
        h.get_by_label("Commencer").click();
        for _ in 0..70 {
            h.step();
        }
        assert!(present(&h), "elle suit les étapes");
        capture_now(&mut h, &format!("buddy-assistant-2-{tag}"));
        assert_no_panic(&h);
    }
}
