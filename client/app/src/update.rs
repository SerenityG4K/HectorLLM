//! Installation d'une mise à jour téléchargée (`hector_core::update`) : les fichiers de
//! l'application (HectorLLM.exe, node.exe, server\…) sont verrouillés tant qu'elle tourne.
//! L'application copie donc son exécutable dans le dossier temporaire, le lance en mode
//! `--apply-update <version décompressée> <dossier d'installation> <pid>`, puis se ferme.
//! Ce processus, sans fenêtre, attend la fin de l'application, met l'ancienne version de
//! côté (`<installation>\.previous\`), copie la nouvelle, et relance HectorLLM. Au moindre
//! échec, l'ancienne version revient à sa place et c'est elle qui est relancée. Les données
//! de l'utilisateur (`~/.hectorllm`) ne sont jamais touchées : elles sont ailleurs.

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use hector_core::update::{self, APPLY_ARG};

/// Dossier où l'ancienne version est mise de côté (rendue en cas d'échec).
const PREVIOUS: &str = ".previous";

/// Journal du remplacement (dossier temporaire : l'installation peut être à moitié copiée).
fn log_path() -> PathBuf {
    std::env::temp_dir().join("hectorllm-update.log")
}

fn log(line: &str) {
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(log_path()) {
        let _ = writeln!(f, "[{}] {line}", hector_core::util::now_ms());
    }
}

/// Lance le remplacement : copie de l'exécutable dans le dossier temporaire, lancée avec
/// la version décompressée, le dossier d'installation et le pid de l'application. À
/// l'appelant de fermer ensuite l'application.
pub fn launch(staged: &Path, install: &Path) -> Result<(), String> {
    if !update::packaged_dir(staged) || !staged.join("HectorLLM.exe").is_file() {
        return Err("La mise à jour téléchargée est incomplète : téléchargez-la de nouveau.".into());
    }
    if !update::packaged_dir(install) {
        return Err("Cette copie d'HectorLLM n'est pas une version installée : mettez-la à jour depuis les sources.".into());
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    // Copies laissées par les mises à jour précédentes (35 Mo chacune) : effacées, sauf
    // celle qui tournerait encore.
    if let Ok(dir) = std::fs::read_dir(std::env::temp_dir()) {
        for e in dir.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with("hectorllm-update-") && name.ends_with(".exe") {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
    let helper = std::env::temp_dir().join(format!("hectorllm-update-{}.exe", std::process::id()));
    std::fs::copy(&exe, &helper).map_err(|e| format!("Copie de l'outil de mise à jour impossible : {e}"))?;
    let _ = std::fs::remove_file(log_path());
    let mut cmd = std::process::Command::new(&helper);
    cmd.arg(APPLY_ARG).arg(staged).arg(install).arg(std::process::id().to_string());
    cmd.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_BREAKAWAY_FROM_JOB, puis sans
        // le dernier : le remplacement doit survivre à la fermeture de l'application.
        if cmd.creation_flags(0x0000_0008 | 0x0000_0200 | 0x0100_0000).spawn().is_ok() {
            return Ok(());
        }
        cmd.creation_flags(0x0000_0008 | 0x0000_0200);
    }
    cmd.spawn().map(|_| ()).map_err(|e| format!("Lancement de la mise à jour impossible : {e}"))
}

/// Mode `--apply-update` (aucune fenêtre) : `args` = [version décompressée, installation, pid].
pub fn apply_main(args: &[String]) -> ExitCode {
    let [staged, install, pid] = args else {
        log("arguments invalides");
        return ExitCode::FAILURE;
    };
    let (staged, install) = (PathBuf::from(staged), PathBuf::from(install));
    log(&format!("mise à jour de {} depuis {}", install.display(), staged.display()));
    if let Ok(pid) = pid.parse::<u32>() {
        if !crate::platform::wait_process_exit(pid, Duration::from_secs(60)) {
            log("l'application ne s'est pas fermée : abandon");
            return ExitCode::FAILURE;
        }
    }
    let outcome = replace(&staged, &install);
    match &outcome {
        Ok(()) => log("mise à jour installée"),
        Err(e) => log(&format!("échec, ancienne version rendue : {e}")),
    }
    relaunch(&install);
    if outcome.is_ok() { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}

/// Réessaie une opération sur un fichier tant qu'il est verrouillé (Node, antivirus), 30 s au plus.
fn retry<T>(what: &str, mut op: impl FnMut() -> std::io::Result<T>) -> Result<T, String> {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        match op() {
            Ok(v) => return Ok(v),
            Err(e) if Instant::now() < deadline => {
                let _ = e;
                std::thread::sleep(Duration::from_millis(250));
            }
            Err(e) => return Err(format!("{what} : {e}")),
        }
    }
}

fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    if from.is_dir() {
        std::fs::create_dir_all(to)?;
        for entry in std::fs::read_dir(from)? {
            let entry = entry?;
            copy_tree(&entry.path(), &to.join(entry.file_name()))?;
        }
        Ok(())
    } else {
        std::fs::copy(from, to).map(|_| ())
    }
}

/// Remplace le contenu de l'installation par la version décompressée. L'ancienne version
/// est rangée dans `.previous` (la précédente y est effacée) et rendue en cas d'échec.
pub fn replace(staged: &Path, install: &Path) -> Result<(), String> {
    let previous = install.join(PREVIOUS);
    if previous.exists() {
        retry("effacement de l'ancienne sauvegarde", || std::fs::remove_dir_all(&previous))?;
    }
    std::fs::create_dir_all(&previous).map_err(|e| e.to_string())?;
    let entries: Vec<std::ffi::OsString> = std::fs::read_dir(staged).map_err(|e| e.to_string())?.filter_map(|e| e.ok().map(|e| e.file_name())).filter(|n| n != PREVIOUS).collect();
    let mut moved: Vec<std::ffi::OsString> = Vec::new();
    let mut copied: Vec<std::ffi::OsString> = Vec::new();
    let result = (|| {
        for name in &entries {
            let current = install.join(name);
            if current.exists() {
                retry(&format!("mise de côté de {}", current.display()), || std::fs::rename(&current, previous.join(name)))?;
                moved.push(name.clone());
            }
            copied.push(name.clone());
            copy_tree(&staged.join(name), &current).map_err(|e| format!("copie de {} : {e}", current.display()))?;
        }
        Ok::<(), String>(())
    })();
    if let Err(e) = result {
        // Retour en arrière : ce qui a été copié part, l'ancienne version revient.
        for name in &copied {
            let p = install.join(name);
            let _ = if p.is_dir() { std::fs::remove_dir_all(&p) } else { std::fs::remove_file(&p) };
        }
        for name in &moved {
            let _ = retry("retour de l'ancienne version", || std::fs::rename(previous.join(name), install.join(name)));
        }
        return Err(e);
    }
    Ok(())
}

fn relaunch(install: &Path) {
    let exe = install.join("HectorLLM.exe");
    let mut cmd = std::process::Command::new(&exe);
    cmd.current_dir(install).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0000_0008 | 0x0000_0200);
    }
    if let Err(e) = cmd.spawn() {
        log(&format!("relance impossible : {e}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(root: &Path, version: &str) {
        std::fs::create_dir_all(root.join("server")).unwrap();
        std::fs::write(root.join("HectorLLM.exe"), format!("exe {version}")).unwrap();
        std::fs::write(root.join("node.exe"), "node").unwrap();
        std::fs::write(root.join("server").join("index.js"), format!("// {version}")).unwrap();
        std::fs::write(root.join("server").join("app.js"), "").unwrap();
    }

    #[test]
    fn replaces_the_install_and_keeps_the_previous_version() {
        let base = std::env::temp_dir().join(format!("hector-apply-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (install, staged) = (base.join("HectorLLM"), base.join("updates").join("HectorLLM"));
        tree(&install, "0.1.0");
        std::fs::write(install.join("server").join("ancien.js"), "").unwrap();
        tree(&staged, "0.2.0");
        replace(&staged, &install).unwrap();
        assert_eq!(std::fs::read_to_string(install.join("HectorLLM.exe")).unwrap(), "exe 0.2.0");
        assert_eq!(std::fs::read_to_string(install.join("server").join("index.js")).unwrap(), "// 0.2.0");
        assert!(!install.join("server").join("ancien.js").exists(), "le serveur est remplacé en entier");
        assert_eq!(std::fs::read_to_string(install.join(PREVIOUS).join("HectorLLM.exe")).unwrap(), "exe 0.1.0", "ancienne version gardée");
        // Une seconde mise à jour remplace la sauvegarde.
        tree(&staged, "0.3.0");
        replace(&staged, &install).unwrap();
        assert_eq!(std::fs::read_to_string(install.join(PREVIOUS).join("HectorLLM.exe")).unwrap(), "exe 0.2.0");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn refuses_a_source_build_or_an_incomplete_update() {
        let base = std::env::temp_dir().join(format!("hector-launch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        assert!(launch(&base, &base).unwrap_err().contains("incomplète"));
        let staged = base.join("staged");
        tree(&staged, "0.2.0");
        assert!(launch(&staged, &base.join("sources")).unwrap_err().contains("depuis les sources"));
        let _ = std::fs::remove_dir_all(&base);
    }
}
