//! Terminal intégré d'Hector Code (contrat `docs/contrat-terminal.md` §3 et §5), rendu
//! hors écran :
//! - panneau seul et SIMULÉ (`TerminalPanel::simulated` : événements injectés, saisie et
//!   commandes relevées, sans serveur) : onglets, grille (couleurs, cadres, caractères
//!   larges, attributs), clavier (touches → octets, focus gardé sur Tab et Échap, Ctrl+C,
//!   collage entre crochets, Ctrl+PageHaut/PageBas, Ctrl+`), sélection et copie, menu
//!   contextuel, molette, activité du modèle, shell arrêté, renommage, états vide et
//!   indisponible, mesure du temps de dessin d'une grille 120×40 pleine de couleurs ;
//! - application complète contre le VRAI serveur de test : bouton « Terminal » de
//!   l'en-tête, premier onglet créé dans le dossier de la session, `echo` tapé dans la vue
//!   et sa sortie lue dans la grille, taille et vue publiées au serveur, fermeture ;
//! - rendus de transcription des outils TerminalRun, TerminalRead, TerminalTabs et le
//!   bouton « Voir dans le terminal ».
//!
//! `HECTOR_CAPTURE=<dossier> cargo test -p hectorllm --test ui_terminal` puis regardez les
//! PNG (et `HECTOR_TEST_THEME=dark` pour le thème sombre de l'application complète).

mod support;

use std::path::PathBuf;
use std::time::{Duration, Instant};

use egui::{Event, Frame, Key, Modifiers, Theme, Vec2, pos2, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use hector_code_model::*;
use hector_code_transcript::*;
use hector_core::Api;
use hector_core::prefs::Prefs;
use hector_core::theme::*;
use hector_terminal::TerminalPanel;
use hectorllm::{HectorApp, ServerSource};
use serde_json::{Value, json};
use support::{FixtureServer, gpu};

// ---------------------------------------------------------------------------
// Harnais

fn builder_in<S>(size: Vec2, t: Theme) -> egui_kittest::HarnessBuilder<S> {
    Harness::builder()
        .with_size(size)
        .with_step_dt(0.05)
        .with_max_steps(400)
        .allow_missing_glyphs()
        .with_theme(t)
        .with_context_setup(move |ctx| {
            hector_core::install(ctx);
            support::apply_theme(ctx, t);
        })
        .wgpu()
}

const CWD: &str = r"C:\Projets\demo";

/// Panneau seul, en bas d'une zone factice (comme dans le mode Code).
struct Pane {
    panel: Option<TerminalPanel>,
    height: f32,
}

impl Pane {
    fn p(&self) -> &TerminalPanel {
        self.panel.as_ref().expect("panneau créé à la première image")
    }
    fn p_mut(&mut self) -> &mut TerminalPanel {
        self.panel.as_mut().expect("panneau créé à la première image")
    }
}

fn pane_ui(ui: &mut egui::Ui, s: &mut Pane) {
    if s.panel.is_none() {
        let mut prefs = Prefs::in_memory();
        prefs.set("terminal.open", true);
        s.panel = Some(TerminalPanel::simulated(Api::local(9), ui.ctx(), &prefs));
    }
    let height = s.height;
    let p = s.panel.as_mut().unwrap();
    p.shortcuts(ui.ctx(), Some(CWD), Some("s1"));
    if p.is_open() {
        let r = egui::Panel::bottom("terminal-test").resizable(false).exact_size(height).frame(Frame::new().fill(*BG_ELEV)).show(ui, |ui| p.pane(ui, Some(CWD), Some("s1")));
        if r.inner.close {
            p.set_open(false);
        }
    }
    egui::CentralPanel::no_frame().frame(Frame::new().fill(*BG)).show(ui, |ui| {
        ui.add_space(20.0);
        ui.label("Transcription de la session");
    });
}

fn pane(size: Vec2, height: f32, t: Theme) -> Harness<'static, Pane> {
    builder_in(size, t).build_ui_state(pane_ui, Pane { panel: None, height })
}

fn steps<S>(h: &mut Harness<'_, S>, n: usize) {
    for _ in 0..n {
        h.step();
    }
}

fn has<S>(h: &Harness<'_, S>, text: &str) -> bool {
    h.query_all_by_label_contains(text).next().is_some()
}

fn exact<S>(h: &Harness<'_, S>, text: &str) -> bool {
    h.query_all_by_label(text).next().is_some()
}

/// Fait tourner l'interface jusqu'à ce que `ok` soit vrai (`secs` secondes au plus).
fn until_for<S>(h: &mut Harness<'_, S>, secs: u64, what: &str, ok: impl Fn(&Harness<'_, S>) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(secs);
    loop {
        h.step();
        if ok(h) {
            steps(h, 3);
            return;
        }
        assert!(Instant::now() < deadline, "délai dépassé : {what}");
        std::thread::sleep(Duration::from_millis(15));
    }
}

fn until<S>(h: &mut Harness<'_, S>, what: &str, ok: impl Fn(&Harness<'_, S>) -> bool) {
    until_for(h, 20, what, ok)
}

fn shot<S>(h: &mut Harness<'_, S>, name: &str) {
    let Some(dir) = std::env::var_os("HECTOR_CAPTURE") else { return };
    for _ in 0..support::SETTLE_STEPS {
        h.step();
    }
    let dir = PathBuf::from(dir);
    std::fs::create_dir_all(&dir).unwrap();
    let image = h.render().expect("rendu");
    image.save(dir.join(format!("{name}.png"))).unwrap();
}

fn theme_tag(t: Theme) -> &'static str {
    if t == Theme::Dark { "sombre" } else { "clair" }
}

fn term(id: &str, title: &str, extra: Value) -> Value {
    let mut t = json!({ "id": id, "title": title, "shell": "powershell", "cwd": CWD, "startCwd": CWD, "sessionId": "s1", "by": "user", "pid": 4242, "cols": 100, "rows": 20, "status": "running", "exitCode": null, "busy": false, "command": null, "lastExitCode": null, "integration": true, "createdAt": 1_765_900_000_000i64 });
    if let (Some(o), Some(e)) = (t.as_object_mut(), extra.as_object()) {
        for (k, v) in e {
            o.insert(k.clone(), v.clone());
        }
    }
    t
}

/// Écran de démonstration : invite colorée, sortie de `ls`, tableau en cadres avec des
/// caractères larges, 16 couleurs, palette 256, vraies couleurs et attributs.
fn demo_screen() -> String {
    let mut s = String::new();
    s.push_str("\x1b[1;34mPS C:\\Projets\\demo>\x1b[0m \x1b[93mls\x1b[0m\r\n\r\n");
    s.push_str("    Répertoire : C:\\Projets\\demo\r\n\r\n");
    s.push_str("Mode   LastWriteTime      Length Name\r\n");
    s.push_str("----   -------------      ------ ----\r\n");
    s.push_str("d----  16/12/2026 10:02          \x1b[34;1msrc\x1b[0m\r\n");
    s.push_str("-a---  16/12/2026 10:02     2048 \x1b[32mpackage.json\x1b[0m\r\n\r\n");
    s.push_str("┌──────────┬────────┐  ╔════╗ ╭──╮\r\n");
    s.push_str("│ Colonne  │ 日本語 │  ║ ok ║ │▒▓│\r\n");
    s.push_str("├──────────┼────────┤  ╚════╝ ╰──╯\r\n");
    s.push_str("│ \x1b[31merreur\x1b[0m   │ \x1b[1mgras\x1b[0m   │  █▀▄▌▐░\r\n");
    s.push_str("└──────────┴────────┘\r\n");
    for i in 0..8 {
        s.push_str(&format!("\x1b[4{i}m  \x1b[0m"));
    }
    s.push(' ');
    for i in 0..8 {
        s.push_str(&format!("\x1b[10{i}m  \x1b[0m"));
    }
    s.push(' ');
    for i in 0..8 {
        s.push_str(&format!("\x1b[3{i}m■\x1b[0m\x1b[9{i}m■\x1b[0m"));
    }
    s.push_str("\r\n");
    for i in 0..48 {
        s.push_str(&format!("\x1b[48;5;{}m \x1b[0m", 16 + i * 4));
    }
    s.push_str("\r\n");
    for i in 0..48u32 {
        let (r, g, b) = (255 - i * 5, 40 + i * 4, 90 + i * 3);
        s.push_str(&format!("\x1b[48;2;{r};{g};{b}m \x1b[0m"));
    }
    s.push_str("\r\n");
    s.push_str("\x1b[3mitalique\x1b[0m \x1b[4msouligné\x1b[0m \x1b[9mbarré\x1b[0m \x1b[2matténué\x1b[0m \x1b[7minverse\x1b[0m \x1b[1mgras\x1b[0m \x1b[38;2;255;255;0mjaune vif (vraie couleur)\x1b[0m\r\n");
    s.push_str("\x1b[1;34mPS C:\\Projets\\demo>\x1b[0m ");
    s
}

/// Panneau simulé avec deux onglets : PowerShell (écran de démonstration) et un serveur
/// de dev ouvert par le modèle.
fn two_tabs(h: &mut Harness<'_, Pane>) {
    h.step();
    let p = h.state_mut().p_mut();
    p.inject(&json!({ "type": "hello", "available": true, "error": null, "terminals": [term("term-1", "PowerShell", json!({})), term("term-2", "npm run dev", json!({ "by": "model", "busy": true, "command": "npm run dev" }))] }));
    p.inject(&json!({ "type": "snapshot", "id": "term-1", "cols": 100, "rows": 20, "data": demo_screen() }));
    p.inject(&json!({ "type": "snapshot", "id": "term-2", "cols": 100, "rows": 20, "data": "\x1b[1;34mPS C:\\Projets\\demo>\x1b[0m npm run dev\r\n\r\n> demo@1.0.0 dev\r\n> vite\r\n\r\n  \x1b[32mVITE\x1b[0m v5.4.0  ready in \x1b[1m312\x1b[0m ms\r\n\r\n  \x1b[32m➜\x1b[0m  \x1b[1mLocal\x1b[0m:   \x1b[36mhttp://localhost:5173/\x1b[0m\r\n" }));
    steps(h, 4);
}

fn sent(h: &Harness<'_, Pane>, tab: &str) -> String {
    h.state().p().sent_to(tab)
}

fn view_label(title: &str) -> String {
    format!("Terminal « {title} »")
}

// ---------------------------------------------------------------------------
// Panneau simulé : grille, clavier, souris

#[test]
fn simulated_pane_grid_and_keyboard() {
    let _gpu = gpu();
    for t in [Theme::Light, Theme::Dark] {
        let mut h = pane(vec2(1200.0, 760.0), 460.0, t);
        two_tabs(&mut h);
        // Onglets, vue et grille.
        assert!(h.query_all_by_role_and_label(egui::accesskit::Role::Tab, "PowerShell").next().is_some(), "onglet PowerShell");
        assert!(h.query_all_by_role_and_label(egui::accesskit::Role::Tab, "npm run dev").next().is_some(), "onglet du modèle");
        assert!(exact(&h, &view_label("npm run dev")), "le dernier onglet est affiché");
        assert!(exact(&h, "Nouveau terminal") && exact(&h, "Effacer") && exact(&h, "Fermer le panneau du terminal"));
        h.get_by_role_and_label(egui::accesskit::Role::Tab, "PowerShell").click();
        steps(&mut h, 3);
        assert_eq!(h.state().p().active_tab(), Some("term-1"));
        let text = h.state().p().screen_text("term-1").unwrap();
        assert!(text.contains("│ Colonne  │ 日本語 │"), "cadre et caractères larges : {text}");
        // Taille de la vue : émulateur local tout de suite, serveur regroupé (~100 ms).
        let (cols, rows) = h.state().p().grid_size("term-1").unwrap();
        assert!(cols > 100 && rows >= 20, "grille {cols}×{rows}");
        until(&mut h, "taille envoyée", |h| h.state().p().commands().contains(&format!("resize term-1 {cols}x{rows}")));
        shot(&mut h, &format!("terminal-01-panneau-{}", theme_tag(t)));

        // Focus par un clic dans la vue ; toutes les touches vont au shell.
        h.get_by_label(&view_label("PowerShell")).click();
        steps(&mut h, 2);
        assert!(h.state().p().has_focus(&h.ctx), "la vue a le focus");
        h.get_by_label(&view_label("PowerShell")).type_text("echo bonjour");
        h.key_press(Key::Enter);
        steps(&mut h, 2);
        assert_eq!(sent(&h, "term-1"), "echo bonjour\r");
        for (key, mods, bytes) in [
            (Key::Tab, Modifiers::NONE, "\t"),
            (Key::Escape, Modifiers::NONE, "\x1b"),
            (Key::ArrowUp, Modifiers::NONE, "\x1b[A"),
            (Key::ArrowLeft, Modifiers::CTRL, "\x1b[1;5D"),
            (Key::Tab, Modifiers::SHIFT, "\x1b[Z"),
            (Key::C, Modifiers::CTRL, "\x03"),
            (Key::Backspace, Modifiers::NONE, "\x7f"),
            (Key::F5, Modifiers::NONE, "\x1b[15~"),
        ] {
            let before = sent(&h, "term-1").len();
            h.key_press_modifiers(mods, key);
            steps(&mut h, 2);
            assert_eq!(&sent(&h, "term-1")[before..], bytes, "{key:?} {mods:?}");
            assert!(h.state().p().has_focus(&h.ctx), "{key:?} : le focus reste dans la vue");
        }
        // Ctrl+C livré par egui comme « copier », sans sélection : interruption.
        let before = sent(&h, "term-1").len();
        h.event(Event::Copy);
        steps(&mut h, 2);
        assert_eq!(&sent(&h, "term-1")[before..], "\x03");
        // Alt+lettre : précédé d'Échap.
        let before = sent(&h, "term-1").len();
        // (egui-winit livre la touche et son texte dans la même image.)
        h.input_mut().events.push(Event::Key { key: Key::B, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::ALT });
        h.input_mut().events.push(Event::Text("b".into()));
        steps(&mut h, 2);
        assert_eq!(&sent(&h, "term-1")[before..], "\x1bb");

        // Sortie du shell : visible dans la grille.
        h.state_mut().p_mut().inject(&json!({ "type": "output", "id": "term-1", "data": "echo bonjour\r\nbonjour\r\n\x1b[1;34mPS C:\\Projets\\demo>\x1b[0m " }));
        steps(&mut h, 2);
        assert!(h.state().p().screen_text("term-1").unwrap().contains("\nbonjour\n"));

        // Collage entre crochets (mode 2004), fins de ligne ramenées à \r.
        h.state_mut().p_mut().inject(&json!({ "type": "output", "id": "term-1", "data": "\x1b[?2004h" }));
        let before = sent(&h, "term-1").len();
        h.event(Event::Paste("dir\nls".into()));
        steps(&mut h, 2);
        assert_eq!(&sent(&h, "term-1")[before..], "\x1b[200~dir\rls\x1b[201~");

        // Menu contextuel : tout sélectionner, puis copier (Ctrl+C avec sélection).
        h.get_by_label(&view_label("PowerShell")).click_secondary();
        steps(&mut h, 3);
        assert!(exact(&h, "Copier") && exact(&h, "Coller") && exact(&h, "Tout sélectionner") && exact(&h, "Effacer"), "menu contextuel");
        shot(&mut h, &format!("terminal-02-menu-{}", theme_tag(t)));
        h.get_by_label("Tout sélectionner").click();
        steps(&mut h, 3);
        let before = sent(&h, "term-1").len();
        h.event(Event::Copy);
        h.step();
        let copied = h.output().platform_output.commands.iter().find_map(|c| match c {
            egui::OutputCommand::CopyText(t) => Some(t.clone()),
            _ => None,
        });
        assert!(copied.as_deref().is_some_and(|c| c.contains("package.json") && c.contains("bonjour")), "copie de la sélection : {copied:?}");
        assert_eq!(sent(&h, "term-1").len(), before, "Ctrl+C avec sélection : rien n'est envoyé");
        shot(&mut h, &format!("terminal-03-selection-{}", theme_tag(t)));
        // Toute saisie efface la sélection et ramène en bas.
        h.get_by_label(&view_label("PowerShell")).type_text("x");
        steps(&mut h, 2);

        // Molette : historique ; Maj+PageHaut aussi.
        let lines: String = (0..60).map(|i| format!("ligne {i}\r\n")).collect();
        h.state_mut().p_mut().inject(&json!({ "type": "output", "id": "term-1", "data": lines }));
        steps(&mut h, 2);
        assert!(!h.state().p().screen_text("term-1").unwrap().contains("ligne 0\n"));
        let center = h.get_by_label(&view_label("PowerShell")).rect().center();
        h.hover_at(center);
        wheel(&mut h, 12.0);
        let scrolled = h.state().p().screen_text("term-1").unwrap();
        assert!(scrolled.contains("ligne 5\n") && !scrolled.contains("ligne 59"), "historique affiché par la molette : {scrolled}");
        h.get_by_label(&view_label("PowerShell")).type_text("y");
        steps(&mut h, 2);
        assert!(h.state().p().screen_text("term-1").unwrap().contains("ligne 59"), "la saisie ramène en bas");

        // Ctrl+PageBas : onglet suivant, le focus suit.
        h.key_press_modifiers(Modifiers::CTRL, Key::PageDown);
        steps(&mut h, 3);
        assert_eq!(h.state().p().active_tab(), Some("term-2"));
        assert!(h.state().p().has_focus(&h.ctx));

        // Ctrl+` (touche physique sous Échap) : ferme le panneau, puis le rouvre.
        let ctrl_backtick = Event::Key { key: Key::Backtick, physical_key: Some(Key::Backtick), pressed: true, repeat: false, modifiers: Modifiers::CTRL };
        h.event(ctrl_backtick.clone());
        steps(&mut h, 3);
        assert!(!h.state().p().is_open(), "Ctrl+` ferme le panneau");
        assert!(!h.state().p().has_focus(&h.ctx));
        assert_eq!(h.state().p().published_views().last(), Some(&(false, Some("term-2".to_owned()))), "vue publiée");
        h.event(ctrl_backtick);
        steps(&mut h, 4);
        assert!(h.state().p().is_open() && h.state().p().has_focus(&h.ctx), "rouvert, focus dans la vue");
    }
}

/// Crans de molette (positifs : vers le haut) sous le pointeur.
fn wheel(h: &mut Harness<'_, Pane>, notches: f32) {
    h.event(Event::MouseWheel { unit: egui::MouseWheelUnit::Line, delta: vec2(0.0, notches), phase: egui::TouchPhase::Move, source: egui::MouseWheelSource::Wheel, modifiers: Modifiers::NONE });
    steps(h, 3);
}

/// Première ligne affichée.
fn first_line(h: &Harness<'_, Pane>, tab: &str) -> String {
    h.state().p().screen_text(tab).unwrap().lines().next().unwrap_or_default().to_owned()
}

fn button(h: &mut Harness<'_, Pane>, pos: egui::Pos2, pressed: bool) {
    h.event(Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
    steps(h, 2);
}

/// Historique : molette, barre, bouton « Aller en bas », clavier ; shell arrêté compris.
#[test]
fn simulated_pane_scrolls_its_history() {
    let _gpu = gpu();
    for t in [Theme::Light, Theme::Dark] {
        let mut h = pane(vec2(900.0, 560.0), 340.0, t);
        let inject = |h: &mut Harness<'_, Pane>, v: Value| {
            h.state_mut().p_mut().inject(&v);
            steps(h, 3);
        };
        h.step();
        inject(&mut h, json!({ "type": "hello", "available": true, "error": null, "terminals": [term("term-1", "PowerShell", json!({}))] }));
        inject(&mut h, json!({ "type": "snapshot", "id": "term-1", "cols": 100, "rows": 20, "data": "invite> " }));
        assert!(!exact(&h, "Défilement du terminal") && !exact(&h, "Aller en bas"), "pas de barre sans historique");
        let lines: String = (0..200).map(|i| format!("ligne {i}\r\n")).collect();
        inject(&mut h, json!({ "type": "output", "id": "term-1", "data": lines }));
        let rows = h.state().p().grid_size("term-1").unwrap().1 as usize;
        // 200 lignes et la ligne du curseur ; la dernière affichée est vide.
        let bottom = 201 - rows;
        assert_eq!(first_line(&h, "term-1"), format!("ligne {bottom}"));
        assert!(exact(&h, "Défilement du terminal"), "barre dès qu'il y a un historique");
        assert!(!exact(&h, "Aller en bas"), "déjà en bas");
        shot(&mut h, &format!("terminal-07-barre-{}", theme_tag(t)));

        // Un cran de molette : trois lignes, sans avoir cliqué dans la vue.
        let view = h.get_by_label(&view_label("PowerShell")).rect();
        h.hover_at(view.center());
        wheel(&mut h, 1.0);
        assert_eq!(first_line(&h, "term-1"), format!("ligne {}", bottom - 3));
        assert!(exact(&h, "Aller en bas"));
        // Une sortie qui arrive ne déplace pas la lecture.
        inject(&mut h, json!({ "type": "output", "id": "term-1", "data": "encore\r\n" }));
        assert_eq!(first_line(&h, "term-1"), format!("ligne {}", bottom - 3));
        shot(&mut h, &format!("terminal-08-remonte-{}", theme_tag(t)));
        h.get_by_label("Aller en bas").click();
        steps(&mut h, 3);
        assert_eq!(first_line(&h, "term-1"), format!("ligne {}", bottom + 1));
        assert!(h.state().p().has_focus(&h.ctx), "le bouton rend le clavier au terminal");
        steps(&mut h, 20);
        assert!(!exact(&h, "Aller en bas"));

        // Barre : la poignée se tire jusqu'en haut ; un appui en bas de la piste y ramène.
        let bar = h.get_by_label("Défilement du terminal").rect();
        let grab = pos2(bar.center().x, bar.bottom() - 8.0);
        h.hover_at(grab);
        button(&mut h, grab, true);
        assert_eq!(first_line(&h, "term-1"), format!("ligne {}", bottom + 1), "prendre la poignée ne bouge rien");
        h.hover_at(pos2(grab.x - 60.0, bar.top() - 40.0));
        steps(&mut h, 2);
        assert_eq!(first_line(&h, "term-1"), "invite> ligne 0");
        shot(&mut h, &format!("terminal-09-barre-tiree-{}", theme_tag(t)));
        button(&mut h, pos2(grab.x, bar.top() + 2.0), false);
        assert!(h.state().p().has_focus(&h.ctx), "la barre ne prend pas le clavier");
        h.hover_at(grab);
        button(&mut h, grab, true);
        button(&mut h, grab, false);
        assert_eq!(first_line(&h, "term-1"), format!("ligne {}", bottom + 1));
        assert!(h.state().p().has_focus(&h.ctx), "un simple clic sur la barre non plus");

        // Clavier : Maj+PageHaut, Ctrl+Maj+Début, Haut, Fin ; rien n'est envoyé au shell.
        let before = sent(&h, "term-1").len();
        let both = Modifiers::CTRL | Modifiers::SHIFT;
        for (mods, key, first) in [
            (Modifiers::SHIFT, Key::PageUp, format!("ligne {}", bottom + 1 - rows)),
            (both, Key::Home, "invite> ligne 0".to_owned()),
            (both, Key::ArrowDown, "ligne 1".to_owned()),
            (both, Key::ArrowUp, "invite> ligne 0".to_owned()),
            (both, Key::End, format!("ligne {}", bottom + 1)),
        ] {
            h.key_press_modifiers(mods, key);
            steps(&mut h, 2);
            assert_eq!(first_line(&h, "term-1"), first, "{key:?}");
        }
        assert_eq!(sent(&h, "term-1").len(), before);

        // Le programme a pris la souris : un événement par cran, et la barre reste à nous.
        inject(&mut h, json!({ "type": "output", "id": "term-1", "data": "\x1b[?1000h\x1b[?1006h" }));
        h.hover_at(view.center());
        wheel(&mut h, 1.0);
        let got = sent(&h, "term-1")[before..].to_owned();
        assert!(got.starts_with("\x1b[<64;") && got.matches("\x1b[<").count() == 1, "{got:?}");
        h.hover_at(pos2(bar.center().x, bar.top() + 4.0));
        button(&mut h, pos2(bar.center().x, bar.top() + 4.0), true);
        button(&mut h, pos2(bar.center().x, bar.top() + 4.0), false);
        assert_eq!(first_line(&h, "term-1"), "invite> ligne 0");
        assert_eq!(sent(&h, "term-1")[before..], got, "clic sur la barre : pas pour le programme");
        // Plein écran (vim, htop) : pas d'historique, donc pas de barre ; la molette va au programme.
        inject(&mut h, json!({ "type": "output", "id": "term-1", "data": "\x1b[?1000l\x1b[?1006l\x1b[?1049h" }));
        assert!(!exact(&h, "Défilement du terminal"));
        let before = sent(&h, "term-1").len();
        h.hover_at(view.center());
        wheel(&mut h, -1.0);
        assert_eq!(&sent(&h, "term-1")[before..], "\x1b[B\x1b[B\x1b[B");
        h.key_press_modifiers(Modifiers::SHIFT, Key::PageUp);
        steps(&mut h, 2);
        assert!(sent(&h, "term-1").ends_with("\x1b[5;2~"), "Maj+PageHaut rendu au programme");
        inject(&mut h, json!({ "type": "output", "id": "term-1", "data": "\x1b[?1049l" }));

        // Shell arrêté : la vue perd deux lignes au profit du bandeau, on remonte quand même
        // jusqu'à la première.
        h.key_press_modifiers(both, Key::End);
        steps(&mut h, 2);
        inject(&mut h, json!({ "type": "exited", "id": "term-1", "exitCode": 0 }));
        let ends = |h: &mut Harness<'_, Pane>| {
            let view = h.get_by_label(&view_label("PowerShell")).rect();
            h.hover_at(view.center());
            wheel(h, 100.0);
        };
        ends(&mut h);
        assert_eq!(first_line(&h, "term-1"), "invite> ligne 0");
        shot(&mut h, &format!("terminal-10-arrete-remonte-{}", theme_tag(t)));
        wheel(&mut h, -100.0);
        shot(&mut h, &format!("terminal-11-arrete-bas-{}", theme_tag(t)));
    }
}

#[test]
fn simulated_pane_tabs_activity_and_exited_shell() {
    let _gpu = gpu();
    for t in [Theme::Light, Theme::Dark] {
        let mut h = pane(vec2(1100.0, 620.0), 360.0, t);
        two_tabs(&mut h);
        // Activité du modèle sur l'onglet affiché, puis sur un autre onglet.
        h.state_mut().p_mut().inject(&json!({ "type": "activity", "id": "term-2", "label": "Exécute « npm run dev »" }));
        steps(&mut h, 2);
        assert!(exact(&h, "Hector Code exécute : « npm run dev »"), "pastille d'activité");
        assert!(h.state().p().busy());
        shot(&mut h, &format!("terminal-04-activite-{}", theme_tag(t)));
        h.get_by_role_and_label(egui::accesskit::Role::Tab, "PowerShell").click();
        steps(&mut h, 2);
        assert!(exact(&h, "Hector Code exécute : « npm run dev » (onglet « npm run dev »)"));
        h.state_mut().p_mut().inject(&json!({ "type": "activity", "id": "term-2", "label": null }));
        until(&mut h, "fin d'activité", |h| !h.state().p().busy());
        // Le modèle montre un onglet : panneau ouvert dessus, sans prendre le focus.
        h.state_mut().p_mut().set_open(false);
        steps(&mut h, 2);
        h.state_mut().p_mut().inject(&json!({ "type": "show", "id": "term-2" }));
        steps(&mut h, 3);
        assert!(h.state().p().is_open() && h.state().p().active_tab() == Some("term-2"));
        assert!(!h.state().p().has_focus(&h.ctx), "show ne prend pas le focus");

        // Shell arrêté : ligne d'état, « Relancer », « Fermer ».
        h.state_mut().p_mut().inject(&json!({ "type": "output", "id": "term-2", "data": "\r\n\x1b[31mErreur : port 5173 déjà utilisé\x1b[0m\r\n" }));
        h.state_mut().p_mut().inject(&json!({ "type": "exited", "id": "term-2", "exitCode": 1 }));
        steps(&mut h, 3);
        assert!(exact(&h, "Le shell s’est arrêté (code 1)"));
        let before = h.state().p().sent_to("term-2").len();
        h.get_by_label(&view_label("npm run dev")).click();
        h.get_by_label(&view_label("npm run dev")).type_text("rien");
        steps(&mut h, 2);
        assert_eq!(h.state().p().sent_to("term-2").len(), before, "rien n'est envoyé à un shell arrêté");
        shot(&mut h, &format!("terminal-05-arrete-{}", theme_tag(t)));
        h.get_by_label("Relancer").click();
        steps(&mut h, 2);
        assert!(h.state().p().commands().contains(&"restart term-2".to_owned()), "{:?}", h.state().p().commands());

        // « + », effacer, fermer un onglet, renommer par double-clic.
        h.get_by_label("Nouveau terminal").click();
        h.get_by_label("Effacer").click();
        h.get_by_label("Fermer le terminal « PowerShell »").click();
        steps(&mut h, 3);
        let cmds = h.state().p().commands();
        for c in ["create", "clear term-2", "close term-1"] {
            assert!(cmds.contains(&c.to_owned()), "commande « {c} » : {cmds:?}");
        }
        // Les clics précédents sont loin (sinon egui compterait un triple-clic).
        steps(&mut h, 10);
        let tab = h.get_by_role_and_label(egui::accesskit::Role::Tab, "npm run dev").rect().center();
        h.event(Event::PointerMoved(tab));
        for _ in 0..2 {
            h.event(Event::PointerButton { pos: tab, button: egui::PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE });
            h.event(Event::PointerButton { pos: tab, button: egui::PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
        }
        steps(&mut h, 3);
        assert!(exact(&h, "Nom du terminal"), "renommage en place");
        // Le titre est tout sélectionné : la saisie le remplace.
        h.get_by_label("Nom du terminal").type_text("Serveur de dev");
        h.key_press(Key::Enter);
        steps(&mut h, 3);
        assert!(h.state().p().commands().contains(&"rename term-2 Serveur de dev".to_owned()), "{:?}", h.state().p().commands());
        // Fermé par le serveur : l'onglet voisin prend la place.
        h.state_mut().p_mut().inject(&json!({ "type": "closed", "id": "term-1" }));
        steps(&mut h, 2);
        assert_eq!(h.state().p().tabs().len(), 1);
    }
}

#[test]
fn simulated_pane_empty_and_unavailable() {
    let _gpu = gpu();
    for t in [Theme::Light, Theme::Dark] {
        // Aucun onglet : état vide, « Nouveau terminal » crée un onglet.
        let mut h = pane(vec2(900.0, 520.0), 300.0, t);
        h.step();
        assert!(has(&h, "Connexion au terminal"), "avant le hello");
        h.state_mut().p_mut().inject(&json!({ "type": "hello", "available": true, "terminals": [] }));
        steps(&mut h, 3);
        assert!(exact(&h, "Aucun terminal ouvert"));
        shot(&mut h, &format!("terminal-06-vide-{}", theme_tag(t)));
        h.query_all_by_label("Nouveau terminal").last().unwrap().click();
        steps(&mut h, 2);
        assert!(h.state().p().commands().iter().any(|c| c == "create"));
        // Un onglet créé par le serveur s'affiche.
        h.state_mut().p_mut().inject(&json!({ "type": "created", "terminal": term("term-7", "Invite de commandes", json!({ "shell": "cmd" })) }));
        h.state_mut().p_mut().inject(&json!({ "type": "output", "id": "term-7", "data": "Microsoft Windows [version 10.0.26300]\r\n\r\nC:\\Projets\\demo>" }));
        steps(&mut h, 3);
        assert!(exact(&h, &view_label("Invite de commandes")));
        assert!(h.state().p().screen_text("term-7").unwrap().contains("C:\\Projets\\demo>"));

        // Indisponible : explication du serveur, aucune commande possible.
        let mut h = pane(vec2(900.0, 520.0), 300.0, t);
        h.step();
        h.state_mut().p_mut().inject(&json!({ "type": "hello", "available": false, "error": "node-pty est introuvable : le terminal intégré n’est pas disponible sur ce serveur.", "terminals": [] }));
        steps(&mut h, 3);
        assert!(exact(&h, "Terminal indisponible"));
        assert!(has(&h, "node-pty est introuvable"));
        assert!(!h.state().p().available());
        shot(&mut h, &format!("terminal-07-indisponible-{}", theme_tag(t)));
    }
}

/// Temps de dessin d'une grille 120×40 pleine de couleurs : chaque image réécrit tout
/// l'écran (dessin complet), puis l'écran reste fixe (dessin gardé). Affiche les temps.
#[test]
fn full_color_grid_draws_fast() {
    let _gpu = gpu();
    let mut h = pane(vec2(1060.0, 860.0), 780.0, Theme::Dark);
    h.step();
    h.state_mut().p_mut().inject(&json!({ "type": "hello", "available": true, "terminals": [term("term-1", "Couleurs", json!({ "cols": 120, "rows": 40 }))] }));
    h.state_mut().p_mut().inject(&json!({ "type": "snapshot", "id": "term-1", "cols": 120, "rows": 40, "data": "" }));
    steps(&mut h, 4);
    let (cols, rows) = h.state().p().grid_size("term-1").unwrap();
    assert!(cols >= 120 && rows >= 40, "grille {cols}×{rows}");
    let screen = |seed: u32| -> String {
        let mut s = String::from("\x1b[H");
        for r in 0..40u32 {
            for c in 0..120u32 {
                let v = (r * 131 + c * 17 + seed * 7) % 256;
                let ch = (b'!' + ((r + c + seed) % 90) as u8) as char;
                s.push_str(&format!("\x1b[38;5;{};48;5;{}m{ch}", v, (v + 128) % 256));
            }
            if r < 39 {
                s.push_str("\r\n");
            }
        }
        s.push_str("\x1b[0m");
        s
    };
    let frames = 40;
    let start = Instant::now();
    let mut tess = Duration::ZERO;
    for i in 0..frames {
        h.state_mut().p_mut().inject(&json!({ "type": "output", "id": "term-1", "data": screen(i) }));
        h.step();
        let shapes = h.output().shapes.clone();
        let t0 = Instant::now();
        let _ = h.ctx.tessellate(shapes, 1.0);
        tess += t0.elapsed();
    }
    let full = start.elapsed() / frames;
    let tess = tess / frames;
    let start = Instant::now();
    for _ in 0..frames {
        h.step();
    }
    let still = start.elapsed() / frames;
    eprintln!("[terminal] grille {cols}×{rows} : image réécrite {full:?} (dont tessellation {tess:?} mesurée à part), image fixe {still:?}");
    shot(&mut h, "terminal-08-couleurs-120x40");
    // Bornes larges (profil de développement, machine partagée) : un dessin qui ferait
    // chuter l'interface les dépasserait de loin.
    assert!(full < Duration::from_millis(60), "image réécrite trop lente : {full:?}");
    assert!(still < Duration::from_millis(20), "image fixe trop lente : {still:?}");
}

// ---------------------------------------------------------------------------
// Application complète contre le vrai serveur

/// Dossier de projet jetable.
fn project(tag: &str) -> PathBuf {
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("terminal_proj_{tag}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("LISEZMOI.md"), "# Projet\n").unwrap();
    root
}

fn app(server: &FixtureServer, root: &PathBuf, size: Vec2, t: Theme) -> Harness<'static, HectorApp> {
    let s = server.api().post("/api/code/sessions", &json!({ "root": root.display().to_string(), "title": "Essai du terminal" })).expect("session");
    let mut prefs = Prefs::in_memory();
    prefs.set("hector.mode", "code");
    prefs.set("hector.code.activeSession", s["id"].clone());
    let api = server.api();
    Harness::builder()
        .allow_missing_glyphs()
        .with_size(size)
        .with_step_dt(0.05)
        .with_max_steps(400)
        .with_theme(t)
        .wgpu()
        .build_eframe(move |cc| HectorApp::new(cc, ServerSource::Attach(api), prefs))
}

fn terminal_of<'a>(h: &'a Harness<'_, HectorApp>) -> &'a TerminalPanel {
    h.state().code().expect("mode Code").terminal()
}

fn server_state(server: &FixtureServer) -> Option<Value> {
    server.api().get("/api/code/terminal/state").ok()
}

#[test]
fn app_terminal_against_the_fixture_server() {
    let _gpu = gpu();
    let server = FixtureServer::start("terminal_app", "demo");
    let Some(state) = server_state(&server) else {
        eprintln!("[terminal] le serveur de test n'a pas encore la route /api/code/terminal : test ignoré");
        return;
    };
    if state["available"] != true {
        eprintln!("[terminal] terminal indisponible sur le serveur de test ({}) : test ignoré", state["error"]);
        return;
    }
    let root = project("app");
    let t = support::test_theme();
    let mut h = app(&server, &root, vec2(1360.0, 860.0), t);
    until(&mut h, "session ouverte", |h| exact(h, "Mode de permission : Normal") && exact(h, "Terminal"));
    until(&mut h, "flux du terminal", |h| terminal_of(h).available());
    assert!(!terminal_of(&h).is_open());
    // Bouton « Terminal » : panneau ouvert, premier onglet créé dans le dossier de la session.
    h.get_by_label("Terminal").click();
    until_for(&mut h, 40, "premier onglet", |h| terminal_of(h).tabs().len() == 1 && terminal_of(h).active_tab().is_some());
    let id = terminal_of(&h).active_tab().unwrap().to_owned();
    until_for(&mut h, 40, "invite du shell", |h| terminal_of(h).screen_text(&id).is_some_and(|s| s.trim().len() > 2));
    let st = server_state(&server).unwrap();
    let tab = st["terminals"].as_array().and_then(|a| a.iter().find(|x| x["id"] == id.as_str())).cloned().expect("onglet côté serveur");
    let start_cwd = tab["startCwd"].as_str().unwrap_or_default().to_lowercase();
    assert!(start_cwd.contains(&format!("terminal_proj_app_{}", std::process::id())), "dossier de la session : {start_cwd}");
    assert_eq!(tab["by"], "user");
    // Le panneau est sous la zone de saisie, pleine largeur de la zone principale.
    let view = h.get_by_label_contains("Terminal « ").rect();
    assert!(view.bottom() > 820.0 && view.left() < SIDEBAR_WIDTH + 20.0, "panneau en bas : {view:?}");
    // La vue a le focus : on tape une commande.
    until(&mut h, "focus dans la vue", |h| terminal_of(h).has_focus(&h.ctx));
    h.get_by_label_contains("Terminal « ").type_text("echo bonjour-terminal");
    h.key_press(Key::Enter);
    until_for(&mut h, 30, "sortie dans la grille", |h| terminal_of(h).all_text(&id).is_some_and(|s| s.matches("bonjour-terminal").count() >= 2));
    support::capture(&mut h, &format!("terminal-10-app-echo-{}", theme_tag(t)));
    // Taille et vue publiées au serveur.
    let (cols, rows) = terminal_of(&h).grid_size(&id).unwrap();
    until(&mut h, "taille et vue côté serveur", |_| {
        server_state(&server).is_some_and(|s| {
            let tab = s["terminals"].as_array().and_then(|a| a.iter().find(|x| x["id"] == id.as_str()).cloned()).unwrap_or_default();
            tab["cols"] == cols && tab["rows"] == rows && s["view"]["open"] == true && s["view"]["activeId"] == id.as_str()
        })
    });
    until(&mut h, "préférence d'ouverture", |h| h.state().shared().and_then(|s| s.prefs.bool("terminal.open")) == Some(true));
    // « Effacer » : l'historique (effacé par le serveur, événement `clear`) disparaît ;
    // l'écran reste (le serveur demande au shell de se redessiner par Ctrl+L, ce que
    // Windows PowerShell 5.1 fait par une nouvelle invite).
    h.get_by_label_contains("Terminal « ").type_text("1..60 | % { \"ligne-$_\" }");
    h.key_press(Key::Enter);
    until_for(&mut h, 30, "soixante lignes", |h| terminal_of(h).all_text(&id).is_some_and(|s| s.contains("ligne-60")));
    assert!(terminal_of(&h).all_text(&id).unwrap().contains("\nligne-10\n"), "historique rempli");
    h.get_by_label("Effacer").click();
    until_for(&mut h, 30, "historique effacé", |h| terminal_of(h).all_text(&id).is_some_and(|s| !s.contains("\nligne-10\n") && !s.contains("bonjour-terminal")));
    // `exit` : ligne du shell arrêté ; « Relancer » : même onglet, nouveau shell.
    until(&mut h, "focus revenu dans la vue", |h| terminal_of(h).has_focus(&h.ctx));
    h.get_by_label_contains("Terminal « ").type_text("exit");
    h.key_press(Key::Enter);
    until_for(&mut h, 30, "shell arrêté", |h| has(h, "Le shell s’est arrêté"));
    support::capture(&mut h, &format!("terminal-15-app-arrete-{}", theme_tag(t)));
    let prompts = terminal_of(&h).all_text(&id).unwrap().matches("PS C:").count();
    h.get_by_label("Relancer").click();
    until_for(&mut h, 40, "shell relancé", |h| !has(h, "Le shell s’est arrêté") && terminal_of(h).all_text(&id).is_some_and(|s| s.matches("PS C:").count() > prompts));
    support::capture(&mut h, &format!("terminal-15b-app-relance-{}", theme_tag(t)));
    assert_eq!(terminal_of(&h).active_tab(), Some(id.as_str()), "même onglet après la relance");
    // Menu ▾ des shells : un onglet « Invite de commandes ».
    h.get_by_label("Choisir le shell du nouveau terminal").click();
    until(&mut h, "menu des shells", |h| has(h, "Invite de commandes"));
    support::capture(&mut h, &format!("terminal-16-app-shells-{}", theme_tag(t)));
    h.get_by_label_contains("Invite de commandes").click();
    until_for(&mut h, 40, "onglet cmd", |h| terminal_of(h).tabs().len() == 2 && terminal_of(h).active_tab() != Some(id.as_str()));
    let cmd = terminal_of(&h).active_tab().unwrap().to_owned();
    until_for(&mut h, 40, "invite de cmd", |h| terminal_of(h).screen_text(&cmd).is_some_and(|s| s.contains('>')));
    let st = server_state(&server).unwrap();
    assert!(st["terminals"].as_array().unwrap().iter().any(|x| x["id"] == cmd.as_str() && x["shell"] == "cmd"), "shell choisi : {st}");
    support::capture(&mut h, &format!("terminal-17-app-cmd-{}", theme_tag(t)));
    h.get_by_label_contains("Fermer le terminal « Invite").click();
    until(&mut h, "onglet cmd fermé", |h| terminal_of(h).tabs().len() == 1);
    // Fermeture de l'onglet : le shell est tué, l'onglet disparaît.
    h.get_by_label_contains("Fermer le terminal « ").click();
    until(&mut h, "onglet fermé", |h| terminal_of(h).tabs().is_empty());
    until(&mut h, "onglet fermé côté serveur", |_| server_state(&server).is_some_and(|s| s["terminals"].as_array().is_some_and(Vec::is_empty)));
    support::capture(&mut h, &format!("terminal-11-app-vide-{}", theme_tag(t)));
    // Ctrl+` referme le panneau.
    h.event(Event::Key { key: Key::Backtick, physical_key: Some(Key::Backtick), pressed: true, repeat: false, modifiers: Modifiers::CTRL });
    until(&mut h, "panneau fermé", |h| !terminal_of(h).is_open());
    support::assert_no_panic(&h);
    let _ = std::fs::remove_dir_all(&root);
}

// ---------------------------------------------------------------------------
// Transcription des outils Terminal*

const ROOT: &str = r"C:\Projets\demo";

struct Scene {
    state: CodeState,
    view: TranscriptView,
    agent: Agent,
    actions: Vec<TranscriptAction>,
}

fn scene_in(state: CodeState, size: Vec2, t: Theme) -> Harness<'static, Scene> {
    let agent = agent_for(state.session.as_ref());
    builder_in(size, t).build_ui_state(
        |ui, s: &mut Scene| {
            let ctx = TranscriptCtx { state: &s.state, root: ROOT, agent: &s.agent };
            let actions = transcript(ui, &mut s.view, &ctx);
            s.actions.extend(actions);
        },
        Scene { state, view: TranscriptView::default(), agent, actions: Vec::new() },
    )
}

fn tool(id: &str, name: &str, input: Value, status: &str, output: &str, display: Value) -> Value {
    let mut t = json!({ "type": "tool", "id": id, "name": name, "input": input, "status": status, "startedAt": 1_764_936_000_000i64, "finishedAt": 1_764_936_002_400i64 });
    if !output.is_empty() {
        t["output"] = json!(output);
    }
    if !display.is_null() {
        t["display"] = display;
    }
    t
}

fn terminal_state() -> CodeState {
    let msgs = json!([
        { "id": "u1", "role": "user", "kind": "prompt", "content": "Lance le serveur de dev et les tests.", "createdAt": 1_764_936_000_000i64 },
        { "id": "a1", "role": "assistant", "kind": "turn", "blocks": [
            { "type": "text", "text": "Je lance les tests dans un nouvel onglet du terminal." },
            tool("r1", "TerminalRun", json!({ "command": "npm test", "newTab": true }), "success", "", json!({ "tabId": "term-3", "title": "npm test", "command": "npm test", "cwd": ROOT, "status": "done", "exitCode": 0, "output": "> demo@1.0.0 test\n> vitest run\n\n ✓ src/app.test.js (4 tests) 12ms\n\n Test Files  1 passed (1)\n      Tests  4 passed (4)", "lines": 6, "truncated": false, "newTab": true, "integration": true, "durationMs": 2400 })),
            tool("r2", "TerminalRun", json!({ "command": "npm run lint" }), "error", "", json!({ "tabId": "term-3", "title": "npm test", "command": "npm run lint", "cwd": ROOT, "status": "done", "exitCode": 1, "output": "src/app.js\n  12:7  error  'x' is defined but never used  no-unused-vars\n\n✖ 1 problem (1 error, 0 warnings)", "lines": 4, "truncated": false, "newTab": false, "integration": true, "durationMs": 1800 })),
            tool("r3", "TerminalRun", json!({ "command": "npm run dev", "newTab": true, "timeout": 10 }), "success", "", json!({ "tabId": "term-4", "title": "npm run dev", "command": "npm run dev", "cwd": ROOT, "status": "running", "exitCode": null, "output": "  VITE v5.4.0  ready in 312 ms\n\n  ➜  Local:   http://localhost:5173/", "lines": 3, "truncated": false, "newTab": true, "integration": true, "durationMs": 10000 })),
            tool("t1", "TerminalRead", json!({ "tabId": "term-1" }), "success", "", json!({ "tabId": "term-1", "title": "PowerShell", "cwd": ROOT, "busy": true, "command": "npm run build", "lastExitCode": 0, "exited": false, "lines": 3, "text": "PS C:\\Projets\\demo> npm run build\n> vite build\nbuilding for production...", "truncated": false })),
            tool("t2", "TerminalTabs", json!({}), "success", "", json!({ "action": "list", "tabs": [
                { "tabId": "term-1", "title": "PowerShell", "shell": "powershell", "cwd": ROOT, "busy": true, "command": "npm run build", "exited": false, "active": true, "by": "user" },
                { "tabId": "term-4", "title": "npm run dev", "shell": "powershell", "cwd": ROOT, "busy": true, "command": "npm run dev", "exited": false, "active": false, "by": "model" }
            ] })),
            tool("t3", "TerminalTabs", json!({ "action": "interrupt", "tabId": "term-4" }), "success", "", json!({ "action": "interrupt", "tabId": "term-4", "tabs": [{ "tabId": "term-4", "title": "npm run dev", "shell": "powershell", "cwd": ROOT, "busy": false, "exited": false, "active": false, "by": "model" }] })),
            // TUI : touches dans un menu, puis lecture de l'écran d'un programme plein écran.
            tool("k1", "TerminalTabs", json!({ "action": "keys", "tabId": "term-5", "keys": ["Down*2", "Enter"] }), "success", "", json!({ "action": "keys", "tabId": "term-5",
                "tabs": [{ "tabId": "term-5", "title": "npm create", "shell": "powershell", "cwd": ROOT, "busy": true, "command": "npm create vite@latest", "exited": false, "active": true, "by": "model" }],
                "sequence": [{ "key": "Down", "repeat": 2 }, { "key": "Enter" }],
                "screen": "◇  Project name:\n│  demo\n│\n◆  Select a framework:\n│  ○ Vanilla\n│  ○ Vue\n│  ● React\n│  ○ Preact\n└", "fullScreen": false })),
            tool("t4", "TerminalRead", json!({ "tabId": "term-6" }), "success", "", json!({ "tabId": "term-6", "title": "htop", "cwd": ROOT, "busy": true, "command": "htop", "lastExitCode": null, "exited": false, "lines": 4, "text": "  CPU[|||        12.0%]\n  Mem[|||||   2.1G/16G]\n\n  PID USER      CPU% COMMAND", "truncated": false, "screen": true })),
            { "type": "text", "text": "Les tests passent ; le lint signale une variable inutilisée." }
        ]}
    ]);
    let s = json!({ "id": "s1", "title": "Terminal", "root": ROOT, "cwd": ROOT, "mode": "default", "engine": "hector", "model": "modele-test" });
    let snap = SessionSnapshot::from_value(&json!({ "session": s, "messages": msgs, "busy": false, "shells": [] })).expect("état");
    let mut st = CodeState::new(Some("s1".into()));
    st.apply_snapshot(&snap, SnapshotOptions::default());
    st
}

#[test]
fn transcript_renders_terminal_tools() {
    let _gpu = gpu();
    for t in [Theme::Light, Theme::Dark] {
        let mut h = scene_in(terminal_state(), vec2(980.0, 1800.0), t);
        steps(&mut h, 8);
        for l in [
            "TerminalRun(npm test) nouvel onglet",
            "TerminalRun(npm run lint)",
            "TerminalRun(npm run dev) nouvel onglet",
            "TerminalRead(« PowerShell »)",
            "TerminalTabs(list)",
            "TerminalTabs(interrupt term-4)",
            "TerminalTabs(keys ↓ ×2 · Entrée)",
            "TerminalRead(« htop »)",
        ] {
            assert!(has(&h, l), "en-tête « {l} » absent");
        }
        for l in [
            "Terminé (code 0) · onglet « npm test » · 2,4 s",
            "Code de sortie 1 · onglet « npm test » · 1,8 s",
            "Toujours en cours après 10 s · onglet « npm run dev »",
            "Onglet « PowerShell » · en cours : npm run build",
            "3 lignes lues",
            "2 onglets",
            "Commande interrompue dans « npm run dev »",
            "Touches envoyées à « npm create »",
            "Écran après la saisie",
            "Écran lu",
        ] {
            assert!(has(&h, l), "« {l} » absent");
        }
        assert!(has(&h, "Tests  4 passed"), "sortie de la commande");
        shot(&mut h, &format!("terminal-12-transcription-{}", theme_tag(t)));
        // « Voir dans le terminal » : action vers le panneau, onglet du bloc.
        h.query_all_by_label("Voir dans le terminal").next().expect("bouton").click();
        steps(&mut h, 2);
        assert!(h.state().actions.contains(&TranscriptAction::OpenTerminal { tab_id: "term-3".into() }), "{:?}", h.state().actions);
        // Détails : écran lu, liste des onglets, écran après les touches, écran d'un TUI.
        for l in ["3 lignes lues", "2 onglets", "Écran après la saisie", "Écran lu"] {
            h.query_all_by_label(l).next().unwrap().click();
            steps(&mut h, 2);
        }
        assert!(has(&h, "building for production"));
        assert!(has(&h, "ouvert par Hector"));
        assert!(has(&h, "● React"), "écran après les touches");
        assert!(has(&h, "PID USER"), "écran du programme plein écran");
        shot(&mut h, &format!("terminal-13-transcription-details-{}", theme_tag(t)));
    }
}

// ---------------------------------------------------------------------------
// Réglages : onglet Code, section Terminal

#[test]
fn settings_terminal_section() {
    let _gpu = gpu();
    let server = FixtureServer::start("terminal_settings", "demo");
    let known = server.api().get("/api/settings").ok().is_some_and(|s| s["code"].get("terminal").is_some());
    if !known || server_state(&server).is_none() {
        eprintln!("[terminal] le serveur de test ne connaît pas encore code.terminal : test ignoré");
        return;
    }
    let t = support::test_theme();
    let mut h = support::harness_in(&server, vec2(1200.0, 860.0), t);
    until(&mut h, "réglages chargés", |h| h.state().shared().is_some_and(|s| s.settings.is_loaded()));
    h.state_mut().shared_mut().expect("état partagé").request(hector_core::Request::OpenSettings(hector_core::SettingsTab::Code));
    until(&mut h, "section Terminal", |h| h.query_all_by_role_and_label(egui::accesskit::Role::Switch, "Terminal intégré").next().is_some());
    // Shells proposés par le serveur (« Automatique » par défaut).
    until(&mut h, "shell par défaut", |h| h.query_all_by_role_and_label(egui::accesskit::Role::ComboBox, "Automatique").next().is_some());
    // L'onglet a d'autres listes « Automatique » : celle de la rangée « Shell par défaut ».
    h.get_by_label("Shell par défaut").scroll_to_me();
    steps(&mut h, 10);
    support::capture(&mut h, &format!("terminal-14-reglages-{}", theme_tag(t)));
    let row = h.get_by_label("Shell par défaut").rect().center().y;
    let combo = h
        .query_all_by_role_and_label(egui::accesskit::Role::ComboBox, "Automatique")
        .min_by(|a, b| (a.rect().center().y - row).abs().total_cmp(&(b.rect().center().y - row).abs()))
        .expect("liste du shell");
    combo.click();
    steps(&mut h, 4);
    h.get_by_label("Invite de commandes").click();
    steps(&mut h, 4);
    h.get_by_role_and_label(egui::accesskit::Role::Switch, "Terminal intégré").click();
    steps(&mut h, 2);
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Enregistrer").click();
    until(&mut h, "réglages enregistrés", |_| {
        server.api().get("/api/settings").ok().is_some_and(|s| s["code"]["terminal"] == false && s["code"]["terminalShell"] == "cmd")
    });
    support::assert_no_panic(&h);
}
