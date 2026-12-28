//! Fonctions PURES de mise en forme de la transcription Hector Code (portage de
//! `format.js`) : chemins, pluriels, durées, analyse des sorties d'outils (texte
//! destiné au modèle) quand `display` est absent, lignes de diff.
//!
//! Écart assumé : les longueurs JavaScript comptent des unités UTF-16 ; ici on compte
//! des caractères Unicode (`truncate`, `limit_lines`…), et les positions rendues
//! (surlignage intra-ligne) sont des positions d'OCTETS dans la chaîne Rust.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value};

use crate::json::{char_len, js_number, js_string, last_chars, take_chars};
use crate::types::{Block, Message, PermissionMode, Role, ToolBlock, ToolStatus};

macro_rules! re {
    ($name:ident, $pat:expr) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| Regex::new($pat).expect(concat!("expression régulière ", stringify!($name))));
    };
}

// ---------------------------------------------------------------------------
// Raisonnement

re!(OPEN_TAG, r"(?i)<think(?:ing)?>");
re!(CLOSE_TAG, r"(?i)</think(?:ing)?>");
// Début de balise coupé par le streaming (« <thi », « </thin ») en fin de texte.
re!(PARTIAL_OPEN, r"(?i)<(?:t(?:h(?:i(?:n(?:k(?:i(?:n(?:g)?)?)?)?)?)?)?)?$");
re!(PARTIAL_CLOSE, r"(?i)<(?:/(?:t(?:h(?:i(?:n(?:k(?:i(?:n(?:g)?)?)?)?)?)?)?)?)?$");
re!(FENCE_LINE, r"^ {0,3}(?:```|~~~)");

/// Position dans du code Markdown : bloc délimité ouvert, ligne de délimiteur, ou
/// nombre impair d'accents graves sur la ligne (`<think>` cité dans une réponse).
fn in_markdown_code(before: &str) -> bool {
    let lines: Vec<&str> = before.split('\n').collect();
    let mut fence = false;
    for l in &lines[..lines.len() - 1] {
        if FENCE_LINE.is_match(l) {
            fence = !fence;
        }
    }
    let last = lines[lines.len() - 1];
    fence || FENCE_LINE.is_match(last) || last.matches('`').count() % 2 == 1
}

fn next_tag(re: &Regex, text: &str, from: usize) -> Option<(usize, usize)> {
    re.find_at(text, from).map(|m| (m.start(), m.end()))
}

/// Raisonnement séparé de la réponse.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Reasoning {
    /// Raisonnement (parties jointes par une ligne vide).
    pub reasoning: String,
    /// Réponse finale.
    pub answer: String,
    /// Balise ouvrante non fermée : le modèle réfléchit encore.
    pub thinking: bool,
}

/// Sépare le raisonnement (`<think>`/`<thinking>`) de la réponse finale. Même règle
/// que le serveur pour une balise fermante orpheline en tête (gabarits qui ouvrent
/// `<think>` dans le prompt, ex. Qwen3) : ce qui la précède est du raisonnement. Une
/// balise ouvrante citée dans du code n'ouvre rien ; `streaming` masque une balise
/// coupée en fin de texte.
pub fn split_reasoning(content: &str, streaming: bool) -> Reasoning {
    let s = content;
    let mut parts: Vec<String> = Vec::new();
    let mut answer = String::new();
    let mut thinking = false;
    let mut pos = 0;
    if let Some((start, end)) = next_tag(&CLOSE_TAG, s, 0) {
        if (start == 0 || s.as_bytes()[start - 1] != b'`') && next_tag(&OPEN_TAG, &s[..start], 0).is_none() {
            parts.push(s[..start].to_owned());
            pos = end;
        }
    }
    while pos < s.len() {
        let mut open = next_tag(&OPEN_TAG, s, pos);
        while let Some((o_start, o_end)) = open {
            let mut before = answer.clone();
            before.push_str(&s[pos..o_start]);
            if !in_markdown_code(&before) {
                break;
            }
            open = next_tag(&OPEN_TAG, s, o_end);
        }
        let Some((o_start, o_end)) = open else {
            answer.push_str(&s[pos..]);
            break;
        };
        answer.push_str(&s[pos..o_start]);
        match next_tag(&CLOSE_TAG, s, o_end) {
            None => {
                parts.push(s[o_end..].to_owned());
                thinking = true;
                break;
            }
            Some((c_start, c_end)) => {
                parts.push(s[o_end..c_start].to_owned());
                pos = c_end;
            }
        }
    }
    if streaming {
        if thinking {
            if let Some(last) = parts.last_mut() {
                *last = PARTIAL_CLOSE.replace(last, "").into_owned();
            }
        } else {
            answer = PARTIAL_OPEN.replace(&answer, "").into_owned();
        }
    }
    Reasoning {
        reasoning: parts.iter().map(|p| p.trim()).filter(|p| !p.is_empty()).collect::<Vec<_>>().join("\n\n"),
        answer: answer.trim_start().to_owned(),
        thinking,
    }
}

// ---------------------------------------------------------------------------
// Texte

/// Entier à la française (« 12 345 », espaces fines insécables).
pub fn fmt_int(n: i64) -> String {
    hector_core::util::format_int(n)
}

/// `x.toFixed(1)` à la française (« 3,2 »), arrondi comme JavaScript.
fn fixed1(x: f64) -> String {
    format!("{:.1}", (x * 10.0).round() / 10.0).replace('.', ",")
}

/// Taille en octets → « 850 o », « 12 Ko », « 3,4 Mo ».
pub fn format_bytes(bytes: f64) -> String {
    if !bytes.is_finite() || bytes < 0.0 {
        return String::new();
    }
    if bytes < 1024.0 {
        return format!("{} o", bytes.round());
    }
    if bytes < 1024.0 * 1024.0 {
        return format!("{} Ko", (bytes / 1024.0).round());
    }
    format!("{} Mo", fixed1(bytes / (1024.0 * 1024.0)))
}

/// Valeur quelconque (chaîne, tableau de choix, nombre…) → texte affichable.
pub fn as_text(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::Array(a) => a.iter().map(as_text).filter(|s| !s.is_empty()).collect::<Vec<_>>().join(", "),
        Value::Object(_) => value.to_string(),
        other => js_string(other),
    }
}

/// « 1 ligne », « 3 lignes » (0 et 1 au singulier, usage français).
pub fn plural(n: i64, one: &str, many: &str) -> String {
    format!("{} {}", fmt_int(n), if n.abs() < 2 { one } else { many })
}

/// Coupe à `max` caractères avec une ellipse.
pub fn truncate(s: &str, max: usize) -> String {
    if char_len(s) <= max {
        return s.to_owned();
    }
    let mut out = take_chars(s, max.saturating_sub(1)).trim_end().to_owned();
    out.push('…');
    out
}

/// Lignes d'un texte (fins de ligne normalisées, dernière fin de ligne ignorée).
pub fn split_lines(s: &str) -> Vec<String> {
    let s = s.replace("\r\n", "\n").replace('\r', "\n");
    if s.is_empty() {
        return Vec::new();
    }
    s.strip_suffix('\n').unwrap_or(&s).split('\n').map(str::to_owned).collect()
}

/// Première ligne non vide.
pub fn first_line(s: &str) -> String {
    split_lines(s).into_iter().find(|l| !l.trim().is_empty()).unwrap_or_default()
}

/// Rendu borné d'une sortie.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Limited {
    pub text: String,
    pub hidden_lines: usize,
    pub hidden_chars: usize,
}

/// Au plus `max_lines` lignes puis `max_chars` caractères (pris à la fin si `tail`).
pub fn limit_lines(lines: &[String], max_lines: Option<usize>, max_chars: Option<usize>, tail: bool) -> Limited {
    let mut kept: &[String] = lines;
    let mut hidden_lines = 0;
    if let Some(max) = max_lines {
        if kept.len() > max {
            hidden_lines = kept.len() - max;
            kept = if tail { &kept[kept.len() - max..] } else { &kept[..max] };
        }
    }
    let mut text = kept.join("\n");
    let mut hidden_chars = 0;
    if let Some(max) = max_chars {
        let len = char_len(&text);
        if len > max {
            hidden_chars = len - max;
            text = if tail { last_chars(&text, max).to_owned() } else { take_chars(&text, max).to_owned() };
        }
    }
    Limited { text, hidden_lines, hidden_chars }
}

/// Retire l'enveloppe `<error>…</error>` (ou `<tool_use_error>`) ajoutée par le moteur.
pub fn strip_error_tags(s: &str) -> String {
    let t = s.trim();
    for tag in ["error", "tool_use_error"] {
        let open = format!("<{tag}>");
        let close = format!("</{tag}>");
        if t.len() >= open.len() + close.len() && t.starts_with(&open) && t.ends_with(&close) {
            return t[open.len()..t.len() - close.len()].trim().to_owned();
        }
    }
    t.to_owned()
}

/// Durée en millisecondes → « 850 ms », « 3,2 s », « 12 s », « 1 min 05 s », « 1 h 02 min ».
pub fn format_duration(ms: f64) -> String {
    if !ms.is_finite() || ms < 0.0 {
        return String::new();
    }
    if ms < 1000.0 {
        return format!("{} ms", ms.round());
    }
    let s = ms / 1000.0;
    if s < 10.0 {
        return format!("{} s", fixed1(s));
    }
    if s < 60.0 {
        return format!("{} s", s.floor());
    }
    let total = s.floor() as i64;
    let (h, m, r) = (total / 3600, (total % 3600) / 60, total % 60);
    if h > 0 { format!("{h} h {m:02} min") } else { format!("{m} min {r:02} s") }
}

/// Chronomètre en secondes entières → « 7 s », « 1 min 05 s ».
pub fn format_elapsed(seconds: f64) -> String {
    let s = if seconds.is_finite() { seconds.floor().max(0.0) } else { 0.0 };
    if s < 60.0 {
        return format!("{s} s");
    }
    format_duration(s * 1000.0)
}

// ---------------------------------------------------------------------------
// Chemins (Windows et POSIX ; le serveur fournit des chemins absolus)

re!(WIN_ABS, r"^[A-Za-z]:[\\/]");
re!(UNC, r"^[\\/]{2}[^\\/]");

pub fn is_win_path(p: &str) -> bool {
    WIN_ABS.is_match(p) || p.starts_with("\\\\")
}

pub fn is_absolute_path(p: &str) -> bool {
    WIN_ABS.is_match(p) || UNC.is_match(p) || p.starts_with('/') || p.starts_with('\\')
}

fn slashes(p: &str) -> String {
    p.replace('\\', "/")
}

re!(SEGMENTS_PREFIX, r"(?s)^([A-Za-z]:/|//[^/]+/[^/]+/?|/)?(.*)$");

/// Normalise « . » et « .. » dans un chemin en slashs (préfixe conservé).
fn normalize_segments(p: &str) -> String {
    let caps = SEGMENTS_PREFIX.captures(p);
    let prefix = caps.as_ref().and_then(|c| c.get(1)).map_or("", |m| m.as_str());
    let rest = caps.as_ref().and_then(|c| c.get(2)).map_or(p, |m| m.as_str());
    let mut out: Vec<&str> = Vec::new();
    for seg in rest.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            if out.last().is_some_and(|l| *l != "..") {
                out.pop();
            } else if prefix.is_empty() {
                out.push("..");
            }
            continue;
        }
        out.push(seg);
    }
    format!("{prefix}{}", out.join("/"))
}

/// Chemin affiché : relatif (en slashs) si sous `root`, sinon absolu tel quel.
pub fn rel_path(abs: &str, root: &str) -> String {
    if abs.is_empty() {
        return String::new();
    }
    let a = slashes(abs);
    let r = slashes(root).trim_end_matches('/').to_owned();
    if r.is_empty() || !is_absolute_path(abs) {
        return a;
    }
    let ci = is_win_path(abs) || is_win_path(root);
    let (ah, rh) = if ci { (a.to_lowercase(), r.to_lowercase()) } else { (a.clone(), r.clone()) };
    if ah == rh {
        return ".".into();
    }
    if ah.starts_with(&format!("{rh}/")) {
        if let Some(rest) = a.get(r.len() + 1..) {
            return rest.to_owned();
        }
    }
    abs.to_owned()
}

re!(FILE_SCHEME, r"(?i)^file:///?");
re!(HOME_PATH, r"^~(?:[\\/]|$)");
re!(BASH_DRIVE, r"(?s)^/(?:mnt/)?([a-zA-Z])(?:/|$)(.*)$");

/// Chemin absolu (séparateurs natifs) à ouvrir : relatif → joint à `root` ; chemins Git
/// Bash « /c/… » et « /mnt/c/… » convertis si le projet est sous Windows. « ~ »
/// (dossier personnel inconnu ici) → vide : rien à ouvrir.
pub fn resolve_path(p: &str, root: &str) -> String {
    let t = p.trim();
    let t = FILE_SCHEME.replace(t, "");
    let mut s: &str = &t;
    const QUOTES: [char; 3] = ['"', '\'', '`'];
    if let Some(rest) = s.strip_prefix(QUOTES) {
        s = rest;
    }
    if let Some(rest) = s.strip_suffix(QUOTES) {
        s = rest;
    }
    let mut s = s.to_owned();
    if s.is_empty() || HOME_PATH.is_match(&s) {
        return String::new();
    }
    let win = is_win_path(root) || is_win_path(&s);
    if win && !WIN_ABS.is_match(&s) {
        if let Some(c) = BASH_DRIVE.captures(&s) {
            s = format!("{}:/{}", c[1].to_uppercase(), &c[2]);
        }
    }
    let out = if is_absolute_path(&s) {
        normalize_segments(&slashes(&s))
    } else if !root.is_empty() {
        normalize_segments(&format!("{}/{}", slashes(root).trim_end_matches('/'), slashes(&s)))
    } else {
        return s;
    };
    if win { out.replace('/', "\\") } else { out }
}

/// Référence de fichier trouvée dans du texte (`src/app.js:12`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PathRef {
    pub path: String,
    pub line: Option<u32>,
}

const CODE_EXT: &str = "js|jsx|mjs|cjs|ts|tsx|mts|cts|json|jsonc|md|mdx|markdown|py|pyi|rb|rs|go|java|kt|kts|swift|c|h|cc|cpp|cxx|hpp|hh|cs|fs|vb|php|lua|dart|scala|sh|bash|zsh|ps1|psm1|bat|cmd|css|scss|sass|less|html|htm|vue|svelte|astro|xml|svg|yml|yaml|toml|ini|cfg|conf|env|txt|csv|tsv|sql|prisma|graphql|gql|proto|gradle|lock|dockerfile|makefile|ipynb|r|jl|ex|exs|erl|hs|ml|nim|zig|tf|hcl";
const SEG: &str = r"[\p{L}\p{N}_.@()+\-\[\]]+";
static PATH_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(&format!(r"^(?:[A-Za-z]:[\\/]|\.{{1,2}}[\\/]|[\\/])?{SEG}(?:[\\/]{SEG})*$")).expect("PATH_RE"));
static EXT_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(&format!(r"(?i)\.(?:{CODE_EXT})$")).expect("EXT_RE"));
re!(REF_SPLIT, r"^(.*?)(?::([0-9]+)(?::[0-9]+)?|#L([0-9]+)(?:-L?[0-9]+)?)?$");
re!(URL_SCHEME, r"(?i)^[a-z]+://");
// Noms de technologies écrits comme des fichiers (`Node.js`, `Vue.js`…) : sans
// dossier, ce ne sont presque jamais des références à un fichier du projet.
re!(TECH_NAMES, r"(?i)^(?:node|vue|react|next|nuxt|three|express|ember|backbone|angular|alpine|deno|bun|chart|d3|p5|socket\.io|moment|knockout|meteor|solid|preact|nest|mocha|jest|vite|webpack|babel)\.js$");
// Expressions de code courantes qui ont l'air d'un fichier (`process.env`, `res.json`).
re!(CODE_EXPRESSIONS, r"(?i)^(?:process|import\.meta|window|globalThis|self|this|c|ctx|res|req|response|request)\.(?:env|json)$");
// Fichiers « point » usuels (sans dossier, `.map` ou `.then` restent du code).
re!(DOTFILES, r"(?i)^\.(?:env(?:\.[A-Za-z0-9_-]+)?|gitignore|gitattributes|gitmodules|editorconfig|prettierrc(?:\.[A-Za-z0-9_]+)?|prettierignore|eslintrc(?:\.[A-Za-z0-9_]+)?|eslintignore|npmrc|nvmrc|yarnrc(?:\.yml)?|babelrc|dockerignore|browserslistrc|stylelintrc(?:\.[A-Za-z0-9_]+)?|node-version|python-version|tool-versions|hectorignore)$");
// Premier segment qui est un nom de domaine (`github.com/o/r.git`) : une URL sans protocole.
re!(DOMAIN_SEG, r"(?i)^(?:[a-z0-9-]+\.)+(?:com|org|net|io|dev|app|co|fr|de|uk|eu|ai|gg|me|sh|so|xyz|edu|gov|info|us|ca|ly|to|tv|cloud|site|page|tech|run|pages)$");
re!(MAKE_DOCKER, r"(?i)^(Makefile|Dockerfile)$");
re!(BARE_NAMES, r"(?i)^(Makefile|Dockerfile|LICENSE|README)$");
re!(HAS_EXT, r"\.[\p{L}\p{N}]+$");
re!(STARTS_ALNUM, r"^[\p{L}\p{N}]");

/// Référence de fichier plausible dans du texte (`src/app.js:12`, `C:\x\y.ts`). Exige
/// une extension connue OU un séparateur de dossier, pour éviter `console.log`,
/// `JSON.parse`, etc. Lettres accentuées admises (`docs/résumé.md`).
pub fn parse_path_ref(text: &str) -> Option<PathRef> {
    let raw = text.trim();
    if raw.is_empty() || raw.encode_utf16().count() > 260 || raw.chars().any(char::is_whitespace) || URL_SCHEME.is_match(raw) {
        return None;
    }
    let caps = REF_SPLIT.captures(raw)?;
    let path = caps.get(1).map_or("", |m| m.as_str());
    let line = caps.get(2).or_else(|| caps.get(3)).and_then(|m| m.as_str().parse::<u32>().ok());
    if path.is_empty() || !PATH_RE.is_match(path) {
        return None;
    }
    let has_sep = path.contains(['/', '\\']);
    let segments: Vec<&str> = path.split(['/', '\\']).collect();
    let base = *segments.last()?;
    if base.is_empty() {
        return None;
    }
    let found = Some(PathRef { path: path.to_owned(), line });
    if !has_sep {
        if DOTFILES.is_match(base) {
            return found;
        }
        if !EXT_RE.is_match(base) && !MAKE_DOCKER.is_match(base) {
            return None;
        }
        if TECH_NAMES.is_match(base) || CODE_EXPRESSIONS.is_match(base) {
            return None;
        }
        return found;
    }
    if !HAS_EXT.is_match(base) && !BARE_NAMES.is_match(base) && !DOTFILES.is_match(base) {
        return None;
    }
    if STARTS_ALNUM.is_match(path) && DOMAIN_SEG.is_match(segments[0]) {
        return None;
    }
    found
}

// Fichiers qu'« ouvrir avec l'application par défaut » EXÉCUTERAIT (programmes,
// installeurs, scripts Windows, raccourcis) : jamais ouverts depuis la transcription,
// où le texte vient du modèle — au mieux montrés dans l'explorateur.
re!(RUNNABLE_EXT, r"(?i)\.(?:exe|com|bat|cmd|msi|msp|msc|msix|msixbundle|appx|appxbundle|scr|pif|cpl|lnk|url|website|hta|vbs|vbe|jse|wsf|wsh|ws|sct|ps1|psm1|psd1|psc1|reg|jar|appref-ms|application|gadget|scf|inf|sys|dll|ocx|xll|chm|diagcab|settingcontent-ms|library-ms|search-ms)$");
// Sous Windows, l'association PAR DÉFAUT de ces scripts les exécute au lieu de les
// ouvrir dans un éditeur : .js/.jse → Windows Script Host, .py/.pyw → lanceur Python,
// .sh → Git Bash.
re!(WIN_SCRIPT_EXT, r"(?i)\.(?:js|py|pyw|pyz|pyzw|sh|bash)$");

pub fn is_runnable_path(p: &str) -> bool {
    RUNNABLE_EXT.is_match(p.trim())
}

/// Action sûre sur un chemin.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PathAction {
    /// Ouvrir avec l'application par défaut.
    Open,
    /// Montrer dans l'explorateur.
    Reveal,
}

/// Action sûre pour un chemin absolu, selon ce que l'interface sait faire ; None = non cliquable.
pub fn path_action(abs: &str, can_open: bool, can_reveal: bool) -> Option<PathAction> {
    let p = abs.trim();
    if p.is_empty() || !is_absolute_path(p) {
        return None;
    }
    let risky = is_runnable_path(p) || (is_win_path(p) && WIN_SCRIPT_EXT.is_match(p));
    if risky {
        return can_reveal.then_some(PathAction::Reveal);
    }
    can_open.then_some(PathAction::Open)
}

// ---------------------------------------------------------------------------
// URLs

struct ParsedUrl {
    scheme: String,
    credentials: bool,
    /// Hôte et port, en minuscules.
    host: String,
    hostname: String,
    rest: String,
}

fn parse_url(value: &str) -> Option<ParsedUrl> {
    let s = value.trim_matches(|c: char| c <= ' ');
    let colon = s.find(':')?;
    let scheme = &s[..colon];
    let mut chars = scheme.chars();
    if !chars.next().is_some_and(|c| c.is_ascii_alphabetic()) || !chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.')) {
        return None;
    }
    let scheme = scheme.to_ascii_lowercase();
    let mut after = &s[colon + 1..];
    let special = matches!(scheme.as_str(), "http" | "https" | "ws" | "wss" | "ftp");
    if special {
        after = after.trim_start_matches(['/', '\\']);
    } else if let Some(rest) = after.strip_prefix("//") {
        after = rest;
    } else {
        return Some(ParsedUrl { scheme, credentials: false, host: String::new(), hostname: String::new(), rest: after.to_owned() });
    }
    let end = after.find(['/', '\\', '?', '#']).unwrap_or(after.len());
    let authority = &after[..end];
    let (userinfo, host) = match authority.rfind('@') {
        Some(i) => (&authority[..i], &authority[i + 1..]),
        None => ("", authority),
    };
    let host = host.to_lowercase();
    let hostname = if host.starts_with('[') {
        host.split_inclusive(']').next().unwrap_or(&host).to_owned()
    } else {
        host.rsplit_once(':').map_or(host.as_str(), |(h, _)| h).to_owned()
    };
    if special && hostname.is_empty() {
        return None;
    }
    Some(ParsedUrl { scheme, credentials: !userinfo.is_empty() && userinfo != ":", host, hostname, rest: after[end..].replace('\\', "/") })
}

/// URL http(s) sans identifiants (forme normalisée), sinon None (jamais de
/// `javascript:`, `file:`…). Normalisation simplifiée par rapport à `new URL()` :
/// schéma et hôte en minuscules, chemin `/` ajouté s'il manque.
pub fn safe_url(value: &str) -> Option<String> {
    let u = parse_url(value)?;
    if !matches!(u.scheme.as_str(), "http" | "https") || u.credentials {
        return None;
    }
    let host = match (u.scheme.as_str(), u.host.rsplit_once(':')) {
        ("http", Some((h, "80"))) | ("https", Some((h, "443"))) if !h.ends_with(']') || h.starts_with('[') => h.to_owned(),
        _ => u.host.clone(),
    };
    let rest = if u.rest.is_empty() || u.rest.starts_with(['?', '#']) { format!("/{}", u.rest) } else { u.rest.clone() };
    Some(format!("{}://{host}{rest}", u.scheme))
}

/// Domaine d'une URL sans « www. » (vide si illisible).
pub fn domain_of(value: &str) -> String {
    parse_url(value).map(|u| u.hostname.strip_prefix("www.").map(str::to_owned).unwrap_or(u.hostname)).unwrap_or_default()
}

// ---------------------------------------------------------------------------
// Blocs et messages

/// Un bloc resté « running »/« waiting » hors du tour en cours = interrompu.
pub fn normalize_status(status: &ToolStatus, live: bool) -> ToolStatus {
    if !live && status.is_active() { ToolStatus::Cancelled } else { status.clone() }
}

/// Range les blocs porteurs de `parent_id` dans `children` de leur parent (tolérance :
/// le réducteur le fait déjà ; sans doublon ici). Un enfant déjà présent est remplacé
/// par sa version de premier niveau (ses propres enfants gardés si elle n'en a pas).
pub fn nest_blocks(blocks: &[Block]) -> Vec<Block> {
    let ids: HashSet<&str> = blocks.iter().filter_map(Block::as_tool).filter(|t| !t.id.is_empty()).map(|t| t.id.as_str()).collect();
    let nested = |t: &ToolBlock| t.parent_id.as_deref().is_some_and(|p| ids.contains(p) && p != t.id);
    if !blocks.iter().filter_map(Block::as_tool).any(nested) {
        return blocks.to_vec();
    }
    let mut extra: HashMap<&str, Vec<&ToolBlock>> = HashMap::new();
    let mut top: Vec<&Block> = Vec::new();
    for b in blocks {
        match b {
            Block::Tool(t) if nested(t) => extra.entry(t.parent_id.as_deref().unwrap_or_default()).or_default().push(t),
            _ => top.push(b),
        }
    }
    top.into_iter()
        .map(|b| {
            let Block::Tool(t) = b else { return b.clone() };
            let Some(more) = extra.get(t.id.as_str()) else { return b.clone() };
            let mut t = t.clone();
            for c in more {
                match t.children.iter().position(|x| x.id == c.id) {
                    Some(i) => {
                        let mut merged = (*c).clone();
                        if merged.children.is_empty() {
                            merged.children = std::mem::take(&mut t.children[i].children);
                        }
                        t.children[i] = merged;
                    }
                    None => t.children.push((*c).clone()),
                }
            }
            Block::Tool(t)
        })
        .collect()
}

/// Premier appel (récursif, enfants compris) qui vérifie `predicate`.
pub fn find_block<'a>(blocks: &'a [Block], predicate: &dyn Fn(&ToolBlock) -> bool) -> Option<&'a ToolBlock> {
    fn in_tools<'a>(tools: &'a [ToolBlock], predicate: &dyn Fn(&ToolBlock) -> bool) -> Option<&'a ToolBlock> {
        for t in tools {
            if predicate(t) {
                return Some(t);
            }
            if let Some(hit) = in_tools(&t.children, predicate) {
                return Some(hit);
            }
        }
        None
    }
    for b in blocks {
        if let Block::Tool(t) = b {
            if predicate(t) {
                return Some(t);
            }
            if let Some(hit) = in_tools(&t.children, predicate) {
                return Some(hit);
            }
        }
    }
    None
}

/// Texte « copiable » d'un message assistant (raisonnement retiré).
pub fn assistant_text(message: &Message) -> String {
    let texts: Vec<&str> = if message.blocks.is_empty() { vec![message.content.as_str()] } else { message.blocks.iter().filter_map(Block::as_text).collect() };
    texts.iter().map(|t| split_reasoning(t, false).answer.trim().to_owned()).filter(|t| !t.is_empty()).collect::<Vec<_>>().join("\n\n")
}

/// Horodatage (ms) plausible du dernier message utilisateur, sinon None.
pub fn last_user_time(messages: &[Message], now: i64) -> Option<i64> {
    let m = messages.iter().rev().find(|m| m.role == Role::User)?;
    let t = m.created_at?;
    (t <= now + 5000 && now - t < 86_400_000).then_some(t)
}

/// Contenu d'un message « !commande ».
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct BashMessage {
    pub command: String,
    pub stdout: Option<String>,
    pub stderr: Option<String>,
    /// Balises `<bash-input>` présentes.
    pub structured: bool,
}

fn tag_content(s: &str, name: &str) -> Option<String> {
    let open = format!("<{name}>");
    let close = format!("</{name}>");
    let start = s.find(&open)? + open.len();
    let end = s[start..].find(&close)? + start;
    Some(s[start..end].to_owned())
}

/// Contenu d'un message « !commande » : `<bash-input>`, `<bash-stdout>`, `<bash-stderr>`.
pub fn parse_bash_message(content: &str) -> BashMessage {
    let input = tag_content(content, "bash-input");
    BashMessage {
        structured: input.is_some(),
        command: input.unwrap_or_else(|| {
            let t = content.strip_prefix('!').unwrap_or(content);
            if content.starts_with('!') { t.trim_start().to_owned() } else { content.to_owned() }
        }),
        stdout: tag_content(content, "bash-stdout"),
        stderr: tag_content(content, "bash-stderr"),
    }
}

// ---------------------------------------------------------------------------
// Entrées d'outils (tolérance aux alias : le modèle peut envoyer `path` au lieu de
// `file_path`, etc.)

/// Première valeur présente, non nulle et non vide parmi `keys`.
pub fn pick<'a>(obj: &'a Value, keys: &[&str]) -> Option<&'a Value> {
    let m = obj.as_object()?;
    keys.iter().filter_map(|k| m.get(*k)).find(|v| !v.is_null() && v.as_str() != Some(""))
}

/// Chemin de l'entrée d'un outil de fichier.
pub fn input_path(input: &Value) -> Option<String> {
    pick(input, &["file_path", "notebook_path", "path", "filePath", "file", "dir", "directory"]).map(as_text)
}

/// Booléen d'entrée du modèle (« true » en chaîne accepté, « false » ne l'est pas).
pub fn is_true(v: Option<&Value>) -> bool {
    matches!(v, Some(Value::Bool(true))) || v.and_then(Value::as_str) == Some("true")
}

/// Premier argument texte d'un outil inconnu (affiché dans l'en-tête).
pub fn first_string_arg(input: &Value) -> String {
    input.as_object().and_then(|m| m.values().filter_map(Value::as_str).find(|s| !s.trim().is_empty())).unwrap_or_default().to_owned()
}

// ---------------------------------------------------------------------------
// Sorties d'outils (repli quand `display` manque)

// Sortie trop longue pour le modèle (server/utils/code/output.js) : texte complet
// enregistré dans un fichier, dont le chemin figure dans la note finale.
re!(SAVED_HINT, r"\n*The tool call succeeded but (?:its|the) output was (?:too long|truncated)[^\n]*$");
re!(SAVED_AT, r"The full output is saved at (.+?)(?: — |\s+-\s+use |\s*\n|\s*$)");
re!(SAVED_TO, r"Full output saved to:?\s+(.+?)(?:\.\s+(?:Use|use)\b|\s*\n|\s*$)");
re!(SAVED_INFO, r"output was too long \(([0-9\s,.]+) lines?, ([0-9.,]+) ?([KMG]?B)\)");

/// Sortie complète enregistrée dans un fichier.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SavedOutput {
    pub file: String,
    pub lines: Option<u64>,
    /// Taille annoncée (« 1,2 Mo »).
    pub size: Option<String>,
}

/// Fichier de la sortie complète (+ taille annoncée), sinon None.
pub fn saved_output(output: &str) -> Option<SavedOutput> {
    let caps = SAVED_AT.captures(output).or_else(|| SAVED_TO.captures(output))?;
    let file = caps[1].trim().trim_end_matches(['.', ',', ';', ':']).to_owned();
    if file.is_empty() || !is_absolute_path(&file) {
        return None;
    }
    let info = SAVED_INFO.captures(output);
    let unit = info.as_ref().and_then(|i| match &i[3] {
        "B" => Some("o"),
        "KB" => Some("Ko"),
        "MB" => Some("Mo"),
        "GB" => Some("Go"),
        _ => None,
    });
    Some(SavedOutput {
        file,
        lines: info.as_ref().and_then(|i| i[1].chars().filter(char::is_ascii_digit).collect::<String>().parse::<u64>().ok()).filter(|n| *n != 0),
        size: match (&info, unit) {
            (Some(i), Some(u)) => Some(format!("{} {u}", i[2].replacen('.', ",", 1))),
            _ => None,
        },
    })
}

/// Retire la note anglaise destinée au modèle (l'interface affiche un lien à la place).
pub fn strip_saved_output_hint(text: &str) -> String {
    SAVED_HINT.replacen(text.trim_end(), 1, "").into_owned()
}

// Lignes d'accompagnement des sorties Glob / Grep / LS (en-têtes « Found N files »,
// notes entre parenthèses, messages « aucun résultat », marques de coupure) : jamais
// des résultats. Un chemin absolu ne commence jamais par « ( » ni « [ ».
re!(LISTING_NOTE, r"^(?:\(|There are more than |No files found|No matches found|No more results|Found [0-9]+ (?:files?|total occurrences?)\b|The tool call succeeded but |\[(?:\.\.\.|…) )");
re!(TRUNCATION_NOTE, r"^\((?:Results are truncated|Results truncated|Output limited|The search stopped early)|^There are more than |^The tool call succeeded but |^\[(?:\.\.\.|…) ");

/// Liste de fichiers (Glob, Grep `files_with_matches`).
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct FileList {
    pub files: Vec<String>,
    pub truncated: bool,
}

/// Glob / Grep files_with_matches : un chemin par ligne.
pub fn parse_file_list(output: &str) -> FileList {
    let mut out = FileList::default();
    for line in split_lines(output) {
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        if LISTING_NOTE.is_match(t) {
            if TRUNCATION_NOTE.is_match(t) {
                out.truncated = true;
            }
            continue;
        }
        out.files.push(t.to_owned());
    }
    out
}

/// Résumé d'une sortie Grep.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct GrepSummary {
    pub lines: Vec<String>,
    /// Occurrences (ou fichiers en mode `files_with_matches`).
    pub total: usize,
    pub files: usize,
    pub truncated: bool,
}

re!(GREP_COUNT, r":([0-9]+)\s*$");
re!(GREP_MATCH, r"^(?:[A-Za-z]:)?[^:]*:[0-9]+:");
re!(GREP_LINE_NO, r"^[0-9]+:");
re!(GREP_FILE, r"^((?:[A-Za-z]:)?[^:]*):[0-9]+[:-]");

/// Grep `content` : lignes « chemin:ligne:texte » ; `count` : « chemin:N » ; sinon liste de fichiers.
pub fn parse_grep_output(output: &str, mode: &str) -> GrepSummary {
    let all = split_lines(output);
    let truncated = all.iter().any(|l| TRUNCATION_NOTE.is_match(l.trim()));
    let lines: Vec<String> = all.into_iter().filter(|l| !l.trim().is_empty() && !LISTING_NOTE.is_match(l.trim())).collect();
    match mode {
        "count" => {
            let (mut total, mut files) = (0, 0);
            for l in &lines {
                if let Some(c) = GREP_COUNT.captures(l) {
                    total += c[1].parse::<usize>().unwrap_or(0);
                    files += 1;
                }
            }
            GrepSummary { lines, total, files, truncated }
        }
        "content" => {
            let matches = lines.iter().filter(|l| GREP_MATCH.is_match(l) || GREP_LINE_NO.is_match(l)).count();
            let files: HashSet<&str> = lines.iter().filter_map(|l| GREP_FILE.captures(l).and_then(|c| c.get(1)).map(|m| m.as_str()).filter(|f| !f.is_empty())).collect();
            let total = if matches > 0 { matches } else { lines.iter().filter(|l| *l != "--").count() };
            let files = files.len();
            GrepSummary { lines, total, files, truncated }
        }
        _ => {
            let list = parse_file_list(output);
            let n = list.files.len();
            GrepSummary { lines: list.files, total: n, files: n, truncated }
        }
    }
}

/// Retire le préfixe `root` des lignes (sorties Grep plus lisibles). Comparaison
/// insensible à la casse et aux séparateurs sous Windows.
pub fn strip_root_prefix(text: &str, root: &str) -> String {
    let r = root.trim_end_matches(['\\', '/']);
    if r.is_empty() {
        return text.to_owned();
    }
    let ci = is_win_path(r);
    let norm = |s: &str| if ci { slashes(s).to_lowercase() } else { s.to_owned() };
    let rn = format!("{}/", norm(r));
    let n = char_len(r) + 1;
    split_lines(text)
        .into_iter()
        .map(|line| {
            let head = take_chars(&line, n);
            if norm(head) == rn { line[head.len()..].to_owned() } else { line }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

re!(TREE_ENTRY, r"^\s*- ");
re!(TREE_ROOT, r"^- .*[\\/]$");
re!(TREE_CHILD, r"^\s+- ");
re!(CAT_LINE, r"^\s*[0-9]+\t");

/// LS : arbre « - nom » indenté ; nombre d'entrées (la première ligne « `- <racine>/` »
/// non indentée ne compte pas).
pub fn count_tree_entries(output: &str) -> usize {
    let entries: Vec<String> = split_lines(output).into_iter().filter(|l| TREE_ENTRY.is_match(l)).collect();
    if !entries.is_empty() && TREE_ROOT.is_match(&entries[0]) && entries[1..].iter().all(|l| TREE_CHILD.is_match(l)) {
        return entries.len() - 1;
    }
    entries.len()
}

/// Read d'un dossier (tolérance) : entrées après la ligne d'en-tête.
pub fn count_directory_entries(output: &str) -> usize {
    split_lines(output).iter().skip(1).filter(|l| !l.trim().is_empty()).count()
}

/// Lignes au format `cat -n` dans une sortie Read.
pub fn count_cat_lines(output: &str) -> usize {
    split_lines(output).iter().filter(|l| CAT_LINE.is_match(l)).count()
}

/// Sortie de BashOutput.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct ShellPoll {
    pub status: Option<String>,
    pub exit_code: Option<i64>,
    pub output: String,
}

/// Sortie de BashOutput : `<status>`, `<exit_code>`, `<output>`.
pub fn parse_shell_poll(output: &str) -> ShellPoll {
    ShellPoll {
        status: tag_content(output, "status").map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()),
        exit_code: tag_content(output, "exit_code").and_then(|c| c.trim().parse::<i64>().ok()),
        output: tag_content(output, "output").unwrap_or_default(),
    }
}

re!(ANSI_RE, r"\x1b\[[0-?]*[ -/]*[@-~]|\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)|\x1b[@-Z\\-_]");

/// Sortie de terminal lisible : séquences ANSI retirées, « \r » (barres de
/// progression) = réécriture de la ligne courante.
pub fn normalize_terminal(text: &str) -> String {
    ANSI_RE
        .replace_all(text, "")
        .replace("\r\n", "\n")
        .split('\n')
        .map(|line| if line.contains('\r') { line.split('\r').filter(|p| !p.is_empty()).next_back().unwrap_or("") } else { line })
        .collect::<Vec<_>>()
        .join("\n")
}

// Suffixes ajoutés à la sortie shell par Bash / PowerShell / « ! » (§5), déjà affichés
// à part : code de sortie, délai, interruption, signal, cwd réinitialisé, sortie
// complète enregistrée dans un fichier.
static SHELL_TRAILERS: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    [
        r"\n*The tool call succeeded but (?:its|the) output was (?:too long|truncated)[^\n]*$",
        r"\n*Shell cwd was reset to [^\n]*$",
        r#"\n*\(Exit code 127 means "command not found"[^\n]*\)$"#,
        r"\n*Exit code: -?[0-9]+$",
        r"\n*Command timed out after [0-9.,]+\s*\w* and was killed\.$",
        r"\n*The command was terminated by signal \w+\.$",
        r"\n*\[Command interrupted by user\]$",
    ]
    .iter()
    .map(|p| Regex::new(p).expect("SHELL_TRAILERS"))
    .collect()
});

/// Retire ces suffixes (dans n'importe quel ordre) et le « (no output) » du moteur.
pub fn clean_shell_output(output: &str) -> String {
    let mut s = output.trim_end().to_owned();
    let mut changed = true;
    while changed {
        changed = false;
        for re in SHELL_TRAILERS.iter() {
            let next = re.replacen(&s, 1, "").trim_end().to_owned();
            if next != s {
                s = next;
                changed = true;
            }
        }
    }
    if s == "(no output)" { String::new() } else { s }
}

re!(CWD_RESET, r"(?:^|\n)Shell cwd was reset to ([^\n]+)");

/// « `Shell cwd was reset to <root>` » : le dossier courant est revenu à la racine.
pub fn shell_cwd_reset(output: &str) -> Option<String> {
    CWD_RESET.captures_iter(output).last().map(|c| c[1].trim().to_owned())
}

/// Résultat WebSearch.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct SearchResult {
    pub title: String,
    pub url: String,
    pub snippet: String,
}

re!(SEARCH_ITEM, r"^\s*[0-9]+\.\s+\[(.*)\]\((\S+?)\)\s*$");
re!(SEARCH_SNIPPET, r"^\s{2,}\S");
re!(SEARCH_NEXT, r"^\s*[0-9]+\.\s+\[");

/// Résultats WebSearch depuis la sortie texte : « `1. [Titre](url)` » suivi de l'extrait indenté.
pub fn parse_search_output(output: &str) -> Vec<SearchResult> {
    let lines = split_lines(output);
    let mut results = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        if let Some(c) = SEARCH_ITEM.captures(&lines[i]) {
            let mut snippet = Vec::new();
            while i + 1 < lines.len() && SEARCH_SNIPPET.is_match(&lines[i + 1]) && !SEARCH_NEXT.is_match(&lines[i + 1]) {
                i += 1;
                snippet.push(lines[i].trim().to_owned());
            }
            results.push(SearchResult { title: c[1].to_owned(), url: c[2].to_owned(), snippet: snippet.join(" ") });
        }
        i += 1;
    }
    results
}

/// En-tête d'une sortie WebFetch.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct FetchInfo {
    pub url: String,
    pub title: String,
    /// Fichier du texte complet.
    pub file: String,
    pub characters: Option<u64>,
}

re!(FETCH_URL, r"(?m)^URL:\s*(.+)$");
re!(FETCH_TITLE, r"(?m)^Title:\s*(.+)$");
re!(FETCH_SAVED, r"The full text is saved at (.+?): use Read");
re!(FETCH_SHOWN, r"\(Showing ([0-9\s,.]+) of ([0-9\s,.]+) characters");

/// En-tête de la sortie WebFetch : « URL: … » / « Title: … ».
pub fn parse_fetch_output(output: &str) -> FetchInfo {
    let get = |re: &Regex| re.captures(output).map(|c| c[1].trim().to_owned()).unwrap_or_default();
    FetchInfo {
        url: get(&FETCH_URL),
        title: get(&FETCH_TITLE),
        file: get(&FETCH_SAVED),
        characters: FETCH_SHOWN.captures(output).and_then(|c| c[2].chars().filter(char::is_ascii_digit).collect::<String>().parse().ok()),
    }
}

/// Refus d'un appel.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Denied {
    /// Refusé par l'utilisateur (sinon par une règle).
    pub by_user: bool,
    pub reason: String,
    /// Consigne donnée avec le refus.
    pub feedback: String,
}

re!(DENIED_FEEDBACK, r"The user provided the following feedback:\s*([\s\S]*)$");
re!(DENIED_REASON, r"has been denied\.\s*([\s\S]*)$");

/// Refus : `The user doesn't want to proceed…` (+ consigne) ou `Permission to use X has been denied. <raison>`.
pub fn parse_denied(output: &str) -> Denied {
    let s = strip_error_tags(output);
    let feedback = DENIED_FEEDBACK.captures(&s).map(|c| c[1].trim().to_owned()).unwrap_or_default();
    if s.contains("The user doesn't want to proceed") {
        return Denied { by_user: true, reason: String::new(), feedback };
    }
    let reason = DENIED_REASON.captures(&s).map(|c| c[1].trim().to_owned()).unwrap_or_default();
    Denied { by_user: false, reason, feedback }
}

/// Motif d'un appel annulé.
pub fn parse_cancelled(output: &str) -> &'static str {
    if output.contains("previous tool use was rejected") { "Annulé : un appel précédent a été refusé" } else { "Interrompu" }
}

re!(PLAN_FEEDBACK, r"Feedback:\s*([\s\S]*?)\s*\.?\s*Stay in plan mode");

/// Retour d'un plan refusé : `… Feedback: <texte>. Stay in plan mode…` (« (none) » = aucun).
pub fn parse_plan_feedback(output: &str) -> String {
    let text = PLAN_FEEDBACK.captures(output).map(|c| c[1].trim().to_owned()).unwrap_or_default();
    if text == "(none)" || text == "<…>" { String::new() } else { text }
}

re!(ANSWER_TAIL, r#""\.?\s*You can now continue"#);
re!(ANSWER_END, r#"",?\s*$"#);

/// Réponses d'AskUserQuestion : `"Q1"="A1", "Q2"="A2"`, alignées sur les questions
/// posées (`questions` : liste de chaînes ou d'objets `{ question }`). Le moteur
/// remplace les « " » des questions et réponses par « ' » ; « (no answer) » = sans
/// réponse (absente du résultat). Ordre : celui de la sortie.
pub fn parse_answers(output: &str, questions: &Value) -> Vec<(String, String)> {
    let qs: Vec<String> = questions
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|q| match q {
                    Value::String(s) => Some(s.clone()),
                    Value::Object(o) => o.get("question").and_then(Value::as_str).map(str::to_owned),
                    _ => None,
                })
                .filter(|q| !q.is_empty())
                .collect()
        })
        .unwrap_or_default();
    let mut marks: Vec<(String, usize, usize)> = qs
        .iter()
        .filter_map(|q| {
            for f in [q.clone(), q.replace('"', "'")] {
                if let Some(at) = output.find(&format!("\"{f}\"=\"")) {
                    return Some((q.clone(), at, f.len()));
                }
            }
            None
        })
        .collect();
    marks.sort_by_key(|m| m.1);
    let mut out = Vec::new();
    for (i, (q, at, len)) in marks.iter().enumerate() {
        let start = at + len + 4;
        let end = marks.get(i + 1).map_or(output.len(), |m| m.1);
        let mut chunk = output.get(start..end.max(start)).unwrap_or_default().to_owned();
        match ANSWER_TAIL.find(&chunk) {
            Some(m) => chunk.truncate(m.start()),
            None => chunk = ANSWER_END.replacen(&chunk, 1, "").into_owned(),
        }
        if chunk != "(no answer)" {
            out.push((q.clone(), chunk));
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Édition tolérante, contrôle syntaxique, boucle, autorisation automatique

static STRATEGY_KEYWORDS: LazyLock<Vec<(Regex, &'static str)>> = LazyLock::new(|| {
    [
        (r"(?i)anchor", "bloc retrouvé par ses lignes d’encadrement"),
        (r"(?i)indent", "indentation ajustée"),
        (r"(?i)escape", "échappements normalisés"),
        (r"(?i)context", "bloc retrouvé par son contexte"),
        (r"(?i)bound", "espaces autour du bloc ignorés"),
        (r"(?i)line-?trim", "espaces de début et de fin de ligne ignorés"),
        (r"(?i)normali[sz]|collapse", "espaces normalisés"),
        (r"(?i)quote", "guillemets normalisés"),
        (r"(?i)line-?num|gutter|prefix", "numéros de ligne de Read retirés"),
        (r"(?i)white|space|trim", "espaces ignorés"),
    ]
    .into_iter()
    .map(|(p, l)| (Regex::new(p).expect("STRATEGY_KEYWORDS"), l))
    .collect()
});

/// Stratégie de correspondance d'Edit / MultiEdit (`display.strategy`) quand le texte
/// n'a pas été trouvé tel quel. Noms connus, sinon mots-clés, sinon mention générique.
/// `exact` ou absent → None.
pub fn strategy_label(strategy: Option<&str>) -> Option<&'static str> {
    let s = strategy.filter(|s| !s.trim().is_empty() && *s != "exact")?;
    Some(match s {
        "line-numbers" => "numéros de ligne de Read retirés",
        "quotes" => "guillemets typographiques normalisés",
        "whitespace" => "espaces de fin de ligne ignorés",
        _ => STRATEGY_KEYWORDS.iter().find(|(re, _)| re.is_match(s)).map_or("correspondance approximative", |(_, l)| *l),
    })
}

/// Diagnostic du contrôle syntaxique après écriture.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Diagnostic {
    pub message: String,
    pub line: Option<i64>,
    pub column: Option<i64>,
    pub file: Option<String>,
    pub source: Option<String>,
}

fn num(v: Option<&Value>) -> Option<i64> {
    match v? {
        Value::Number(n) => n.as_f64().filter(|f| f.is_finite()).map(|f| f as i64),
        Value::String(s) if !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) => s.parse().ok(),
        _ => None,
    }
}

re!(LOC_LINE, r"(?i)\bline ([0-9]+)(?:,? col(?:umn)? ([0-9]+))?");
re!(LOC_PAREN, r"\(([0-9]+):([0-9]+)\)");
re!(LOC_COLON, r":([0-9]+):([0-9]+)\b");
re!(LOC_EXT, r"\.\w+:([0-9]+)\b");

/// Position d'une erreur dans un message de vérificateur (esbuild « f.js:3:7: », acorn
/// « (3:7) », JSON « line 3 column 7 », Python « line 3 »).
fn locate(message: &str) -> (Option<i64>, Option<i64>) {
    let caps = LOC_LINE.captures(message).or_else(|| LOC_PAREN.captures(message)).or_else(|| LOC_COLON.captures(message)).or_else(|| LOC_EXT.captures(message));
    match caps {
        Some(c) => (c.get(1).and_then(|m| m.as_str().parse().ok()), c.get(2).and_then(|m| m.as_str().parse().ok())),
        None => (None, None),
    }
}

/// `a ?? b ?? c` sur les champs d'un objet.
fn coalesce<'a>(m: &'a Map<String, Value>, keys: &[&str]) -> Option<&'a Value> {
    keys.iter().filter_map(|k| m.get(*k)).find(|v| !v.is_null())
}

re!(QUIET_SEVERITY, r"(?i)^(?:info|hint|ok|success)$");

fn diag_item(d: &Value) -> Option<Diagnostic> {
    match d {
        Value::String(s) => {
            let t = s.trim();
            if t.is_empty() {
                return None;
            }
            let (line, column) = locate(s);
            Some(Diagnostic { message: t.to_owned(), line, column, file: None, source: None })
        }
        Value::Object(m) => {
            if m.get("ok") == Some(&Value::Bool(true)) {
                return None;
            }
            let severity = coalesce(m, &["severity", "level"]).map(as_text).unwrap_or_default();
            if QUIET_SEVERITY.is_match(&severity) {
                return None;
            }
            let message = coalesce(m, &["message", "text", "error", "output"]).map(as_text).unwrap_or_default().trim().to_owned();
            if message.is_empty() {
                return None;
            }
            let location = m.get("location").and_then(Value::as_object);
            let line = num(coalesce(m, &["line", "startLine"]).or_else(|| location.and_then(|l| l.get("line"))));
            let (line, column) = match line {
                None => locate(&message),
                Some(l) => (Some(l), num(coalesce(m, &["column", "col"]).or_else(|| location.and_then(|l| l.get("column"))))),
            };
            let string_of = |keys: &[&str]| coalesce(m, keys).and_then(Value::as_str).map(str::to_owned);
            Some(Diagnostic { message, line, column, file: string_of(&["file", "path"]), source: string_of(&["source", "tool", "checker"]) })
        }
        _ => None,
    }
}

re!(SYNTAX_FAILED, r"Syntax check failed for (.+?)(?: — |: | - )(?:fix this before continuing:?)?\s*([\s\S]*?)\s*$");

/// Diagnostics du contrôle syntaxique après écriture (`display.diagnostics` : texte,
/// objet ou liste ; sinon la note « `Syntax check failed for <fichier> — …` » de la
/// sortie). Vide si rien à signaler.
pub fn parse_diagnostics(display: Option<&Value>, output: &str) -> Vec<Diagnostic> {
    let raw = display.and_then(Value::as_object).and_then(|d| d.get("diagnostics"));
    let list: Vec<Value> = match raw {
        Some(Value::Array(a)) => a.clone(),
        Some(Value::Object(o)) if o.get("ok") != Some(&Value::Bool(true)) => match coalesce(o, &["errors", "diagnostics", "items"]) {
            Some(Value::Array(nested)) => nested
                .iter()
                .map(|d| match d {
                    Value::Object(dm) => {
                        let mut m = Map::new();
                        if let Some(src) = coalesce(o, &["source", "tool"]) {
                            m.insert("source".into(), src.clone());
                        }
                        m.extend(dm.clone());
                        Value::Object(m)
                    }
                    other => other.clone(),
                })
                .collect(),
            _ => vec![Value::Object(o.clone())],
        },
        Some(s @ Value::String(_)) => vec![s.clone()],
        _ => Vec::new(),
    };
    let items: Vec<Diagnostic> = list.iter().filter_map(diag_item).collect();
    if !items.is_empty() || raw.is_some_and(|r| !r.is_null()) {
        return items;
    }
    let Some(c) = SYNTAX_FAILED.captures(output) else { return Vec::new() };
    let message = c[2].trim().to_owned();
    if message.is_empty() {
        return Vec::new();
    }
    let (line, column) = locate(&c[2]);
    vec![Diagnostic { message, line, column, file: Some(c[1].trim().to_owned()), source: None }]
}

re!(FEEDBACK_TAIL, r"The user provided the following feedback:[\s\S]*$");
re!(DOOM_LOOP, r"(?i)doom[ _-]?loop|same (?:tool )?call|same arguments|identical (?:tool )?calls?|même appel|appel (?:identique )?répété");

/// Appel en cours de jugement par le mode Auto (`reviewing`, posé par le moteur) : ni lancé, ni
/// en attente de l'utilisateur.
pub fn is_reviewing(block: &ToolBlock) -> bool {
    block.status == ToolStatus::Running && block.extra("reviewing") == Some(&Value::Bool(true))
}

/// Appel refusé ou arrêté parce que le modèle répétait exactement le même appel
/// (« doom loop ») : marque du moteur, sinon texte du refus.
pub fn is_doom_loop(block: &ToolBlock) -> bool {
    if block.extra("doomLoop") == Some(&Value::Bool(true)) || block.display.as_ref().and_then(|d| d.get("doomLoop")) == Some(&Value::Bool(true)) {
        return true;
    }
    // La consigne éventuelle de l'utilisateur n'entre pas en compte.
    let output = block.output.as_deref().map(|o| FEEDBACK_TAIL.replacen(o, 1, "").into_owned()).unwrap_or_default();
    let text = format!("{}\n{output}", block.error.as_deref().unwrap_or_default());
    DOOM_LOOP.is_match(&text)
}

/// Autorisation automatique : demande close par un changement de mode, ou action jugée sûre
/// par le classifieur du mode Auto (`by: "classifier"`, avec sa raison).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutoApproval {
    pub mode: Option<String>,
    pub label: Option<&'static str>,
    /// Raison du classifieur du mode Auto (None : changement de mode).
    pub reason: Option<String>,
    /// Raison du modèle de vérification, d'accord avec le classifieur
    /// (`code.autoModeVerifierModel`). None : verdict non vérifié.
    pub verifier: Option<String>,
}

/// Demande de permission résolue d'elle-même par un changement de mode pendant
/// qu'elle était affichée : marque `autoApproved` (true, nom du mode ou `{ mode }`)
/// posée sur le bloc.
pub fn auto_approval(block: &ToolBlock) -> Option<AutoApproval> {
    // `block.autoApproved ?? (block.permission?.auto ? block.permission : null)`
    let a = match block.extra("autoApproved") {
        Some(v) if !v.is_null() => v,
        _ => block.extra("permission").filter(|p| crate::json::truthy(p.get("auto")))?,
    };
    if !crate::json::truthy(Some(a)) {
        return None;
    }
    let mode = match a {
        Value::String(s) => Some(s.clone()),
        Value::Object(o) => o.get("mode").and_then(Value::as_str).map(str::to_owned),
        _ => None,
    };
    let label = mode.as_deref().and_then(PermissionMode::parse).map(PermissionMode::label);
    let reason = match a {
        Value::Object(o) if o.get("by").and_then(Value::as_str) == Some("classifier") => {
            Some(o.get("reason").and_then(Value::as_str).map(str::trim).filter(|r| !r.is_empty()).unwrap_or("action jugée sûre et dans la demande").to_owned())
        }
        _ => None,
    };
    // Verdict vérifié par le second modèle : `verifier: { reason }`.
    let verifier = match a {
        Value::Object(o) if reason.is_some() => o.get("verifier").filter(|v| v.is_object()).map(|v| {
            v.get("reason").and_then(Value::as_str).map(str::trim).filter(|r| !r.is_empty()).unwrap_or("verdict confirmé").to_owned()
        }),
        _ => None,
    };
    Some(AutoApproval { mode, label, reason, verifier })
}

// ---------------------------------------------------------------------------
// Diffs

/// Lignes ajoutées et supprimées d'un diff `{ hunks, added?, removed? }`.
pub fn diff_stats(diff: &Value) -> (i64, i64) {
    let Some(d) = diff.as_object() else { return (0, 0) };
    if let (Some(a), Some(r)) = (d.get("added").and_then(Value::as_f64), d.get("removed").and_then(Value::as_f64)) {
        return (a as i64, r as i64);
    }
    let (mut added, mut removed) = (0, 0);
    for h in d.get("hunks").and_then(Value::as_array).into_iter().flatten() {
        for l in h.get("lines").and_then(Value::as_array).into_iter().flatten() {
            match l.as_str().and_then(|s| s.chars().next()) {
                Some('+') => added += 1,
                Some('-') => removed += 1,
                _ => {}
            }
        }
    }
    (added, removed)
}

fn is_word(c: Option<char>) -> bool {
    c.is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '$')
}

/// Zones modifiées entre deux lignes (positions d'octets, fin exclue).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IntraLine {
    pub del: Option<(usize, usize)>,
    pub add: Option<(usize, usize)>,
}

fn byte_range(s: &str, chars: (usize, usize)) -> (usize, usize) {
    let at = |n: usize| s.char_indices().nth(n).map_or(s.len(), |(i, _)| i);
    (at(chars.0), at(chars.1))
}

/// Zone modifiée entre deux lignes (préfixe/suffixe communs, calée sur les mots).
/// None si rien de commun (inutile de surligner toute la ligne).
pub fn intra_line(a: &str, b: &str) -> Option<IntraLine> {
    let ac: Vec<char> = a.chars().collect();
    let bc: Vec<char> = b.chars().collect();
    if a == b || ac.len() > 600 || bc.len() > 600 {
        return None;
    }
    let (al, bl) = (ac.len(), bc.len());
    let max = al.min(bl);
    let mut p = 0;
    while p < max && ac[p] == bc[p] {
        p += 1;
    }
    let mut s = 0;
    while s < max - p && ac[al - 1 - s] == bc[bl - 1 - s] {
        s += 1;
    }
    let ca = |i: Option<usize>| i.and_then(|i| ac.get(i).copied());
    let cb = |i: Option<usize>| i.and_then(|i| bc.get(i).copied());
    // Recale sur les frontières de mots pour la lisibilité.
    while p > 0 && is_word(ca(Some(p - 1))) && (is_word(ca(Some(p))) || is_word(cb(Some(p)))) {
        p -= 1;
    }
    while s > 0 && is_word(ca(Some(al - s))) && (is_word(ca((al - s).checked_sub(1))) || is_word(cb((bl - s).checked_sub(1)))) {
        s -= 1;
    }
    if p + s == 0 {
        return None;
    }
    let (a_end, b_end) = (al - s, bl - s);
    let (changed_a, changed_b) = (a_end - p, b_end - p);
    // Presque toute la ligne change : le surlignage n'apporte rien.
    if changed_a as f64 > al as f64 * 0.85 && changed_b as f64 > bl as f64 * 0.85 {
        return None;
    }
    Some(IntraLine {
        del: (changed_a > 0).then(|| byte_range(a, (p, a_end))),
        add: (changed_b > 0).then(|| byte_range(b, (p, b_end))),
    })
}

/// Genre d'une ligne de diff affichée.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiffRowKind {
    /// En-tête de bloc « @@ -a,b +c,d @@ ».
    Hunk,
    Add,
    Del,
    Ctx,
    /// « \ No newline at end of file ».
    Meta,
}

/// Ligne de diff à afficher.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffRow {
    pub kind: DiffRowKind,
    pub old_no: Option<i64>,
    pub new_no: Option<i64>,
    pub text: String,
    /// Zone modifiée (octets de `text`) à surligner.
    pub mark: Option<(usize, usize)>,
}

/// Lignes à afficher d'un diff `{ hunks: [{ oldStart, oldLines, newStart, newLines, lines }] }`.
pub fn build_diff_rows(diff: &Value) -> Vec<DiffRow> {
    let mut rows = Vec::new();
    let Some(hunks) = diff.get("hunks").and_then(Value::as_array) else { return rows };
    let count = |v: Option<&Value>| match v {
        None | Some(Value::Null) => "0".to_owned(),
        Some(Value::Number(n)) => js_number(n),
        Some(other) => js_string(other),
    };
    let start = |v: Option<&Value>| match v {
        Some(Value::Number(n)) => n.as_f64().filter(|f| f.is_finite()).map_or(0, |f| f as i64),
        Some(Value::String(s)) => s.trim().parse::<f64>().ok().filter(|f| f.is_finite()).map_or(0, |f| f as i64),
        _ => 0,
    };
    for h in hunks {
        let old_start = start(h.get("oldStart"));
        let new_start = start(h.get("newStart"));
        rows.push(DiffRow {
            kind: DiffRowKind::Hunk,
            old_no: None,
            new_no: None,
            text: format!("@@ -{old_start},{} +{new_start},{} @@", count(h.get("oldLines")), count(h.get("newLines"))),
            mark: None,
        });
        let (mut o, mut n) = (old_start, new_start);
        let mut hunk_rows: Vec<DiffRow> = Vec::new();
        for raw in h.get("lines").and_then(Value::as_array).into_iter().flatten() {
            let line = match raw {
                Value::Null => String::new(),
                other => js_string(other),
            };
            let mut it = line.chars();
            let sign = it.next();
            let text = it.as_str().to_owned();
            let row = |kind, old_no, new_no, text| DiffRow { kind, old_no, new_no, text, mark: None };
            hunk_rows.push(match sign {
                Some('+') => {
                    n += 1;
                    row(DiffRowKind::Add, None, Some(n - 1), text)
                }
                Some('-') => {
                    o += 1;
                    row(DiffRowKind::Del, Some(o - 1), None, text)
                }
                Some('\\') => row(DiffRowKind::Meta, None, None, text.trim().to_owned()),
                _ => {
                    o += 1;
                    n += 1;
                    row(DiffRowKind::Ctx, Some(o - 1), Some(n - 1), if sign == Some(' ') { text } else { line.clone() })
                }
            });
        }
        // Appariement suppressions → ajouts consécutifs pour le surlignage intra-ligne.
        let mut i = 0;
        while i < hunk_rows.len() {
            if hunk_rows[i].kind != DiffRowKind::Del {
                i += 1;
                continue;
            }
            let mut j = i;
            while j < hunk_rows.len() && hunk_rows[j].kind == DiffRowKind::Del {
                j += 1;
            }
            let mut k = j;
            while k < hunk_rows.len() && hunk_rows[k].kind == DiffRowKind::Add {
                k += 1;
            }
            for x in 0..(j - i).min(k - j) {
                if let Some(m) = intra_line(&hunk_rows[i + x].text, &hunk_rows[j + x].text) {
                    hunk_rows[i + x].mark = m.del;
                    hunk_rows[j + x].mark = m.add;
                }
            }
            i = k;
        }
        rows.extend(hunk_rows);
    }
    rows
}

// ---------------------------------------------------------------------------
// Indicateur de travail

/// Verbes de l'indicateur « Hector travaille… ».
pub const WORK_VERBS: [&str; 12] = ["travaille", "réfléchit", "cogite", "analyse", "explore", "élabore", "fignole", "peaufine", "mijote", "bricole", "examine", "assemble"];

/// Images de l'animation de l'indicateur.
pub const SPINNER_FRAMES: [&str; 10] = ["·", "✢", "✳", "✶", "✻", "✽", "✻", "✶", "✳", "✢"];

#[cfg(test)]
#[path = "format_tests.rs"]
mod tests;
