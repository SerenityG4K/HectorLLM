//! Appels Windows. Tout le code `unsafe` du client vit ici, derrière des fonctions sûres.

/// Donne à la fenêtre l'icône de l'exécutable, dans les deux tailles que Windows demande (barre
/// de titre, barre des tâches) à l'échelle de l'écran. Une seule grande image réduite par egui
/// serait moins nette : les petites tailles ont leur propre dessin.
#[cfg(windows)]
pub fn set_window_icon(window: &impl raw_window_handle::HasWindowHandle) {
    use raw_window_handle::RawWindowHandle;
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi};
    use windows_sys::Win32::UI::WindowsAndMessaging::{ICON_BIG, ICON_SMALL, IMAGE_ICON, LR_DEFAULTCOLOR, LoadImageW, SM_CXICON, SM_CXSMICON, SendMessageW, WM_SETICON};
    let Ok(RawWindowHandle::Win32(handle)) = window.window_handle().map(|h| h.as_raw()) else { return };
    let hwnd = handle.hwnd.get() as windows_sys::Win32::Foundation::HWND;
    // SAFETY : la fenêtre est vivante (son handle est emprunté pour l'appel). L'icône vient des
    // ressources de l'exécutable sous le numéro 1 (`build.rs`) ; elle vit autant que la fenêtre,
    // qui la garde jusqu'à la fin du processus. Absente, rien ne change.
    unsafe {
        let module = GetModuleHandleW(std::ptr::null());
        let dpi = GetDpiForWindow(hwnd).max(96);
        for (kind, metric) in [(ICON_SMALL, SM_CXSMICON), (ICON_BIG, SM_CXICON)] {
            let side = GetSystemMetricsForDpi(metric, dpi);
            let icon = LoadImageW(module, 1 as *const u16, IMAGE_ICON, side, side, LR_DEFAULTCOLOR);
            if !icon.is_null() {
                SendMessageW(hwnd, WM_SETICON, kind as usize, icon as isize);
            }
        }
    }
}

/// Groupe de processus (job object) : tout ce qui y est rattaché — le serveur Node
/// et les commandes qu'il lance pour Hector Code — se termine avec le client, même
/// en cas de plantage.
#[cfg(windows)]
pub struct Job(windows_sys::Win32::Foundation::HANDLE);

#[cfg(windows)]
// SAFETY : un handle de job object peut être utilisé depuis n'importe quel fil.
unsafe impl Send for Job {}

#[cfg(windows)]
impl Job {
    /// Crée un job qui tue ses processus à la fermeture de son dernier handle.
    pub fn kill_on_close() -> Option<Job> {
        use windows_sys::Win32::System::JobObjects::{
            CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
            JobObjectExtendedLimitInformation, SetInformationJobObject,
        };
        // SAFETY : arguments nuls autorisés (job anonyme, sécurité par défaut) ; la
        // structure est initialisée à zéro puis passée avec sa taille exacte.
        unsafe {
            let handle = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if handle.is_null() {
                return None;
            }
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let ok = SetInformationJobObject(
                handle,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const core::ffi::c_void,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            if ok == 0 {
                windows_sys::Win32::Foundation::CloseHandle(handle);
                return None;
            }
            Some(Job(handle))
        }
    }

    /// Rattache un processus enfant au job.
    pub fn assign(&self, child: &std::process::Child) -> bool {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::JobObjects::AssignProcessToJobObject;
        // SAFETY : les deux handles sont valides pendant l'appel (le job est vivant,
        // l'enfant n'a pas encore été attendu).
        unsafe { AssignProcessToJobObject(self.0, child.as_raw_handle() as _) != 0 }
    }
}

#[cfg(windows)]
impl Drop for Job {
    fn drop(&mut self) {
        // SAFETY : handle obtenu de CreateJobObjectW, fermé une seule fois.
        unsafe {
            windows_sys::Win32::Foundation::CloseHandle(self.0);
        }
    }
}

#[cfg(not(windows))]
pub struct Job;

#[cfg(not(windows))]
impl Job {
    pub fn kill_on_close() -> Option<Job> {
        None
    }
    pub fn assign(&self, _child: &std::process::Child) -> bool {
        false
    }
}

/// Lance un processus sans fenêtre de console.
pub fn hide_console(cmd: &mut std::process::Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    let _ = cmd;
}

/// Windows demande-t-il moins d'animations (Paramètres › Accessibilité › Effets
/// visuels › « Effets d'animation » désactivé) ?
pub fn reduced_motion() -> bool {
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::{SPI_GETCLIENTAREAANIMATION, SystemParametersInfoW};
        let mut on: windows_sys::core::BOOL = 1;
        // SAFETY : SPI_GETCLIENTAREAANIMATION écrit un BOOL à l'adresse donnée, qui vit
        // pendant tout l'appel ; aucun autre paramètre n'est lu.
        let ok = unsafe { SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, &mut on as *mut _ as *mut core::ffi::c_void, 0) };
        ok != 0 && on == 0
    }
    #[cfg(not(windows))]
    false
}

/// Contenu d'un fichier que rien ne modifie (police de Windows), projeté en mémoire jusqu'à la
/// fin du programme : Windows n'en charge que les pages lues et les partage entre programmes.
#[cfg(windows)]
pub fn map_file(path: &std::path::Path) -> Option<&'static [u8]> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Memory::{CreateFileMappingW, FILE_MAP_READ, MapViewOfFile, PAGE_READONLY};
    let file = std::fs::File::open(path).ok()?;
    let len = usize::try_from(file.metadata().ok()?.len()).ok().filter(|n| *n > 0)?;
    // SAFETY : `file` est ouvert pendant les deux appels et la vue couvre tout le fichier (taille
    // 0 = entière). Elle n'est jamais défaite, donc valable jusqu'à la fin du programme ; elle est
    // en lecture seule, et Windows refuse de raccourcir un fichier projeté.
    unsafe {
        let mapping = CreateFileMappingW(file.as_raw_handle() as _, std::ptr::null(), PAGE_READONLY, 0, 0, std::ptr::null());
        if mapping.is_null() {
            return None;
        }
        let view = MapViewOfFile(mapping, FILE_MAP_READ, 0, 0, 0);
        // La vue garde la projection ouverte à elle seule.
        CloseHandle(mapping);
        (!view.Value.is_null()).then(|| std::slice::from_raw_parts(view.Value as *const u8, len))
    }
}

/// Attend la fin du processus `pid` (au plus `timeout`) ; vrai s'il est terminé ou
/// introuvable. Sert au remplacement des fichiers d'une mise à jour, application fermée.
pub fn wait_process_exit(pid: u32, timeout: std::time::Duration) -> bool {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
        use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject};
        // SAFETY : handle ouvert ici et fermé ici ; WaitForSingleObject ne lit que ce handle.
        unsafe {
            let h = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
            if h.is_null() {
                return true;
            }
            let r = WaitForSingleObject(h, timeout.as_millis().min(u32::MAX as u128) as u32);
            CloseHandle(h);
            r == WAIT_OBJECT_0
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (pid, timeout);
        true
    }
}

/// Fenêtres du bureau pour les mentions « @ » (liste et capture), installée au démarrage
/// (`hector_core::desktop::install`).
#[cfg(windows)]
pub struct WinDesktop;

#[cfg(windows)]
mod desktop {
    use hector_core::desktop::WindowInfo;
    use windows_sys::Win32::Foundation::{CloseHandle, HWND, LPARAM, RECT};
    use windows_sys::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute};
    use windows_sys::Win32::Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC,
        DeleteObject, GetDC, GetDIBits, ReleaseDC, SRCCOPY, SelectObject,
    };
    use windows_sys::Win32::Storage::Xps::PrintWindow;
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GW_OWNER, GWL_EXSTYLE, GetClassNameW, GetWindow, GetWindowLongPtrW, GetWindowRect, GetWindowTextLengthW,
        GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindow, IsWindowVisible, WS_EX_TOOLWINDOW,
    };

    /// Classes système à ne jamais proposer (bureau, barre des tâches).
    pub(super) const SKIPPED_CLASSES: [&str; 4] = ["Progman", "WorkerW", "Shell_TrayWnd", "Shell_SecondaryTrayWnd"];
    /// Rendu complet (fenêtres composées par DirectX/Chromium) : PW_RENDERFULLCONTENT.
    const PW_RENDERFULLCONTENT: u32 = 2;
    const MAX_SIDE: i32 = 8192;

    pub(super) unsafe extern "system" fn collect(hwnd: HWND, lparam: LPARAM) -> i32 {
        // SAFETY : `lparam` est l'adresse d'un Vec<HWND> vivant pendant tout EnumWindows (voir `list`).
        let list = unsafe { &mut *(lparam as *mut Vec<HWND>) };
        list.push(hwnd);
        1
    }

    fn wide_to_string(buf: &[u16]) -> String {
        String::from_utf16_lossy(buf)
    }

    pub(super) fn title(hwnd: HWND) -> String {
        // SAFETY : tampon de la taille annoncée, rempli par GetWindowTextW (qui borne l'écriture).
        unsafe {
            let len = GetWindowTextLengthW(hwnd);
            if len <= 0 {
                return String::new();
            }
            let mut buf = vec![0u16; len as usize + 1];
            let n = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
            wide_to_string(&buf[..n.max(0) as usize])
        }
    }

    pub(super) fn class_name(hwnd: HWND) -> String {
        let mut buf = [0u16; 128];
        // SAFETY : tampon local de 128 caractères, taille passée à l'appel.
        let n = unsafe { GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
        wide_to_string(&buf[..n.max(0) as usize])
    }

    pub(super) fn cloaked(hwnd: HWND) -> bool {
        let mut value: u32 = 0;
        // SAFETY : DWMWA_CLOAKED écrit un DWORD dans `value`, dont la taille est passée.
        let hr = unsafe { DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED as u32, &mut value as *mut u32 as *mut _, 4) };
        hr == 0 && value != 0
    }

    pub(super) fn process_path(pid: u32) -> Option<String> {
        // SAFETY : handle ouvert ici, fermé ici ; tampon local dont la taille est passée et mise à jour.
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if h.is_null() {
                return None;
            }
            let mut buf = vec![0u16; 1024];
            let mut size = buf.len() as u32;
            let ok = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut size);
            CloseHandle(h);
            (ok != 0).then(|| wide_to_string(&buf[..size as usize]))
        }
    }

    pub fn list() -> Vec<WindowInfo> {
        let mut handles: Vec<HWND> = Vec::new();
        // SAFETY : la fonction de rappel ne fait que pousser dans `handles`, vivant pendant l'appel.
        unsafe {
            EnumWindows(Some(collect), &mut handles as *mut Vec<HWND> as LPARAM);
        }
        let own = std::process::id();
        let mut out = Vec::new();
        for hwnd in handles {
            // SAFETY : handles fournis par EnumWindows ; les appels échouent proprement si une
            // fenêtre a disparu entre-temps.
            let (visible, owner, ex, minimized, pid) = unsafe {
                let mut pid = 0u32;
                GetWindowThreadProcessId(hwnd, &mut pid);
                (IsWindowVisible(hwnd) != 0, GetWindow(hwnd, GW_OWNER), GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32, IsIconic(hwnd) != 0, pid)
            };
            if !visible || !owner.is_null() || ex & WS_EX_TOOLWINDOW != 0 || pid == own || cloaked(hwnd) {
                continue;
            }
            let t = title(hwnd);
            if t.trim().is_empty() || SKIPPED_CLASSES.contains(&class_name(hwnd).as_str()) {
                continue;
            }
            let path = process_path(pid);
            let app = path.as_deref().and_then(|p| std::path::Path::new(p).file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            out.push(WindowInfo { id: hwnd as usize as u64, title: t, app, path, minimized });
        }
        out
    }

    /// Pixels BGRA d'un contexte mémoire de `w`×`h` (lignes du haut vers le bas).
    pub(super) fn read_bits(hdc: windows_sys::Win32::Graphics::Gdi::HDC, hbmp: windows_sys::Win32::Graphics::Gdi::HBITMAP, w: i32, h: i32) -> Option<Vec<u8>> {
        let mut bmi: BITMAPINFO = unsafe { std::mem::zeroed() };
        bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bmi.bmiHeader.biWidth = w;
        bmi.bmiHeader.biHeight = -h;
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 32;
        bmi.bmiHeader.biCompression = BI_RGB;
        let mut buf = vec![0u8; (w * h * 4) as usize];
        // SAFETY : tampon de w*h*4 octets pour un DIB 32 bits de h lignes ; bitmap non sélectionné
        // dans un autre contexte pendant l'appel (voir `capture`).
        let lines = unsafe { GetDIBits(hdc, hbmp, 0, h as u32, buf.as_mut_ptr() as *mut _, &mut bmi, DIB_RGB_COLORS) };
        (lines == h).then_some(buf)
    }

    pub fn capture(id: u64) -> Result<(u32, u32, Vec<u8>), String> {
        let hwnd = id as usize as HWND;
        // SAFETY : IsWindow accepte n'importe quelle valeur et dit si le handle est valide.
        if unsafe { IsWindow(hwnd) } == 0 {
            return Err("Cette fenêtre n'existe plus.".into());
        }
        // SAFETY : handle valide (vérifié ci-dessus).
        if unsafe { IsIconic(hwnd) } != 0 {
            return Err("La fenêtre est réduite : restaurez-la pour la capturer.".into());
        }
        let mut rect: RECT = unsafe { std::mem::zeroed() };
        // SAFETY : `rect` est une structure locale écrite par l'appel.
        if unsafe { GetWindowRect(hwnd, &mut rect) } == 0 {
            return Err("Taille de la fenêtre illisible.".into());
        }
        // Cadre visible (sans les bordures invisibles de redimensionnement de Windows 10/11).
        let mut frame: RECT = unsafe { std::mem::zeroed() };
        // SAFETY : DWMWA_EXTENDED_FRAME_BOUNDS écrit un RECT dans `frame`, dont la taille est passée.
        let has_frame = unsafe { DwmGetWindowAttribute(hwnd, DWMWA_EXTENDED_FRAME_BOUNDS as u32, &mut frame as *mut RECT as *mut _, std::mem::size_of::<RECT>() as u32) } == 0;
        let (w, h) = (rect.right - rect.left, rect.bottom - rect.top);
        if w <= 0 || h <= 0 || w > MAX_SIDE || h > MAX_SIDE {
            return Err("Taille de fenêtre inattendue.".into());
        }
        let mut pixels;
        // SAFETY : objets GDI créés ici et libérés dans l'ordre inverse ; l'ancien objet du
        // contexte mémoire est resélectionné avant la lecture des pixels et la destruction.
        unsafe {
            let screen = GetDC(std::ptr::null_mut());
            let mem = CreateCompatibleDC(screen);
            let bmp = CreateCompatibleBitmap(screen, w, h);
            let old = SelectObject(mem, bmp as _);
            let printed = PrintWindow(hwnd, mem, PW_RENDERFULLCONTENT) != 0;
            SelectObject(mem, old);
            pixels = if printed { read_bits(mem, bmp, w, h) } else { None };
            // Rien de dessiné (certaines fenêtres accélérées) : copie de l'écran à cet endroit.
            if pixels.as_ref().is_none_or(|p| p.chunks_exact(4).all(|c| c[0] == 0 && c[1] == 0 && c[2] == 0)) {
                let old = SelectObject(mem, bmp as _);
                let copied = BitBlt(mem, 0, 0, w, h, screen, rect.left, rect.top, SRCCOPY) != 0;
                SelectObject(mem, old);
                pixels = if copied { read_bits(mem, bmp, w, h) } else { None };
            }
            DeleteObject(bmp as _);
            DeleteDC(mem);
            ReleaseDC(std::ptr::null_mut(), screen);
        }
        let mut bgra = pixels.ok_or("Capture de la fenêtre impossible.")?;
        // BGRA → RGBA opaque.
        for px in bgra.chunks_exact_mut(4) {
            px.swap(0, 2);
            px[3] = 255;
        }
        // Recadrage sur le cadre visible.
        if has_frame {
            let (x0, y0) = ((frame.left - rect.left).clamp(0, w), (frame.top - rect.top).clamp(0, h));
            let (x1, y1) = ((frame.right - rect.left).clamp(x0, w), (frame.bottom - rect.top).clamp(y0, h));
            if (x0, y0, x1, y1) != (0, 0, w, h) && x1 > x0 && y1 > y0 {
                let (cw, ch) = (x1 - x0, y1 - y0);
                let mut cropped = Vec::with_capacity((cw * ch * 4) as usize);
                for y in y0..y1 {
                    let start = ((y * w + x0) * 4) as usize;
                    cropped.extend_from_slice(&bgra[start..start + (cw * 4) as usize]);
                }
                return Ok((cw as u32, ch as u32, cropped));
            }
        }
        Ok((w as u32, h as u32, bgra))
    }
}

#[cfg(windows)]
impl hector_core::desktop::Desktop for WinDesktop {
    fn windows(&self) -> Vec<hector_core::desktop::WindowInfo> {
        desktop::list()
    }
    fn capture(&self, id: u64) -> Result<(u32, u32, Vec<u8>), String> {
        desktop::capture(id)
    }
}

// Contrôle de l'ordinateur d'Hector Code (contrat `docs/contrat-ordinateur.md`, §6) : le trait
// `hector_core::computer::Computer`, installé au démarrage (`main.rs`).
#[cfg(windows)]
mod apps;
#[cfg(windows)]
mod audio;
#[cfg(windows)]
mod clipboard;
#[cfg(windows)]
mod computer;
#[cfg(windows)]
mod hook;
#[cfg(windows)]
mod input;
#[cfg(windows)]
mod media_extract;
#[cfg(windows)]
mod uia;
#[cfg(windows)]
mod video;

#[cfg(windows)]
pub use computer::WinComputer;
/// Son et images d'un fichier pour l'outil Read (`crate::media_extract`).
#[cfg(windows)]
pub(crate) use media_extract::extract as extract_media;
/// Vidéos et aperçus de la visionneuse (`hector_core::media::Backend`), installés au
/// démarrage (`main.rs`).
#[cfg(windows)]
pub use video::WinMedia;
/// Micro de la saisie vocale (`hector_core::speech::Microphone`).
#[cfg(windows)]
pub use audio::WinMicrophone;
