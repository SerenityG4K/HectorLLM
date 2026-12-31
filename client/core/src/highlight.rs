//! Coloration syntaxique (syntect + grammaires de bat via two-face). Thème GitHub
//! en clair comme l'ancienne interface ; en sombre, Base16 Mocha (bruns, olive,
//! rose poudré : la palette de la marque), éclairci au besoin pour rester lisible.
//! Les résultats sont mis en cache (borné en mémoire) : un même bloc de code n'est coloré
//! qu'une fois ; le thème fait partie de la clé. Un bloc qui s'écrit reprend à sa dernière ligne
//! complète : chaque jeton ne recolore que la fin, et sa version précédente quitte le cache.
//!
//! Le moteur pèse une quinzaine de Mo une fois ses règles préparées : il est oublié quand plus
//! aucun code n'est coloré depuis un moment. La première coloration de chaque langage prend 20 à
//! 90 ms : elle se fait à part, le code étant montré sans couleur en attendant.

use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use egui::text::{LayoutJob, LayoutSection, TextFormat};
use egui::{Color32, Context, FontId};
use parking_lot::Mutex;
use syntect::easy::HighlightLines;
use syntect::highlighting::{FontStyle, HighlightState, Style, Theme};
use syntect::parsing::{ParseState, SyntaxReference, SyntaxSet};
use syntect::util::LinesWithEndings;

use crate::theme::{self, BG_ELEV_2, TEXT};

/// Au-delà, le code est affiché sans couleur (coloration trop coûteuse).
const MAX_HIGHLIGHT_BYTES: usize = 200_000;
/// Mémoire des blocs colorés : au-delà, ceux qui n'ont pas servi depuis le plus longtemps partent.
const CACHE_BYTES: usize = 3 * 1024 * 1024;
/// Blocs en cours d'écriture suivis à la fois (une réponse par session, plusieurs sessions).
const GROWING: usize = 4;
/// Sans code à colorer depuis ce temps, le moteur est oublié (il se relit en 5 ms).
const REST: Duration = Duration::from_secs(90);

struct Engine {
    syntaxes: SyntaxSet,
    light: Theme,
    dark: Theme,
    /// Langages dont les règles sont prêtes.
    ready: Mutex<HashSet<String>>,
}

struct Slot {
    engine: Option<Arc<Engine>>,
    used: Instant,
}

fn slot() -> &'static Mutex<Slot> {
    static SLOT: OnceLock<Mutex<Slot>> = OnceLock::new();
    SLOT.get_or_init(|| Mutex::new(Slot { engine: None, used: Instant::now() }))
}

fn engine() -> Arc<Engine> {
    let mut s = slot().lock();
    s.used = Instant::now();
    if let Some(e) = &s.engine {
        return e.clone();
    }
    let e = Arc::new(load());
    s.engine = Some(e.clone());
    std::thread::spawn(|| while !forget(REST) { std::thread::sleep(REST / 3) });
    e
}

/// Oublie le moteur s'il n'a pas servi depuis `rest`.
fn forget(rest: Duration) -> bool {
    let mut s = slot().lock();
    let done = s.used.elapsed() >= rest;
    if done {
        s.engine = None;
        cache().lock().growing.clear();
    }
    done
}

fn load() -> Engine {
    let syntaxes = two_face::syntax::extra_newlines();
    let themes = two_face::theme::extra();
    let light = themes.get(two_face::theme::EmbeddedThemeName::Github).clone();
    let dark = themes.get(two_face::theme::EmbeddedThemeName::Base16MochaDark).clone();
    Engine { syntaxes, light, dark, ready: Default::default() }
}

/// Contraste minimal (WCAG AA) d'un jeton coloré en sombre, mesuré sur la plus
/// claire des surfaces où du code s'affiche.
const DARK_MIN_CONTRAST: f32 = 4.5;

static CTX: OnceLock<Context> = OnceLock::new();

/// Désormais, un langage encore jamais coloré l'est à part, et `ctx` redessiné quand il est prêt.
pub fn install(ctx: &Context) {
    let _ = CTX.set(ctx.clone());
}

#[derive(Default)]
struct Cache {
    jobs: HashMap<u64, Entry>,
    bytes: usize,
    clock: u64,
    /// Blocs en cours d'écriture, le plus récent en dernier.
    growing: Vec<Growing>,
}

struct Entry {
    job: Arc<LayoutJob>,
    bytes: usize,
    used: u64,
}

/// Bloc dont la suite peut arriver : ses lignes complètes déjà colorées, et l'état de l'analyse
/// après elles.
struct Growing {
    /// Clé de sa dernière version en cache.
    key: u64,
    /// Langage, police et thème.
    like: u64,
    lines: LayoutJob,
    style: HighlightState,
    parse: ParseState,
}

impl Cache {
    fn get(&mut self, key: u64) -> Option<Arc<LayoutJob>> {
        self.clock += 1;
        let e = self.jobs.get_mut(&key)?;
        e.used = self.clock;
        Some(e.job.clone())
    }

    fn insert(&mut self, key: u64, job: Arc<LayoutJob>) {
        let bytes = job.text.capacity() + job.sections.capacity() * size_of::<LayoutSection>() + size_of::<LayoutJob>();
        self.clock += 1;
        self.bytes += bytes;
        if let Some(old) = self.jobs.insert(key, Entry { job, bytes, used: self.clock }) {
            self.bytes -= old.bytes;
        }
        while self.bytes > CACHE_BYTES && self.jobs.len() > 1 {
            let Some(oldest) = self.jobs.iter().min_by_key(|(_, e)| e.used).map(|(k, _)| *k) else { break };
            self.remove(oldest);
        }
    }

    fn remove(&mut self, key: u64) {
        if let Some(e) = self.jobs.remove(&key) {
            self.bytes -= e.bytes;
        }
    }
}

fn cache() -> &'static Mutex<Cache> {
    static CACHE: OnceLock<Mutex<Cache>> = OnceLock::new();
    CACHE.get_or_init(Default::default)
}

/// Alias courants des blocs Markdown et extensions de fichiers.
fn normalize(lang: &str) -> String {
    let l = lang.trim().trim_start_matches('.').to_ascii_lowercase();
    let l = l.split(|c: char| c.is_whitespace() || c == ',' || c == '{').next().unwrap_or("").to_owned();
    match l.as_str() {
        "js" | "javascript" | "mjs" | "cjs" | "node" => "js".into(),
        "jsx" => "jsx".into(),
        "ts" | "typescript" | "mts" | "cts" => "ts".into(),
        "tsx" => "tsx".into(),
        "py" | "python" | "python3" | "py3" => "py".into(),
        "rs" | "rust" => "rs".into(),
        "sh" | "bash" | "shell" | "zsh" | "console" | "shellsession" => "sh".into(),
        "ps" | "ps1" | "powershell" | "pwsh" | "psm1" => "ps1".into(),
        "bat" | "cmd" | "batch" => "bat".into(),
        "yml" | "yaml" => "yaml".into(),
        "md" | "markdown" => "md".into(),
        "html" | "htm" | "xhtml" => "html".into(),
        "c++" | "cpp" | "cc" | "cxx" | "hpp" | "hh" => "cpp".into(),
        "cs" | "csharp" | "c#" => "cs".into(),
        "golang" | "go" => "go".into(),
        "kotlin" | "kt" | "kts" => "kt".into(),
        "dockerfile" | "docker" => "Dockerfile".into(),
        "text" | "txt" | "plain" | "plaintext" | "" => "txt".into(),
        other => other.into(),
    }
}

fn syntax_for<'a>(set: &'a SyntaxSet, lang: &str) -> &'a SyntaxReference {
    let key = normalize(lang);
    set.find_syntax_by_token(&key)
        .or_else(|| set.find_syntax_by_extension(&key))
        .or_else(|| (key == "jsx").then(|| set.find_syntax_by_token("js")).flatten())
        .or_else(|| set.find_syntax_by_name(lang))
        .unwrap_or_else(|| set.find_syntax_plain_text())
}

/// Le langage est-il reconnu (sinon : texte brut) ?
pub fn knows(lang: &str) -> bool {
    let engine = engine();
    let set = &engine.syntaxes;
    syntax_for(set, lang).name != set.find_syntax_plain_text().name
}

/// Mise en page colorée de `code` (pas de retour à la ligne automatique), dans le
/// thème courant.
pub fn highlight(code: &str, lang: &str, font: &FontId) -> Arc<LayoutJob> {
    let dark = theme::is_dark();
    match CTX.get() {
        Some(ctx) if !is_ready(code, lang, font, dark) => {
            prepare(ctx, code, lang, font, dark);
            Arc::new(plain(code, font, dark))
        }
        _ => highlight_in(code, lang, font, dark),
    }
}

/// Ce code se colore-t-il tout de suite : déjà en cache, ou d'un langage prêt ?
fn is_ready(code: &str, lang: &str, font: &FontId, dark: bool) -> bool {
    if cache().lock().get(keys(code, lang, font, dark).1).is_some() {
        return true;
    }
    let s = slot().lock();
    s.engine.as_ref().is_some_and(|e| e.ready.lock().contains(&normalize(lang)))
}

/// Langages en cours de préparation.
static STARTED: Mutex<Option<HashSet<String>>> = Mutex::new(None);

/// Des couleurs vont-elles encore arriver ? (Une capture les attend.)
pub fn is_preparing() -> bool {
    STARTED.lock().as_ref().is_some_and(|s| !s.is_empty())
}

/// Colore à part le premier code d'un langage.
fn prepare(ctx: &Context, code: &str, lang: &str, font: &FontId, dark: bool) {
    let key = normalize(lang);
    if !STARTED.lock().get_or_insert_default().insert(key.clone()) {
        return;
    }
    let (ctx, code, lang, font) = (ctx.clone(), code.to_owned(), lang.to_owned(), font.clone());
    std::thread::spawn(move || {
        highlight_in(&code, &lang, &font, dark);
        engine().ready.lock().insert(key.clone());
        STARTED.lock().get_or_insert_default().remove(&key);
        ctx.request_repaint();
    });
}

/// Clés du cache : langage, police et thème ; les mêmes avec le code.
fn keys(code: &str, lang: &str, font: &FontId, dark: bool) -> (u64, u64) {
    let mut h = DefaultHasher::new();
    (lang, font.size.to_bits(), &font.family, dark).hash(&mut h);
    let like = h.finish();
    code.hash(&mut h);
    (like, h.finish())
}

/// Comme [`highlight`], pour un thème donné.
pub fn highlight_in(code: &str, lang: &str, font: &FontId, dark: bool) -> Arc<LayoutJob> {
    let (like, key) = keys(code, lang, font, dark);
    if let Some(job) = cache().lock().get(key) {
        return job;
    }
    let job = Arc::new(build(code, lang, font, dark, like, key));
    cache().lock().insert(key, job.clone());
    job
}

/// Le code sans couleur, aux mêmes dimensions : pour un bloc hors de l'écran, dont seule la place
/// compte.
pub fn uncolored(code: &str, font: &FontId) -> LayoutJob {
    plain(code, font, theme::is_dark())
}

fn plain(code: &str, font: &FontId, dark: bool) -> LayoutJob {
    let mut job = LayoutJob::single_section(code.to_owned(), TextFormat::simple(font.clone(), TEXT.of(dark)));
    job.wrap.max_width = f32::INFINITY;
    job
}

/// Couleur d'un jeton syntaxique dans le thème de l'interface.
fn token_color(fg: syntect::highlighting::Color, dark: bool) -> Color32 {
    let rgb = (fg.r, fg.g, fg.b);
    if dark {
        // Mocha écrit le texte ordinaire en gris rosé : on garde le parchemin du thème.
        if rgb == (0xd0, 0xc8, 0xc6) {
            return TEXT.dark;
        }
        return readable(Color32::from_rgb(fg.r, fg.g, fg.b), TEXT.dark, BG_ELEV_2.dark, DARK_MIN_CONTRAST);
    }
    // Le thème GitHub écrit le texte ordinaire en noir pur : on garde le taupe.
    if rgb == (0x24, 0x29, 0x2e) || rgb == (0, 0, 0) || rgb == (0x32, 0x32, 0x32) {
        return TEXT.light;
    }
    Color32::from_rgb(fg.r, fg.g, fg.b)
}

/// Rapproche `color` de `toward` jusqu'à atteindre le contraste `min` sur `bg`.
fn readable(color: Color32, toward: Color32, bg: Color32, min: f32) -> Color32 {
    let mut c = color;
    let mut t = 0.0;
    while contrast(c, bg) < min && t < 1.0 {
        t += 0.05;
        c = color.lerp_to_gamma(toward, t);
    }
    c
}

/// Contraste WCAG entre deux couleurs opaques.
pub(crate) fn contrast(a: Color32, b: Color32) -> f32 {
    let lum = |c: Color32| {
        let ch = |v: u8| {
            let s = v as f32 / 255.0;
            if s <= 0.03928 { s / 12.92 } else { ((s + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * ch(c.r()) + 0.7152 * ch(c.g()) + 0.0722 * ch(c.b())
    };
    let (la, lb) = (lum(a), lum(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

fn build(code: &str, lang: &str, font: &FontId, dark: bool, like: u64, key: u64) -> LayoutJob {
    if code.len() > MAX_HIGHLIGHT_BYTES {
        return plain(code, font, dark);
    }
    let eng = engine();
    let syntax = syntax_for(&eng.syntaxes, lang);
    if syntax.name == eng.syntaxes.find_syntax_plain_text().name {
        return plain(code, font, dark);
    }
    let theme = if dark { &eng.dark } else { &eng.light };
    // Suite d'un bloc qui s'écrit : on repart de ses lignes complètes.
    let before = {
        let mut c = cache().lock();
        let at = c.growing.iter().rposition(|g| g.like == like && code.starts_with(&g.lines.text));
        at.map(|i| c.growing.remove(i)).inspect(|g| c.remove(g.key))
    };
    let (mut lines, mut hl) = match before {
        Some(g) => (g.lines, HighlightLines::from_state(theme, g.style, g.parse)),
        None => {
            let mut job = LayoutJob::default();
            job.wrap.max_width = f32::INFINITY;
            (job, HighlightLines::new(syntax, theme))
        }
    };
    let complete = code.rfind('\n').map_or(0, |i| i + 1);
    for line in LinesWithEndings::from(&code[lines.text.len()..complete]) {
        let Ok(ranges) = hl.highlight_line(line, &eng.syntaxes) else {
            return plain(code, font, dark);
        };
        paint(&mut lines, &ranges, font, dark);
    }
    let (style, parse) = hl.state();
    let mut job = lines.clone();
    if complete < code.len() {
        let mut end = HighlightLines::from_state(theme, style.clone(), parse.clone());
        let Ok(ranges) = end.highlight_line(&code[complete..], &eng.syntaxes) else {
            return plain(code, font, dark);
        };
        paint(&mut job, &ranges, font, dark);
    }
    if complete > 0 {
        let mut c = cache().lock();
        if c.growing.len() >= GROWING {
            c.growing.remove(0);
        }
        c.growing.push(Growing { key, like, lines, style, parse });
    }
    job
}

/// Ajoute les jetons colorés d'une ligne.
fn paint(job: &mut LayoutJob, ranges: &[(Style, &str)], font: &FontId, dark: bool) {
    for (style, text) in ranges {
        let color = token_color(style.foreground, dark);
        let mut fmt = TextFormat::simple(font.clone(), color);
        fmt.italics = style.font_style.contains(FontStyle::ITALIC);
        if style.font_style.contains(FontStyle::UNDERLINE) {
            fmt.underline = egui::Stroke::new(1.0, color);
        }
        job.append(text, 0.0, fmt);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colors_known_languages_and_keeps_text() {
        let font = FontId::monospace(13.0);
        for lang in ["rust", "js", "jsx", "tsx", "python", "bash", "json", "toml"] {
            let job = highlight("let x = 1; // ok\n", lang, &font);
            assert_eq!(job.text, "let x = 1; // ok\n", "{lang}");
            assert!(knows(lang), "{lang}");
        }
        let job = highlight("fn main() {}", "rust", &font);
        assert!(job.sections.len() > 1, "rust est coloré");
        assert!(!knows("langue-inconnue"));
        assert_eq!(highlight("abc", "langue-inconnue", &font).sections.len(), 1);
    }

    /// Un bloc qui s'écrit caractère par caractère a, à chaque instant, les couleurs qu'il aurait
    /// d'un coup (commentaires et textes sur plusieurs lignes compris).
    #[test]
    fn a_block_being_written_is_colored_as_if_whole() {
        let code = "/* début\n suite */\nfn main() {\n    let s = \"a\n b\"; // é\n    println!(\"{s}\");\n}\n";
        let streamed = FontId::monospace(11.5);
        for (i, _) in code.char_indices().skip(1).chain([(code.len(), ' ')]) {
            let part = &code[..i];
            // Une police jamais vue : colorié d'un coup, sans reprise possible.
            let whole = highlight_in(part, "rust", &FontId::monospace(20.0 + i as f32 / 100.0), false);
            let live = highlight_in(part, "rust", &streamed, false);
            assert_eq!(live.text, part);
            let colors = |j: &LayoutJob| j.sections.iter().map(|s| (s.byte_range.clone(), s.format.color, s.format.italics)).collect::<Vec<_>>();
            assert_eq!(colors(&live), colors(&whole), "à l'octet {i}");
        }
    }

    /// Oublié puis relu, le moteur colore pareil, y compris la suite d'un bloc commencé avant.
    #[test]
    fn a_forgotten_engine_comes_back() {
        let font = FontId::monospace(17.5);
        let start = "fn main() {\n    let a = \"début\n";
        highlight_in(start, "rust", &font, false);
        forget(Duration::ZERO);
        let whole = format!("{start} fin\"; // é\n}}\n");
        let after = highlight_in(&whole, "rust", &font, false);
        let fresh = highlight_in(&whole, "rust", &FontId::monospace(18.5), false);
        assert_eq!(after.text, whole);
        assert_eq!(after.sections.iter().map(|s| s.format.color).collect::<Vec<_>>(), fresh.sections.iter().map(|s| s.format.color).collect::<Vec<_>>());
    }

    #[test]
    fn the_cache_stays_small() {
        let font = FontId::monospace(9.25);
        // Bloc qui s'écrit : ses versions intermédiaires ne restent pas.
        let mut code = String::new();
        for i in 0..120 {
            code.push_str(&format!("let valeur_{i} = calcule({i}, \"texte\");\n"));
            highlight_in(&code, "js", &font, false);
        }
        assert!(cache().lock().bytes <= CACHE_BYTES);
        let before = cache().lock().jobs.len();
        code.push_str("let fin = 1;\n");
        highlight_in(&code, "js", &font, false);
        assert!(cache().lock().jobs.len() <= before, "la version précédente est partie");
        // Beaucoup de gros blocs : bornés aussi.
        for i in 0..45 {
            highlight_in(&format!("// {i}\n{code}"), "js", &font, false);
        }
        assert!(cache().lock().bytes <= CACHE_BYTES);
    }

    #[test]
    fn dark_theme_is_cached_apart_and_stays_readable() {
        let font = FontId::monospace(13.0);
        let code = "// commentaire\nfn main() { let s = \"texte\"; println!(\"{}\", 42); }\n";
        let light = highlight_in(code, "rust", &font, false);
        let dark = highlight_in(code, "rust", &font, true);
        assert_eq!(light.text, dark.text);
        assert_ne!(light.sections.iter().map(|s| s.format.color).collect::<Vec<_>>(), dark.sections.iter().map(|s| s.format.color).collect::<Vec<_>>());
        for s in &dark.sections {
            assert!(contrast(s.format.color, BG_ELEV_2.dark) >= DARK_MIN_CONTRAST - 0.01, "{:?}", s.format.color);
        }
        assert_eq!(highlight_in("abc", "langue-inconnue", &font, true).sections[0].format.color, TEXT.dark);
    }
}
