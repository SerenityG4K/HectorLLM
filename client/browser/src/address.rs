//! Adresses du panneau : saisie de la barre d'adresse → adresse chargée, adresse
//! affichée, titre d'un onglet, identifiants d'onglets (contrat §1.4 et §3.2). Fonctions
//! pures, testées comme telles.

use std::hash::{BuildHasher, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};

/// Page d'un onglet vierge.
pub const BLANK: &str = "about:blank";

/// Moteur de recherche des saisies qui ne sont pas des adresses.
const SEARCH: &str = "https://duckduckgo.com/?q=";

/// Schémas chargés tels quels (avec `//` ou non).
const KEEP: &[&str] = &["http:", "https:", "file:", "about:", "data:", "view-source:", "mailto:", "blob:"];

/// L'adresse est-elle celle d'un onglet vierge ?
pub fn is_blank(url: &str) -> bool {
    let u = url.trim();
    u.is_empty() || u.eq_ignore_ascii_case(BLANK) || (u.starts_with("data:") && u.contains(BLANK_TITLE_MARK))
}

/// Marque de la page `data:` de repli d'un onglet vierge (voir [`blank_data_page`]).
const BLANK_TITLE_MARK: &str = "hector-blank";

/// Page `data:` minimale d'un onglet vierge, si `about:blank` n'exécute pas le script
/// d'initialisation (contrat §1.4) : affichée comme « Nouvel onglet », adresse vide.
pub fn blank_data_page() -> String {
    format!("data:text/html;charset=utf-8,<!doctype html><title>Nouvel onglet</title><meta name=\"{BLANK_TITLE_MARK}\">")
}

/// Adresse à charger pour une saisie de la barre d'adresse (None si elle est vide).
///
/// - schéma connu (`https://…`, `about:`, `data:`, `file:`…) : tel quel ;
/// - chemin Windows (`C:\…`) : `file:///C:/…` ;
/// - texte avec des espaces, ou un seul mot sans point (« egui ») : recherche DuckDuckGo ;
/// - réseau local (localhost, 127.0.0.0/8, [::1], 10/8, 172.16/12, 192.168/16, `*.localhost`,
///   `*.test`, `*.local`) : `http://` ;
/// - sinon `https://`.
pub fn normalize_input(text: &str) -> Option<String> {
    let t = text.trim();
    if t.is_empty() {
        return None;
    }
    if t.chars().any(char::is_whitespace) {
        return Some(search_url(t));
    }
    let lower = t.to_ascii_lowercase();
    if KEEP.iter().any(|s| lower.starts_with(s)) {
        return Some(t.to_owned());
    }
    // Chemin Windows absolu : avant les schémas (« C: » ressemble à un schéma).
    let b = t.as_bytes();
    if b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/') {
        return Some(format!("file:///{}", t.replace('\\', "/")));
    }
    if let Some(i) = lower.find("://") {
        let scheme = &lower[..i];
        if !scheme.is_empty() && scheme.chars().all(|c| c.is_ascii_alphanumeric() || "+.-".contains(c)) {
            return Some(t.to_owned());
        }
    }
    let host = host_of(&lower);
    if is_local_host(host) {
        return Some(format!("http://{t}"));
    }
    // Un mot seul (sans point ni port) : une recherche plutôt qu'un site « https://mot ».
    if !host.contains('.') && !host.starts_with('[') && !has_port(&lower) {
        return Some(search_url(t));
    }
    Some(format!("https://{t}"))
}

/// L'adresse sans schéma donne-t-elle un port (`monsite:8080/x`) ?
fn has_port(s: &str) -> bool {
    let end = s.find(['/', '?', '#']).unwrap_or(s.len());
    let hostport = &s[..end];
    let hostport = hostport.rsplit('@').next().unwrap_or(hostport);
    let after = match hostport.find(']') {
        Some(i) => &hostport[i + 1..],
        None => hostport,
    };
    after.contains(':')
}

/// Hôte d'une adresse sans schéma (`localhost:3000/x` → `localhost`, `[::1]:8080` → `[::1]`).
fn host_of(s: &str) -> &str {
    let end = s.find(['/', '?', '#']).unwrap_or(s.len());
    let hostport = &s[..end];
    let hostport = hostport.rsplit('@').next().unwrap_or(hostport);
    if hostport.starts_with('[') {
        return hostport.find(']').map(|i| &hostport[..=i]).unwrap_or(hostport);
    }
    hostport.split(':').next().unwrap_or(hostport)
}

/// Hôte du réseau local (serveurs de développement) : chargé en `http://`.
pub fn is_local_host(host: &str) -> bool {
    let h = host.trim_end_matches('.').to_ascii_lowercase();
    if h == "localhost" || h == "[::1]" || h == "::1" || h == "0.0.0.0" {
        return true;
    }
    if [".localhost", ".test", ".local"].iter().any(|s| h.ends_with(s)) {
        return true;
    }
    let parts: Vec<u8> = h.split('.').filter_map(|p| p.parse::<u8>().ok()).collect();
    if parts.len() == 4 && h.split('.').count() == 4 {
        return match parts[..] {
            [127, ..] | [10, ..] | [192, 168, ..] => true,
            [172, b, ..] => (16..=31).contains(&b),
            _ => false,
        };
    }
    false
}

/// Adresse de recherche DuckDuckGo (encodage de formulaire).
pub fn search_url(query: &str) -> String {
    let mut out = String::from(SEARCH);
    for b in query.trim().bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Adresse montrée dans la barre (vide pour un onglet vierge).
pub fn display_url(url: &str) -> String {
    if is_blank(url) { String::new() } else { url.to_owned() }
}

/// Domaine d'une adresse http(s) (`https://www.ex.org/a` → `www.ex.org`), sinon "".
pub fn domain_of(url: &str) -> String {
    let lower = url.trim();
    let rest = lower.strip_prefix("https://").or_else(|| lower.strip_prefix("http://"));
    match rest {
        Some(r) => host_of(r).to_owned(),
        None => String::new(),
    }
}

/// Titre d'un onglet : titre de la page, sinon son domaine ou son adresse.
pub fn tab_title(title: &str, url: &str) -> String {
    let t = title.trim();
    if !t.is_empty() && !is_blank(url) {
        return t.to_owned();
    }
    if is_blank(url) {
        return "Nouvel onglet".into();
    }
    let d = domain_of(url);
    if !d.is_empty() {
        return d;
    }
    if !t.is_empty() { t.to_owned() } else { url.to_owned() }
}

/// Adresse ouvrable dans le navigateur de l'utilisateur (http, https).
pub fn is_web(url: &str) -> bool {
    let l = url.trim().to_ascii_lowercase();
    l.starts_with("http://") || l.starts_with("https://")
}

/// Identifiant d'onglet valide (contrat §1.4 : `t` + 5 à 11 caractères `[a-z0-9]`).
pub fn valid_tab_id(id: &str) -> bool {
    let rest = match id.strip_prefix('t') {
        Some(r) => r,
        None => return false,
    };
    (5..=11).contains(&rest.len()) && rest.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
}

/// Nouvel identifiant d'onglet : `t` + 8 caractères `[a-z0-9]` aléatoires.
pub fn new_tab_id() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    const DIGITS: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u64(COUNTER.fetch_add(1, Ordering::Relaxed));
    h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0));
    let mut n = h.finish();
    let mut id = String::from("t");
    for _ in 0..8 {
        id.push(DIGITS[(n % 36) as usize] as char);
        n /= 36;
    }
    id
}

/// Script d'initialisation de chaque vue (contrat §1.4) : marque le document de premier
/// niveau avec l'identifiant de l'onglet. Rejoué après chaque chargement (sans effet si le
/// marqueur existe déjà) pour les documents où WebView2 ne l'aurait pas exécuté.
pub fn marker_script(tab_id: &str) -> String {
    format!(
        "(function(){{try{{if(window===window.top&&!Object.prototype.hasOwnProperty.call(window,'__hectorTab')){{Object.defineProperty(window,'__hectorTab',{{value:'{tab_id}'}})}}}}catch(e){{}}}})();"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_without_scheme() {
        assert_eq!(normalize_input("example.com").as_deref(), Some("https://example.com"));
        assert_eq!(normalize_input("  docs.rs/egui ").as_deref(), Some("https://docs.rs/egui"));
        assert_eq!(normalize_input("localhost:5173").as_deref(), Some("http://localhost:5173"));
        assert_eq!(normalize_input("localhost").as_deref(), Some("http://localhost"));
        assert_eq!(normalize_input("127.0.0.1:3000/app").as_deref(), Some("http://127.0.0.1:3000/app"));
        assert_eq!(normalize_input("192.168.1.20:8080").as_deref(), Some("http://192.168.1.20:8080"));
        assert_eq!(normalize_input("site.localhost").as_deref(), Some("http://site.localhost"));
        assert_eq!(normalize_input("[::1]:8000").as_deref(), Some("http://[::1]:8000"));
        assert_eq!(normalize_input("8.8.8.8").as_deref(), Some("https://8.8.8.8"));
        assert_eq!(normalize_input("172.40.0.1").as_deref(), Some("https://172.40.0.1"));
        assert_eq!(normalize_input(""), None);
        assert_eq!(normalize_input("   "), None);
    }

    #[test]
    fn schemes_are_kept() {
        for u in ["https://ex.org/a?b=1", "http://localhost:3000", "about:blank", "data:text/html,<b>x", "file:///C:/p/index.html", "ftp://ex.org"] {
            assert_eq!(normalize_input(u).as_deref(), Some(u), "{u}");
        }
        assert_eq!(normalize_input(r"C:\Projets\site\index.html").as_deref(), Some("file:///C:/Projets/site/index.html"));
    }

    #[test]
    fn text_becomes_a_search() {
        assert_eq!(normalize_input("egui scroll area").as_deref(), Some("https://duckduckgo.com/?q=egui+scroll+area"));
        assert_eq!(normalize_input("rust").as_deref(), Some("https://duckduckgo.com/?q=rust"));
        assert_eq!(normalize_input("monnas:8080").as_deref(), Some("https://monnas:8080"));
        assert_eq!(normalize_input("é@x").as_deref(), Some("https://duckduckgo.com/?q=%C3%A9%40x"));
        assert_eq!(normalize_input("prix café ?").as_deref(), Some("https://duckduckgo.com/?q=prix+caf%C3%A9+%3F"));
    }

    #[test]
    fn display_and_titles() {
        assert_eq!(display_url("about:blank"), "");
        assert_eq!(display_url(&blank_data_page()), "");
        assert!(is_blank(&blank_data_page()));
        assert_eq!(display_url("https://ex.org/"), "https://ex.org/");
        assert_eq!(tab_title("", "about:blank"), "Nouvel onglet");
        assert_eq!(tab_title("Accueil", "https://ex.org/"), "Accueil");
        assert_eq!(tab_title("", "https://www.ex.org/a/b"), "www.ex.org");
        assert_eq!(domain_of("http://localhost:5173/x"), "localhost");
        assert_eq!(domain_of("file:///C:/x"), "");
        assert!(is_web("HTTPS://ex.org") && !is_web("file:///x"));
    }

    #[test]
    fn tab_ids_follow_the_contract() {
        for _ in 0..50 {
            let id = new_tab_id();
            assert!(valid_tab_id(&id), "{id}");
        }
        assert_ne!(new_tab_id(), new_tab_id());
        assert!(valid_tab_id("t1a2b3") && valid_tab_id("tabcdefghijk"));
        assert!(!valid_tab_id("t1234") && !valid_tab_id("T12345") && !valid_tab_id("t12345678901x") && !valid_tab_id("tABCDE") && !valid_tab_id("x12345"));
    }

    #[test]
    fn marker_script_names_the_tab() {
        let s = marker_script("t1a2b3c4");
        assert!(s.contains("'__hectorTab'") && s.contains("value:'t1a2b3c4'") && s.contains("window===window.top"));
    }
}
