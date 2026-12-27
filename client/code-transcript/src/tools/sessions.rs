//! Sessions passées : SessionSearch (recherche, sessions récentes, lecture d'une session).
//! Données : `display` de l'outil ({ mode, query, project, total, sessions } ou
//! { mode: "read", session, from, to, total, files }).

use egui::Ui;
use hector_code_model::ToolBlock;
use hector_code_model::format::{as_text, plural, truncate};
use hector_core::theme::*;
use hector_core::util::relative_time;
use serde_json::Value;

use super::*;
use crate::common::*;
use crate::env::Env;
use crate::rich::{self, RichStyle, Seg};
use crate::style::*;
use crate::tool::{Arg, GENERIC, Renderer, Status};

pub(crate) fn renderer(name: &str) -> Option<&'static Renderer> {
    (name == "SessionSearch").then_some(&SESSION_SEARCH)
}

const SESSION_SEARCH: Renderer = Renderer { arg: Some(session_arg), badge: Some(project_badge), result: session_result, ..GENERIC };

/// Session d'une liste, telle qu'affichée.
#[derive(Clone, Debug, PartialEq, Default)]
pub(crate) struct PastSession {
    pub title: String,
    /// « hier », « 3 mars ».
    pub date: String,
    /// Nom du dossier, quand la recherche porte sur tous les projets.
    pub folder: String,
    pub excerpt: String,
}

fn past_session(v: &Value, all_projects: bool) -> PastSession {
    let s = |k: &str| v.get(k).map(as_text).unwrap_or_default();
    let title = s("title");
    let root = s("root");
    PastSession {
        title: if title.trim().is_empty() { "Session sans titre".to_owned() } else { truncate(title.trim(), 120) },
        date: finite(v.get("updatedAt")).filter(|n| *n > 0.0).map(|n| relative_time(n as i64)).unwrap_or_default(),
        folder: if all_projects { root.trim_end_matches(['\\', '/']).rsplit(['\\', '/']).next().unwrap_or_default().to_owned() } else { String::new() },
        excerpt: truncate(s("excerpt").trim(), 220),
    }
}

/// Résultat, pour le rendu et les tests.
#[derive(Debug, PartialEq)]
pub(crate) enum SessionView {
    /// Ligne discrète (rien trouvé…).
    Muted(String),
    /// Session lue : une ligne.
    Read(String),
    List { text: String, sessions: Vec<PastSession> },
}

/// None : `display` absent (rendu générique).
pub(crate) fn session_view(b: &ToolBlock) -> Option<SessionView> {
    let mode = dstr(b, "mode")?;
    let count = |k: &str| finite(dget(b, k)).map_or(0, int);
    let total = count("total");
    if mode == "read" {
        let (from, to) = (count("from"), count("to"));
        if total == 0 {
            return Some(SessionView::Muted("Session vide".into()));
        }
        if to < from.max(1) {
            return Some(SessionView::Muted("Aucun message à cette position".into()));
        }
        let mut text = if from == to { format!("Session lue : message {from} sur {total}") } else { format!("Session lue : messages {from} à {to} sur {total}") };
        if let Some(t) = dget(b, "session").and_then(|s| finite(s.get("updatedAt"))).filter(|n| *n > 0.0) {
            text.push_str(&format!(" · {}", relative_time(t as i64)));
        }
        let files = count("files");
        if files > 0 {
            text.push_str(&format!(" · {}", plural(files, "fichier modifié", "fichiers modifiés")));
        }
        return Some(SessionView::Read(text));
    }
    let all = all_projects(b);
    let sessions: Vec<PastSession> = dget(b, "sessions").and_then(Value::as_array).map(|a| a.iter().filter(|v| v.is_object()).map(|v| past_session(v, all)).collect()).unwrap_or_default();
    let shown = sessions.len() as i64;
    let mut text = match (mode, shown, total) {
        ("recent", 0, _) => "Aucune autre session".to_owned(),
        ("recent", ..) => plural(shown, "session récente", "sessions récentes"),
        (_, 0, 0) => "Aucune session trouvée".to_owned(),
        (_, 0, _) => "Aucune autre session trouvée".to_owned(),
        _ => plural(total.max(shown), "session trouvée", "sessions trouvées"),
    };
    if mode != "recent" && shown > 0 && shown < total {
        text.push_str(&format!(" · {}", plural(shown, "affichée", "affichées")));
    }
    if truthy(dget(b, "partial")) {
        text.push_str(" · recherche incomplète");
    }
    Some(if sessions.is_empty() { SessionView::Muted(text) } else { SessionView::List { text, sessions } })
}

fn all_projects(b: &ToolBlock) -> bool {
    dstr(b, "project").or_else(|| pick_str(&b.input, &["project"])) == Some("all")
}

/// Titre de la session lue (son identifiant tant qu'elle n'est pas trouvée), mots cherchés,
/// sinon « sessions récentes ».
fn session_arg(b: &ToolBlock, _: &Env<'_>) -> Option<Arg> {
    let title = dget(b, "session").and_then(|s| pick_text(s, &["title"]));
    let text = title.or_else(|| pick_text(&b.input, &["session"])).or_else(|| pick_text(&b.input, &["query"])).filter(|t| !t.trim().is_empty());
    Some(Arg::Text(text.map_or_else(|| "sessions récentes".to_owned(), |t| truncate(t.trim(), 120))))
}

fn project_badge(b: &ToolBlock, _: &Env<'_>) -> Option<String> {
    all_projects(b).then(|| "tous les projets".to_owned())
}

fn session_result(ui: &mut Ui, env: &mut Env<'_>, b: &ToolBlock, st: Status<'_>) {
    match session_view(b) {
        None => (GENERIC.result)(ui, env, b, st),
        Some(SessionView::Muted(t)) => result_line(ui, env, Tone::Muted, &[Seg::Text(t)]),
        Some(SessionView::Read(t)) => result_line(ui, env, Tone::Normal, &[Seg::Text(t)]),
        Some(SessionView::List { text, sessions }) => result_details(ui, env, "sessions", Tone::Normal, &text, |ui, _| {
            stack(ui, 6.0, |ui| {
                for s in &sessions {
                    let details: Vec<&str> = [s.date.as_str(), s.folder.as_str()].into_iter().filter(|t| !t.is_empty()).collect();
                    let mut segs = vec![Seg::Text(s.title.clone())];
                    if !details.is_empty() {
                        segs.push(Seg::Colored(format!(" · {}", details.join(" · ")), *TEXT_DIM));
                    }
                    stack(ui, 0.0, |ui| {
                        rich::show(ui, &segs, RichStyle::new(RESULT, TEXT, LINE));
                        if !s.excerpt.is_empty() {
                            rich::show(ui, &[Seg::Text(s.excerpt.clone())], RichStyle::new(RESULT, TEXT_DIM, LINE));
                        }
                    });
                }
            });
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, Modifiers, PointerButton, Pos2, RawInput, Rect, Shape, vec2};
    use hector_code_model::ToolStatus;
    use serde_json::json;

    fn block(input: Value, display: Value) -> ToolBlock {
        ToolBlock { name: "SessionSearch".into(), input, display: (!display.is_null()).then_some(display), output: Some("sortie du modèle".into()), ..Default::default() }
    }

    fn view(display: Value) -> SessionView {
        session_view(&block(json!({}), display)).expect("display")
    }

    fn found(days: i64) -> Value {
        let at = hector_core::util::now_ms() - days * 86_400_000 - 60_000;
        json!({"id":"a","title":"Terminal intégré","root":"C:\\Projets\\démo\\","updatedAt":at,"messages":4,"excerpt":"Ajoute des onglets au terminal"})
    }

    fn arg(b: &ToolBlock) -> String {
        match session_arg(b, &crate::env::test_env()) {
            Some(Arg::Text(t)) => t,
            _ => panic!("argument en texte"),
        }
    }

    #[test]
    fn list_labels() {
        let SessionView::List { text, sessions } = view(json!({"mode":"search","project":"current","total":1,"sessions":[found(1)]})) else { panic!() };
        assert_eq!(text, "1 session trouvée");
        assert_eq!(sessions, [PastSession { title: "Terminal intégré".into(), date: "hier".into(), folder: String::new(), excerpt: "Ajoute des onglets au terminal".into() }]);
        let SessionView::List { text, sessions } = view(json!({"mode":"search","project":"all","total":12,"partial":true,"sessions":[found(3), found(4), "x"]})) else { panic!() };
        assert_eq!(text, "12 sessions trouvées · 2 affichées · recherche incomplète");
        assert_eq!((sessions[0].date.as_str(), sessions[0].folder.as_str()), ("il y a 3 jours", "démo"));
        let SessionView::List { text, sessions } = view(json!({"mode":"recent","total":2,"sessions":[found(0), {}]})) else { panic!() };
        assert_eq!(text, "2 sessions récentes");
        assert_eq!(sessions[1], PastSession { title: "Session sans titre".into(), ..Default::default() });
        assert_eq!(view(json!({"mode":"search","total":0,"sessions":[]})), SessionView::Muted("Aucune session trouvée".into()));
        assert_eq!(view(json!({"mode":"search","total":3,"sessions":[]})), SessionView::Muted("Aucune autre session trouvée".into()));
        assert_eq!(view(json!({"mode":"recent","total":0,"sessions":[]})), SessionView::Muted("Aucune autre session".into()));
        assert_eq!(session_view(&block(json!({}), Value::Null)), None);
    }

    #[test]
    fn read_labels() {
        let read = |from: i64, to: i64, total: i64| view(json!({"mode":"read","session":{"title":"T","updatedAt":found(1)["updatedAt"]},"from":from,"to":to,"total":total,"files":if from == 1 { 3 } else { 0 }}));
        assert_eq!(read(1, 10, 24), SessionView::Read("Session lue : messages 1 à 10 sur 24 · hier · 3 fichiers modifiés".into()));
        assert_eq!(read(4, 4, 24), SessionView::Read("Session lue : message 4 sur 24 · hier".into()));
        assert_eq!(read(0, 0, 24), SessionView::Muted("Aucun message à cette position".into()));
        assert_eq!(read(0, 0, 0), SessionView::Muted("Session vide".into()));
    }

    #[test]
    fn header_argument_and_badge() {
        let env = crate::env::test_env();
        assert_eq!(arg(&block(json!({"query":" onglets du terminal "}), Value::Null)), "onglets du terminal");
        assert_eq!(arg(&block(json!({"project":"current"}), Value::Null)), "sessions récentes");
        // Session lue : l'identifiant pendant l'appel, le titre ensuite.
        assert_eq!(arg(&block(json!({"session":"3f2a91bc","query":"x"}), Value::Null)), "3f2a91bc");
        assert_eq!(arg(&block(json!({"session":"3f2a91bc"}), json!({"mode":"read","session":{"title":"Terminal intégré"}}))), "Terminal intégré");
        assert_eq!(project_badge(&block(json!({"project":"all"}), Value::Null), &env).as_deref(), Some("tous les projets"));
        assert_eq!(project_badge(&block(json!({"project":"current"}), Value::Null), &env), None);
    }

    /// Textes dessinés, avec leur position.
    fn texts(shape: &Shape, out: &mut Vec<(String, Pos2)>) {
        match shape {
            Shape::Vec(v) => v.iter().for_each(|s| texts(s, out)),
            Shape::Text(t) => out.push((t.galley.text().to_owned(), t.pos)),
            _ => {}
        }
    }

    /// Dessine le résultat hors écran pendant quelques images.
    fn draw(ctx: &egui::Context, b: &ToolBlock, events: Vec<Vec<Event>>) -> Vec<(String, Pos2)> {
        let r = renderer(&b.name).expect("rendu de SessionSearch");
        let mut drawn = Vec::new();
        for (i, events) in events.into_iter().chain((0..12).map(|_| Vec::new())).enumerate() {
            let time = ctx.input(|i| i.time) + if i == 0 { 1.0 } else { 0.1 };
            let input = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(720.0, 480.0))), time: Some(time), events, ..Default::default() };
            let mut full = ctx.run_ui(input, |ui| {
                let mut env = crate::env::test_env();
                (r.result)(ui, &mut env, b, Status { status: &ToolStatus::Success, headless: false });
            });
            full.textures_delta.clear(); // rien n'est envoyé à une carte graphique
            drawn.clear();
            full.shapes.iter().for_each(|s| texts(&s.shape, &mut drawn));
        }
        drawn
    }

    #[test]
    fn results_fold_and_unfold() {
        let ctx = egui::Context::default();
        hector_core::install(&ctx);
        let b = block(json!({"query":"terminal","project":"all"}), json!({"mode":"search","project":"all","total":2,"sessions":[found(1), found(3)]}));
        let has = |drawn: &[(String, Pos2)], t: &str| drawn.iter().any(|(d, _)| d.contains(t));

        let closed = draw(&ctx, &b, vec![]);
        let (_, at) = closed.iter().find(|(t, _)| t == "2 sessions trouvées").expect("résumé").clone();
        assert!(!has(&closed, "Terminal intégré"), "liste repliée au départ : {closed:?}");

        let p = at + vec2(20.0, 8.0);
        let button = |pressed| Event::PointerButton { pos: p, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        let open = draw(&ctx, &b, vec![vec![Event::PointerMoved(p)], vec![button(true)], vec![button(false)]]);
        for t in ["Terminal intégré · hier · démo", "Terminal intégré · il y a 3 jours · démo", "Ajoute des onglets au terminal"] {
            assert!(has(&open, t), "{t} absent de {open:?}");
        }

        let none = draw(&ctx, &block(json!({"query":"x"}), json!({"mode":"search","total":0,"sessions":[]})), vec![]);
        assert!(has(&none, "Aucune session trouvée"));
        // Sans `display` (session d'une version plus ancienne) : sortie brute.
        assert!(has(&draw(&ctx, &block(json!({}), Value::Null), vec![]), "sortie du modèle"));
    }
}
