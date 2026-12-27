//! Contrôle de l'ordinateur, couche native Windows (`platform::WinComputer`, contrat
//! `docs/contrat-ordinateur.md`), sur une fenêtre créée pour l'occasion : formulaire WinForms
//! (zone de texte, bouton, case à cocher) dans un PowerShell à part, placé hors de l'écran et
//! montré SANS être activé. Aucune entrée réelle n'est injectée (la souris et le clavier sont
//! ceux de l'utilisateur), le premier plan n'est pas pris, le presse-papiers n'est pas touché.

#![cfg(windows)]

use std::os::windows::process::CommandExt as _;
use std::collections::HashSet;
use std::process::Command;
use std::time::{Duration, Instant};

// Sans console : une console visible prendrait le premier plan à l’utilisateur (et le
// formulaire avec elle, PowerShell devenant le processus au premier plan).
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

use hector_core::computer::{Computer, ElementAction, Node, Rect, Step};
use hectorllm::platform::WinComputer;

const TITLE: &str = "hector-computer-test";

/// Formulaire qui ne s'active pas en s'affichant (`ShowWithoutActivation`) : il ne vole pas
/// le premier plan à l'utilisateur.
const SCRIPT: &str = "Add-Type -AssemblyName System.Windows.Forms; Add-Type -AssemblyName System.Drawing; \
Add-Type -WarningAction SilentlyContinue -ReferencedAssemblies System.Windows.Forms -TypeDefinition 'public class HectorTestForm : System.Windows.Forms.Form { protected override bool ShowWithoutActivation { get { return true; } } }'; \
$f = New-Object HectorTestForm; $f.Text = 'hector-computer-test'; $f.Width = 480; $f.Height = 260; \
$f.StartPosition = 'Manual'; $f.Location = New-Object System.Drawing.Point(-20000, -20000); \
$t = New-Object System.Windows.Forms.TextBox; $t.AccessibleName = 'Champ de test'; $t.Left = 10; $t.Top = 10; $t.Width = 300; $f.Controls.Add($t); \
$b = New-Object System.Windows.Forms.Button; $b.Text = 'Valider'; $b.Left = 10; $b.Top = 50; $b.Add_Click({ $t.Text = 'clic' }); $f.Controls.Add($b); \
$c = New-Object System.Windows.Forms.CheckBox; $c.Text = 'Option'; $c.Left = 10; $c.Top = 90; $f.Controls.Add($c); \
[System.Windows.Forms.Application]::Run($f)";

/// Le PowerShell du formulaire, arrêté quoi qu'il arrive.
struct Form(std::process::Child);

impl Drop for Form {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn find<'a>(nodes: &'a [Node], role: &str, name: &str) -> &'a Node {
    nodes.iter().find(|n| n.role == role && n.name == name).unwrap_or_else(|| panic!("{role} « {name} » absent de l'arbre : {nodes:#?}"))
}

/// Relit l'arbre jusqu'à ce que `ok` soit vrai (les motifs agissent parfois par message posté).
fn wait_tree(c: &WinComputer, window: u64, ok: impl Fn(&[Node]) -> bool) -> Vec<Node> {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let (nodes, _) = c.tree(window, true, 800).expect("arbre");
        if ok(&nodes) || Instant::now() > deadline {
            return nodes;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn reads_and_drives_a_window_opened_for_the_test() {
    let c = WinComputer::new();
    let form = Form(
        Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", SCRIPT])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .expect("PowerShell"),
    );
    let deadline = Instant::now() + Duration::from_secs(40);
    let win = loop {
        if let Some(w) = c.windows().into_iter().find(|w| w.title == TITLE) {
            break w;
        }
        assert!(Instant::now() < deadline, "fenêtre de test introuvable");
        std::thread::sleep(Duration::from_millis(200));
    };
    std::thread::sleep(Duration::from_millis(500));

    // La liste des fenêtres : titre, exécutable, processus, place.
    assert_eq!(win.exe, "powershell.exe", "{win:?}");
    assert!(win.path.as_deref().is_some_and(|p| p.to_lowercase().ends_with("\\powershell.exe")), "{win:?}");
    assert_eq!(win.pid, form.0.id());
    assert!(!win.minimized);
    assert!(win.rect.x < -10_000 && win.rect.width > 300 && win.rect.height > 150, "{:?}", win.rect);
    assert!(c.windows().iter().all(|w| w.pid != std::process::id()), "les fenêtres d'Hector ne sont pas listées");

    // Arbre interactif : les trois contrôles, avec des refs uniques, sans les conteneurs.
    let (nodes, truncated) = c.tree(win.id, true, 800).expect("arbre");
    assert!(!truncated);
    let field = find(&nodes, "edit", "Champ de test").clone();
    find(&nodes, "button", "Valider");
    find(&nodes, "checkbox", "Option");
    assert!(nodes.iter().all(|n| n.reference.starts_with("ref_")));
    assert_eq!(nodes.iter().map(|n| n.reference.as_str()).collect::<HashSet<_>>().len(), nodes.len());
    assert!(nodes.iter().all(|n| n.role != "window" && n.role != "pane"), "{nodes:#?}");
    assert!(field.depth >= 1);
    assert!(field.states.iter().any(|s| s == "offscreen"), "{field:?}");
    assert!(field.rect.is_some_and(|r| r.x < -10_000), "{field:?}");

    // Valeur par le motif Value, relue par une seconde lecture.
    let e = c.element(&field.reference, ElementAction::SetValue, Some("Bonjour Hector")).expect("set_value");
    assert_eq!(e.name, "Champ de test");
    assert_eq!(e.window.as_ref().map(|w| w.id), Some(win.id));
    assert_eq!(e.point, None);
    let again = wait_tree(&c, win.id, |n| find(n, "edit", "Champ de test").value.as_deref() == Some("Bonjour Hector"));
    assert_eq!(find(&again, "edit", "Champ de test").value.as_deref(), Some("Bonjour Hector"));
    // Une nouvelle lecture remplace les refs de la fenêtre.
    assert!(c.element(&field.reference, ElementAction::Point, None).unwrap_err().contains("Unknown ref"));

    // Hors écran : pas de point à cliquer, mais la fenêtre et le nom.
    let button = find(&again, "button", "Valider").clone();
    let p = c.element(&button.reference, ElementAction::Point, None).expect("point");
    assert_eq!((p.point, p.window.as_ref().map(|w| w.id), p.name.as_str()), (None, Some(win.id), "Valider"));
    assert!(c.element(&button.reference, ElementAction::SetValue, Some("x")).unwrap_err().contains("does not accept a value"));

    // Case à cocher (Toggle) et bouton (Invoke) par leurs motifs, sans clic réel.
    c.element(&find(&again, "checkbox", "Option").reference, ElementAction::Toggle, None).expect("toggle");
    let checked = wait_tree(&c, win.id, |n| find(n, "checkbox", "Option").states.iter().any(|s| s == "checked"));
    assert!(find(&checked, "checkbox", "Option").states.iter().any(|s| s == "checked"), "{checked:#?}");
    c.element(&find(&checked, "button", "Valider").reference, ElementAction::Invoke, None).expect("invoke");
    let clicked = wait_tree(&c, win.id, |n| find(n, "edit", "Champ de test").value.as_deref() == Some("clic"));
    assert_eq!(find(&clicked, "edit", "Champ de test").value.as_deref(), Some("clic"));

    // Tout l'arbre, plafonné : la fenêtre d'abord, à la profondeur 0.
    let (all, truncated) = c.tree(win.id, false, 3).expect("arbre complet");
    assert!(truncated);
    assert_eq!(all.len(), 3);
    assert_eq!((all[0].role.as_str(), all[0].name.as_str(), all[0].depth), ("window", TITLE, 0));

    // Fenêtre sous un point du formulaire (hors des écrans, mais là pour Windows).
    let center = (win.rect.x + win.rect.width / 2, win.rect.y + win.rect.height / 2);
    assert_eq!(c.window_at(center.0, center.1).map(|w| w.id), Some(win.id));

    // Rien de tout cela n'a pris le premier plan.
    assert_ne!(c.foreground().map(|w| w.id), Some(win.id));

    // Fenêtre fermée : erreurs claires.
    let last = find(&clicked, "button", "Valider").reference.clone();
    drop(form);
    let gone = Instant::now() + Duration::from_secs(5);
    while c.windows().iter().any(|w| w.id == win.id) && Instant::now() < gone {
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(c.element(&last, ElementAction::Invoke, None).is_err());
    assert!(c.tree(win.id, true, 10).unwrap_err().contains("Window not found"));
}

#[test]
fn screens_capture_and_errors_without_injecting_anything() {
    let c = WinComputer::new();
    let displays = c.displays();
    assert!(!displays.is_empty());
    assert!(displays[0].primary);
    assert_eq!(displays.iter().filter(|d| d.primary).count(), 1);
    assert!(displays.iter().enumerate().all(|(i, d)| d.id == i as u32 && d.scale >= 1.0 && d.rect.width > 0 && d.rect.height > 0), "{displays:?}");

    // Petit rectangle de l'écran principal, à sa taille physique, opaque.
    let p = displays[0].rect;
    let (w, h, rgba) = c.capture(Rect { x: p.x + 10, y: p.y + 10, width: 64, height: 48 }).expect("capture");
    assert_eq!((w, h, rgba.len()), (64, 48, 64 * 48 * 4));
    assert!(rgba.chunks_exact(4).all(|px| px[3] == 255));
    assert!(c.capture(Rect { x: 0, y: 0, width: 0, height: 10 }).is_err());

    // Sans étape, ou avec une touche inconnue (refusée avant toute injection), rien n'est envoyé.
    c.input(&[], None).expect("curseur");
    c.input(&[Step::Sleep(1)], None).expect("pause");
    // Fenêtre attendue absente du premier plan : rien ne part.
    assert!(c.input(&[Step::Sleep(1)], Some(0x7fff_fff0)).unwrap_err().contains("nothing was typed"));
    assert!(c.input(&[Step::KeyDown("ctrl".into()), Step::Keys(vec!["nope".into()])], None).unwrap_err().contains("Unknown key \"nope\""));

    // Fenêtre ou ref inconnue.
    assert!(c.tree(0x7fff_fff0, true, 10).unwrap_err().contains("Window not found"));
    assert!(c.focus(0x7fff_fff0).unwrap_err().contains("not found"));
    assert!(c.element("ref_999999", ElementAction::Point, None).unwrap_err().contains("Unknown ref ref_999999"));
}

#[test]
fn installed_apps_come_from_the_start_menu_and_the_store() {
    let c = WinComputer::new();
    let started = Instant::now();
    let apps = c.apps();
    let first = started.elapsed();
    assert!(apps.len() > 5, "{apps:#?}");
    assert!(apps.iter().all(|a| !a.name.trim().is_empty() && !a.target.is_empty()));
    assert_eq!(apps.iter().map(|a| a.name.to_lowercase()).collect::<HashSet<_>>().len(), apps.len(), "noms en double");
    assert!(apps.iter().any(|a| a.target.to_lowercase().ends_with(".lnk") && a.exe.ends_with(".exe")), "raccourcis du menu Démarrer");
    // Applis du Store : lancées par leur AUMID, exécutable lu dans le manifeste du paquet.
    assert!(apps.iter().any(|a| a.target.starts_with("shell:AppsFolder\\") && a.target.contains('!') && a.exe.ends_with(".exe")), "applis du Store");
    assert!(apps.iter().all(|a| !a.name.to_lowercase().contains("uninstall")));
    // Deuxième lecture : la liste gardée.
    let again = Instant::now();
    assert_eq!(c.apps(), apps);
    assert!(again.elapsed() < Duration::from_millis(50));
    eprintln!("{} applis lues en {first:?}", apps.len());
}
