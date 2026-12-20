//! Fenêtres du bureau (mentions « @ ») : liste et capture réelles sous Windows, sur une
//! fenêtre créée pour l'occasion (formulaire WinForms dans un PowerShell à part), jamais sur
//! une application de l'utilisateur (le Bloc-notes de Windows 11, par exemple, rouvrirait la
//! session de l'utilisateur dans sa propre fenêtre).

#![cfg(windows)]

use std::os::windows::process::CommandExt as _;
use std::time::{Duration, Instant};

// Sans console : une console visible prendrait le premier plan à l’utilisateur (et le
// formulaire avec elle, PowerShell devenant le processus au premier plan).
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

use hector_core::desktop::Desktop;
use hectorllm::platform::WinDesktop;

const TITLE: &str = "hector-capture-test";

const SCRIPT: &str = "Add-Type -AssemblyName System.Windows.Forms; Add-Type -AssemblyName System.Drawing; \
$f = New-Object System.Windows.Forms.Form; $f.Text = 'hector-capture-test'; $f.Width = 640; $f.Height = 360; \
$f.BackColor = [System.Drawing.Color]::LightSkyBlue; $f.StartPosition = 'Manual'; $f.Location = New-Object System.Drawing.Point(-20000, -20000); \
$l = New-Object System.Windows.Forms.Label; $l.Text = 'Test de capture des fenetres'; $l.AutoSize = $true; \
$l.Font = New-Object System.Drawing.Font('Segoe UI', 18); $f.Controls.Add($l); [void]$f.ShowDialog()";

#[test]
fn lists_and_captures_a_window_opened_for_the_test() {
    let mut child = std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", SCRIPT])
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .expect("PowerShell");
    let d = WinDesktop;
    let deadline = Instant::now() + Duration::from_secs(20);
    let win = loop {
        if let Some(w) = d.windows().into_iter().find(|w| w.title == TITLE) {
            break w;
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            panic!("fenêtre de test introuvable");
        }
        std::thread::sleep(Duration::from_millis(200));
    };
    std::thread::sleep(Duration::from_millis(600));
    let result = d.capture(win.id);
    let _ = child.kill();
    let _ = child.wait();
    assert!(win.app.eq_ignore_ascii_case("powershell.exe"), "{win:?}");
    assert!(!win.minimized);
    let (w, h, rgba) = result.expect("capture");
    assert!(w > 300 && h > 200, "{w}×{h}");
    assert_eq!(rgba.len(), (w * h * 4) as usize);
    // Le fond bleu ciel du formulaire est bien là (pas une image noire).
    let sky = rgba.chunks_exact(4).filter(|p| p[2] > 200 && p[1] > 180 && p[0] > 100 && p[0] < 170).count();
    assert!(sky > (w * h / 4) as usize, "fond du formulaire absent de la capture");
    if let Ok(out) = std::env::var("HECTOR_CAPTURE") {
        image::RgbaImage::from_raw(w, h, rgba.clone()).unwrap().save(std::path::Path::new(&out).join("desktop_window.png")).unwrap();
    }
    assert!(hector_core::desktop::encode_jpeg(w, h, rgba).unwrap().starts_with("data:image/jpeg;base64,"));
    // Fenêtre fermée : erreur claire.
    let gone = Instant::now() + Duration::from_secs(5);
    while d.windows().iter().any(|x| x.id == win.id) && Instant::now() < gone {
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(d.capture(win.id).is_err());
}
