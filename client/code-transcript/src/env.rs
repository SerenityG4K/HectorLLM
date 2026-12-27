//! Contexte du rendu d'une image de la transcription : racine de la session, agent,
//! shells en arrière-plan, horloges, et actions demandées par l'utilisateur
//! (remontées à l'espace de travail).

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::Arc;

use base64::Engine as _;
use hector_code_model::format::{PathAction, parse_path_ref, path_action, rel_path, resolve_path};
use hector_code_model::{Agent, BackgroundTask, ShellInfo};
use hector_core::markdown::MdResponse;

use crate::TranscriptAction;
use crate::rich::{Hit, PathLink, Seg};

/// Images jointes décodées (data URL → octets), réutilisées d'une image à l'autre.
#[derive(Default)]
pub(crate) struct ImageCache {
    map: HashMap<u64, Option<Arc<[u8]>>>,
}

impl ImageCache {
    /// Octets d'une image `data:image/…;base64,…` (None si illisible) et sa clé.
    pub fn get(&mut self, data_url: &str) -> (u64, Option<Arc<[u8]>>) {
        let mut h = DefaultHasher::new();
        data_url.hash(&mut h);
        let key = h.finish();
        if self.map.len() > 256 {
            self.map.clear();
        }
        let bytes = self
            .map
            .entry(key)
            .or_insert_with(|| {
                let (head, data) = data_url.split_once(',')?;
                if !head.starts_with("data:image/") || !head.ends_with(";base64") {
                    return None;
                }
                base64::engine::general_purpose::STANDARD.decode(data.trim()).ok().filter(|b| !hector_core::media::too_big(b)).map(Arc::from)
            })
            .clone();
        (key, bytes)
    }
}

/// Chronomètres du raisonnement (`ReasoningLabel`) : début et fin, en temps d'interface.
#[derive(Default)]
pub(crate) struct Clocks {
    map: HashMap<String, (f64, Option<f64>)>,
}

impl Clocks {
    /// Durée écoulée (None : réflexion jamais vue en direct, message rechargé).
    pub fn track(&mut self, key: &str, thinking: bool, now: f64) -> Option<f64> {
        if thinking {
            let entry = self.map.entry(key.to_owned()).or_insert((now, None));
            if entry.1.is_some() {
                *entry = (now, None);
            }
            Some(now - entry.0)
        } else {
            let entry = self.map.get_mut(key)?;
            let end = *entry.1.get_or_insert(now);
            Some(end - entry.0)
        }
    }
}

pub(crate) struct Env<'a> {
    pub root: &'a str,
    pub agent: &'a Agent,
    pub shells: &'a [ShellInfo],
    /// Tâches en arrière-plan (commandes, agents, moniteurs, workflows) : bouton « Arrêter ».
    pub tasks: &'a [BackgroundTask],
    /// Horloge murale (ms) pour les durées des appels.
    pub now_ms: i64,
    /// Temps de l'interface (s) pour les animations.
    pub time: f64,
    pub actions: Vec<TranscriptAction>,
    /// Une animation est visible : redessiner bientôt.
    pub animate: bool,
    /// Un chronomètre est visible : redessiner dans la seconde.
    pub tick: bool,
    pub images: &'a mut ImageCache,
    pub clocks: &'a mut Clocks,
    /// Petite vue en lecture (`transcript_mini`) : étroite, sans action ni chemin cliquable.
    pub compact: bool,
}

impl Env<'_> {
    /// Taille maximale d'une capture dans le fil ; petite dans la petite vue, où le texte
    /// compte plus (l'écran lui-même est déjà sous les yeux).
    pub fn shot_size(&self, available: f32) -> egui::Vec2 {
        let (w, h) = if self.compact { (150.0, 84.0) } else { (360.0, 240.0) };
        egui::vec2(available.min(w), h)
    }

    /// Lien vers un chemin (relatif à la racine ou absolu), None s'il n'est pas cliquable.
    pub fn link(&self, path: &str, label: Option<&str>, line: Option<u32>) -> Option<PathLink> {
        if self.compact {
            return None;
        }
        let abs = resolve_path(path, self.root);
        let action = path_action(&abs, true, true)?;
        let text = label.filter(|l| !l.is_empty()).map(str::to_owned).unwrap_or_else(|| rel_path(&abs, self.root));
        Some(PathLink { text, abs, action, line })
    }

    /// Segment d'un chemin : lien si possible, sinon texte (`PathLink`).
    pub fn path_seg(&self, path: &str, label: Option<&str>) -> Seg {
        match self.link(path, label, None) {
            Some(l) => Seg::Path(l),
            None => {
                let abs = resolve_path(path, self.root);
                let shown = label.filter(|l| !l.is_empty()).map(str::to_owned).unwrap_or_else(|| rel_path(if abs.is_empty() { path } else { &abs }, self.root));
                Seg::Text(shown)
            }
        }
    }

    /// Ouvre ou montre le chemin cliqué.
    pub fn emit(&mut self, link: PathLink) {
        self.actions.push(match link.action {
            PathAction::Open => TranscriptAction::OpenPath { path: link.abs, line: link.line },
            PathAction::Reveal => TranscriptAction::RevealPath { path: link.abs },
        });
    }

    /// Lien cliqué dans un texte enrichi : chemin (ouvrir, montrer) ou adresse du
    /// navigateur intégré.
    pub fn hit(&mut self, hit: Hit) {
        match hit {
            Hit::Path(link) => self.emit(link),
            Hit::Browse(url) => self.open_url(url),
        }
    }

    /// Ouvre une adresse http(s) dans un nouvel onglet du panneau du navigateur.
    pub fn open_url(&mut self, url: impl Into<String>) {
        let url = url.into();
        let lower = url.to_ascii_lowercase();
        if lower.starts_with("http://") || lower.starts_with("https://") {
            self.actions.push(TranscriptAction::OpenUrl { url });
        }
    }

    /// Référence de fichier écrite en `code` dans du Markdown : lien si plausible.
    pub fn code_ref(&self, code: &str) -> Option<PathLink> {
        let r = parse_path_ref(code)?;
        self.link(&r.path, Some(code), r.line)
    }

    /// Infobulle d'un `code` en ligne cliquable.
    pub fn code_tip(&self, code: &str) -> Option<String> {
        self.code_ref(code).map(|l| l.tip())
    }

    /// Clics remontés par le rendu Markdown (liens relatifs, références en `code`).
    pub fn markdown(&mut self, resp: MdResponse) {
        if let Some(code) = resp.clicked_code {
            if let Some(link) = self.code_ref(&code) {
                self.emit(link);
            }
        }
        if let Some(href) = resp.clicked_link {
            if let Some(link) = href_link(&href, self) {
                self.emit(link);
            }
        }
    }
}

/// Lien Markdown non web (`[x](src/app.js:12)`, `C:\…`) : chemin à ouvrir ou montrer.
fn href_link(raw: &str, env: &Env<'_>) -> Option<PathLink> {
    let raw = raw.trim();
    if raw.is_empty() || raw.starts_with('#') {
        return None;
    }
    let decoded = percent_decode(raw)?;
    let r = parse_path_ref(&decoded)?;
    env.link(&r.path, None, r.line)
}

/// `decodeURIComponent` (None si la séquence est invalide).
pub(crate) fn percent_decode(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = s.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// Contexte minimal pour les tests unitaires.
#[cfg(test)]
pub(crate) fn test_env() -> Env<'static> {
    Env {
        root: r"C:\p",
        agent: &hector_code_model::HECTOR_AGENT,
        shells: &[],
        tasks: &[],
        now_ms: 0,
        time: 0.0,
        actions: Vec::new(),
        animate: false,
        tick: false,
        images: Box::leak(Box::default()),
        clocks: Box::leak(Box::default()),
        compact: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percent_decoding_like_decode_uri_component() {
        assert_eq!(percent_decode("src/r%C3%A9sum%C3%A9.md").as_deref(), Some("src/résumé.md"));
        assert_eq!(percent_decode("a%2"), None);
        assert_eq!(percent_decode("plain"), Some("plain".into()));
    }

    #[test]
    fn reasoning_clock_runs_then_freezes() {
        let mut c = Clocks::default();
        assert_eq!(c.track("m", false, 1.0), None);
        assert_eq!(c.track("m", true, 10.0), Some(0.0));
        assert_eq!(c.track("m", true, 12.5), Some(2.5));
        assert_eq!(c.track("m", false, 16.0), Some(6.0));
        assert_eq!(c.track("m", false, 30.0), Some(6.0));
    }

    #[test]
    fn data_url_images_decode_once() {
        let mut cache = ImageCache::default();
        let (k1, b1) = cache.get("data:image/png;base64,AAEC");
        assert_eq!(b1.as_deref(), Some(&[0u8, 1, 2][..]));
        let (k2, _) = cache.get("data:image/png;base64,AAEC");
        assert_eq!(k1, k2);
        assert!(cache.get("data:text/plain;base64,AAEC").1.is_none());
    }
}
