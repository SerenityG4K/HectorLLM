//! Touche Échap PHYSIQUE pendant le mode pastille (contrat §4) : crochet clavier bas niveau
//! (`WH_KEYBOARD_LL`) sur un fil dédié avec sa boucle de messages, installé à la première
//! entrée en mode pastille seulement (qui n'utilise pas le contrôle de l'ordinateur n'a aucun
//! crochet sur son clavier), puis gardé. Le
//! crochet ne fait presque rien (Windows retire un crochet trop lent) : il ne garde que les
//! appuis non injectés (`LLKHF_INJECTED` : les touches de `SendInput`, dont celles du modèle,
//! sont ignorées), sans les répétitions d'une touche tenue, et passe la main à un autre fil
//! qui appelle le rappel. La touche n'est jamais avalée.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, OnceLock};

use parking_lot::Mutex;
use windows_sys::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::VK_ESCAPE;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetMessageW, HC_ACTION, KBDLLHOOKSTRUCT, LLKHF_INJECTED, MSG, SetWindowsHookExW, TranslateMessage,
    WH_KEYBOARD_LL, WM_KEYDOWN, WM_KEYUP, WM_SYSKEYDOWN, WM_SYSKEYUP,
};

type Callback = Arc<dyn Fn() + Send + Sync>;

/// Surveillance active (mode pastille).
static WATCHING: AtomicBool = AtomicBool::new(false);
/// Échap actuellement enfoncée (pour ignorer la répétition automatique).
static ESCAPE_HELD: AtomicBool = AtomicBool::new(false);
static CALLBACK: Mutex<Option<Callback>> = Mutex::new(None);
/// Vers le fil qui appelle le rappel ; posé à la première surveillance (crochet installé avec).
static NOTIFY: OnceLock<Sender<()>> = OnceLock::new();

/// Un événement clavier est-il un nouvel appui physique sur Échap à signaler ? Tient à jour
/// l'état « enfoncée » (`held`) même quand la surveillance est coupée.
pub(super) fn escape_pressed(vk: u32, down: bool, up: bool, injected: bool, watching: bool, held: &AtomicBool) -> bool {
    if vk != u32::from(VK_ESCAPE) || injected {
        return false;
    }
    if up {
        held.store(false, Ordering::Relaxed);
        return false;
    }
    down && !held.swap(true, Ordering::Relaxed) && watching
}

unsafe extern "system" fn keyboard(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && lparam != 0 {
        // SAFETY : pour HC_ACTION, `lparam` pointe sur le KBDLLHOOKSTRUCT de l'événement.
        let k = unsafe { &*(lparam as *const KBDLLHOOKSTRUCT) };
        let message = wparam as u32;
        let down = message == WM_KEYDOWN || message == WM_SYSKEYDOWN;
        let up = message == WM_KEYUP || message == WM_SYSKEYUP;
        if escape_pressed(k.vkCode, down, up, k.flags & LLKHF_INJECTED != 0, WATCHING.load(Ordering::Relaxed), &ESCAPE_HELD)
            && let Some(tx) = NOTIFY.get()
        {
            let _ = tx.send(());
        }
    }
    // SAFETY : transmet l'événement tel quel au crochet suivant.
    unsafe { CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam) }
}

fn start() -> Sender<()> {
    let (tx, rx) = mpsc::channel::<()>();
    // Le rappel tourne ici, jamais dans le crochet.
    let _ = std::thread::Builder::new().name("hector-escape".into()).spawn(move || {
        for () in rx {
            let callback = CALLBACK.lock().clone();
            if let Some(cb) = callback {
                cb();
            }
        }
    });
    let _ = std::thread::Builder::new().name("hector-escape-hook".into()).spawn(|| {
        // SAFETY : crochet posé et servi par la boucle de messages de ce fil, pour toute sa vie.
        unsafe {
            let hook = SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard), GetModuleHandleW(std::ptr::null()), 0);
            if hook.is_null() {
                return;
            }
            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    });
    tx
}

/// Pose le rappel (remplace le précédent).
pub(super) fn watch(callback: Box<dyn Fn() + Send + Sync>) {
    *CALLBACK.lock() = Some(Arc::from(callback));
}

/// Active ou coupe la surveillance ; la première activation installe le crochet.
pub(super) fn set_watching(on: bool) {
    if on {
        NOTIFY.get_or_init(start);
    }
    WATCHING.store(on, Ordering::Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;

    const ESC: u32 = VK_ESCAPE as u32;

    #[test]
    fn only_new_physical_escape_presses_count_while_watching() {
        let held = AtomicBool::new(false);
        // Appui physique surveillé : signalé, puis la répétition automatique ne l'est pas.
        assert!(escape_pressed(ESC, true, false, false, true, &held));
        assert!(!escape_pressed(ESC, true, false, false, true, &held));
        assert!(!escape_pressed(ESC, false, true, false, true, &held));
        assert!(escape_pressed(ESC, true, false, false, true, &held));
        escape_pressed(ESC, false, true, false, true, &held);
        // Touche injectée (SendInput) ou autre touche : jamais.
        assert!(!escape_pressed(ESC, true, false, true, true, &held));
        assert!(!escape_pressed(0x41, true, false, false, true, &held));
        // Surveillance coupée : rien, mais l'état « enfoncée » suit.
        assert!(!escape_pressed(ESC, true, false, false, false, &held));
        assert!(!escape_pressed(ESC, true, false, false, true, &held));
        escape_pressed(ESC, false, true, false, false, &held);
        assert!(escape_pressed(ESC, true, false, false, true, &held));
    }
}
