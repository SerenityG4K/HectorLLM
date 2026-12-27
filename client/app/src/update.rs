//! Installation d'une mise à jour téléchargée (`hector_core::update`) : les fichiers de
//! l'application (HectorLLM.exe, node.exe, server\…) sont verrouillés tant qu'elle tourne.
//! L'application copie donc son exécutable dans le dossier temporaire, le lance en mode
//! `--apply-update <version décompressée> <dossier d'installation> <pid> <exécutable à
//! rouvrir en cas d'échec>`, puis se ferme. Ce processus, sans fenêtre, attend la fin de
//! l'application, met l'ancienne version de côté (`<installation>\.previous\`), pose la
//! nouvelle, et ouvre HectorLLM. Au moindre échec, l'ancienne version revient à sa place et
//! c'est elle qui est rouverte. Dans les deux cas l'application rouverte dit le résultat
//! (`--update-result`). Les données de l'utilisateur (`~/.hectorllm`) ne sont jamais
//! touchées : elles sont ailleurs.
//!
//! Une version téléchargée (`<données>\updates\<version>\HectorLLM`) est déplacée plutôt que
//! copiée : sur le même disque, c'est immédiat. Une version préparée ailleurs est copiée.

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use hector_core::update::{self, APPLY_ARG, Plan, RESULT_ARG};

/// Dossier où l'ancienne version est mise de côté (rendue en cas d'échec).
const PREVIOUS: &str = ".previous";
/// À la place d'une version décompressée : rien à remplacer, seulement ouvrir l'installation.
const OPEN_ONLY: &str = "-";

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

fn complete(dir: &Path) -> bool {
    update::packaged_dir(dir) && dir.join("HectorLLM.exe").is_file()
}

/// Le plan peut-il s'exécuter ? Vérifié application ouverte, pour ne pas la fermer pour rien.
fn verify(plan: &Plan) -> Result<(), String> {
    let install = &plan.install;
    let Some(staged) = &plan.staged else {
        return if complete(install) { Ok(()) } else { Err(format!("La copie installée dans {} est incomplète.", install.display())) };
    };
    if !complete(staged) {
        return Err("La mise à jour téléchargée est incomplète : réessayez.".into());
    }
    // Première installation à côté des sources : dossier neuf. Un dossier qui contient autre
    // chose qu'HectorLLM n'est jamais remplacé.
    let empty = std::fs::read_dir(install).map_or(true, |mut d| d.next().is_none());
    if !empty && !update::packaged_dir(install) {
        return Err(format!("Le dossier {} contient autre chose qu'HectorLLM : rien n'a été remplacé.", install.display()));
    }
    let probe = install.join(".essai-mise-a-jour");
    std::fs::create_dir_all(install)
        .and_then(|()| std::fs::write(&probe, b""))
        .and_then(|()| std::fs::remove_file(&probe))
        .map_err(|e| format!("HectorLLM ne peut pas écrire dans {} : {e}", install.display()))
}

/// Lance le remplacement : copie de l'exécutable dans le dossier temporaire, lancée avec
/// la version décompressée, le dossier d'installation et le pid de l'application. À
/// l'appelant de fermer ensuite l'application.
pub fn launch(plan: &Plan) -> Result<(), String> {
    verify(plan)?;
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
    cmd.arg(APPLY_ARG);
    match &plan.staged {
        Some(staged) => cmd.arg(staged),
        None => cmd.arg(OPEN_ONLY),
    };
    cmd.arg(&plan.install).arg(std::process::id().to_string()).arg(&exe);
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

/// Mode `--apply-update` (aucune fenêtre) : `args` = [version décompressée, installation,
/// pid, exécutable à rouvrir en cas d'échec (celui de l'installation par défaut)].
pub fn apply_main(args: &[String]) -> ExitCode {
    let (staged, install, pid, fallback) = match args {
        [staged, install, pid] => (staged, PathBuf::from(install), pid, None),
        [staged, install, pid, exe] => (staged, PathBuf::from(install), pid, Some(PathBuf::from(exe))),
        _ => {
            log("arguments invalides");
            return ExitCode::FAILURE;
        }
    };
    log(&format!("mise à jour de {} depuis {staged}", install.display()));
    if let Ok(pid) = pid.parse::<u32>() {
        if !crate::platform::wait_process_exit(pid, Duration::from_secs(60)) {
            log("l'application ne s'est pas fermée : abandon");
            return ExitCode::FAILURE;
        }
    }
    let installed = install.join("HectorLLM.exe");
    if staged == OPEN_ONLY {
        relaunch(&installed, None);
        return ExitCode::SUCCESS;
    }
    match replace(Path::new(staged), &install) {
        Ok(()) => {
            log("mise à jour installée");
            relaunch(&installed, Some("ok"));
            ExitCode::SUCCESS
        }
        Err(e) => {
            log(&format!("échec, ancienne version rendue : {e}"));
            relaunch(&fallback.unwrap_or(installed), Some(&e));
            ExitCode::FAILURE
        }
    }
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

/// Version téléchargée par HectorLLM (`…\updates\<version>\HectorLLM`) : son dossier de
/// version, à effacer une fois installée. Rien pour une version préparée ailleurs.
fn downloaded(staged: &Path) -> Option<&Path> {
    let version = staged.parent()?;
    let updates = version.parent()?.file_name()?;
    (staged.file_name()? == "HectorLLM" && updates == "updates").then_some(version)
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
    let mut taken: Vec<std::ffi::OsString> = Vec::new();
    let download = downloaded(staged);
    let result = (|| {
        for name in &entries {
            let current = install.join(name);
            if current.exists() {
                retry(&format!("mise de côté de {}", current.display()), || std::fs::rename(&current, previous.join(name)))?;
                moved.push(name.clone());
            }
            if download.is_some() && std::fs::rename(staged.join(name), &current).is_ok() {
                taken.push(name.clone());
                continue;
            }
            copied.push(name.clone());
            copy_tree(&staged.join(name), &current).map_err(|e| format!("copie de {} : {e}", current.display()))?;
        }
        Ok::<(), String>(())
    })();
    if let Err(e) = result {
        // Retour en arrière : ce qui a été posé part, l'ancienne version revient, et le
        // téléchargement reste entier pour un nouvel essai.
        for name in &taken {
            let _ = retry("retour du téléchargement", || std::fs::rename(install.join(name), staged.join(name)));
        }
        for name in &copied {
            let p = install.join(name);
            let _ = if p.is_dir() { std::fs::remove_dir_all(&p) } else { std::fs::remove_file(&p) };
        }
        for name in &moved {
            let _ = retry("retour de l'ancienne version", || std::fs::rename(previous.join(name), install.join(name)));
        }
        return Err(e);
    }
    if let Some(dir) = download {
        let _ = std::fs::remove_dir_all(dir);
    }
    Ok(())
}

/// Ouvre l'application ; `result` : ce qu'elle dira de la mise à jour.
fn relaunch(exe: &Path, result: Option<&str>) {
    let mut cmd = std::process::Command::new(exe);
    if let Some(r) = result {
        cmd.arg(RESULT_ARG).arg(r);
    }
    if let Some(dir) = exe.parent() {
        cmd.current_dir(dir);
    }
    cmd.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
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
        let (install, staged) = (base.join("HectorLLM"), base.join("prepare").join("HectorLLM"));
        tree(&install, "0.1.0");
        std::fs::write(install.join("server").join("ancien.js"), "").unwrap();
        tree(&staged, "0.2.0");
        replace(&staged, &install).unwrap();
        assert_eq!(std::fs::read_to_string(install.join("HectorLLM.exe")).unwrap(), "exe 0.2.0");
        assert_eq!(std::fs::read_to_string(install.join("server").join("index.js")).unwrap(), "// 0.2.0");
        assert!(!install.join("server").join("ancien.js").exists(), "le serveur est remplacé en entier");
        assert_eq!(std::fs::read_to_string(install.join(PREVIOUS).join("HectorLLM.exe")).unwrap(), "exe 0.1.0", "ancienne version gardée");
        assert!(staged.join("HectorLLM.exe").exists(), "une version préparée ailleurs est copiée");
        // Une seconde mise à jour remplace la sauvegarde.
        tree(&staged, "0.3.0");
        replace(&staged, &install).unwrap();
        assert_eq!(std::fs::read_to_string(install.join(PREVIOUS).join("HectorLLM.exe")).unwrap(), "exe 0.2.0");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn a_download_is_moved_and_comes_back_when_the_install_fails() {
        let base = std::env::temp_dir().join(format!("hector-move-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let version = base.join("updates").join("0.2.0");
        let (install, staged) = (base.join("HectorLLM"), version.join("HectorLLM"));
        tree(&install, "0.1.0");
        tree(&staged, "0.2.0");
        // Un fichier du téléchargement impossible à lire : tout revient à sa place.
        std::fs::write(staged.join("zz.txt"), "").unwrap();
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            let locked = std::fs::OpenOptions::new().read(true).share_mode(0).open(staged.join("zz.txt")).unwrap();
            assert!(replace(&staged, &install).unwrap_err().contains("zz.txt"));
            drop(locked);
            assert_eq!(std::fs::read_to_string(install.join("HectorLLM.exe")).unwrap(), "exe 0.1.0");
            assert_eq!(std::fs::read_to_string(install.join("server").join("index.js")).unwrap(), "// 0.1.0");
            assert!(!install.join("zz.txt").exists());
            assert!(complete(&staged), "téléchargement entier");
        }
        replace(&staged, &install).unwrap();
        assert_eq!(std::fs::read_to_string(install.join("HectorLLM.exe")).unwrap(), "exe 0.2.0");
        assert_eq!(std::fs::read_to_string(install.join(PREVIOUS).join("HectorLLM.exe")).unwrap(), "exe 0.1.0");
        assert!(!version.exists(), "téléchargement rangé, rien ne traîne");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn a_plan_is_checked_before_the_application_closes() {
        let base = std::env::temp_dir().join(format!("hector-launch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let (staged, install) = (base.join("staged"), base.join("release").join("HectorLLM"));
        let plan = |staged: Option<&Path>, install: &Path| verify(&Plan { staged: staged.map(Path::to_path_buf), install: install.to_path_buf() });
        assert!(plan(Some(&base), &install).unwrap_err().contains("incomplète"));
        tree(&staged, "0.2.0");
        assert!(plan(None, &install).unwrap_err().contains("incomplète"), "rien à ouvrir");
        // Première installation à côté des sources : dossier neuf, puis entière.
        plan(Some(&staged), &install).unwrap();
        assert!(std::fs::read_dir(&install).unwrap().next().is_none(), "l'essai d'écriture ne laisse rien");
        replace(&staged, &install).unwrap();
        plan(None, &install).unwrap();
        plan(Some(&staged), &install).unwrap();
        // Un dossier qui contient autre chose n'est jamais remplacé.
        let other = base.join("photos");
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(other.join("vacances.jpg"), "").unwrap();
        assert!(plan(Some(&staged), &other).unwrap_err().contains("autre chose"));
        let _ = std::fs::remove_dir_all(&base);
    }
}
