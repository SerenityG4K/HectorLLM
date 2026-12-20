//! Outils web (`WebTools.jsx`) : WebSearch (liens), WebFetch (titre / adresse).

use egui::{FontId, Label, RichText, Ui, vec2};
use hector_code_model::ToolBlock;
use hector_code_model::format::{SearchResult, as_text, domain_of, fmt_int, parse_fetch_output, parse_search_output, pick, plural, safe_url, truncate};
use hector_core::theme::*;
use serde_json::Value;

use super::*;
use crate::common::*;
use crate::env::Env;
use crate::rich::{self, RichStyle, Seg};
use crate::style::*;
use crate::tool::{Arg, GENERIC, Renderer, Status};

pub(crate) fn renderer(name: &str) -> Option<&'static Renderer> {
    Some(match name {
        "WebSearch" => &SEARCH,
        "WebFetch" => &FETCH,
        _ => return None,
    })
}

const SEARCH: Renderer = Renderer { arg: Some(search_arg), badge: Some(domains_badge), result: search_result, ..GENERIC };
const FETCH: Renderer = Renderer { arg: Some(fetch_arg), title: Some(fetch_title), result: fetch_result, ..GENERIC };

/// Lien externe (`ExternalLink`) : adresse web sûre, sinon simple texte.
fn external(url: &str, text: String) -> Seg {
    match safe_url(url) {
        Some(href) => Seg::Url { text, href },
        None => Seg::Text(text),
    }
}

// --- WebSearch ----------------------------------------------------------------

fn search_arg(b: &ToolBlock, _: &Env<'_>) -> Option<Arg> {
    pick_text(&b.input, &["query", "q", "search"]).map(|q| Arg::Text(format!("\"{}\"", truncate(&q, 120))))
}

fn domains_badge(b: &ToolBlock, _: &Env<'_>) -> Option<String> {
    let list = |k: &str| pick(&b.input, &[k]).and_then(Value::as_array).filter(|a| !a.is_empty()).map(|a| a.iter().map(as_text).collect::<Vec<_>>().join(", "));
    let mut parts = Vec::new();
    if let Some(a) = list("allowed_domains") {
        parts.push(format!("sur {}", truncate(&a, 60)));
    }
    if let Some(bl) = list("blocked_domains") {
        parts.push(format!("hors {}", truncate(&bl, 60)));
    }
    (!parts.is_empty()).then(|| parts.join(" · "))
}

/// Résultats d'une recherche (display du moteur, sinon sortie texte).
pub(crate) fn search_results(b: &ToolBlock) -> Vec<SearchResult> {
    match dget(b, "results").and_then(Value::as_array) {
        Some(a) => a
            .iter()
            .filter(|r| r.is_object())
            .map(|r| SearchResult {
                title: r.get("title").map(as_text).unwrap_or_default(),
                url: r.get("url").map(as_text).unwrap_or_default(),
                snippet: r.get("snippet").map(as_text).unwrap_or_default(),
            })
            .collect(),
        None => parse_search_output(out(b)),
    }
}

fn search_result(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock, _: Status<'_>) {
    let results = search_results(b);
    if results.is_empty() {
        result_line(ui, env, Tone::Muted, &[Seg::text("Aucun résultat")]);
        return;
    }
    let text = plural(results.len() as i64, "résultat", "résultats");
    result_details(ui, env, "search", Tone::Normal, &text, |ui, env| numbered_list(ui, env, &results));
}

/// Liste numérotée (`ol.ct-links`).
fn numbered_list(ui: &mut Ui, env: &mut Env<'_>, results: &[SearchResult]) {
    stack(ui, 8.0, |ui| {
        for (i, r) in results.iter().enumerate() {
            let top = ui.cursor().min;
            let (hit, _) = indented(ui, 20.0, |ui| {
                stack(ui, 2.0, |ui| {
                    let title = if r.title.is_empty() { r.url.clone() } else { r.title.clone() };
                    let domain = domain_of(&r.url);
                    let mut segs = vec![external(&r.url, title)];
                    if !domain.is_empty() {
                        segs.push(Seg::text("  "));
                        segs.push(Seg::Colored(domain, *TEXT_DIM));
                    }
                    let (_, hit) = rich::show(ui, &segs, RichStyle::new(RESULT, TEXT, LINE));
                    if !r.snippet.is_empty() {
                        ui.add(Label::new(RichText::new(truncate(&r.snippet, 320)).size(RESULT).color(TEXT_DIM).line_height(Some((RESULT * 1.5).round()))).wrap());
                    }
                    hit
                })
            });
            let g = ui.fonts_mut(|f| f.layout_no_wrap(format!("{}.", i + 1), FontId::proportional(RESULT), *TEXT_DIM));
            ui.painter().galley(top + vec2(16.0 - g.size().x, (LINE - g.size().y) / 2.0), g, *TEXT_DIM);
            if let Some(l) = hit {
                env.emit(l);
            }
        }
    });
}

// --- WebFetch -----------------------------------------------------------------

fn fetch_arg(b: &ToolBlock, _: &Env<'_>) -> Option<Arg> {
    pick_text(&b.input, &["url", "link"]).map(|u| Arg::Text(truncate(&u, 110)))
}

fn fetch_title(b: &ToolBlock, _: &Env<'_>) -> Option<String> {
    let parts: Vec<String> = [pick_text(&b.input, &["url"]), pick_text(&b.input, &["prompt"])].into_iter().flatten().collect();
    (!parts.is_empty()).then(|| parts.join("\n\n"))
}

/// Même adresse, au passage http→https et à la barre finale près (`sameUrl`).
pub(crate) fn same_url(a: &str, b: &str) -> bool {
    let norm = |u: &str| {
        let t = u.trim();
        let t = if t.len() >= 5 && t[..5].eq_ignore_ascii_case("http:") { format!("https:{}", &t[5..]) } else { t.to_owned() };
        t.trim_end_matches('/').to_owned()
    };
    norm(a) == norm(b)
}

/// Informations d'une page lue.
pub(crate) struct FetchView {
    pub url: String,
    pub title: String,
    pub characters: Option<i64>,
    pub prompt: String,
    /// Adresse d'origine si la page a été redirigée.
    pub redirected_from: Option<String>,
    pub file: Option<String>,
}

pub(crate) fn fetch_view(b: &ToolBlock) -> FetchView {
    let (url0, final_url, title, chars, file) = match disp(b) {
        Some(d) => {
            let s = |k: &str| d.get(k).filter(|v| truthy(Some(v))).map(as_text);
            (s("url"), s("finalUrl"), d.get("title").map(as_text).unwrap_or_default(), num(d.get("characters")), s("file"))
        }
        None => {
            let f = parse_fetch_output(out(b));
            let nz = |s: String| (!s.is_empty()).then_some(s);
            (nz(f.url), None, f.title, f.characters.map(|c| c as f64), nz(f.file))
        }
    };
    let url = final_url.clone().or(url0.clone()).or_else(|| pick_text(&b.input, &["url"])).unwrap_or_default();
    let title = if !title.is_empty() {
        title
    } else {
        let d = domain_of(&url);
        if d.is_empty() { "Page lue".into() } else { d }
    };
    let redirected_from = match (&final_url, &url0) {
        (Some(f), Some(u)) if !same_url(f, u) => Some(u.clone()),
        _ => None,
    };
    FetchView { url, title, characters: chars.map(int), prompt: pick_text(&b.input, &["prompt"]).unwrap_or_default(), redirected_from, file }
}

/// Ligne de résumé : « Titre » · N caractères.
pub(crate) fn fetch_line(v: &FetchView) -> String {
    let chars = match v.characters {
        Some(c) if c > 0 => format!(" · {} caractères", fmt_int(c)),
        _ => String::new(),
    };
    format!("« {} »{chars}", truncate(&v.title, 110))
}

fn fetch_result(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock, _: Status<'_>) {
    let v = fetch_view(b);
    let line = fetch_line(&v);
    result_details(ui, env, "fetch", Tone::Normal, &line, |ui, env| {
        stack(ui, 4.0, |ui| {
            let mut addr = vec![external(&v.url, truncate(&v.url, 140))];
            if let Some(from) = &v.redirected_from {
                addr.push(Seg::Colored(format!(" (redirigée depuis {})", truncate(from, 80)), *TEXT_DIM));
            }
            kv_row(ui, env, "Adresse", &addr);
            if !v.prompt.is_empty() {
                kv_row(ui, env, "Recherche", &[Seg::Text(truncate(&v.prompt, 300))]);
            }
            if let Some(f) = &v.file {
                let seg = env.path_seg(f, None);
                kv_row(ui, env, "Texte complet", &[seg]);
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn urls_compare_without_scheme_upgrade() {
        assert!(same_url("http://ex.org/a/", "https://ex.org/a"));
        assert!(!same_url("https://ex.org/a", "https://ex.org/b"));
    }

    #[test]
    fn fetch_summary() {
        let b = ToolBlock {
            input: json!({"url":"http://ex.org","prompt":"résume"}),
            display: Some(json!({"url":"http://ex.org","finalUrl":"https://www.ex.org/home","title":"Exemple","characters":12345,"file":"C:\\t\\page.md"})),
            ..Default::default()
        };
        let v = fetch_view(&b);
        assert_eq!(fetch_line(&v), "« Exemple » · 12\u{202F}345 caractères");
        assert_eq!(v.redirected_from.as_deref(), Some("http://ex.org"));
        assert_eq!(v.url, "https://www.ex.org/home");
        let b = ToolBlock { input: json!({"url":"https://www.site.fr/x"}), output: Some(String::new()), ..Default::default() };
        assert_eq!(fetch_line(&fetch_view(&b)), "« site.fr »");
    }

    #[test]
    fn search_results_from_text() {
        let b = ToolBlock { output: Some("Web search results:\n\n1. [Titre](https://a.org/x)\n   Un extrait\n2. [Autre](https://b.org)\n".into()), ..Default::default() };
        let r = search_results(&b);
        assert_eq!(r.len(), 2);
        assert_eq!(r[0].snippet, "Un extrait");
    }
}
