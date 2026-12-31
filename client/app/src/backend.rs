//! Serveur local (Node + Express, dossier `server/` du dépôt, inchangé).
//!
//! - Un serveur répond déjà sur le port (développement : `npm run dev:server`) :
//!   le client s'y branche sans rien lancer.
//! - Sinon le client démarre `node server/index.js` sans console, dans un job
//!   Windows qui le termine avec le client, puis attend `/api/health`.
//!
//! Données : le serveur garde son dossier habituel (`~/.hectorllm`, ou
//! `HECTOR_DATA_DIR` s'il est défini dans l'environnement).

use std::collections::VecDeque;
use std::io::{BufRead, BufReader};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use hector_core::Api;
use std::sync::Mutex;

use crate::platform::{self, Job};


const DEFAULT_PORT: u16 = 3001;
const START_TIMEOUT: Duration = Duration::from_secs(30);
const LOG_LINES: usize = 200;

/// Où trouver Node et le serveur.
#[derive(Clone, Debug)]
pub struct Launch {
    pub node: PathBuf,
    pub entry: PathBuf,
}

/// Serveur en cours d'exécution (ou auquel on s'est branché).
pub struct Backend {
    pub api: Api,
    child: Option<Child>,
    _job: Option<Job>,
    log: Arc<Mutex<VecDeque<String>>>,
    /// Vrai si le client a lancé le serveur lui-même.
    pub owned: bool,
}

impl Backend {
    /// Dernières lignes du journal du serveur (diagnostic d'un échec de démarrage).
    pub fn log_tail(&self, n: usize) -> Vec<String> {
        let log = self.log.lock().unwrap_or_else(|e| e.into_inner());
        log.iter().rev().take(n).rev().cloned().collect()
    }

    /// Le processus lancé s'est-il arrêté ?
    pub fn exited(&mut self) -> Option<String> {
        let child = self.child.as_mut()?;
        match child.try_wait() {
            Ok(Some(status)) => Some(format!("Le serveur local s'est arrêté ({status}).")),
            _ => None,
        }
    }

    /// Arrête le serveur lancé par le client.
    pub fn shutdown(&mut self) {
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

impl Drop for Backend {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Démarre (ou rejoint) le serveur. Bloquant : à appeler hors du fil d'interface.
pub fn start() -> Result<Backend, StartError> {
    let port = std::env::var("HECTOR_PORT").ok().and_then(|p| p.parse().ok()).unwrap_or(DEFAULT_PORT);
    let api = Api::local(port);
    if api.health() {
        return Ok(Backend { api, child: None, _job: None, log: Default::default(), owned: false });
    }
    // Port occupé par autre chose : on prend un port libre plutôt que d'échouer.
    let port = if port_in_use(port) { free_port().unwrap_or(port) } else { port };
    let launch = locate().map_err(|m| StartError { message: m, log: Vec::new() })?;
    spawn(&launch, port)
}

/// Échec du démarrage, avec la fin du journal du serveur.
#[derive(Clone, Debug)]
pub struct StartError {
    pub message: String,
    pub log: Vec<String>,
}

fn port_in_use(port: u16) -> bool {
    TcpStream::connect_timeout(&SocketAddr::from((Ipv4Addr::LOCALHOST, port)), Duration::from_millis(300)).is_ok()
}

fn free_port() -> Option<u16> {
    TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).ok()?.local_addr().ok().map(|a| a.port())
}

fn spawn(launch: &Launch, port: u16) -> Result<Backend, StartError> {
    let mut cmd = Command::new(&launch.node);
    // Petit espace pour les objets éphémères : à chaque réponse, Node en réserverait sinon trois
    // fois 16 Mo, puis les garderait (pic divisé par deux, sans ralentir les réponses).
    // `--expose-gc` : le serveur rend la mémoire quand il se repose (utils/idleMemory.js).
    cmd.args(["--max-semi-space-size=4", "--expose-gc"])
        .arg(&launch.entry)
        .current_dir(launch.entry.parent().unwrap_or(Path::new(".")))
        .env("PORT", port.to_string())
        .env("HECTOR_PORT", port.to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // Le serveur se sert de l'application pour décoder l'audio et la vidéo (`media_extract`).
    if let Ok(exe) = std::env::current_exe() {
        cmd.env("HECTOR_CLIENT_EXE", exe);
    }
    platform::hide_console(&mut cmd);
    let job = Job::kill_on_close();
    let mut child = cmd.spawn().map_err(|e| StartError {
        message: format!("Impossible de lancer Node ({}) : {e}", launch.node.display()),
        log: Vec::new(),
    })?;
    if let Some(j) = &job {
        j.assign(&child);
    }
    let log: Arc<Mutex<VecDeque<String>>> = Default::default();
    for pipe in [child.stdout.take().map(|p| Box::new(p) as Box<dyn std::io::Read + Send>), child.stderr.take().map(|p| Box::new(p) as Box<dyn std::io::Read + Send>)]
        .into_iter()
        .flatten()
    {
        let log = log.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(pipe).lines().map_while(Result::ok) {
                eprintln!("[server] {line}");
                let mut l = log.lock().unwrap_or_else(|e| e.into_inner());
                if l.len() >= LOG_LINES {
                    l.pop_front();
                }
                l.push_back(line);
            }
        });
    }
    let mut backend = Backend { api: Api::local(port), child: Some(child), _job: job, log, owned: true };
    let deadline = Instant::now() + START_TIMEOUT;
    while Instant::now() < deadline {
        if backend.api.health() {
            return Ok(backend);
        }
        if let Some(msg) = backend.exited() {
            std::thread::sleep(Duration::from_millis(150));
            return Err(StartError { message: msg, log: backend.log_tail(30) });
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    let log = backend.log_tail(30);
    backend.shutdown();
    Err(StartError { message: "Le serveur local n'a pas démarré dans le délai imparti.".into(), log })
}

/// Trouve Node et `server/index.js`.
///
/// - `HECTOR_NODE`, `HECTOR_SERVER_DIR` : chemins imposés ;
/// - version installée : `node.exe` (ou `node\node.exe`) et `server\` à côté de l'exécutable ;
/// - développement : le dossier `server` du dépôt, en remontant depuis l'exécutable.
pub fn locate() -> Result<Launch, String> {
    let exe_dir = std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf));
    let entry = find_entry(exe_dir.as_deref()).ok_or_else(|| {
        "Serveur introuvable : le dossier « server » d'HectorLLM n'est ni à côté de l'application ni dans le dépôt. Définissez HECTOR_SERVER_DIR.".to_owned()
    })?;
    let node = find_node(exe_dir.as_deref()).ok_or_else(|| {
        "Node.js introuvable. Installez Node.js (version 22 ou plus) ou définissez HECTOR_NODE.".to_owned()
    })?;
    Ok(Launch { node, entry })
}

fn find_entry(exe_dir: Option<&Path>) -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("HECTOR_SERVER_DIR") {
        let p = PathBuf::from(dir).join("index.js");
        return p.is_file().then_some(p);
    }
    let mut candidates = Vec::new();
    if let Some(mut d) = exe_dir.map(Path::to_path_buf) {
        for _ in 0..6 {
            candidates.push(d.join("server").join("index.js"));
            if !d.pop() {
                break;
            }
        }
    }
    // Compilé depuis le dépôt : client/app → ../../server.
    // Copie compilée depuis les sources seulement : un paquet distribué a son dossier `server`
    // et ne doit pas porter le chemin de la machine qui l'a construit (scripts/package.ps1).
    if option_env!("HECTOR_PACKAGE").is_none() {
        candidates.push(Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..").join("server").join("index.js"));
    }
    candidates.into_iter().find(|p| p.is_file() && p.with_file_name("app.js").is_file()).map(|p| p.canonicalize().map(strip_verbatim).unwrap_or(p))
}

fn find_node(exe_dir: Option<&Path>) -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("HECTOR_NODE") {
        let p = PathBuf::from(p);
        return p.is_file().then_some(p);
    }
    let exe = if cfg!(windows) { "node.exe" } else { "node" };
    if let Some(d) = exe_dir {
        for p in [d.join(exe), d.join("node").join(exe)] {
            if p.is_file() {
                return Some(p);
            }
        }
    }
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).map(|d| d.join(exe)).find(|p| p.is_file())
}

/// `\\?\C:\…` → `C:\…` (Node gère mal certains chemins verbatim).
fn strip_verbatim(p: PathBuf) -> PathBuf {
    let s = p.to_string_lossy();
    match s.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC\\") => PathBuf::from(rest),
        _ => p,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_repository_server_in_development() {
        let entry = find_entry(None).expect("server/index.js du dépôt");
        assert!(entry.ends_with(Path::new("server").join("index.js")));
        assert!(!entry.to_string_lossy().starts_with(r"\\?\"));
    }
}
