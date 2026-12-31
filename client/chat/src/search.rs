//! Recherche dans les discussions, en haut de la barre latérale : le serveur cherche
//! (`GET /api/conversations/search`), les résultats prennent la place de la liste. Une ligne par
//! message trouvé, son extrait avec les mots cherchés mis en valeur ; un clic ou Entrée ouvre la
//! discussion sur ce message. Ctrl+F y mène, Échap referme.

use std::ops::Range;

use egui::text::{CCursor, CCursorRange, LayoutJob, TextFormat, TextWrapping};
use egui::text_edit::TextEditState;
use egui::{CornerRadius, CursorIcon, Frame, Id, Key, Modifiers, Rect, Role, Sense, Stroke, StrokeKind, TextEdit, Ui, WidgetInfo, pos2, vec2};
use hector_core::api::enc;
use hector_core::mentions::fold;
use hector_core::theme::*;
use hector_core::widgets::{self, focus_ring, hover_wash, selection_shape};
use hector_core::{Api, JsonExt, Task, icons, motion, task};
use serde_json::Value;

use crate::format::message_time;
use crate::paint::{self, Ghost};
use crate::sidebar::SideAction;

/// Attente après la dernière frappe.
const DELAY: f64 = 0.18;
/// En dessous, le serveur ne cherche pas.
const MIN_CHARS: usize = 2;
const LIMIT: usize = 30;
/// Texte gardé devant le premier mot trouvé : il reste ainsi dans les deux lignes de l'extrait.
const LEAD: usize = 24;

/// Texte à une ligne et passages trouvés (en octets).
#[derive(Clone, Debug, Default, PartialEq)]
struct Marked {
    text: String,
    marks: Vec<Range<usize>>,
}

impl Marked {
    fn new(text: &str, query: &str) -> Marked {
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        let marks = found_in(&text, query);
        Marked { text, marks }
    }

    /// Coupe le début d'un extrait dont le premier mot trouvé arrive trop loin.
    fn near_first_mark(self, query: &str) -> Marked {
        let Some(first) = self.marks.first() else { return self };
        let before = &self.text[..first.start];
        if before.chars().count() <= LEAD {
            return self;
        }
        let from = before.char_indices().rev().nth(LEAD - 1).map_or(0, |(i, _)| i);
        // Au début d'un mot, si l'un commence là.
        let from = before[from..].find(' ').map_or(from, |i| from + i + 1);
        Marked::new(&format!("…{}", self.text[from..].trim_start_matches('…')), query)
    }

    fn append_to(&self, job: &mut LayoutJob, plain: &TextFormat, hit: &TextFormat) {
        let mut at = 0;
        for m in &self.marks {
            job.append(&self.text[at..m.start], 0.0, plain.clone());
            job.append(&self.text[m.clone()], 0.0, hit.clone());
            at = m.end;
        }
        job.append(&self.text[at..], 0.0, plain.clone());
    }
}

/// Texte comparable : sans accents ni majuscules, une seule apostrophe.
fn plain(s: &str) -> String {
    fold(s).replace(['’', 'ʼ'], "'")
}

/// Passages de `text` que la recherche désigne, sans tenir compte de la casse ni des accents :
/// l'expression entière si elle y est, sinon chacun de ses mots.
fn found_in(text: &str, query: &str) -> Vec<Range<usize>> {
    // Texte plié, et pour chacun de ses octets la place du caractère d'origine.
    let (mut folded, mut from) = (String::new(), Vec::new());
    let mut buf = [0; 4];
    for (i, c) in text.char_indices() {
        // Accent écrit à part (« e » suivi de U+0301) : il appartient à la lettre d'avant.
        if !('\u{300}'..='\u{36f}').contains(&c) {
            folded.push_str(&plain(c.encode_utf8(&mut buf)));
            from.resize(folded.len(), i);
        }
    }
    let end_of = |byte: usize| from.get(byte).copied().unwrap_or(text.len());
    let find = |needle: &str| -> Vec<Range<usize>> { folded.match_indices(needle).map(|(i, m)| from[i]..end_of(i + m.len())).filter(|r| !r.is_empty()).collect() };
    let query = plain(query);
    let phrase = query.split_whitespace().collect::<Vec<_>>().join(" ");
    if phrase.is_empty() {
        return Vec::new();
    }
    let mut all = find(&phrase);
    if all.is_empty() {
        // La ponctuation autour d'un mot n'est pas cherchée ; une lettre seule serait partout.
        let words = phrase.split(' ').map(|w| w.trim_matches(|c: char| !c.is_alphanumeric()));
        all = words.filter(|w| w.chars().nth(1).is_some()).flat_map(find).collect();
    }
    all.sort_by_key(|r| (r.start, r.end));
    let mut out: Vec<Range<usize>> = Vec::new();
    for r in all {
        match out.last_mut() {
            Some(last) if r.start <= last.end => last.end = last.end.max(r.end),
            _ => out.push(r),
        }
    }
    out
}

/// Ligne de résultat : un message trouvé, ou une discussion dont seul le titre correspond.
#[derive(Clone, Debug, PartialEq)]
struct Row {
    conversation: String,
    message: Option<String>,
    /// Titre de la discussion, sur sa première ligne seulement.
    head: Option<Marked>,
    snippet: Option<Marked>,
    /// Écrit par l'utilisateur.
    mine: bool,
    at: i64,
    /// Messages trouvés que le serveur n'a pas détaillés, sous la dernière ligne d'une discussion.
    more: i64,
    label: String,
}

fn rows(v: &Value, query: &str) -> Vec<Row> {
    let mut out = Vec::new();
    for c in v.as_array().into_iter().flatten() {
        let conversation = c.str_of("conversationId");
        if conversation.is_empty() {
            continue;
        }
        let title = Marked::new(c.str_of("title"), query);
        let matches = c.arr_of("matches");
        let mut head = Some(title.clone());
        if matches.is_empty() {
            let label = title.text.clone();
            out.push(Row { conversation: conversation.into(), message: None, head: head.take(), snippet: None, mine: false, at: c.i64_of("updatedAt").unwrap_or(0), more: 0, label });
        }
        for m in matches {
            let snippet = Marked::new(m.str_of("snippet"), query).near_first_mark(query);
            out.push(Row {
                conversation: conversation.into(),
                message: m.opt_str("messageId").map(str::to_owned),
                head: head.take(),
                label: format!("{} — {}", title.text, snippet.text),
                snippet: Some(snippet),
                mine: m.str_of("role") == "user",
                at: m.i64_of("createdAt").unwrap_or(0),
                more: 0,
            });
        }
        if let Some(last) = out.last_mut() {
            last.more = c.i64_of("count").unwrap_or(0).saturating_sub(matches.len() as i64).max(0);
        }
    }
    out
}

struct Results {
    query: String,
    rows: Result<Vec<Row>, String>,
}

/// Recherche de la barre latérale.
#[derive(Default)]
pub struct Search {
    query: String,
    focus: bool,
    /// Texte tapé, et depuis quand.
    wanted: String,
    since: f64,
    /// Texte demandé au serveur ; la réponse à un autre est abandonnée avec sa tâche.
    asked: String,
    task: Option<Task<Result<Value, String>>>,
    results: Option<Results>,
    /// Résultats arrivés, polices pas encore vérifiées.
    fresh: bool,
    active: usize,
    reveal: bool,
}

impl Search {
    /// Une recherche est-elle à l'écran, à la place de la liste ?
    pub fn is_open(&self) -> bool {
        !self.query.trim().is_empty()
    }

    fn close(&mut self) {
        *self = Search::default();
    }

    fn found(&self) -> &[Row] {
        self.results.as_ref().and_then(|r| r.rows.as_deref().ok()).unwrap_or_default()
    }

    /// Ce qu'il faut demander au serveur maintenant ; `Err` : secondes d'attente qui restent.
    fn due(&mut self, now: f64) -> Result<Option<String>, f64> {
        let wanted = self.query.split_whitespace().collect::<Vec<_>>().join(" ");
        if wanted.chars().count() < MIN_CHARS {
            (self.task, self.results) = (None, None);
            self.asked.clear();
            self.wanted = wanted;
            return Ok(None);
        }
        if wanted != self.wanted {
            (self.wanted, self.since) = (wanted, now);
        }
        if self.wanted == self.asked {
            return Ok(None);
        }
        // Le texte a changé : la réponse au précédent ne servirait plus.
        self.task = None;
        let left = self.since + DELAY - now;
        if left > 0.0 {
            return Err(left);
        }
        self.asked = self.wanted.clone();
        Ok(Some(self.asked.clone()))
    }

    fn receive(&mut self, result: Result<Value, String>) {
        let query = self.asked.clone();
        self.results = Some(Results { rows: result.map(|v| rows(&v, &query)), query });
        (self.active, self.reveal, self.fresh) = (0, true, true);
    }

    /// Textes des résultats qui viennent d'arriver : leurs écritures ont peut-être besoin
    /// d'une police de plus.
    pub fn new_texts(&mut self) -> impl Iterator<Item = &str> {
        let fresh = std::mem::take(&mut self.fresh);
        self.found().iter().filter(move |_| fresh).map(|r| r.label.as_str())
    }

    fn poll(&mut self, ctx: &egui::Context, api: &Api) {
        match self.due(motion::now(ctx)) {
            Ok(Some(q)) => {
                let (api, path) = (api.clone(), format!("/api/conversations/search?q={}&limit={LIMIT}", enc(&q)));
                self.task = Some(Task::spawn(ctx, move || api.get(&path).map_err(|e| e.message)));
            }
            Ok(None) => {}
            Err(left) => ctx.request_repaint_after(std::time::Duration::from_secs_f64(left)),
        }
        if let Some(r) = task::poll(&mut self.task) {
            self.receive(r);
        }
    }

    fn open_row(&self, i: usize) -> Option<SideAction> {
        self.found().get(i).map(|r| SideAction::OpenFound { conversation: r.conversation.clone(), message: r.message.clone() })
    }

    /// Champ de recherche. Flèches et Entrée parcourent les résultats sans le quitter.
    /// `covered` : un menu est ouvert par-dessus, le clavier est à lui.
    pub fn field(&mut self, ui: &mut Ui, api: &Api, covered: bool, actions: &mut Vec<SideAction>) {
        let id = Id::unique("chat-search");
        let covered = covered || ui.ctx().any_popup_open() || ui.memory(|m| m.top_modal_layer().is_some());
        if !covered && ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::F)) {
            self.focus = true;
        }
        let focused = ui.memory(|m| m.has_focus(id));
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 30.0), Sense::hover());
        ui.painter().rect(rect, CornerRadius::same(RADIUS_SM), BG, Stroke::new(1.0, BORDER), StrokeKind::Inside);
        widgets::focus_glow(ui, rect, RADIUS_SM, id, focused);
        icons::paint_centered(ui, pos2(rect.left() + 9.0 + 7.0, rect.center().y), 14.0, "search", MUTED);
        // À droite : le raccourci, puis la croix dès qu'il y a quelque chose à effacer.
        let mut right = rect.right() - 6.0;
        let mut clear = false;
        if !self.query.is_empty() {
            let r = Rect::from_center_size(pos2(right - 10.0, rect.center().y), vec2(20.0, 20.0));
            clear = Ghost { tip: Some("Effacer (Échap)"), icon_size: 13.0, radius: RADIUS_XS, ..Ghost::new("x", "Effacer la recherche") }.show_at(ui, r, Id::unique("chat-search-clear")).clicked();
            right = r.left() - 4.0;
        } else if !focused {
            let r = Rect::from_center_size(pos2(right - 23.0, rect.center().y), vec2(46.0, 18.0));
            widgets::kbd(ui, r, "Ctrl+F", 10.5, MUTED, false);
            right = r.left() - 4.0;
        }
        let n = self.found().len();
        if focused && n > 0 {
            for (key, by) in [(Key::ArrowDown, 1), (Key::ArrowUp, n - 1)] {
                if ui.input_mut(|i| i.consume_key(Modifiers::NONE, key)) {
                    self.active = (self.active + by) % n;
                    self.reveal = true;
                }
            }
        }
        let place = Rect::from_min_max(pos2(rect.left() + 9.0 + 14.0 + 6.0, rect.top() + 1.0), pos2(right, rect.bottom() - 1.0));
        let mut child = paint::child(ui, place, egui::Layout::left_to_right(egui::Align::Center));
        // Le thème impose 30 px aux widgets : le champ prend la hauteur de sa ligne, centrée.
        child.spacing_mut().interact_size.y = 0.0;
        let edit = TextEdit::singleline(&mut self.query)
            .id(id)
            .frame(Frame::NONE)
            .margin(egui::Margin::ZERO)
            .font(body(13.0))
            .text_color(*TEXT)
            .hint_text(egui::RichText::new("Rechercher…").size(13.0).color(MUTED))
            .desired_width(place.width());
        let resp = child.add(edit).accessible_name("Rechercher dans les discussions");
        if std::mem::take(&mut self.focus) {
            resp.request_focus();
            // Une recherche déjà là est sélectionnée : la frappe la remplace.
            let mut state = TextEditState::load(ui.ctx(), id).unwrap_or_default();
            state.cursor.set_char_range(Some(CCursorRange::two(CCursor::new(0), CCursor::new(self.query.chars().count()))));
            state.store(ui.ctx(), id);
        }
        if resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
            actions.extend(self.open_row(self.active));
            resp.request_focus();
        }
        // Échap ferme la recherche depuis le champ, ou de n'importe où si rien d'autre ne l'attend.
        let ours = resp.lost_focus() || (self.is_open() && !covered && !ui.ctx().text_edit_focused());
        if clear || (ours && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape))) {
            self.close();
            self.focus = clear;
        }
        self.poll(ui.ctx(), api);
    }

    /// Résultats, à la place de la liste des discussions.
    pub fn list(&mut self, ui: &mut Ui, actions: &mut Vec<SideAction>) {
        let Some(results) = &self.results else {
            let short = self.wanted.chars().count() < MIN_CHARS;
            message(ui, if short { "Tapez au moins deux caractères." } else { "Recherche…" });
            return;
        };
        let rows = match &results.rows {
            Ok(rows) if rows.is_empty() => {
                message(ui, &format!("Aucun résultat pour « {} ».", results.query));
                return;
            }
            Ok(rows) => rows,
            Err(e) => {
                message(ui, &format!("Recherche impossible : {e}"));
                ui.vertical_centered(|ui| {
                    if widgets::Btn::ghost("Réessayer").small().show(ui).clicked() {
                        self.asked.clear();
                        self.results = None;
                    }
                });
                return;
            }
        };
        let mut opened = None;
        for (i, row) in rows.iter().enumerate() {
            if i > 0 && row.head.is_some() {
                ui.add_space(6.0);
            }
            let active = i == self.active;
            let resp = result_row(ui, row, i, active);
            if active && std::mem::take(&mut self.reveal) {
                resp.scroll_to_me(None);
            }
            if resp.clicked() {
                opened = Some(i);
                actions.push(SideAction::OpenFound { conversation: row.conversation.clone(), message: row.message.clone() });
            }
            if row.more > 0 {
                let text = if row.more == 1 { "et 1 autre message".to_owned() } else { format!("et {} autres messages", row.more) };
                let g = paint::one_line(ui, &text, body(12.0), MUTED, ui.available_width() - 20.0);
                let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), g.size().y + 6.0), Sense::hover());
                resp.widget_info(|| WidgetInfo::labeled(Role::Label, true, &text));
                paint::galley_left_center(ui, r.left() + 10.0, r.center().y, g, MUTED);
            }
        }
        if let Some(i) = opened {
            self.active = i;
        }
    }
}

/// Message à la place des résultats, centré.
fn message(ui: &mut Ui, text: &str) {
    ui.add_space(12.0);
    ui.vertical_centered(|ui| {
        ui.set_max_width(ui.available_width() - 16.0);
        ui.add(egui::Label::new(egui::RichText::new(text).size(13.0).color(MUTED)).wrap().halign(egui::Align::Center));
    });
    ui.add_space(8.0);
}

/// Un résultat : titre et date, puis l'extrait sur deux lignes au plus.
fn result_row(ui: &mut Ui, row: &Row, i: usize, active: bool) -> egui::Response {
    const PAD: egui::Vec2 = vec2(10.0, 6.0);
    let width = ui.available_width();
    let inner = width - 2.0 * PAD.x;
    let date = paint::one_line(ui, &message_time(row.at), body(11.0), MUTED, 90.0);
    let hit = |size| TextFormat { background: ACCENT.gamma_multiply(0.3), ..TextFormat::simple(strong(size), *ON_ACCENT_SOFT) };
    let title = row.head.as_ref().map(|t| {
        let mut job = LayoutJob::default();
        t.append_to(&mut job, &TextFormat::simple(strong(13.0), *TEXT), &hit(13.0));
        job.wrap = TextWrapping::truncate_at_width(inner - date.size().x - 8.0);
        ui.fonts_mut(|f| f.layout_job(job))
    });
    let snippet = row.snippet.as_ref().map(|s| {
        let mut job = LayoutJob::default();
        if row.mine {
            job.append("Vous : ", 0.0, TextFormat::simple(body(12.5), *MUTED));
        }
        s.append_to(&mut job, &TextFormat::simple(body(12.5), *TEXT_DIM), &hit(12.5));
        job.wrap = TextWrapping { max_width: inner, max_rows: 2, break_anywhere: false, ..Default::default() };
        ui.fonts_mut(|f| f.layout_job(job))
    });
    let title_h = title.as_ref().map_or(0.0, |g| g.size().y + if snippet.is_some() { 3.0 } else { 0.0 });
    let height = 2.0 * PAD.y + title_h + snippet.as_ref().map_or(0.0, |g| g.size().y);
    let (_, rect) = ui.allocate_space(vec2(width, height));
    let resp = ui.interact(rect, Id::unique(("chat-found", i)), Sense::click());
    resp.widget_info(|| WidgetInfo::selected(Role::Button, true, active, &row.label));
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    if active {
        ui.painter().add(selection_shape(rect, RADIUS_SM, 1.0));
    } else {
        hover_wash(ui, &resp, rect, RADIUS_SM, resp.hovered());
    }
    focus_ring(ui, &resp, RADIUS_SM);
    let min = rect.min + PAD;
    if let Some(g) = title {
        let y = min.y + (g.size().y - date.size().y) / 2.0;
        ui.painter().galley(pos2(rect.right() - PAD.x - date.size().x, y), date, *MUTED);
        ui.painter().galley(min, g, *TEXT);
    }
    if let Some(g) = snippet {
        ui.painter().galley(min + vec2(0.0, title_h), g, *TEXT_DIM);
    }
    resp
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn shown(text: &str, query: &str) -> Vec<String> {
        found_in(text, query).into_iter().map(|r| text[r].to_owned()).collect()
    }

    #[test]
    fn words_are_found_whatever_their_accents_and_case() {
        assert_eq!(shown("Le Résumé du résume", "resume"), ["Résumé", "résume"]);
        assert_eq!(shown("Cafe\u{301} noir", "café"), ["Cafe\u{301}"], "accent écrit à part");
        assert_eq!(shown("Un cœur, un COEUR", "coeur"), ["cœur", "COEUR"]);
        assert_eq!(shown("heure à Tokyo", "Tokyo  heure"), ["heure", "Tokyo"], "mots séparés");
        assert_eq!(shown("l’heure d’été, heure d’hiver", "heure d’hiver"), ["heure d’hiver"], "l'expression entière l'emporte");
        assert_eq!(shown("L’été, à midi", "l'ete midi à"), ["L’été", "midi"], "apostrophe droite, lettre seule");
        assert_eq!(shown("rien", "tout"), Vec::<String>::new());
        assert_eq!(shown("rien", "  "), Vec::<String>::new());
    }

    #[test]
    fn a_far_match_is_brought_into_view() {
        let long = format!("{} la clé du problème est ici", "bla ".repeat(40));
        let m = Marked::new(&long, "cle").near_first_mark("cle");
        assert!(m.text.starts_with("…bla") && m.text.ends_with("est ici"), "{}", m.text);
        assert!(m.marks[0].start < 2 * LEAD);
        assert_eq!(&m.text[m.marks[0].clone()], "clé");
        let near = Marked::new("La clé est ici", "cle");
        assert_eq!(near.clone().near_first_mark("cle"), near);
    }

    #[test]
    fn server_results_become_rows() {
        let v = json!([
            {"conversationId": "a", "title": "Voyage à Tokyo", "projectId": null, "updatedAt": 5, "count": 7, "matches": [
                {"messageId": "m1", "role": "user", "snippet": "Quelle heure\nà Tokyo ?", "createdAt": 1},
                {"messageId": "m2", "role": "assistant", "snippet": "Il est 15 h à Tokyo.", "createdAt": 2}]},
            {"conversationId": "b", "title": "Tokyo", "updatedAt": 9, "count": 0, "matches": []},
            {"title": "sans identifiant"}
        ]);
        let r = rows(&v, "tokyo");
        assert_eq!(r.iter().map(|r| (r.conversation.as_str(), r.message.as_deref(), r.head.is_some(), r.mine, r.at, r.more)).collect::<Vec<_>>(), [
            ("a", Some("m1"), true, true, 1, 0),
            ("a", Some("m2"), false, false, 2, 5),
            ("b", None, true, false, 9, 0),
        ]);
        assert_eq!(r[0].label, "Voyage à Tokyo — Quelle heure à Tokyo ?");
        assert!(rows(&json!({"error": "?"}), "x").is_empty());
    }

    #[test]
    fn typing_waits_then_asks_once_and_drops_stale_answers() {
        let mut s = Search { query: "t".into(), ..Default::default() };
        assert_eq!(s.due(0.0), Ok(None), "trop court");
        s.query = "to".into();
        assert!(s.due(1.0).is_err(), "la frappe continue peut-être");
        s.query = "tok".into();
        assert!(s.due(1.1).is_err_and(|left| left > 0.17), "l'attente repart à chaque frappe");
        assert_eq!(s.due(1.3), Ok(Some("tok".into())));
        assert_eq!(s.due(1.4), Ok(None), "une seule demande par texte");
        s.task = Some(Task::ready(Ok(json!([]))));
        s.query = "toky".into();
        assert!(s.due(1.5).is_err());
        assert!(s.task.is_none(), "la réponse à « tok » ne compte plus");
        // Effacé : tout repart de zéro.
        s.query.clear();
        assert_eq!(s.due(1.6), Ok(None));
        assert!(!s.is_open() && s.asked.is_empty());
    }
}
