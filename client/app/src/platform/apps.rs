//! Applis installées (contrat §1.3, `apps` et `open_app`) : raccourcis du menu Démarrer (les
//! deux dossiers « Start Menu\Programs », celui de la machine et celui de l'utilisateur) et
//! applis du Store (dossier `shell:AppsFolder`). Liste gardée quelques minutes : le serveur la
//! lit à chaque résolution d'un nom d'appli. Lecture et lancement passent par le Shell, sur un
//! fil STA éphémère (COM y est initialisé comme le Shell l'attend).
//!
//! L'exécutable d'une appli du Store est lu dans le manifeste de son paquet (`Executable` de
//! son `<Application>`) : le serveur décide des accès par exécutable et ignore une appli qui
//! n'en a pas (sous Windows 11, le Bloc-notes, Paint, la Calculatrice sont des applis du Store).

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use hector_core::computer::App;
use parking_lot::Mutex;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
    CoUninitialize, IBindCtx, IPersistFile, STGM_READ,
};
use windows::Win32::UI::Shell::{
    BHID_EnumItems, IEnumShellItems, IShellItem, IShellLinkW, SHCreateItemFromParsingName, SIGDN, SIGDN_NORMALDISPLAY,
    SIGDN_PARENTRELATIVEPARSING, ShellExecuteW, ShellLink,
};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{HSTRING, Interface, PCWSTR, w};
use windows_sys::Win32::Foundation::ERROR_INSUFFICIENT_BUFFER;
use windows_sys::Win32::Storage::Packaging::Appx::{GetPackagePathByFullName, GetPackagesByPackageFamily};

/// Durée de vie de la liste.
const TTL: Duration = Duration::from_secs(300);
/// Profondeur maximale des sous-dossiers du menu Démarrer.
const MAX_DEPTH: usize = 6;
const STORE_PREFIX: &str = "shell:AppsFolder\\";

/// Liste des applis, lue au besoin.
pub(super) struct Apps {
    cache: Mutex<Option<(Instant, Vec<App>)>>,
}

impl Apps {
    pub(super) const fn new() -> Apps {
        Apps { cache: Mutex::new(None) }
    }

    pub(super) fn list(&self) -> Vec<App> {
        // Verrou gardé pendant la lecture : deux demandes simultanées n'en font qu'une.
        let mut cache = self.cache.lock();
        if let Some((at, apps)) = cache.as_ref()
            && at.elapsed() < TTL
        {
            return apps.clone();
        }
        let apps = on_sta(collect).unwrap_or_default();
        *cache = Some((Instant::now(), apps.clone()));
        apps
    }
}

/// Exécute `f` sur un fil STA à lui (COM initialisé puis libéré) et attend son résultat.
pub(super) fn on_sta<R: Send + 'static>(f: impl FnOnce() -> R + Send + 'static) -> Option<R> {
    std::thread::Builder::new()
        .name("hector-shell".into())
        .spawn(move || {
            // SAFETY : initialisation COM de ce fil, défaite à la fin si elle a réussi.
            let ok = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) }.is_ok();
            let r = f();
            if ok {
                // SAFETY : objets COM du fil détruits dans `f`.
                unsafe { CoUninitialize() };
            }
            r
        })
        .ok()?
        .join()
        .ok()
}

/// Désinstalleurs : jamais proposés (ni lancés par erreur sur un préfixe de nom).
pub(super) fn is_uninstaller(name: &str, exe: &str) -> bool {
    let n = name.to_lowercase();
    n.contains("uninstall") || n.contains("désinstall") || n.contains("desinstall") || exe.starts_with("unins")
}

/// Cible d'un raccourci → exécutable (minuscules, vide s'il est inconnu) ; None : ce n'est
/// pas une appli (document, page web, dossier).
pub(super) fn target_exe(target: Option<&str>) -> Option<String> {
    let Some(t) = target.map(str::trim).filter(|t| !t.is_empty()) else {
        // Raccourci « annoncé » (MSI) ou élément du Shell : il se lance, l'exe est inconnu.
        return Some(String::new());
    };
    let lower = t.to_lowercase().replace('/', "\\");
    // Raccourci annoncé dont GetPath rend l'icône stockée par Windows Installer.
    if lower.contains("\\windows\\installer\\") {
        return Some(String::new());
    }
    let file = lower.rsplit('\\').next().unwrap_or(&lower).to_owned();
    match Path::new(&file).extension().and_then(|e| e.to_str()) {
        Some("exe") => Some(file),
        Some("msc" | "cpl") => Some(String::new()),
        _ => None,
    }
}

fn start_menu_dirs() -> Vec<PathBuf> {
    ["ProgramData", "APPDATA"]
        .iter()
        .filter_map(|v| std::env::var_os(v))
        .map(|base| PathBuf::from(base).join("Microsoft\\Windows\\Start Menu\\Programs"))
        .collect()
}

fn shortcuts(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let mut entries: Vec<_> = entries.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let path = entry.path();
        match entry.file_type() {
            Ok(t) if t.is_dir() && depth < MAX_DEPTH => shortcuts(&path, depth + 1, out),
            Ok(t) if t.is_file() && path.extension().is_some_and(|e| e.eq_ignore_ascii_case("lnk")) => out.push(path),
            _ => {}
        }
    }
}

/// Cible d'un raccourci (chemin développé), None si elle n'est pas un fichier.
fn shortcut_target(link: &IShellLinkW, file: &IPersistFile, path: &Path) -> Option<String> {
    let mut buf = [0u16; 1024];
    // SAFETY : objets de ce fil ; tampon local dont la longueur est passée.
    unsafe {
        file.Load(&HSTRING::from(path), STGM_READ).ok()?;
        link.GetPath(&mut buf, std::ptr::null_mut(), 0).ok()?;
    }
    let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Some(String::from_utf16_lossy(&buf[..n]))
}

fn display_name(item: &IShellItem, kind: SIGDN) -> Option<String> {
    // SAFETY : chaîne allouée par le Shell, copiée puis libérée ici.
    unsafe {
        let p = item.GetDisplayName(kind).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        s
    }
}

/// Applis du Store : (nom, AUMID). Les éléments du dossier dont l'identifiant n'a pas de « ! »
/// sont des applis de bureau, déjà connues par leurs raccourcis.
fn store_apps() -> Vec<(String, String)> {
    let mut out = Vec::new();
    // SAFETY : objets COM de ce fil (STA) ; tableau local pour l'énumération.
    unsafe {
        let Ok(folder) = SHCreateItemFromParsingName::<_, _, IShellItem>(w!("shell:AppsFolder"), None::<&IBindCtx>) else { return out };
        let Ok(items) = folder.BindToHandler::<_, IEnumShellItems>(None::<&IBindCtx>, &BHID_EnumItems) else { return out };
        loop {
            let mut batch: [Option<IShellItem>; 32] = Default::default();
            let mut fetched = 0u32;
            if items.Next(&mut batch, Some(&mut fetched)).is_err() || fetched == 0 {
                break;
            }
            for item in batch.iter().take(fetched as usize).flatten() {
                let (Some(name), Some(id)) = (display_name(item, SIGDN_NORMALDISPLAY), display_name(item, SIGDN_PARENTRELATIVEPARSING)) else { continue };
                if id.contains('!') && !name.trim().is_empty() {
                    out.push((name.trim().to_owned(), id));
                }
            }
            if (fetched as usize) < batch.len() {
                break;
            }
        }
    }
    out
}

/// Valeur d'un attribut dans le texte d'une balise (`name="…"` ou `name='…'`).
fn attribute<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let mut from = 0;
    while let Some(i) = tag[from..].find(name).map(|i| i + from) {
        from = i + name.len();
        if !tag[..i].ends_with(char::is_whitespace) {
            continue;
        }
        let Some(rest) = tag[from..].trim_start().strip_prefix('=') else { continue };
        let rest = rest.trim_start();
        let quote = rest.chars().next().filter(|q| *q == '"' || *q == '\'')?;
        let rest = &rest[1..];
        return rest.find(quote).map(|end| &rest[..end]);
    }
    None
}

/// Exécutable (nom de fichier, minuscules) de l'appli `app_id` d'un manifeste de paquet.
pub(super) fn manifest_executable(xml: &str, app_id: &str) -> Option<String> {
    let mut rest = xml;
    while let Some(i) = rest.find("<Application") {
        let tag_start = &rest[i + "<Application".len()..];
        rest = tag_start;
        if !tag_start.starts_with(char::is_whitespace) {
            continue;
        }
        let tag = &tag_start[..tag_start.find('>').unwrap_or(tag_start.len())];
        if attribute(tag, "Id").is_some_and(|id| id.eq_ignore_ascii_case(app_id)) {
            let exe = attribute(tag, "Executable")?.replace('/', "\\");
            let file = exe.rsplit('\\').next().unwrap_or(&exe).to_lowercase();
            return file.ends_with(".exe").then_some(file);
        }
    }
    None
}

/// Dossiers d'installation des paquets d'une famille (« Microsoft.Paint_8wekyb3d8bbwe »).
fn package_dirs(family: &str) -> Vec<PathBuf> {
    let family: Vec<u16> = family.encode_utf16().chain(std::iter::once(0)).collect();
    let (mut count, mut length) = (0u32, 0u32);
    // SAFETY : premier appel pour connaître les tailles (tampons nuls permis).
    let first = unsafe { GetPackagesByPackageFamily(family.as_ptr(), &mut count, std::ptr::null_mut(), &mut length, std::ptr::null_mut()) };
    if first != ERROR_INSUFFICIENT_BUFFER || count == 0 {
        return Vec::new();
    }
    let mut names = vec![std::ptr::null_mut::<u16>(); count as usize];
    let mut buffer = vec![0u16; length as usize];
    // SAFETY : tampons des tailles annoncées ; les noms pointent dans `buffer`, vivant ensuite.
    if unsafe { GetPackagesByPackageFamily(family.as_ptr(), &mut count, names.as_mut_ptr(), &mut length, buffer.as_mut_ptr()) } != 0 {
        return Vec::new();
    }
    names
        .into_iter()
        .take(count as usize)
        .filter(|n| !n.is_null())
        .filter_map(|name| {
            let mut len = 0u32;
            // SAFETY : `name` pointe sur un nom terminé par zéro dans `buffer` ; premier appel pour la taille.
            if unsafe { GetPackagePathByFullName(name, &mut len, std::ptr::null_mut()) } != ERROR_INSUFFICIENT_BUFFER {
                return None;
            }
            let mut path = vec![0u16; len as usize];
            // SAFETY : tampon de la taille annoncée.
            if unsafe { GetPackagePathByFullName(name, &mut len, path.as_mut_ptr()) } != 0 {
                return None;
            }
            let end = path.iter().position(|&c| c == 0).unwrap_or(path.len());
            Some(PathBuf::from(String::from_utf16_lossy(&path[..end])))
        })
        .collect()
}

/// Exécutable d'une appli du Store d'après son AUMID (« famille!Id »), vide s'il est introuvable.
fn store_executable(aumid: &str) -> String {
    let Some((family, app_id)) = aumid.split_once('!') else { return String::new() };
    package_dirs(family)
        .iter()
        .filter_map(|dir| std::fs::read_to_string(dir.join("AppxManifest.xml")).ok())
        .find_map(|xml| manifest_executable(&xml, app_id))
        .unwrap_or_default()
}

fn collect() -> Vec<App> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    // SAFETY : fil STA initialisé par `on_sta`.
    let link: Option<(IShellLinkW, IPersistFile)> = unsafe { CoCreateInstance::<_, IShellLinkW>(&ShellLink, None, CLSCTX_INPROC_SERVER) }
        .ok()
        .and_then(|l| l.cast::<IPersistFile>().ok().map(|f| (l, f)));
    for dir in start_menu_dirs() {
        let mut files = Vec::new();
        shortcuts(&dir, 0, &mut files);
        for path in files {
            let Some(name) = path.file_stem().map(|s| s.to_string_lossy().trim().to_owned()).filter(|n| !n.is_empty()) else { continue };
            let target = link.as_ref().and_then(|(l, f)| shortcut_target(l, f, &path));
            let Some(exe) = target_exe(target.as_deref()) else { continue };
            if is_uninstaller(&name, &exe) || !seen.insert(name.to_lowercase()) {
                continue;
            }
            out.push(App { name, exe, target: path.to_string_lossy().into_owned() });
        }
    }
    for (name, id) in store_apps() {
        if !is_uninstaller(&name, "") && seen.insert(name.to_lowercase()) {
            let exe = store_executable(&id);
            out.push(App { name, exe, target: format!("{STORE_PREFIX}{id}") });
        }
    }
    out.sort_by_cached_key(|a| a.name.to_lowercase());
    out
}

/// Lance une appli sans attendre sa fenêtre : raccourci ou exécutable par `ShellExecuteW`,
/// appli du Store par l'Explorateur (`explorer.exe shell:AppsFolder\<AUMID>`).
pub(super) fn launch(app: &App) -> Result<(), String> {
    let (file, params) = if app.target.get(..6).is_some_and(|p| p.eq_ignore_ascii_case("shell:")) {
        ("explorer.exe".to_owned(), Some(app.target.clone()))
    } else if !app.target.is_empty() {
        (app.target.clone(), None)
    } else if !app.exe.is_empty() {
        (app.exe.clone(), None)
    } else {
        return Err(format!("\"{}\" has nothing to launch.", app.name));
    };
    let code = on_sta(move || {
        let (file, params) = (HSTRING::from(file), params.map(HSTRING::from));
        let params = params.as_ref().map_or(PCWSTR::null(), |p| PCWSTR(p.as_ptr()));
        // SAFETY : chaînes vivantes pendant l'appel ; aucune fenêtre parente.
        unsafe { ShellExecuteW(None, w!("open"), &file, params, PCWSTR::null(), SW_SHOWNORMAL) }.0 as isize
    })
    .ok_or("The launcher thread failed.")?;
    if code > 32 { Ok(()) } else { Err(format!("Could not launch \"{}\" (Windows error {code}).", app.name)) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortcut_targets_tell_apps_from_documents() {
        assert_eq!(target_exe(Some("C:\\Program Files\\Mozilla Firefox\\Firefox.EXE")), Some("firefox.exe".into()));
        assert_eq!(target_exe(Some("C:/Windows/System32/notepad.exe")), Some("notepad.exe".into()));
        assert_eq!(target_exe(None), Some(String::new()));
        assert_eq!(target_exe(Some("")), Some(String::new()));
        assert_eq!(target_exe(Some("C:\\Windows\\Installer\\{90160000-0011}\\xlicons.exe")), Some(String::new()));
        assert_eq!(target_exe(Some("C:\\Windows\\System32\\compmgmt.msc")), Some(String::new()));
        assert_eq!(target_exe(Some("C:\\Program Files\\App\\readme.txt")), None);
        assert_eq!(target_exe(Some("C:\\Program Files\\App\\help.chm")), None);
        assert_eq!(target_exe(Some("C:\\Users\\moi\\Documents")), None);
    }

    #[test]
    fn store_executables_come_from_the_package_manifest() {
        let xml = r#"<Package><Applications>
            <Application Id="App" Executable="Notepad\Notepad.exe" EntryPoint="Windows.FullTrustApplication">
              <uap:VisualElements DisplayName="ms-resource:AppName" /></Application>
            <Application EntryPoint="X" Id='Second' Executable="VFS/ProgramFilesX64/Second.EXE"/>
            <Application Id="Web" StartPage="https://example.com"/>
          </Applications><Extensions><uap10:Extension HostId="App" Executable="host.exe"/></Extensions></Package>"#;
        assert_eq!(manifest_executable(xml, "App"), Some("notepad.exe".into()));
        assert_eq!(manifest_executable(xml, "second"), Some("second.exe".into()));
        assert_eq!(manifest_executable(xml, "Web"), None);
        assert_eq!(manifest_executable(xml, "Nope"), None);
        assert_eq!(attribute(r#" uap10:HostId="a" Id="b""#, "Id"), Some("b"));
    }

    #[test]
    fn uninstallers_are_left_out() {
        assert!(is_uninstaller("Uninstall Foo", "foo.exe"));
        assert!(is_uninstaller("Désinstaller Bar", ""));
        assert!(is_uninstaller("Foo", "unins000.exe"));
        assert!(!is_uninstaller("Paint", "mspaint.exe"));
    }
}
