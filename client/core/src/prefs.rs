//! Préférences locales de l'interface (remplacent le `localStorage` de l'ancienne
//! interface) : mode Chat/Code, session active, panneaux repliés, taille de la
//! fenêtre… Un petit fichier JSON dans `%APPDATA%\HectorLLM`, écrit de façon
//! atomique. Les réglages qui comptent pour le serveur restent côté serveur.

use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

pub struct Prefs {
    path: Option<PathBuf>,
    values: Map<String, Value>,
    dirty: bool,
}

impl Prefs {
    /// Fichier des préférences : `HECTOR_CLIENT_PREFS`, sinon `%APPDATA%\HectorLLM\client.json`.
    pub fn default_path() -> Option<PathBuf> {
        if let Some(p) = std::env::var_os("HECTOR_CLIENT_PREFS") {
            return Some(PathBuf::from(p));
        }
        let base = std::env::var_os("APPDATA").map(PathBuf::from).or_else(|| crate::native::home_dir().map(|h| h.join(".config")))?;
        Some(base.join("HectorLLM").join("client.json"))
    }

    pub fn load(path: Option<PathBuf>) -> Self {
        let values = path
            .as_deref()
            .and_then(|p| std::fs::read(p).ok())
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
            .and_then(|v| match v {
                Value::Object(m) => Some(m),
                _ => None,
            })
            .unwrap_or_default();
        Prefs { path, values, dirty: false }
    }

    /// Préférences en mémoire seulement (tests).
    pub fn in_memory() -> Self {
        Prefs { path: None, values: Map::new(), dirty: false }
    }

    /// Fichier des préférences (None : préférences en mémoire). Son dossier reçoit aussi le
    /// profil du navigateur intégré (`browser/`).
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    pub fn get(&self, key: &str) -> Option<&Value> {
        self.values.get(key)
    }

    pub fn str(&self, key: &str) -> Option<&str> {
        self.values.get(key).and_then(Value::as_str)
    }

    pub fn bool(&self, key: &str) -> Option<bool> {
        self.values.get(key).and_then(Value::as_bool)
    }

    pub fn set(&mut self, key: &str, value: impl Into<Value>) {
        let value = value.into();
        if self.values.get(key) != Some(&value) {
            self.values.insert(key.to_owned(), value);
            self.dirty = true;
        }
    }

    pub fn remove(&mut self, key: &str) {
        if self.values.remove(key).is_some() {
            self.dirty = true;
        }
    }

    /// Écrit le fichier s'il a changé (appelé régulièrement par la coquille).
    pub fn flush(&mut self) {
        if !self.dirty {
            return;
        }
        self.dirty = false;
        if let Some(path) = &self.path {
            if let Err(e) = write_atomic(path, &serde_json::to_vec_pretty(&Value::Object(self.values.clone())).unwrap_or_default()) {
                eprintln!("[client] préférences non enregistrées : {e}");
            }
        }
    }
}

fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_through_disk() {
        let dir = std::env::temp_dir().join(format!("hector-prefs-{}", std::process::id()));
        let path = dir.join("client.json");
        let mut p = Prefs::load(Some(path.clone()));
        p.set("hector.mode", "code");
        p.set("collapsed", true);
        p.flush();
        let q = Prefs::load(Some(path));
        assert_eq!(q.str("hector.mode"), Some("code"));
        assert_eq!(q.bool("collapsed"), Some(true));
        let _ = std::fs::remove_dir_all(dir);
    }
}
