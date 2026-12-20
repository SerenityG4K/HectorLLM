//! Coloration syntaxique (syntect + grammaires de bat via two-face). Thème GitHub
//! en clair comme l'ancienne interface ; en sombre, Base16 Mocha (bruns, olive,
//! rose poudré : la palette de la marque), éclairci au besoin pour rester lisible.
//! Les résultats sont mis en cache : un même bloc de code n'est coloré qu'une fois,
//! même pendant un flux ; le thème fait partie de la clé.

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::{Arc, OnceLock};

use egui::text::{LayoutJob, TextFormat};
use egui::{Color32, FontId};
use parking_lot::Mutex;
use syntect::easy::HighlightLines;
use syntect::highlighting::{FontStyle, Theme};
use syntect::parsing::{SyntaxReference, SyntaxSet};
use syntect::util::LinesWithEndings;

use crate::theme::{self, BG_ELEV_2, TEXT};

/// Au-delà, le code est affiché sans couleur (coloration trop coûteuse).
const MAX_HIGHLIGHT_BYTES: usize = 200_000;
const CACHE_LIMIT: usize = 400;

struct Engine {
    syntaxes: SyntaxSet,
    light: Theme,
    dark: Theme,
}

fn engine() -> &'static Engine {
    static ENGINE: OnceLock<Engine> = OnceLock::new();
    ENGINE.get_or_init(|| {
        let syntaxes = two_face::syntax::extra_newlines();
        let themes = two_face::theme::extra();
        let light = themes.get(two_face::theme::EmbeddedThemeName::Github).clone();
        let dark = themes.get(two_face::theme::EmbeddedThemeName::Base16MochaDark).clone();
        Engine { syntaxes, light, dark }
    })
}

/// Contraste minimal (WCAG AA) d'un jeton coloré en sombre, mesuré sur la plus
/// claire des surfaces où du code s'affiche.
const DARK_MIN_CONTRAST: f32 = 4.5;

/// Prépare le moteur en arrière-plan (évite une pause au premier bloc de code).
pub fn warm_up() {
    std::thread::spawn(|| {
        let _ = engine();
    });
}

fn cache() -> &'static Mutex<HashMap<u64, Arc<LayoutJob>>> {
    static CACHE: OnceLock<Mutex<HashMap<u64, Arc<LayoutJob>>>> = OnceLock::new();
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
    let set = &engine().syntaxes;
    syntax_for(set, lang).name != set.find_syntax_plain_text().name
}

/// Mise en page colorée de `code` (pas de retour à la ligne automatique), dans le
/// thème courant.
pub fn highlight(code: &str, lang: &str, font: &FontId) -> Arc<LayoutJob> {
    highlight_in(code, lang, font, theme::is_dark())
}

/// Comme [`highlight`], pour un thème donné.
pub fn highlight_in(code: &str, lang: &str, font: &FontId, dark: bool) -> Arc<LayoutJob> {
    let mut h = DefaultHasher::new();
    (code, lang, font.size.to_bits(), format!("{:?}", font.family), dark).hash(&mut h);
    let key = h.finish();
    if let Some(job) = cache().lock().get(&key) {
        return job.clone();
    }
    let job = Arc::new(build(code, lang, font, dark));
    let mut c = cache().lock();
    if c.len() >= CACHE_LIMIT {
        c.clear();
    }
    c.insert(key, job.clone());
    job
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

fn build(code: &str, lang: &str, font: &FontId, dark: bool) -> LayoutJob {
    if code.len() > MAX_HIGHLIGHT_BYTES {
        return plain(code, font, dark);
    }
    let eng = engine();
    let syntax = syntax_for(&eng.syntaxes, lang);
    if syntax.name == eng.syntaxes.find_syntax_plain_text().name {
        return plain(code, font, dark);
    }
    let mut hl = HighlightLines::new(syntax, if dark { &eng.dark } else { &eng.light });
    let mut job = LayoutJob::default();
    job.wrap.max_width = f32::INFINITY;
    for line in LinesWithEndings::from(code) {
        let Ok(ranges) = hl.highlight_line(line, &eng.syntaxes) else {
            return plain(code, font, dark);
        };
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
    job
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
