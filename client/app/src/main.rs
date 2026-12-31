// Pas de console en version finale ; elle reste utile pendant le développement.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::io::Write;
use std::process::ExitCode;

use hector_core::prefs::Prefs;
use hectorllm::{HectorApp, ServerSource};

/// Consigne chaque panique dans un journal local (sans contenu des discussions).
fn install_panic_log() {
    let Some(log_path) = Prefs::default_path().and_then(|p| p.parent().map(|d| d.join("journal.log"))) else { return };
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if let Some(dir) = log_path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if std::fs::metadata(&log_path).is_ok_and(|m| m.len() > 1 << 20) {
            let _ = std::fs::remove_file(&log_path);
        }
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&log_path) {
            let now = hector_core::util::now_ms();
            let thread = std::thread::current();
            let _ = writeln!(f, "[{now}] fil {:?} : {info}", thread.name().unwrap_or("?"));
        }
        default_hook(info);
    }));
}

/// Lance HectorLLM (sa fenêtre) détaché du pont stdio : sans hériter des tuyaux de l'agent,
/// et hors du job de l'agent quand c'est permis (il survit à la fin du pont).
fn launch_detached(exe: &std::path::Path) -> std::io::Result<()> {
    use std::process::{Command, Stdio};
    let spawn = |flags: u32| {
        let mut cmd = Command::new(exe);
        cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(flags);
        }
        #[cfg(not(windows))]
        let _ = flags;
        cmd.spawn().map(|_| ())
    };
    // DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP, avec puis sans CREATE_BREAKAWAY_FROM_JOB.
    const BASE: u32 = 0x0000_0008 | 0x0000_0200;
    spawn(BASE | 0x0100_0000).or_else(|_| spawn(BASE))
}

/// Pont stdio de l'orchestrateur (`HectorLLM.exe --mcp-stdio`) : relaie vers la passerelle MCP
/// de la fenêtre déjà ouverte (lancée au besoin). Pas de fenêtre dans ce processus.
fn run_stdio_bridge() -> ExitCode {
    let prefs = Prefs::load(Prefs::default_path());
    let port = hector_core::gateway::configured_port(&prefs);
    let launch = std::env::current_exe().ok().map(|exe| Box::new(move || launch_detached(&exe)) as Box<dyn Fn() -> std::io::Result<()> + Send + Sync>);
    hector_gateway::stdio::run(
        std::io::stdin().lock(),
        std::io::stdout(),
        hector_gateway::stdio::Bridge { port, launch, wait: std::time::Duration::from_secs(90) },
    );
    ExitCode::SUCCESS
}

fn main() -> ExitCode {
    install_panic_log();
    if std::env::args().skip(1).any(|a| a == hector_core::gateway::STDIO_ARG) {
        return run_stdio_bridge();
    }
    // Remplacement des fichiers d'une mise à jour, application fermée (sans fenêtre).
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some(hector_core::update::APPLY_ARG) {
        return hectorllm::update::apply_main(&args[1..]);
    }
    // Son et images d'un fichier audio ou vidéo, demandés par le serveur (sans fenêtre).
    if args.first().map(String::as_str) == Some(hectorllm::media_extract::ARG) {
        return hectorllm::media_extract::main(&args[1..]);
    }
    // Application rouverte après une mise à jour : elle en dit le résultat.
    let updated = match args.as_slice() {
        [flag, result, ..] if flag == hector_core::update::RESULT_ARG => Some(result.clone()),
        _ => None,
    };
    // Polices de Windows lues sans être copiées.
    #[cfg(windows)]
    hector_core::fonts::install_reader(hectorllm::platform::map_file);
    // Fenêtres du bureau pour les mentions « @ » (liste et capture).
    #[cfg(windows)]
    hector_core::desktop::install(Box::new(hectorllm::platform::WinDesktop));
    // Contrôle de l'ordinateur d'Hector Code (écrans, entrées, UI Automation…).
    #[cfg(windows)]
    hector_core::computer::install(Box::new(hectorllm::platform::WinComputer::new()));
    // Vidéos et aperçus de la visionneuse (Media Foundation, Shell).
    #[cfg(windows)]
    hector_core::media::install(Box::new(hectorllm::platform::WinMedia));
    // Micro de la saisie vocale (WASAPI), ouvert seulement pendant une dictée.
    #[cfg(windows)]
    hector_core::speech::install(Box::new(hectorllm::platform::WinMicrophone));
    let _ = std::thread::Builder::new().name("hector-menage".into()).spawn(hector_core::media::sweep);
    let prefs_path = Prefs::default_path();
    let size = Prefs::load(prefs_path.clone())
        .get("window")
        .and_then(|v| v.as_array().cloned())
        .and_then(|a| Some([a.first()?.as_f64()? as f32, a.get(1)?.as_f64()? as f32]))
        .filter(|[w, h]| *w >= 720.0 && *h >= 480.0)
        .unwrap_or([1200.0, 800.0]);

    // Essais de bout en bout : fenêtre posée là où on le demande (hors de l'écran), sans
    // prendre le focus (`HECTOR_WINDOW_POS=-3000,100`).
    let position = std::env::var("HECTOR_WINDOW_POS").ok().and_then(|v| {
        let (x, y) = v.split_once(',')?;
        Some([x.trim().parse::<f32>().ok()?, y.trim().parse::<f32>().ok()?])
    });

    let mut last_error = String::new();
    // OpenGL d'abord ; wgpu en secours (bureau à distance, machine virtuelle).
    for renderer in [eframe::Renderer::Glow, eframe::Renderer::Wgpu] {
        let mut viewport = egui::ViewportBuilder::default()
            .with_title("HectorLLM")
            .with_app_id("HectorLLM")
            .with_inner_size(size)
            .with_min_inner_size(hectorllm::MIN_WINDOW_SIZE);
        // Sous Windows, l'icône vient de l'exécutable (ci-dessous) ; vide ici, sinon eframe
        // mettrait celle d'egui.
        viewport = viewport.with_icon(if cfg!(windows) { egui::IconData::default() } else { hectorllm::window_icon() });
        if let Some(pos) = position {
            viewport = viewport.with_position(pos).with_active(false);
        }
        let options = eframe::NativeOptions { viewport, renderer, centered: position.is_none(), ..Default::default() };
        let (path, updated) = (prefs_path.clone(), updated.clone());
        let outcome = eframe::run_native(
            "HectorLLM",
            options,
            Box::new(move |cc| {
                #[cfg(windows)]
                hectorllm::platform::set_window_icon(cc);
                let mut app = HectorApp::new(cc, ServerSource::Launch, Prefs::load(path));
                app.set_update_result(updated);
                Ok(Box::new(app))
            }),
        );
        match outcome {
            Ok(()) => return ExitCode::SUCCESS,
            Err(e) => last_error = format!("{renderer} : {e}"),
        }
    }
    rfd::MessageDialog::new()
        .set_title("HectorLLM")
        .set_description(format!(
            "HectorLLM n'a pas pu ouvrir sa fenêtre : aucun moteur graphique disponible.\n\nDétail : {last_error}\n\nMettez à jour le pilote de votre carte graphique, puis relancez."
        ))
        .set_level(rfd::MessageLevel::Error)
        .show();
    ExitCode::FAILURE
}
