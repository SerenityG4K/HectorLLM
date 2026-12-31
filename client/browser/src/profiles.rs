//! Profils WebView2 par session Code (essais Qwen4, n° 24 ; contrat §3.1) : chaque session a
//! son profil nommé (cookies, stockage, connexions à part), dans le même environnement
//! WebView2 que les autres (un seul processus navigateur, un seul port CDP).
//!
//! Un profil nommé `<nom>` vit dans `<dossier du navigateur>/EBWebView/WV2Profile_<nom>`
//! (emplacement choisi par WebView2, constaté avec WebView2 159). Session supprimée : ses
//! données de navigation sont effacées tout de suite (par une de ses vues), et son dossier est
//! noté dans `profils-a-effacer.txt`. Il est supprimé au prochain démarrage du navigateur, avant
//! la première vue : un profil chargé par le processus navigateur garde ses fichiers ouverts.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// Préfixe des profils de session (les autres dossiers d'`EBWebView` ne sont jamais touchés).
pub const PREFIX: &str = "hc-";
/// Préfixe que WebView2 donne au dossier d'un profil nommé.
const DIR_PREFIX: &str = "WV2Profile_";
/// Liste des profils à effacer au prochain démarrage.
const PENDING_FILE: &str = "profils-a-effacer.txt";
/// Identité de la base dont les sessions ont créé ces profils.
const BASE_FILE: &str = "base-des-sessions.txt";
/// Longueur maximale d'un nom de profil WebView2.
const MAX_NAME: usize = 64;

/// Nom du profil WebView2 d'une session : `hc-` puis l'identifiant (caractères permis par
/// WebView2 : lettres, chiffres, `.`, `_`, `-` ; les autres deviennent `_`), 64 caractères au plus.
pub fn profile_name(session: &str) -> String {
    let mut name = String::from(PREFIX);
    for c in session.chars() {
        if name.len() >= MAX_NAME {
            break;
        }
        name.push(if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') { c } else { '_' });
    }
    // Pas de point final (règle de WebView2).
    while name.ends_with('.') {
        name.pop();
    }
    name
}

/// Dossier d'un profil nommé.
pub fn profile_dir(data_dir: &Path, name: &str) -> PathBuf {
    data_dir.join("EBWebView").join(format!("{DIR_PREFIX}{name}"))
}

/// Nom acceptable pour un dossier à effacer : un profil de session, rien d'autre.
fn is_session_profile(name: &str) -> bool {
    name.len() > PREFIX.len() && name.starts_with(PREFIX) && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

fn pending_path(data_dir: &Path) -> PathBuf {
    data_dir.join(PENDING_FILE)
}

/// Profils notés pour effacement.
pub fn pending(data_dir: &Path) -> Vec<String> {
    let text = std::fs::read_to_string(pending_path(data_dir)).unwrap_or_default();
    let mut seen = HashSet::new();
    text.lines().map(str::trim).filter(|n| is_session_profile(n) && seen.insert(n.to_string())).map(str::to_owned).collect()
}

fn write_pending(data_dir: &Path, names: &[String]) {
    let path = pending_path(data_dir);
    if names.is_empty() {
        let _ = std::fs::remove_file(path);
        return;
    }
    let _ = std::fs::create_dir_all(data_dir);
    let _ = std::fs::write(path, names.join("\n") + "\n");
}

/// Note un profil pour effacement (sans doublon).
pub fn schedule(data_dir: &Path, name: &str) {
    if !is_session_profile(name) {
        return;
    }
    let mut names = pending(data_dir);
    if !names.iter().any(|n| n == name) {
        names.push(name.to_owned());
        write_pending(data_dir, &names);
    }
}

/// Efface les profils notés ; ceux qui résistent (fichiers ouverts) restent notés. Renvoie
/// les noms effacés.
pub fn purge(data_dir: &Path) -> Vec<String> {
    let mut done = Vec::new();
    let mut left = Vec::new();
    for name in pending(data_dir) {
        let dir = profile_dir(data_dir, &name);
        match std::fs::remove_dir_all(&dir) {
            Ok(()) => done.push(name),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => done.push(name),
            Err(_) => left.push(name),
        }
    }
    write_pending(data_dir, &left);
    done
}

/// Ces profils viennent-ils de la base `base` ? Une session absente d'une autre base (essai,
/// dossier de données changé, base remise à neuf) n'est pas supprimée pour autant : ses cookies
/// et ses connexions restent. Sans identité notée : on note celle-ci, sans rien effacer.
pub fn belongs_to(data_dir: &Path, base: &str) -> bool {
    let path = data_dir.join(BASE_FILE);
    match std::fs::read_to_string(&path) {
        Ok(known) => known.trim() == base,
        Err(e) => {
            if e.kind() == std::io::ErrorKind::NotFound {
                let _ = std::fs::create_dir_all(data_dir);
                let _ = std::fs::write(path, base);
            }
            false
        }
    }
}

/// Profils de session présents sur le disque dont la session n'existe plus.
pub fn stale(data_dir: &Path, live_sessions: &[String]) -> Vec<String> {
    let live: HashSet<String> = live_sessions.iter().map(|s| profile_name(s)).collect();
    let Ok(entries) = std::fs::read_dir(data_dir.join("EBWebView")) else { return Vec::new() };
    let mut out: Vec<String> = entries
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|e| e.file_name().to_str().and_then(|d| d.strip_prefix(DIR_PREFIX)).map(str::to_owned))
        .filter(|n| is_session_profile(n) && !live.contains(n))
        .collect();
    out.sort();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("hector-profiles-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn another_database_never_erases_the_profiles() {
        let dir = temp("base");
        assert!(!belongs_to(&dir, "11"), "première rencontre : notée, rien d'effacé");
        assert!(belongs_to(&dir, "11"));
        assert!(!belongs_to(&dir, "22"), "autre base : ses sessions ne sont pas celles-ci");
        assert!(belongs_to(&dir, "11"), "l'identité notée ne change pas");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn profile_names_follow_webview2_rules() {
        assert_eq!(profile_name("3f2a9c1e-0b7d-4e11-9a5c-2b8d7f6e1a00"), "hc-3f2a9c1e-0b7d-4e11-9a5c-2b8d7f6e1a00");
        assert_eq!(profile_name("a b/c:é"), "hc-a_b_c__");
        assert_eq!(profile_name("fin."), "hc-fin");
        let long = profile_name(&"x".repeat(200));
        assert_eq!(long.len(), 64);
        assert!(long.starts_with(PREFIX));
    }

    #[test]
    fn pending_profiles_are_purged_and_only_session_profiles_are_touched() {
        let dir = temp("purge");
        let a = profile_dir(&dir, "hc-a");
        assert!(a.ends_with("EBWebView/WV2Profile_hc-a"));
        let other = dir.join("EBWebView").join("Default");
        std::fs::create_dir_all(a.join("Network")).unwrap();
        std::fs::write(a.join("Network").join("Cookies"), b"x").unwrap();
        std::fs::create_dir_all(&other).unwrap();
        schedule(&dir, "hc-a");
        schedule(&dir, "hc-a");
        schedule(&dir, "Default");
        schedule(&dir, "hc-absent");
        assert_eq!(pending(&dir), vec!["hc-a".to_owned(), "hc-absent".to_owned()]);
        assert_eq!(purge(&dir), vec!["hc-a".to_owned(), "hc-absent".to_owned()]);
        assert!(!a.exists());
        assert!(other.exists(), "le profil par défaut n'est jamais effacé");
        assert!(pending(&dir).is_empty());
        assert!(!dir.join(PENDING_FILE).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stale_profiles_are_those_of_deleted_sessions() {
        let dir = temp("stale");
        for n in ["hc-s1", "hc-s2", "hc-"] {
            std::fs::create_dir_all(profile_dir(&dir, n)).unwrap();
        }
        // Profil par défaut, et un dossier au nom de profil sans le préfixe de WebView2 : ignorés.
        std::fs::create_dir_all(dir.join("EBWebView").join("Default")).unwrap();
        std::fs::create_dir_all(dir.join("EBWebView").join("hc-s3")).unwrap();
        assert_eq!(stale(&dir, &["s1".to_owned()]), vec!["hc-s2".to_owned()]);
        assert_eq!(stale(&dir, &["s1".to_owned(), "s2".to_owned()]), Vec::<String>::new());
        assert_eq!(stale(&temp("vide"), &[]), Vec::<String>::new());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
