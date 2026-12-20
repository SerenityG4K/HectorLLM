//! Entrées simulées (contrat §1.3, `Step`) : souris et clavier par `SendInput`. Les noms de
//! touches arrivent déjà normalisés par le serveur (`ctrl`, `enter`, `f5`, un caractère…).
//! Toutes les étapes sont traduites AVANT la première injection : une touche inconnue ne laisse
//! jamais un Ctrl enfoncé.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use hector_core::computer::{Button, Step};
use windows_sys::Win32::Foundation::POINT;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyboardLayout, HKL, INPUT, INPUT_KEYBOARD, INPUT_MOUSE, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE,
    MAPVK_VK_TO_VSC, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN,
    MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_WHEEL,
    MapVirtualKeyW, SendInput, VK_APPS, VK_BACK, VK_CAPITAL, VK_CONTROL, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE, VK_F1, VK_HOME,
    VK_INSERT, VK_LEFT, VK_LWIN, VK_MEDIA_NEXT_TRACK, VK_MEDIA_PLAY_PAUSE, VK_MEDIA_PREV_TRACK, VK_MEDIA_STOP, VK_MENU, VK_NEXT,
    VK_NUMLOCK, VK_OEM_COMMA, VK_OEM_MINUS, VK_OEM_PERIOD, VK_OEM_PLUS, VK_PAUSE, VK_PRIOR, VK_RETURN, VK_RIGHT, VK_RMENU,
    VK_SCROLL, VK_SHIFT, VK_SNAPSHOT, VK_SPACE, VK_TAB, VK_UP, VK_VOLUME_DOWN, VK_VOLUME_MUTE, VK_VOLUME_UP, VkKeyScanExW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, GetForegroundWindow, GetSystemMetrics, GetWindowThreadProcessId, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN,
    SM_SWAPBUTTON, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SetCursorPos,
};

/// Un cran de molette.
const WHEEL_DELTA: i32 = 120;
/// Au plus tant de crans par étape (le serveur en demande 30 au plus).
const MAX_NOTCHES: u32 = 100;
/// Le texte part une unité UTF-16 à la fois (appui + relâchement), avec une pause entre deux.
/// Un événement Unicode (`VK_PACKET`) ne porte pas son caractère : l'appli le relit au moment
/// où elle traite le message, et Windows lui donne celui du DERNIER événement injecté. Le
/// Bloc-notes de Windows 11 (champs servis par TSF) prend du retard dès le premier accent ; en
/// rafale, il répète alors le dernier caractère (« abc é def » → « abc fffff », vu en vrai le
/// 18 déc. 2026). Mesuré dans le Bloc-notes : 8 ms par caractère ne suffit pas, 12 ms oui ;
/// 15 ms laisse de la marge (≈ 65 caractères par seconde). Les longs textes passent par le
/// presse-papiers (write_clipboard puis ctrl+v).
const TEXT_PAUSE: Duration = Duration::from_millis(15);
/// Les attentes vérifient l'arrêt demandé par l'utilisateur au moins aussi souvent.
const ABORT_POLL: Duration = Duration::from_millis(10);

const BLOCKED: &str = "Windows blocked the input: the window in front may belong to an app running as administrator, or the screen is locked.";
const STOPPED: &str = "Stopped: the user interrupted computer use (Esc or Stop); the rest of the input was not sent.";

/// Arrêt demandé (« Arrêter », Échap physique, requête annulée par le serveur) : la saisie en
/// cours s'interrompt avant l'événement suivant. Remis à zéro au début de chaque `run`.
static ABORT: AtomicBool = AtomicBool::new(false);

/// Interrompt la saisie en cours (appelé depuis un autre fil).
pub(super) fn abort() {
    ABORT.store(true, Ordering::SeqCst);
}

fn check_abort() -> Result<(), String> {
    if ABORT.load(Ordering::SeqCst) { Err(STOPPED.to_owned()) } else { Ok(()) }
}

/// Attente interrompue par l'arrêt.
fn pause(total: Duration) -> Result<(), String> {
    let end = std::time::Instant::now() + total;
    loop {
        check_abort()?;
        let left = end.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() {
            return Ok(());
        }
        std::thread::sleep(left.min(ABORT_POLL));
    }
}

/// Une touche : code virtuel (avec le drapeau « touche étendue ») ou unité UTF-16
/// (`KEYEVENTF_UNICODE`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Key {
    Vk(u16, bool),
    Unit(u16),
}

/// Touche nommée du contrat → touche virtuelle. AltGr = Alt de droite (étendue) : Windows y
/// ajoute lui-même le Ctrl gauche des dispositions qui ont AltGr.
pub(super) fn named_key(name: &str) -> Option<Key> {
    let k = |vk: u16| Some(Key::Vk(vk, false));
    let x = |vk: u16| Some(Key::Vk(vk, true));
    match name {
        "ctrl" => k(VK_CONTROL),
        "alt" => k(VK_MENU),
        "altgr" => x(VK_RMENU),
        "shift" => k(VK_SHIFT),
        "win" => x(VK_LWIN),
        "enter" => k(VK_RETURN),
        "esc" => k(VK_ESCAPE),
        "tab" => k(VK_TAB),
        "backspace" => k(VK_BACK),
        "delete" => x(VK_DELETE),
        "insert" => x(VK_INSERT),
        "home" => x(VK_HOME),
        "end" => x(VK_END),
        "pageup" => x(VK_PRIOR),
        "pagedown" => x(VK_NEXT),
        "up" => x(VK_UP),
        "down" => x(VK_DOWN),
        "left" => x(VK_LEFT),
        "right" => x(VK_RIGHT),
        "space" => k(VK_SPACE),
        "capslock" => k(VK_CAPITAL),
        "numlock" => x(VK_NUMLOCK),
        "scrolllock" => k(VK_SCROLL),
        "printscreen" => x(VK_SNAPSHOT),
        "pause" => k(VK_PAUSE),
        "menu" => x(VK_APPS),
        "volumeup" => x(VK_VOLUME_UP),
        "volumedown" => x(VK_VOLUME_DOWN),
        "volumemute" => x(VK_VOLUME_MUTE),
        "medianext" => x(VK_MEDIA_NEXT_TRACK),
        "mediaprev" => x(VK_MEDIA_PREV_TRACK),
        "mediaplaypause" => x(VK_MEDIA_PLAY_PAUSE),
        "mediastop" => x(VK_MEDIA_STOP),
        f if f.len() >= 2 && f.starts_with('f') => {
            let n: u16 = f[1..].parse().ok()?;
            (1..=24).contains(&n).then_some(Key::Vk(VK_F1 + n - 1, false))
        }
        _ => None,
    }
}

/// Modificateurs qui font d'une combinaison un raccourci (Maj seule ne compte pas : Maj+a doit
/// donner « A »).
fn is_shortcut_modifier(name: &str) -> bool {
    matches!(name, "ctrl" | "alt" | "altgr" | "win")
}

/// Dans un raccourci, lettres, chiffres et `+ - , .` passent par leur touche virtuelle, qui ne
/// dépend pas de la disposition : Ctrl+1 reste Ctrl+1 en AZERTY (où « 1 » demande Maj), Ctrl++
/// est la touche « + » du clavier principal.
pub(super) fn shortcut_vk(c: char) -> Option<u16> {
    match c {
        'a'..='z' => Some(c.to_ascii_uppercase() as u16),
        'A'..='Z' | '0'..='9' => Some(c as u16),
        '+' => Some(VK_OEM_PLUS),
        '-' => Some(VK_OEM_MINUS),
        ',' => Some(VK_OEM_COMMA),
        '.' => Some(VK_OEM_PERIOD),
        _ => None,
    }
}

/// Résultat de `VkKeyScanExW` → (touche virtuelle, Maj, Ctrl, Alt) ; None : le caractère
/// n'est pas sur la disposition (ou demande un état exotique), il partira en Unicode.
pub(super) fn decode_scan(res: i16) -> Option<(u16, bool, bool, bool)> {
    if res == -1 {
        return None;
    }
    let (vk, state) = ((res as u16) & 0xFF, ((res as u16) >> 8) & 0xFF);
    if vk == 0xFF || state & !0x07 != 0 {
        return None;
    }
    Some((vk, state & 1 != 0, state & 2 != 0, state & 4 != 0))
}

/// Nom de touche → touches à appuyer dans l'ordre (un caractère peut demander Maj ou AltGr).
/// `scan` : `VkKeyScanExW` de la disposition de la fenêtre au premier plan (remplacé dans les tests).
pub(super) fn resolve_key(name: &str, shortcut: bool, scan: &dyn Fn(u16) -> i16) -> Result<Vec<Key>, String> {
    if let Some(k) = named_key(name) {
        return Ok(vec![k]);
    }
    let mut chars = name.chars();
    let (Some(c), None) = (chars.next(), chars.next()) else {
        return Err(format!("Unknown key \"{name}\"."));
    };
    if shortcut && let Some(vk) = shortcut_vk(c) {
        return Ok(vec![Key::Vk(vk, false)]);
    }
    let mut buf = [0u16; 2];
    let units = c.encode_utf16(&mut buf);
    if units.len() == 1
        && let Some((vk, shift, ctrl, alt)) = decode_scan(scan(units[0]))
    {
        let mut keys = Vec::with_capacity(4);
        if ctrl {
            keys.push(Key::Vk(VK_CONTROL, false));
        }
        if alt {
            keys.push(Key::Vk(VK_MENU, false));
        }
        if shift {
            keys.push(Key::Vk(VK_SHIFT, false));
        }
        keys.push(Key::Vk(vk, false));
        return Ok(keys);
    }
    Ok(units.iter().map(|&u| Key::Unit(u)).collect())
}

/// Texte → touches : une unité UTF-16 chacune (paires de substitution comprises), « \n » =
/// Entrée, « \t » = Tab, « \r » ignoré (« \r\n » ne fait qu'une Entrée).
pub(super) fn text_keys(text: &str) -> Vec<Key> {
    text.encode_utf16()
        .filter(|&u| u != u16::from(b'\r'))
        .map(|u| match u {
            0x0A => Key::Vk(VK_RETURN, false),
            0x09 => Key::Vk(VK_TAB, false),
            u => Key::Unit(u),
        })
        .collect()
}

/// Drapeaux d'un événement clavier.
pub(super) fn key_flags(key: Key, up: bool) -> u32 {
    let up = if up { KEYEVENTF_KEYUP } else { 0 };
    match key {
        Key::Vk(_, true) => KEYEVENTF_EXTENDEDKEY | up,
        Key::Vk(_, false) => up,
        Key::Unit(_) => KEYEVENTF_UNICODE | up,
    }
}

/// Crans de molette → événements (drapeau, mouseData) : un par cran ; `dy > 0` vers le bas
/// (valeur négative pour Windows), `dx > 0` vers la droite.
pub(super) fn wheel_events(dx: i32, dy: i32) -> Vec<(u32, i32)> {
    let mut out = Vec::new();
    for _ in 0..dy.unsigned_abs().min(MAX_NOTCHES) {
        out.push((MOUSEEVENTF_WHEEL, if dy > 0 { -WHEEL_DELTA } else { WHEEL_DELTA }));
    }
    for _ in 0..dx.unsigned_abs().min(MAX_NOTCHES) {
        out.push((MOUSEEVENTF_HWHEEL, if dx > 0 { WHEEL_DELTA } else { -WHEEL_DELTA }));
    }
    out
}

/// Bouton logique → drapeaux (appui, relâchement). « left » est le bouton principal : avec
/// les boutons inversés (gaucher), c'est le bouton physique de droite.
pub(super) fn button_flags(button: Button, swapped: bool) -> (u32, u32) {
    let primary = (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP);
    let secondary = (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP);
    match button {
        Button::Left if swapped => secondary,
        Button::Left => primary,
        Button::Right if swapped => primary,
        Button::Right => secondary,
        Button::Middle => (MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP),
    }
}

/// Coordonnée physique → coordonnée absolue normalisée (0–65535) sur le bureau virtuel.
pub(super) fn normalize(v: i32, origin: i32, size: i32) -> i32 {
    if size <= 1 {
        return 0;
    }
    let span = i64::from(size - 1);
    ((i64::from(v - origin) * 65535 + span / 2) / span).clamp(0, 65535) as i32
}

fn key_input(key: Key, up: bool) -> INPUT {
    // SAFETY : INPUT est une structure C sans invariant ; zéro est une valeur valide.
    let mut input: INPUT = unsafe { std::mem::zeroed() };
    input.r#type = INPUT_KEYBOARD;
    let (vk, scan) = match key {
        // SAFETY : MapVirtualKeyW ne fait que lire la table de la disposition courante.
        Key::Vk(vk, _) => (vk, unsafe { MapVirtualKeyW(u32::from(vk), MAPVK_VK_TO_VSC) } as u16),
        Key::Unit(u) => (0, u),
    };
    input.Anonymous.ki.wVk = vk;
    input.Anonymous.ki.wScan = scan;
    input.Anonymous.ki.dwFlags = key_flags(key, up);
    input
}

fn mouse_input(dx: i32, dy: i32, data: i32, flags: u32) -> INPUT {
    // SAFETY : INPUT est une structure C sans invariant ; zéro est une valeur valide.
    let mut input: INPUT = unsafe { std::mem::zeroed() };
    input.r#type = INPUT_MOUSE;
    input.Anonymous.mi.dx = dx;
    input.Anonymous.mi.dy = dy;
    input.Anonymous.mi.mouseData = data as u32;
    input.Anonymous.mi.dwFlags = flags;
    input
}

/// Injecte des événements d'un bloc (`SendInput` ne les mêle à aucune autre entrée).
fn send(inputs: &[INPUT]) -> Result<(), String> {
    if inputs.is_empty() {
        return Ok(());
    }
    // SAFETY : tableau d'INPUT initialisés, longueur et taille d'élément exactes.
    let sent = unsafe { SendInput(inputs.len() as u32, inputs.as_ptr(), std::mem::size_of::<INPUT>() as i32) };
    if sent as usize == inputs.len() { Ok(()) } else { Err(BLOCKED.to_owned()) }
}

/// Entrée vide : rend ce processus « dernier à avoir fourni une entrée », ce que Windows exige
/// pour céder le premier plan (`SetForegroundWindow`). Ne bouge ni ne clique rien.
pub(super) fn nudge() {
    let _ = send(&[mouse_input(0, 0, 0, 0)]);
}

/// Double appui sur Alt (le second referme le menu que le premier ouvrirait) : dernier recours
/// pour obtenir le premier plan.
pub(super) fn alt_tap_twice() {
    let alt = Key::Vk(VK_MENU, false);
    let _ = send(&[key_input(alt, false), key_input(alt, true), key_input(alt, false), key_input(alt, true)]);
}

/// Position du curseur (pixels physiques si l'appelant est conscient du DPI).
pub(super) fn cursor() -> (i32, i32) {
    let mut p = POINT { x: 0, y: 0 };
    // SAFETY : écrit un POINT local.
    unsafe { GetCursorPos(&mut p) };
    (p.x, p.y)
}

fn move_to(x: i32, y: i32) -> Result<(), String> {
    // SAFETY : simples lectures de métriques système.
    let (vx, vy, vw, vh) = unsafe {
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        )
    };
    // Un vrai mouvement (vu des applis qui lisent l'entrée brute), puis la position exacte au
    // pixel près (la normalisation sur 65 536 arrondit).
    let flags = MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK;
    let sent = send(&[mouse_input(normalize(x, vx, vw), normalize(y, vy, vh), 0, flags)]);
    // SAFETY : aucun pointeur.
    let placed = unsafe { SetCursorPos(x, y) } != 0;
    if placed { Ok(()) } else { sent }
}

/// Une étape prête à injecter.
enum Planned {
    Move(i32, i32),
    Inputs(Vec<INPUT>),
    /// Texte : envoyé par paquets.
    Text(Vec<INPUT>),
    /// Touches maintenues (KeyDown) ou relâchées (KeyUp) : suivies pour tout relâcher en cas d'échec.
    Hold(Vec<Key>),
    Release(Vec<Key>),
    Sleep(u64),
}

fn plan(steps: &[Step], swapped: bool, scan: &dyn Fn(u16) -> i16) -> Result<Vec<Planned>, String> {
    let press = |keys: &[Key]| keys.iter().map(|&k| key_input(k, false)).collect::<Vec<_>>();
    let release = |keys: &[Key]| keys.iter().rev().map(|&k| key_input(k, true)).collect::<Vec<_>>();
    let mut out = Vec::with_capacity(steps.len());
    for step in steps {
        out.push(match step {
            Step::Move(x, y) => Planned::Move(*x, *y),
            Step::Down(b) => Planned::Inputs(vec![mouse_input(0, 0, 0, button_flags(*b, swapped).0)]),
            Step::Up(b) => Planned::Inputs(vec![mouse_input(0, 0, 0, button_flags(*b, swapped).1)]),
            Step::Wheel { dx, dy } => Planned::Inputs(wheel_events(*dx, *dy).into_iter().map(|(f, d)| mouse_input(0, 0, d, f)).collect()),
            Step::Keys(names) => {
                if names.is_empty() {
                    return Err("Empty key combination.".into());
                }
                let shortcut = names.iter().any(|n| is_shortcut_modifier(n));
                let mut keys = Vec::new();
                for n in names {
                    keys.extend(resolve_key(n, shortcut, scan)?);
                }
                let mut inputs = press(&keys);
                inputs.extend(release(&keys));
                Planned::Inputs(inputs)
            }
            Step::KeyDown(n) => Planned::Hold(resolve_key(n, false, scan)?),
            Step::KeyUp(n) => Planned::Release(resolve_key(n, false, scan)?),
            Step::Text(t) => Planned::Text(text_keys(t).into_iter().flat_map(|k| [key_input(k, false), key_input(k, true)]).collect()),
            Step::Sleep(ms) => Planned::Sleep(*ms),
        });
    }
    Ok(out)
}

/// Disposition du clavier de la fenêtre au premier plan (celle qui recevra la frappe).
fn foreground_layout() -> HKL {
    // SAFETY : appels sans pointeur (ou pointeur nul accepté) ; un premier plan nul donne le
    // fil 0, c'est-à-dire la disposition du fil appelant.
    unsafe {
        let fg = GetForegroundWindow();
        let thread = if fg.is_null() { 0 } else { GetWindowThreadProcessId(fg, std::ptr::null_mut()) };
        GetKeyboardLayout(thread)
    }
}

/// Injecte les étapes ; rend la position du curseur après.
pub(super) fn run(steps: &[Step]) -> Result<(i32, i32), String> {
    // SAFETY : simple lecture de métrique.
    let swapped = unsafe { GetSystemMetrics(SM_SWAPBUTTON) } != 0;
    let layout = foreground_layout();
    // SAFETY : VkKeyScanExW lit la table de la disposition donnée.
    let scan = move |u: u16| unsafe { VkKeyScanExW(u, layout) };
    let planned = plan(steps, swapped, &scan)?;
    ABORT.store(false, Ordering::SeqCst);
    let mut held: Vec<Key> = Vec::new();
    let result = execute(planned, &mut held);
    if result.is_err() && !held.is_empty() {
        // Rien ne reste enfoncé après un échec.
        let _ = send(&held.iter().rev().map(|&k| key_input(k, true)).collect::<Vec<_>>());
    }
    result.map(|()| cursor())
}

fn execute(planned: Vec<Planned>, held: &mut Vec<Key>) -> Result<(), String> {
    for p in planned {
        check_abort()?;
        match p {
            Planned::Move(x, y) => move_to(x, y)?,
            Planned::Inputs(inputs) => {
                if let Err(e) = send(&inputs) {
                    // Combinaison coupée en route : on relâche tout ce qu'elle a pu appuyer.
                    let ups: Vec<INPUT> = inputs
                        .iter()
                        // SAFETY : lecture du champ du type annoncé par `r#type`.
                        .filter(|i| i.r#type == INPUT_KEYBOARD && unsafe { i.Anonymous.ki.dwFlags } & KEYEVENTF_KEYUP != 0)
                        .copied()
                        .collect();
                    let _ = send(&ups);
                    return Err(e);
                }
            }
            Planned::Text(inputs) => {
                // Appui + relâchement d'une unité, puis la pause (voir TEXT_PAUSE). La frappe
                // dure : si la fenêtre au premier plan change en route (l'utilisateur passe à une
                // autre appli, une boîte de dialogue s'ouvre), la suite n'est pas envoyée.
                // SAFETY : sans pointeur.
                let target = unsafe { GetForegroundWindow() };
                let total = inputs.len() / 2;
                for (i, unit) in inputs.chunks(2).enumerate() {
                    if i > 0 {
                        pause(TEXT_PAUSE)?;
                        // SAFETY : sans pointeur.
                        if unsafe { GetForegroundWindow() } != target {
                            return Err(format!(
                                "The window in front changed while typing: {i} of {total} characters were typed, the rest was not sent. Look at the screen before continuing."
                            ));
                        }
                    }
                    send(unit)?;
                }
            }
            Planned::Hold(keys) => {
                send(&keys.iter().map(|&k| key_input(k, false)).collect::<Vec<_>>())?;
                held.extend(keys);
            }
            Planned::Release(keys) => {
                send(&keys.iter().rev().map(|&k| key_input(k, true)).collect::<Vec<_>>())?;
                for k in keys {
                    if let Some(i) = held.iter().rposition(|&h| h == k) {
                        held.remove(i);
                    }
                }
            }
            Planned::Sleep(ms) => pause(Duration::from_millis(ms))?,
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Disposition AZERTY simplifiée : lettres sans Maj, « 1 » avec Maj, « @ » avec AltGr
    /// (Ctrl+Alt), « é » sur sa touche, « € » absent.
    fn azerty(u: u16) -> i16 {
        match char::from_u32(u32::from(u)).unwrap() {
            c @ 'a'..='z' => c.to_ascii_uppercase() as i16,
            c @ 'A'..='Z' => 0x100 | c as i16,
            '1' => 0x100 | 0x31,
            '&' => 0x31,
            '@' => 0x600 | 0x30,
            'é' => 0x32,
            _ => -1,
        }
    }

    #[test]
    fn named_keys_have_their_virtual_code_and_extended_flag() {
        assert_eq!(named_key("enter"), Some(Key::Vk(VK_RETURN, false)));
        assert_eq!(named_key("ctrl"), Some(Key::Vk(VK_CONTROL, false)));
        assert_eq!(named_key("altgr"), Some(Key::Vk(VK_RMENU, true)));
        assert_eq!(named_key("win"), Some(Key::Vk(VK_LWIN, true)));
        for (name, vk) in [("up", VK_UP), ("left", VK_LEFT), ("delete", VK_DELETE), ("insert", VK_INSERT), ("home", VK_HOME), ("end", VK_END), ("pageup", VK_PRIOR), ("pagedown", VK_NEXT)] {
            assert_eq!(named_key(name), Some(Key::Vk(vk, true)), "{name}");
        }
        assert_eq!(named_key("f1"), Some(Key::Vk(VK_F1, false)));
        assert_eq!(named_key("f24"), Some(Key::Vk(VK_F1 + 23, false)));
        assert_eq!(named_key("f25"), None);
        assert_eq!(named_key("f"), None);
        assert_eq!(named_key("mediaplaypause"), Some(Key::Vk(VK_MEDIA_PLAY_PAUSE, true)));
        assert_eq!(named_key("hyper"), None);
    }

    #[test]
    fn characters_follow_the_layout_unless_in_a_shortcut() {
        // Seul : le caractère exact (Maj ou AltGr si la disposition le demande).
        assert_eq!(resolve_key("a", false, &azerty), Ok(vec![Key::Vk(0x41, false)]));
        assert_eq!(resolve_key("1", false, &azerty), Ok(vec![Key::Vk(VK_SHIFT, false), Key::Vk(0x31, false)]));
        assert_eq!(resolve_key("@", false, &azerty), Ok(vec![Key::Vk(VK_CONTROL, false), Key::Vk(VK_MENU, false), Key::Vk(0x30, false)]));
        // Absent de la disposition : Unicode.
        assert_eq!(resolve_key("€", false, &azerty), Ok(vec![Key::Unit(0x20AC)]));
        assert_eq!(resolve_key("😀", false, &azerty), Ok(vec![Key::Unit(0xD83D), Key::Unit(0xDE00)]));
        // Raccourci : la touche virtuelle, sans Maj (Ctrl+1 reste Ctrl+1 en AZERTY).
        assert_eq!(resolve_key("1", true, &azerty), Ok(vec![Key::Vk(0x31, false)]));
        assert_eq!(resolve_key("s", true, &azerty), Ok(vec![Key::Vk(0x53, false)]));
        assert_eq!(resolve_key("+", true, &azerty), Ok(vec![Key::Vk(VK_OEM_PLUS, false)]));
        assert_eq!(resolve_key("é", true, &azerty), Ok(vec![Key::Vk(0x32, false)]));
        assert!(resolve_key("ab", false, &azerty).unwrap_err().contains("Unknown key \"ab\""));
        assert!(resolve_key("", false, &azerty).is_err());
    }

    #[test]
    fn vk_key_scan_results_are_decoded() {
        assert_eq!(decode_scan(-1), None);
        assert_eq!(decode_scan(0x41), Some((0x41, false, false, false)));
        assert_eq!(decode_scan(0x141), Some((0x41, true, false, false)));
        assert_eq!(decode_scan(0x630), Some((0x30, false, true, true)));
        // États exotiques (Hankaku…) : Unicode.
        assert_eq!(decode_scan(0x841), None);
    }

    #[test]
    fn a_combination_presses_in_order_and_releases_in_reverse() {
        let p = plan(&[Step::Keys(vec!["ctrl".into(), "shift".into(), "t".into()])], false, &azerty).unwrap();
        let Planned::Inputs(inputs) = &p[0] else { panic!("combinaison attendue") };
        // SAFETY (test) : événements clavier construits par `key_input`.
        let seq: Vec<(u16, bool)> = inputs.iter().map(|i| unsafe { (i.Anonymous.ki.wVk, i.Anonymous.ki.dwFlags & KEYEVENTF_KEYUP != 0) }).collect();
        assert_eq!(seq, vec![(VK_CONTROL, false), (VK_SHIFT, false), (0x54, false), (0x54, true), (VK_SHIFT, true), (VK_CONTROL, true)]);
        // Une touche inconnue n'injecte rien : tout est vérifié avant.
        assert!(plan(&[Step::KeyDown("ctrl".into()), Step::Keys(vec!["ctrl".into(), "nope".into()])], false, &azerty).is_err());
        assert!(plan(&[Step::Keys(vec![])], false, &azerty).is_err());
    }

    #[test]
    fn text_becomes_unicode_units_with_enter_and_tab() {
        assert_eq!(text_keys("é\r\n\tz"), vec![Key::Unit(0xE9), Key::Vk(VK_RETURN, false), Key::Vk(VK_TAB, false), Key::Unit(u16::from(b'z'))]);
        assert_eq!(text_keys("𝄞"), vec![Key::Unit(0xD834), Key::Unit(0xDD1E)]);
        assert_eq!(text_keys(""), vec![]);
        assert_eq!(key_flags(Key::Unit(0xE9), false), KEYEVENTF_UNICODE);
        assert_eq!(key_flags(Key::Unit(0xE9), true), KEYEVENTF_UNICODE | KEYEVENTF_KEYUP);
        assert_eq!(key_flags(Key::Vk(VK_UP, true), true), KEYEVENTF_EXTENDEDKEY | KEYEVENTF_KEYUP);
        assert_eq!(key_flags(Key::Vk(VK_RETURN, false), false), 0);
    }

    #[test]
    fn an_abort_cuts_the_wait_short() {
        ABORT.store(false, Ordering::SeqCst);
        assert_eq!(pause(Duration::from_millis(20)), Ok(()));
        let started = std::time::Instant::now();
        let waiting = std::thread::spawn(|| pause(Duration::from_secs(5)));
        std::thread::sleep(Duration::from_millis(30));
        abort();
        assert_eq!(waiting.join().unwrap(), Err(STOPPED.to_owned()));
        assert!(started.elapsed() < Duration::from_secs(1), "{:?}", started.elapsed());
        ABORT.store(false, Ordering::SeqCst);
    }

    #[test]
    fn wheel_notches_point_the_right_way() {
        assert_eq!(wheel_events(0, 2), vec![(MOUSEEVENTF_WHEEL, -120), (MOUSEEVENTF_WHEEL, -120)]);
        assert_eq!(wheel_events(0, -1), vec![(MOUSEEVENTF_WHEEL, 120)]);
        assert_eq!(wheel_events(1, 0), vec![(MOUSEEVENTF_HWHEEL, 120)]);
        assert_eq!(wheel_events(-1, 0), vec![(MOUSEEVENTF_HWHEEL, -120)]);
        assert!(wheel_events(0, 0).is_empty());
        assert_eq!(wheel_events(0, 1000).len(), MAX_NOTCHES as usize);
    }

    #[test]
    fn buttons_follow_the_primary_button_setting() {
        assert_eq!(button_flags(Button::Left, false), (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP));
        assert_eq!(button_flags(Button::Left, true), (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP));
        assert_eq!(button_flags(Button::Right, true), (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP));
        assert_eq!(button_flags(Button::Middle, true), (MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP));
    }

    #[test]
    fn absolute_coordinates_span_the_virtual_desktop() {
        // Deux écrans 1920 de large, le second à gauche (origine négative).
        assert_eq!(normalize(-1920, -1920, 3840), 0);
        assert_eq!(normalize(1919, -1920, 3840), 65535);
        assert_eq!(normalize(0, -1920, 3840), 32776);
        assert_eq!(normalize(5000, 0, 1920), 65535);
        assert_eq!(normalize(-5, 0, 1920), 0);
        assert_eq!(normalize(3, 0, 1), 0);
    }
}
