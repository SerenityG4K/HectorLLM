//! Hector Buddy (`hector_core::buddy`), la créature posée sur la zone de saisie.
//!
//! - seule, sans serveur : ses humeurs et ses gestes (planches agrandies avec
//!   `HECTOR_CAPTURE`), le sommeil qui ne demande plus aucune image, les animations réduites ;
//! - ses tenues et ses gestes d'été et d'hiver, image par image ;
//! - la neige : ses jeux sur une saisie enneigée, les chutes dans l'application, ce que la souris
//!   en fait ;
//! - dans l'application, contre le vrai serveur : présente dans le Chat et dans Hector Code,
//!   sur les fenêtres et les panneaux, une seule à la fois ; caressée d'un clic, déplacée,
//!   masquée par son menu et remontrée par les réglages.

mod support;

use std::path::{Path, PathBuf};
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
        buddy::snow::set_on(&self.0, true);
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
    image::imageops::crop(&mut image, 0, 0, width, height).to_image().save(PathBuf::from(dir).join(format!("{name}.png"))).unwrap();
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
    // Au bout de 45 secondes, elle lit ou joue un moment, à peu d'images par seconde.
    let mut calm = 0;
    for _ in 0..250 {
        h.step();
        calm += (Duration::from_millis(30)..Duration::from_millis(40)).contains(&next_image(&h)) as usize;
    }
    assert!(calm > 120, "une détente avant de dormir : {calm} images");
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
        for season in [Season::Winter, Season::Summer, Season::Plain] {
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
            let name = match season {
                Season::Winter => "hiver",
                Season::Summer => "ete",
                Season::Plain => "jeux",
            };
            let name = format!("buddy-gestes-{name}-{tag}.png");
            h.render().expect("rendu").save(PathBuf::from(dir).join(name)).unwrap();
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

/// Une saisie enneigée, seule.
struct Yard {
    h: Harness<'static>,
    sheet: Vec<image::RgbaImage>,
}

impl Yard {
    const CARD: Rect = Rect { min: pos2(16.0, 90.0), max: pos2(476.0, 150.0) };
    const SCALE: f32 = 1.6;

    fn id() -> Id {
        Id::unique("yard")
    }

    fn new(theme: Theme) -> Self {
        let mut h = Harness::builder().allow_missing_glyphs().with_size(vec2(492.0, 540.0)).with_pixels_per_point(Self::SCALE).with_step_dt(0.04).with_theme(theme).wgpu().build_ui(|ui| {
            ui.painter().rect_filled(ui.ctx().content_rect(), 0.0, *BG);
            buddy::snow::fall(ui);
            ui.painter().rect(Self::CARD, RADIUS, *INPUT_BG, Stroke::new(1.0, BORDER), egui::StrokeKind::Inside);
            buddy::show(ui, Self::id(), Seat::composer(Self::CARD), &Scene { key: Some("s"), ..Scene::default() });
        });
        hector_core::install(&h.ctx);
        apply_theme(&h.ctx, theme);
        motion::set_pref(&h.ctx, MotionPref::Full);
        buddy::set_wardrobe(&h.ctx, Wardrobe::Winter);
        for _ in 0..40 {
            h.step();
        }
        Yard { h, sheet: Vec::new() }
    }

    fn now(&self) -> f64 {
        motion::now(&self.h.ctx)
    }

    fn until(&mut self, at: f64) {
        while self.now() < at {
            self.h.step();
        }
    }

    /// Joue un geste de `PLATES`, et en garde neuf images si on les regarde.
    fn play(&mut self, name: &str) {
        let index = buddy::PLATES.iter().position(|p| p.0 == name).expect("un geste connu");
        let secs = buddy::rehearse(&self.h.ctx, Self::id(), index).expect("elle est là") as f64;
        let start = self.now();
        for i in 0..9 {
            self.until(start + secs * (i as f64 + 0.5) / 9.0);
            self.shoot();
        }
        self.until(start + secs + 0.1);
    }

    /// La moitié droite de la carte, où elle joue.
    fn shoot(&mut self) {
        if std::env::var_os("HECTOR_CAPTURE").is_some() {
            let image = self.h.render().expect("rendu");
            let px = |v: f32| (v * Self::SCALE) as u32;
            self.sheet.push(image::imageops::crop_imm(&image, px(246.0), px(26.0), px(240.0), px(80.0)).to_image());
        }
    }

    fn save(&self, name: &str) {
        let Some(dir) = std::env::var_os("HECTOR_CAPTURE") else { return };
        std::fs::create_dir_all(&dir).unwrap();
        let (w, h) = self.sheet[0].dimensions();
        // Trois images par rangée, pour rester lisible.
        let mut all = image::RgbaImage::new(3 * w, h * self.sheet.len().div_ceil(3) as u32);
        for (i, one) in self.sheet.iter().enumerate() {
            image::imageops::replace(&mut all, one, (i as u32 % 3 * w) as i64, (i as u32 / 3 * h) as i64);
        }
        all.save(PathBuf::from(dir).join(format!("{name}.png"))).unwrap();
    }

    fn press(&mut self, pos: egui::Pos2, pressed: bool) {
        self.h.input_mut().events.push(egui::Event::PointerMoved(pos));
        self.h.input_mut().events.push(egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE });
        self.h.step();
    }

    fn point(&mut self, pos: egui::Pos2) {
        self.h.input_mut().events.push(egui::Event::PointerMoved(pos));
        self.h.step();
    }

    /// Prend une poignée en `from`, la porte par `path` sans se presser, et la lâche au bout.
    fn carry(&mut self, from: egui::Pos2, path: &[egui::Pos2]) {
        self.press(from, true);
        let mut at = from;
        for to in path {
            for i in 1..=8 {
                self.point(at + (*to - at) * (i as f32 / 8.0));
            }
            at = *to;
        }
        // La main s'arrête : pas d'élan.
        for _ in 0..5 {
            self.point(at);
        }
        self.press(at, false);
    }

    fn click(&mut self, pos: egui::Pos2) {
        self.press(pos, true);
        self.press(pos, false);
    }

    fn image(&self, label: &str) -> Option<Rect> {
        self.h.query_all_by_role_and_label(Role::Image, label).next().map(|n| n.rect())
    }
}

const MAN: &str = "Bonhomme de neige";

/// Ses jeux dans la neige, image par image.
#[test]
fn it_plays_in_the_snow() {
    let _gpu = gpu();
    for (theme, tag) in [(Theme::Light, "clair"), (Theme::Dark, "sombre")] {
        for (part, games) in [("a", ["coup de patte", "lance une boule", "plongeon"]), ("b", ["tunnel", "luge", "pelle"]), ("c", ["flocon", "s'ébroue", "bonhomme"])] {
            let mut y = Yard::new(theme);
            let _restore = Restore(y.h.ctx.clone());
            for game in games {
                buddy::snow::pile(&y.h.ctx, 4.5);
                y.h.step();
                y.play(game);
            }
            y.save(&format!("buddy-neige-{part}-{tag}"));
            assert_eq!(y.image(MAN).is_some(), part == "c", "un bonhomme seulement quand elle l'a fait");
        }
    }
}

/// Un livre, une partie gagnée, une partie perdue, dans chaque tenue.
#[test]
fn it_reads_and_plays_to_unwind() {
    let _gpu = gpu();
    for (theme, wardrobe, tag) in [(Theme::Light, Wardrobe::Plain, "simple-clair"), (Theme::Dark, Wardrobe::Plain, "simple-sombre"), (Theme::Light, Wardrobe::Winter, "hiver"), (Theme::Dark, Wardrobe::Summer, "ete")] {
        let mut y = Yard::new(theme);
        let _restore = Restore(y.h.ctx.clone());
        buddy::set_wardrobe(&y.h.ctx, wardrobe);
        for game in ["lit", "gagne", "perd"] {
            y.play(game);
        }
        y.save(&format!("buddy-detente-{tag}"));
    }
}

/// Ce que la souris fait de la neige : une boule, un bonhomme qui tombe, un passage déblayé.
#[test]
fn the_user_plays_in_the_snow_too() {
    let _gpu = gpu();
    let mut y = Yard::new(Theme::Light);
    let _restore = Restore(y.h.ctx.clone());
    assert!(y.image(buddy::snow::LABEL).is_some(), "une couche attend déjà à l'ouverture");
    buddy::snow::set_on(&y.h.ctx, false);
    y.h.step();
    y.h.step();
    assert!(y.image(buddy::snow::LABEL).is_none(), "rien à toucher sans neige");
    buddy::snow::set_on(&y.h.ctx, true);
    y.h.step();
    buddy::snow::pile(&y.h.ctx, 4.5);
    y.h.step();
    y.h.step();
    assert!(y.image(buddy::snow::LABEL).is_some());
    let edge = Yard::CARD.top();
    // Un clic dans la neige : la boule part vers elle, et s'écrase.
    y.click(pos2(260.0, edge - 2.0));
    for _ in 0..3 {
        for _ in 0..4 {
            y.h.step();
        }
        y.shoot();
    }
    for _ in 0..4 {
        y.h.step();
    }
    assert!(buddy::snow::hat(&y.h.ctx) > 0.5, "elle a reçu la boule");
    for _ in 0..3 {
        for _ in 0..10 {
            y.h.step();
        }
        y.shoot();
    }
    let her = y.image(buddy::LABEL).expect("elle est là");
    // Balayée d'un mouvement vif, loin d'elle.
    let before = buddy::snow::mean(&y.h.ctx);
    for i in 1..=20 {
        y.point(pos2(40.0 + 9.0 * i as f32, edge - 2.0));
    }
    assert!(buddy::snow::mean(&y.h.ctx) < before * 0.93, "le passage est déblayé");
    // Le bonhomme tombe sous un clic.
    for _ in 0..40 {
        y.h.step();
    }
    y.play("bonhomme");
    let man = y.image(MAN).expect("un bonhomme");
    assert!((man.center().x - her.center().x).abs() < 40.0);
    y.click(man.center());
    for _ in 0..3 {
        y.h.step();
        y.shoot();
    }
    assert!(y.image(MAN).is_none(), "il est tombé");
    y.save("buddy-neige-souris");

    // Tout se pose : plus aucune image demandée d'affilée.
    y.h.input_mut().events.push(egui::Event::PointerGone);
    y.until(motion::now(&y.h.ctx) + 60.0);
    y.h.run();
}

/// La neige se prend, se roule, se lance avec l'élan du pointeur et s'empile.
#[test]
fn the_user_throws_and_stacks_snow() {
    let _gpu = gpu();
    for (theme, tag) in [(Theme::Light, "clair"), (Theme::Dark, "sombre")] {
        let mut y = Yard::new(theme);
        let _restore = Restore(y.h.ctx.clone());
        let edge = Yard::CARD.top();
        let mut hits = 0;
        // Deux boules roulées puis lancées sur elle : la seconde de suite, elle réplique.
        for round in 0..2 {
            buddy::snow::pile(&y.h.ctx, 5.0);
            y.h.step();
            let her = y.image(buddy::LABEL).expect("elle est là").center();
            y.press(pos2(262.0, edge - 2.0), true);
            for i in 1..=12 {
                y.point(pos2(262.0 + 4.0 * i as f32, edge - 2.0));
                if i % 4 == 0 && round == 0 {
                    y.shoot();
                }
            }
            // Levée en arrière, puis lancée.
            for i in 1..=5 {
                y.point(pos2(310.0 - 6.0 * i as f32, edge - 2.0 - 7.0 * i as f32));
            }
            y.shoot();
            let from = pos2(280.0, edge - 37.0);
            for i in 1..=4 {
                y.point(from + (her - vec2(0.0, 22.0) - from) * (0.13 * i as f32));
            }
            y.press(from + (her - vec2(0.0, 22.0) - from) * 0.65, false);
            for _ in 0..5 {
                y.h.step();
                y.h.step();
                y.shoot();
            }
            y.until(y.now() + 0.6);
            hits += (buddy::snow::hat(&y.h.ctx) > 0.5) as usize;
            // Elle se secoue la figure ; le pointeur s'éloigne un peu.
            y.point(pos2(330.0, edge - 40.0));
            y.until(y.now() + 1.0);
        }
        assert_eq!(hits, 2, "deux boules, deux fois touchée");
        for _ in 0..9 {
            y.until(y.now() + 0.18);
            y.shoot();
        }

        y.save(&format!("buddy-neige-lancer-{tag}"));

        // Une boule posée, une autre dessus : elle vient finir ce bonhomme-là.
        y.sheet.clear();
        buddy::snow::pile(&y.h.ctx, 5.0);
        y.h.step();
        y.carry(pos2(190.0, edge - 2.0), &[pos2(300.0, edge - 2.0), pos2(300.0, edge - 12.0)]);
        y.until(y.now() + 0.4);
        let ball = y.image(buddy::snow::BALL_LABEL).expect("une boule posée").center();
        y.shoot();
        y.press(pos2(330.0, edge - 2.0), true);
        for at in [pos2(326.0, edge - 4.0), pos2(320.0, edge - 26.0), pos2(314.0, edge - 34.0), pos2(306.0, edge - 38.0)] {
            y.point(at);
        }
        y.shoot();
        for _ in 0..6 {
            y.point(pos2(ball.x, edge - 36.0));
        }
        y.shoot();
        y.press(pos2(ball.x, edge - 36.0), false);
        let mine = |y: &Yard| buddy::snow::snowmen(&y.h.ctx).into_iter().find(|m| (Yard::CARD.right() - m.0 - ball.x).abs() < 2.0).map(|m| m.1);
        for _ in 0..10 {
            y.h.step();
        }
        assert!(mine(&y).is_some_and(|built| built < 1.0), "deux boules empilées : {:?}", buddy::snow::snowmen(&y.h.ctx));
        y.shoot();
        let start = y.now();
        let mut shot = 0;
        while mine(&y).is_some_and(|built| built < 1.0) {
            y.h.step();
            assert!(y.now() - start < 40.0, "elle vient le finir");
            if y.now() - start > 0.9 * shot as f64 && shot < 7 {
                shot += 1;
                y.shoot();
            }
        }
        assert_eq!(mine(&y), Some(1.0), "elle ne l'a pas renversé");
        y.shoot();
        y.save(&format!("buddy-neige-empiler-{tag}"));
    }
}

/// Épaisse, la neige ne la cache pas, et elle y joue encore.
#[test]
fn it_is_at_home_in_deep_snow() {
    let _gpu = gpu();
    for (theme, tag) in [(Theme::Light, "clair"), (Theme::Dark, "sombre")] {
        let mut y = Yard::new(theme);
        let _restore = Restore(y.h.ctx.clone());
        buddy::snow::pile(&y.h.ctx, 11.0);
        for _ in 0..3 {
            y.until(y.now() + 0.4);
            y.shoot();
        }
        for game in ["bonhomme", "luge", "plongeon"] {
            y.play(game);
            buddy::snow::pile(&y.h.ctx, 11.0);
            y.until(y.now() + 0.3);
        }
        y.save(&format!("buddy-neige-epaisse-{tag}"));
        y.h.input_mut().events.push(egui::Event::PointerGone);
    }
}

/// Le pointeur roule une boule le long du bord ; très grosse, elle ensevelit la créature, qui
/// ressort du tas et réplique.
#[test]
fn a_big_ball_buries_it_and_it_comes_out() {
    let _gpu = gpu();
    for (theme, tag) in [(Theme::Light, "clair"), (Theme::Dark, "sombre")] {
        let mut y = Yard::new(theme);
        let _restore = Restore(y.h.ctx.clone());
        let edge = Yard::CARD.top();
        // Passe sans appuyer, puis saisit ce qui a roulé sous le pointeur.
        let grab = |y: &mut Yard, shots: bool| {
            buddy::snow::pile(&y.h.ctx, 5.0);
            y.h.step();
            y.point(pos2(150.0, edge - 40.0));
            for i in 0..=30 {
                y.point(pos2(150.0 + 5.0 * i as f32, edge - 3.0));
                if shots && i > 20 && i % 4 == 0 {
                    y.shoot();
                }
            }
            let (at, r) = *buddy::snow::balls(&y.h.ctx).last().expect("une boule a roulé");
            assert!((at.x - 300.0).abs() < 2.0 && r > 8.0, "sous le pointeur : {at}, {r}");
            y.press(at, true);
            for i in 1..=8 {
                y.point(at + vec2(4.0, -6.0) * i as f32);
            }
            assert!(buddy::snow::balls(&y.h.ctx).iter().all(|b| (b.0.x - 300.0).abs() > 20.0), "elle est en main");
        };
        let over = |y: &Yard| y.image(buddy::LABEL).expect("elle est là").center() - vec2(0.0, 38.0);
        let release = |y: &mut Yard, at: egui::Pos2| {
            for _ in 0..5 {
                y.point(at);
            }
            y.shoot();
            y.press(at, false);
            for _ in 0..12 {
                y.h.step();
            }
            assert!(buddy::snow::heap(&y.h.ctx) > 20.0, "un tas la recouvre");
            y.shoot();
        };

        grab(&mut y, true);
        let at = over(&y);
        release(&mut y, at);
        y.point(pos2(320.0, edge - 45.0));
        for _ in 0..19 {
            y.until(y.now() + 0.2);
            y.shoot();
        }
        assert_eq!(buddy::snow::heap(&y.h.ctx), 0.0, "elle en est sortie");
        for _ in 0..6 {
            y.until(y.now() + 0.2);
            y.shoot();
        }

        // Tirée du tas à la main, elle en sort tout de suite.
        y.until(y.now() + 3.0);
        grab(&mut y, false);
        let at = over(&y);
        release(&mut y, at);
        let her = y.image(buddy::LABEL).unwrap().center();
        y.press(her, true);
        for i in 1..=6 {
            y.point(her - vec2(5.0, 4.0) * i as f32);
        }
        assert_eq!(buddy::snow::heap(&y.h.ctx), 0.0, "le tas s'éparpille");
        y.shoot();
        y.press(her - vec2(30.0, 24.0), false);
        y.save(&format!("buddy-neige-tas-{tag}"));

        // Tout se pose : plus aucune image demandée d'affilée.
        y.h.input_mut().events.push(egui::Event::PointerGone);
        y.until(y.now() + 60.0);
        y.h.run();
    }
}

/// Fichier déposé sur la fenêtre (comme depuis l'explorateur).
#[derive(Debug)]
struct Dropped(PathBuf);

impl egui::DroppedFile for Dropped {
    fn path(&self) -> &Path {
        &self.0
    }

    fn bytes(&self) -> Result<Vec<u8>, String> {
        std::fs::read(&self.0).map_err(|e| e.to_string())
    }
}

/// Portée, lancée, secouée, frottée ; un fichier au-dessus de la fenêtre.
#[test]
fn it_answers_to_the_mouse_and_to_files() {
    let _gpu = gpu();
    let mut y = Yard::new(Theme::Light);
    let _restore = Restore(y.h.ctx.clone());
    buddy::snow::pile(&y.h.ctx, 4.5);
    let place = |y: &Yard| y.image(buddy::LABEL).expect("elle est là").center();
    // Soulevée, puis lâchée.
    let from = place(&y);
    y.press(from, true);
    for i in 1..=10 {
        y.h.input_mut().events.push(egui::Event::PointerMoved(from - vec2(4.0 * i as f32, 3.0 * i as f32)));
        y.h.step();
        if i % 4 == 2 {
            y.shoot();
        }
    }
    // Immobile un instant : elle tombe, sans glisser.
    for _ in 0..6 {
        y.h.step();
    }
    let held = place(&y).x;
    y.press(from - vec2(40.0, 30.0), false);
    for _ in 0..3 {
        for _ in 0..4 {
            y.h.step();
        }
        y.shoot();
    }
    assert!((place(&y).x - held).abs() < 1.0);
    // Lancée vers la gauche : elle glisse plus loin que le pointeur.
    for _ in 0..20 {
        y.h.step();
    }
    let from = place(&y);
    y.press(from, true);
    for i in 1..=3 {
        y.h.input_mut().events.push(egui::Event::PointerMoved(from - vec2(36.0 * i as f32, 0.0)));
        y.h.step();
    }
    y.press(from - vec2(108.0, 0.0), false);
    for i in 0..30 {
        y.h.step();
        if i % 4 == 0 && i < 12 {
            y.shoot();
        }
    }
    assert!(from.x - place(&y).x > 130.0, "elle a glissé : {}", from.x - place(&y).x);
    // Un fichier survole la fenêtre, puis y tombe.
    y.h.input_mut().hovered_files.push(egui::HoveredFile::default());
    for _ in 0..12 {
        y.h.step();
    }
    y.shoot();
    y.h.input_mut().hovered_files.clear();
    y.h.input_mut().dropped_files.push(std::sync::Arc::new(Dropped("C:/notes.txt".into())));
    y.h.step();
    y.h.input_mut().dropped_files.clear();
    for _ in 0..2 {
        for _ in 0..12 {
            y.h.step();
        }
        y.shoot();
    }
    y.save("buddy-souris");
}

/// Une averse dans l'application : elle passe, laisse une couche, et tout se repose.
#[test]
fn it_snows_in_the_application() {
    let _gpu = gpu();
    let server = FixtureServer::start("buddy_snow", "demo");
    let mut h = harness(&server, SIZE);
    let _restore = Restore(h.ctx.clone());
    motion::set_pref(&h.ctx, MotionPref::Full);
    buddy::set_wardrobe(&h.ctx, Wardrobe::Winter);
    settle(&mut h, "discussions listées", |h| has_text(h, "Réponse riche") && present(h));
    h.query_all_by_label_contains("Réponse riche").next().unwrap().click();
    settle(&mut h, "fil long", |h| present(h) && h.query_all_by_label("Question rapide").next().is_some());
    buddy::snow::start(&h.ctx);
    for i in 0..1900 {
        h.step();
        if matches!(i, 500 | 1300) {
            capture_now(&mut h, &format!("neige-chat-{i}"));
        }
        assert!(i != 500 || buddy::snow::falling(&h.ctx));
    }
    assert!(buddy::snow::mean(&h.ctx) > 1.2, "une couche s'est posée : {}", buddy::snow::mean(&h.ctx));
    while buddy::snow::falling(&h.ctx) {
        h.step();
    }
    for _ in 0..60 {
        h.step();
    }
    capture_now(&mut h, "neige-chat-apres");

    // La même couche dans Hector Code, et sur une saisie sans créature.
    let depth = buddy::snow::mean(&h.ctx);
    buddy::set_shown(&h.ctx, false);
    for _ in 0..12 {
        h.step();
    }
    capture_now(&mut h, "neige-sans-buddy");
    assert!(h.query_by_label(buddy::snow::LABEL).is_some(), "la neige reste sans elle");
    buddy::set_shown(&h.ctx, true);
    h.get_by_label("Code").click();
    settle(&mut h, "mode Code", |h| h.query_all_by_label("Session sans dossier").next().is_some());
    h.query_all_by_label("Session sans dossier").next().unwrap().click();
    settle(&mut h, "session ouverte", |h| present(h) && h.query_all_by_label("Envoyer").next().is_some());
    capture_now(&mut h, "neige-code");
    assert!((buddy::snow::mean(&h.ctx) - depth).abs() < 0.4);

    // Coupée dans les réglages : tout disparaît.
    h.state_mut().shared_mut().unwrap().request(Request::OpenSettings(SettingsTab::Appearance));
    settle(&mut h, "réglage", |h| h.query_all_by_role_and_label(Role::Switch, "Chutes de neige").next().is_some());
    capture_now(&mut h, "neige-reglage");
    h.get_by_role_and_label(Role::Switch, "Chutes de neige").click();
    for _ in 0..6 {
        h.step();
    }
    assert_eq!(h.state_mut().shared_mut().unwrap().prefs.bool(buddy::snow::PREF_KEY), Some(false));
    assert!(h.query_by_label(buddy::snow::LABEL).is_none());
    assert_no_panic(&h);
}

fn capture_ui(h: &mut Harness<'_>, name: &str) {
    let Some(dir) = std::env::var_os("HECTOR_CAPTURE") else { return };
    std::fs::create_dir_all(&dir).unwrap();
    h.render().expect("rendu").save(PathBuf::from(dir).join(format!("{name}.png"))).unwrap();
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
