//! Contrôle de l'ordinateur (contrat `docs/contrat-ordinateur.md`, §1.3 et §6) : implémentation
//! Windows du trait [`hector_core::computer::Computer`]. Coordonnées en pixels PHYSIQUES du
//! bureau virtuel : chaque appel se fait dans un contexte « conscient du DPI par écran »
//! ([`DpiScope`]), quel que soit le fil appelant (fil de travail du crate `hector-computer`,
//! fil UI Automation, tests). Les messages d'erreur vont au modèle : en anglais.

use std::time::{Duration, Instant};

use hector_core::computer::{App, Computer, Display, Element, ElementAction, Node, Rect, Step, Window};
use windows_sys::Win32::Foundation::{HWND, LPARAM, POINT, RECT};
use windows_sys::Win32::Graphics::Dwm::{DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute};
use windows_sys::Win32::Graphics::Gdi::{
    BitBlt, CAPTUREBLT, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, EnumDisplayMonitors, GetDC,
    GetMonitorInfoW, HDC, HMONITOR, MONITORINFO, ReleaseDC, SRCCOPY, SelectObject,
};
use windows_sys::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows_sys::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForMonitor, MDT_EFFECTIVE_DPI, SetThreadDpiAwarenessContext,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, EnumChildWindows, EnumWindows, GA_ROOT, GA_ROOTOWNER, GW_OWNER, GWL_EXSTYLE, GetAncestor, GetForegroundWindow,
    GetWindow, GetWindowDisplayAffinity, GetWindowLongPtrW, GetWindowRect, GetWindowThreadProcessId, IsHungAppWindow, IsIconic,
    IsWindow, IsWindowVisible, MONITORINFOF_PRIMARY, SW_RESTORE, SetForegroundWindow, SetWindowDisplayAffinity, ShowWindow,
    WDA_EXCLUDEFROMCAPTURE, WDA_NONE, WS_EX_LAYERED, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WindowFromPoint,
};

use super::desktop::{SKIPPED_CLASSES, class_name, cloaked, collect, process_path, read_bits, title};
use super::{apps, clipboard, hook, input, uia};

/// Côté maximal d'une capture (pixels physiques).
const MAX_CAPTURE_SIDE: i32 = 16384;

/// Contexte DPI du fil le temps d'un appel : « par écran v2 », pour que toutes les API de
/// coordonnées (curseur, fenêtres, écrans, GDI) parlent en pixels physiques. Le contexte
/// précédent est rétabli à la fin.
pub(super) struct DpiScope(DPI_AWARENESS_CONTEXT);

impl DpiScope {
    pub(super) fn physical() -> DpiScope {
        // SAFETY : change seulement le contexte DPI du fil appelant ; rend l'ancien (nul si
        // le système ne connaît pas ces contextes, avant Windows 10 1607).
        DpiScope(unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) })
    }
}

impl Drop for DpiScope {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY : rétablit le contexte rendu par l'appel symétrique.
            unsafe { SetThreadDpiAwarenessContext(self.0) };
        }
    }
}

pub(super) fn hwnd_of(id: u64) -> HWND {
    id as usize as HWND
}

pub(super) fn is_window(hwnd: HWND) -> bool {
    // SAFETY : IsWindow accepte n'importe quelle valeur.
    !hwnd.is_null() && unsafe { IsWindow(hwnd) } != 0
}

fn top_level_windows() -> Vec<HWND> {
    let mut handles: Vec<HWND> = Vec::new();
    // SAFETY : le rappel ne fait que pousser dans `handles`, vivant pendant l'appel.
    unsafe { EnumWindows(Some(collect), &mut handles as *mut Vec<HWND> as LPARAM) };
    handles
}

fn pid_of(hwnd: HWND) -> u32 {
    let mut pid = 0u32;
    // SAFETY : écrit un DWORD local ; un handle invalide laisse 0.
    unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
    pid
}

/// Fenêtres d'une appli du Store : le cadre (`ApplicationFrameWindow`) appartient à
/// ApplicationFrameHost.exe, le contenu à l'appli elle-même. Rend le processus du contenu.
fn hosted_pid(hwnd: HWND, frame_pid: u32) -> Option<u32> {
    unsafe extern "system" fn child(h: HWND, lparam: LPARAM) -> i32 {
        // SAFETY : `lparam` est l'adresse d'un (u32, Option<u32>) vivant pendant l'énumération.
        let state = unsafe { &mut *(lparam as *mut (u32, Option<u32>)) };
        let pid = pid_of(h);
        if pid != 0 && pid != state.0 {
            state.1 = Some(pid);
            return 0;
        }
        1
    }
    let mut state = (frame_pid, None);
    // SAFETY : le rappel ne touche que `state`, vivant pendant l'appel.
    unsafe { EnumChildWindows(hwnd, Some(child), &mut state as *mut (u32, Option<u32>) as LPARAM) };
    state.1
}

/// Rectangle visible d'une fenêtre (sans les bordures invisibles de redimensionnement).
fn window_rect(hwnd: HWND) -> Rect {
    let mut r = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    // SAFETY : DWMWA_EXTENDED_FRAME_BOUNDS écrit un RECT dont la taille est passée.
    let framed = unsafe { DwmGetWindowAttribute(hwnd, DWMWA_EXTENDED_FRAME_BOUNDS as u32, &mut r as *mut RECT as *mut _, std::mem::size_of::<RECT>() as u32) } == 0;
    // SAFETY : écrit un RECT local.
    if !framed && unsafe { GetWindowRect(hwnd, &mut r) } == 0 {
        return Rect::default();
    }
    Rect { x: r.left, y: r.top, width: r.right - r.left, height: r.bottom - r.top }
}

/// Description d'une fenêtre de premier niveau (sans filtre).
pub(super) fn window_info(hwnd: HWND) -> Option<Window> {
    if !is_window(hwnd) {
        return None;
    }
    let mut pid = pid_of(hwnd);
    if class_name(hwnd) == "ApplicationFrameWindow"
        && let Some(hosted) = hosted_pid(hwnd, pid)
    {
        pid = hosted;
    }
    let path = process_path(pid);
    let exe = path.as_deref().and_then(|p| std::path::Path::new(p).file_name()).map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    // SAFETY : handle valide (vérifié ci-dessus) ; échoue proprement s'il vient de disparaître.
    let minimized = unsafe { IsIconic(hwnd) } != 0;
    Some(Window { id: hwnd as usize as u64, title: title(hwnd), exe, path, pid, rect: window_rect(hwnd), minimized })
}

/// Fenêtre proposée par `windows()` : mêmes filtres que la liste des mentions « @ »
/// (`desktop::list`) et sans les fenêtres d'Hector.
fn listed(hwnd: HWND, own: u32) -> bool {
    // SAFETY : handles fournis par EnumWindows ; les appels échouent proprement si une fenêtre
    // a disparu entre-temps.
    let (visible, owner, ex) = unsafe { (IsWindowVisible(hwnd) != 0, GetWindow(hwnd, GW_OWNER), GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32) };
    visible
        && owner.is_null()
        && ex & WS_EX_TOOLWINDOW == 0
        && pid_of(hwnd) != own
        && !cloaked(hwnd)
        && !title(hwnd).trim().is_empty()
        && !SKIPPED_CLASSES.contains(&class_name(hwnd).as_str())
}

/// Pastille d'Hector (contrat §4) : fenêtre de ce processus toujours au premier plan ou
/// invisible aux captures. Les clics l'évitent (le serveur la déplace avant) ; les autres
/// fenêtres d'Hector restent visibles pour `window_at`, et le serveur refuse d'y cliquer.
fn is_pill(hwnd: HWND, own: u32) -> bool {
    if pid_of(hwnd) != own {
        return false;
    }
    // SAFETY : handle d'une fenêtre de ce processus ; lecture de son style.
    if unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) } as u32 & WS_EX_TOPMOST != 0 {
        return true;
    }
    let mut affinity = 0u32;
    // SAFETY : écrit un DWORD local.
    let read = unsafe { GetWindowDisplayAffinity(hwnd, &mut affinity) } != 0;
    read && affinity == WDA_EXCLUDEFROMCAPTURE
}

/// Écrans → [`Display`] : le principal d'abord, puis de gauche à droite et de haut en bas ;
/// `id` = rang dans cet ordre.
pub(super) fn order_displays(mut list: Vec<(Rect, bool, f32)>) -> Vec<Display> {
    list.sort_by_key(|(r, primary, _)| (!*primary, r.x, r.y));
    list.into_iter().enumerate().map(|(i, (rect, primary, scale))| Display { id: i as u32, primary, rect, scale }).collect()
}

fn displays() -> Vec<Display> {
    unsafe extern "system" fn monitor(h: HMONITOR, _dc: HDC, _clip: *mut RECT, lparam: LPARAM) -> i32 {
        // SAFETY : `lparam` est l'adresse d'un Vec<HMONITOR> vivant pendant l'énumération.
        unsafe { (*(lparam as *mut Vec<HMONITOR>)).push(h) };
        1
    }
    let mut monitors: Vec<HMONITOR> = Vec::new();
    // SAFETY : le rappel ne fait que pousser dans `monitors`, vivant pendant l'appel.
    unsafe { EnumDisplayMonitors(std::ptr::null_mut(), std::ptr::null(), Some(monitor), &mut monitors as *mut Vec<HMONITOR> as LPARAM) };
    let list = monitors
        .into_iter()
        .filter_map(|h| {
            // SAFETY : structure locale dont la taille est annoncée dans `cbSize`.
            let mut info: MONITORINFO = unsafe { std::mem::zeroed() };
            info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
            // SAFETY : `info` vit pendant l'appel ; `h` vient d'EnumDisplayMonitors.
            if unsafe { GetMonitorInfoW(h, &mut info) } == 0 {
                return None;
            }
            let (mut dx, mut dy) = (96u32, 96u32);
            // SAFETY : écrit deux entiers locaux.
            let scale = if unsafe { GetDpiForMonitor(h, MDT_EFFECTIVE_DPI, &mut dx, &mut dy) } == 0 { dx as f32 / 96.0 } else { 1.0 };
            let r = info.rcMonitor;
            Some((Rect { x: r.left, y: r.top, width: r.right - r.left, height: r.bottom - r.top }, info.dwFlags & MONITORINFOF_PRIMARY != 0, scale))
        })
        .collect();
    order_displays(list)
}

/// Pixels RGBA d'un rectangle du bureau virtuel, copiés de l'écran composé (les fenêtres
/// exclues des captures, dont la pastille, n'y sont pas).
fn capture(rect: Rect) -> Result<(u32, u32, Vec<u8>), String> {
    let (w, h) = (rect.width, rect.height);
    if w <= 0 || h <= 0 || w > MAX_CAPTURE_SIDE || h > MAX_CAPTURE_SIDE {
        return Err(format!("Invalid capture rectangle ({w}×{h} pixels)."));
    }
    let pixels;
    // SAFETY : objets GDI créés ici et libérés dans l'ordre inverse ; le bitmap est désélectionné
    // du contexte mémoire avant la lecture de ses pixels et sa destruction.
    unsafe {
        let screen = GetDC(std::ptr::null_mut());
        if screen.is_null() {
            return Err("The screen cannot be read.".into());
        }
        let mem = CreateCompatibleDC(screen);
        let bmp = CreateCompatibleBitmap(screen, w, h);
        let old = SelectObject(mem, bmp as _);
        // CAPTUREBLT : avec les fenêtres en couches (menus, infobulles, superpositions).
        let copied = BitBlt(mem, 0, 0, w, h, screen, rect.x, rect.y, SRCCOPY | CAPTUREBLT) != 0;
        SelectObject(mem, old);
        pixels = if copied { read_bits(mem, bmp, w, h) } else { None };
        DeleteObject(bmp as _);
        DeleteDC(mem);
        ReleaseDC(std::ptr::null_mut(), screen);
    }
    let mut rgba = pixels.ok_or("Screen capture failed.")?;
    // BGRA → RGBA opaque.
    for px in rgba.chunks_exact_mut(4) {
        px.swap(0, 2);
        px[3] = 255;
    }
    Ok((w as u32, h as u32, rgba))
}

/// Premier plan actuel : la fenêtre elle-même ou l'une de ses fenêtres possédées (dialogue).
fn in_front(hwnd: HWND) -> bool {
    // SAFETY : appels sans pointeur ; un premier plan nul donne des racines nulles.
    unsafe {
        let fg = GetForegroundWindow();
        !fg.is_null() && (fg == hwnd || GetAncestor(fg, GA_ROOTOWNER) == hwnd || GetAncestor(fg, GA_ROOT) == hwnd)
    }
}

/// Laisse Windows finir l'activation (certaines fenêtres s'activent de façon asynchrone).
fn settles_in_front(hwnd: HWND) -> bool {
    let until = Instant::now() + Duration::from_millis(250);
    loop {
        if in_front(hwnd) {
            return true;
        }
        if Instant::now() > until {
            return false;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

/// Met une fenêtre au premier plan malgré le verrou de Windows : entrée vide puis
/// `SetForegroundWindow`, sinon fils rattachés (`AttachThreadInput`, jamais vers une fenêtre
/// bloquée), sinon double appui sur Alt.
fn bring_to_front(hwnd: HWND) -> bool {
    if in_front(hwnd) {
        return true;
    }
    input::nudge();
    // SAFETY : handle vérifié par l'appelant ; échoue proprement sinon.
    unsafe { SetForegroundWindow(hwnd) };
    if settles_in_front(hwnd) {
        return true;
    }
    // SAFETY : identifiants de fils lus ici ; chaque rattachement est défait aussitôt.
    unsafe {
        let fg = GetForegroundWindow();
        if !fg.is_null() && IsHungAppWindow(fg) == 0 && IsHungAppWindow(hwnd) == 0 {
            let me = GetCurrentThreadId();
            let theirs = GetWindowThreadProcessId(fg, std::ptr::null_mut());
            let attached = theirs != 0 && theirs != me && AttachThreadInput(me, theirs, 1) != 0;
            BringWindowToTop(hwnd);
            SetForegroundWindow(hwnd);
            if attached {
                AttachThreadInput(me, theirs, 0);
            }
        }
    }
    if settles_in_front(hwnd) {
        return true;
    }
    input::alt_tap_twice();
    // SAFETY : comme ci-dessus.
    unsafe { SetForegroundWindow(hwnd) };
    settles_in_front(hwnd)
}

fn focus(id: u64) -> Result<Window, String> {
    let hwnd = hwnd_of(id);
    if !is_window(hwnd) {
        return Err(format!("Window {id} not found: it may have been closed. List the windows again."));
    }
    // SAFETY : handle valide.
    if unsafe { IsIconic(hwnd) } != 0 {
        // SAFETY : handle valide.
        unsafe { ShowWindow(hwnd, SW_RESTORE) };
    }
    if !bring_to_front(hwnd) {
        return Err("Windows refused to bring this window to the front: click on it (or on its taskbar button) instead.".into());
    }
    window_info(hwnd).ok_or_else(|| format!("Window {id} not found: it may have been closed. List the windows again."))
}

fn window_at(x: i32, y: i32) -> Option<Window> {
    let own = std::process::id();
    // Le vrai test de Windows d'abord (formes, fenêtres traversées par la souris, barre des
    // tâches, menus), racine de la fenêtre touchée.
    // SAFETY : appels sans pointeur.
    let hit = unsafe { WindowFromPoint(POINT { x, y }) };
    if !hit.is_null() {
        // SAFETY : handle rendu par WindowFromPoint.
        let root = unsafe { GetAncestor(hit, GA_ROOT) };
        let root = if root.is_null() { hit } else { root };
        if !is_pill(root, own) {
            return window_info(root);
        }
    }
    // Sous la pastille : la première fenêtre en dessous, dans l'ordre Z.
    top_level_windows().into_iter().find(|&h| {
        // SAFETY : handles fournis par EnumWindows.
        let (visible, iconic, ex) = unsafe { (IsWindowVisible(h) != 0, IsIconic(h) != 0, GetWindowLongPtrW(h, GWL_EXSTYLE) as u32) };
        let click_through = ex & WS_EX_LAYERED != 0 && ex & WS_EX_TRANSPARENT != 0;
        let mut r = RECT { left: 0, top: 0, right: 0, bottom: 0 };
        // SAFETY : écrit un RECT local.
        let inside = unsafe { GetWindowRect(h, &mut r) } != 0 && x >= r.left && x < r.right && y >= r.top && y < r.bottom;
        visible && !iconic && !click_through && inside && !cloaked(h) && !is_pill(h, own)
    })
    .and_then(window_info)
}

fn set_capture_excluded(excluded: bool) {
    let own = std::process::id();
    for hwnd in top_level_windows() {
        if pid_of(hwnd) != own {
            continue;
        }
        // SAFETY : fenêtre de ce processus (condition de SetWindowDisplayAffinity).
        unsafe {
            if !excluded {
                SetWindowDisplayAffinity(hwnd, WDA_NONE);
            } else if IsWindowVisible(hwnd) != 0 {
                SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
            }
        }
    }
}

/// Le contrôle de l'ordinateur sous Windows, installé au démarrage
/// (`hector_core::computer::install`).
pub struct WinComputer {
    uia: uia::Uia,
    apps: apps::Apps,
}

impl WinComputer {
    pub fn new() -> WinComputer {
        WinComputer { uia: uia::Uia::new(), apps: apps::Apps::new() }
    }
}

impl Default for WinComputer {
    fn default() -> Self {
        Self::new()
    }
}

impl Computer for WinComputer {
    fn displays(&self) -> Vec<Display> {
        let _dpi = DpiScope::physical();
        displays()
    }

    fn capture(&self, rect: Rect) -> Result<(u32, u32, Vec<u8>), String> {
        let _dpi = DpiScope::physical();
        capture(rect)
    }

    fn foreground(&self) -> Option<Window> {
        let _dpi = DpiScope::physical();
        // SAFETY : appels sans pointeur.
        let fg = unsafe { GetForegroundWindow() };
        if fg.is_null() {
            return None;
        }
        // SAFETY : handle rendu par GetForegroundWindow.
        let root = unsafe { GetAncestor(fg, GA_ROOTOWNER) };
        window_info(if root.is_null() { fg } else { root })
    }

    fn window_at(&self, x: i32, y: i32) -> Option<Window> {
        let _dpi = DpiScope::physical();
        window_at(x, y)
    }

    fn windows(&self) -> Vec<Window> {
        let _dpi = DpiScope::physical();
        let own = std::process::id();
        top_level_windows().into_iter().filter(|&h| listed(h, own)).filter_map(window_info).collect()
    }

    fn input(&self, steps: &[Step]) -> Result<(i32, i32), String> {
        let _dpi = DpiScope::physical();
        input::run(steps)
    }

    fn focus(&self, id: u64) -> Result<Window, String> {
        let _dpi = DpiScope::physical();
        focus(id)
    }

    fn apps(&self) -> Vec<App> {
        self.apps.list()
    }

    fn launch(&self, app: &App) -> Result<(), String> {
        apps::launch(app)
    }

    fn tree(&self, window: u64, interactive: bool, max_nodes: usize) -> Result<(Vec<Node>, bool), String> {
        self.uia.tree(window, interactive, max_nodes)
    }

    fn element(&self, reference: &str, action: ElementAction, value: Option<&str>) -> Result<Element, String> {
        self.uia.element(reference, action, value)
    }

    fn clipboard(&self, write: Option<&str>) -> Result<String, String> {
        match write {
            Some(text) => clipboard::write(text).map(|()| text.to_owned()),
            None => clipboard::read(),
        }
    }

    fn set_capture_excluded(&self, excluded: bool) {
        set_capture_excluded(excluded);
    }

    fn abort_input(&self) {
        input::abort();
    }

    fn watch_escape(&self, on_escape: Box<dyn Fn() + Send + Sync>) {
        hook::watch(on_escape);
    }

    fn set_escape_watch(&self, watching: bool) {
        hook::set_watching(watching);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn displays_put_the_primary_first_then_left_to_right() {
        let r = |x: i32, y: i32| Rect { x, y, width: 100, height: 100 };
        let d = order_displays(vec![(r(1920, 0), false, 1.0), (r(-1920, 200), false, 1.25), (r(0, 0), true, 1.5)]);
        assert_eq!(d.iter().map(|d| (d.id, d.primary, d.rect.x)).collect::<Vec<_>>(), vec![(0, true, 0), (1, false, -1920), (2, false, 1920)]);
        assert_eq!(d[0].scale, 1.5);
    }
}
