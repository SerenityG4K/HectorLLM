//! Le texte dicté dans une zone de saisie : il se réécrit sur place à chaque aperçu, comme un
//! seul collage (une seule étape d'annulation), et peut se retirer d'un coup.

use egui::text::{CCursor, CCursorRange};
use egui::text_edit::TextEditState;
use egui::{Context, Id, TextEdit};
use std::ops::Range;

type Undoer = egui::util::undoer::Undoer<(CCursorRange, String)>;

pub(super) struct Draft {
    before: String,
    /// La sélection que la dictée remplace.
    replaced: String,
    after: String,
    /// Texte dicté tel qu'il est écrit, espaces autour comprises.
    written: String,
    /// Place du texte dicté dans `written`, sans ces espaces (octets).
    said: Range<usize>,
    /// Curseur et annulation d'avant la dictée.
    start: CCursorRange,
    undo: Undoer,
    /// Curseur laissé par la dernière écriture : ailleurs, c'est l'utilisateur qui l'a déplacé.
    left: Option<CCursorRange>,
    /// La suite d'un texte que l'utilisateur corrige : son curseur ne la suit pas.
    resumed: bool,
}

fn chars(s: &str) -> usize {
    s.chars().count()
}

fn caret(at: usize) -> CCursorRange {
    CCursorRange::one(CCursor::new(at))
}

fn cursor(state: &TextEditState, text: &str) -> CCursorRange {
    state.cursor.char_range().unwrap_or(caret(chars(text)))
}

impl Draft {
    /// Au curseur (ou à la place de la sélection) de la zone `input` ; sans curseur connu, à la
    /// fin. `at` : à cette position plutôt, sans y emmener le curseur.
    pub fn new(ctx: &Context, input: Id, text: &str, at: Option<usize>) -> Self {
        let state = TextEdit::load_state(ctx, input).unwrap_or_default();
        let start = at.map_or_else(|| cursor(&state, text), caret);
        let range = start.as_sorted_char_range();
        let all: Vec<char> = text.chars().collect();
        let (from, to) = (range.start.0.min(all.len()), range.end.0.min(all.len()));
        let replaced: String = all[from..to].iter().collect();
        Draft { before: all[..from].iter().collect(), written: replaced.clone(), replaced, after: all[to..].iter().collect(), said: 0..0, start, undo: state.undoer(), left: at.is_none().then_some(start), resumed: at.is_some() }
    }

    fn shown(&self) -> String {
        format!("{}{}{}", self.before, self.written, self.after)
    }

    /// Suit ce que l'utilisateur a changé autour du texte dicté. Faux s'il l'a touché, lui.
    pub fn follow(&mut self, text: &str) -> bool {
        let (head, tail) = (self.before.len() + self.written.len(), self.written.len() + self.after.len());
        if text.len() == self.before.len() + tail && text == self.shown() {
            return true;
        }
        if text.starts_with(&self.before) && text[self.before.len()..].starts_with(&self.written) {
            self.after = text[head..].to_owned();
        } else if text.ends_with(&self.after) && text[..text.len() - self.after.len()].ends_with(&self.written) {
            self.before = text[..text.len() - tail].to_owned();
            self.start = caret(chars(&self.before));
        } else {
            return false;
        }
        true
    }

    /// Fin du texte dicté dans une saisie que l'utilisateur a corrigée (en caractères).
    pub fn end_in(&self, text: &str) -> Option<usize> {
        text.strip_suffix(&self.after).map(chars)
    }

    /// Remplace le texte dicté. Le curseur le suit, sauf si l'utilisateur l'a mis ailleurs.
    pub fn write(&mut self, ctx: &Context, input: Id, text: &mut String, dictated: &str) {
        self.set(ctx, input, text, dictated, false);
    }

    /// Dernière écriture : la dictée devient une étape d'annulation.
    pub fn finish(mut self, ctx: &Context, input: Id, text: &mut String, dictated: &str) {
        self.set(ctx, input, text, dictated, true);
    }

    /// Retire tout ce que la dictée a écrit, si la saisie n'a pas changé depuis.
    pub fn restore(mut self, ctx: &Context, input: Id, text: &mut String) {
        if !self.follow(text) {
            return;
        }
        self.set(ctx, input, text, "", false);
    }

    fn set(&mut self, ctx: &Context, input: Id, text: &mut String, dictated: &str, last: bool) {
        let mut state = TextEdit::load_state(ctx, input).unwrap_or_default();
        let (start, old_end) = (chars(&self.before), chars(&self.before) + chars(&self.written));
        let (written, said) = spaced(&self.before, dictated, &self.after);
        let now = cursor(&state, text);
        let place = |c: CCursorRange| (c.primary.index.0, c.secondary.index.0);
        // À la fin, un curseur resté là où la correction l'avait laissé rejoint le bout du texte.
        let ours = self.left.is_some_and(|l| place(now) == place(l)) || (last && self.resumed && place(now) == (start, start));
        let base = format!("{}{}{}", self.before, self.replaced, self.after);
        self.said = said;
        self.written = if dictated.trim().is_empty() { self.replaced.clone() } else { written };
        *text = self.shown();
        let end = start + chars(&self.written);
        let to = if dictated.trim().is_empty() {
            self.start
        } else {
            let end = caret(start + chars(&self.written[..self.said.end]));
            self.left = Some(end);
            end
        };
        let moved = |at: usize| if at <= start { at } else if at >= old_end { at - old_end + end } else { at.min(end) };
        let to = if ours { to } else { CCursorRange::two(CCursor::new(moved(now.secondary.index.0)), CCursor::new(moved(now.primary.index.0))) };
        // Les aperçus n'entrent pas dans l'historique : Ctrl+Z retire la dictée d'un coup.
        let mut undo = self.undo.clone();
        if last {
            undo.add_undo(&(self.start, base));
            undo.add_undo(&(to, text.clone()));
        }
        state.set_undoer(undo);
        state.cursor.set_char_range(Some(to));
        state.store(ctx, input);
    }

    /// Place (en octets de la saisie) des derniers `len` octets du texte dicté.
    pub fn end_range(&self, len: usize) -> Range<usize> {
        let end = self.before.len() + self.said.end;
        end - len.min(self.said.len())..end
    }
}

/// Le texte dicté avec les espaces qui manquent autour, et sa place entre elles (octets).
fn spaced(before: &str, dictated: &str, after: &str) -> (String, Range<usize>) {
    let dictated = dictated.trim();
    if dictated.is_empty() {
        return (String::new(), 0..0);
    }
    let joins = |c: char| c.is_whitespace() || "([{«“‘'’/-".contains(c);
    let closes = |c: char| c.is_whitespace() || ".,;:!?…)]}»”/-".contains(c);
    let lead = if before.chars().next_back().is_some_and(|c| !joins(c)) && !dictated.starts_with(['.', ',', '…', ')']) { " " } else { "" };
    let trail = if after.chars().next().is_some_and(|c| !closes(c)) { " " } else { "" };
    (format!("{lead}{dictated}{trail}"), lead.len()..lead.len() + dictated.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn field(ctx: &Context, at: Range<usize>) -> Id {
        let id = Id::unique("essai");
        let mut st = TextEditState::default();
        st.cursor.set_char_range(Some(CCursorRange::two(CCursor::new(at.start), CCursor::new(at.end))));
        st.store(ctx, id);
        id
    }

    fn at(ctx: &Context, id: Id) -> usize {
        TextEdit::load_state(ctx, id).unwrap().cursor.char_range().unwrap().primary.index.0
    }

    fn undone(ctx: &Context, id: Id, text: &str) -> Option<String> {
        let st = TextEdit::load_state(ctx, id).unwrap();
        st.undoer().undo(&(st.cursor.char_range().unwrap(), text.to_owned())).map(|(_, t)| t.clone())
    }

    #[test]
    fn dictated_text_is_spaced_like_typed_text() {
        let s = |t: &str, range: Range<usize>, said: &str| {
            let ctx = Context::default();
            let id = field(&ctx, range);
            let mut text = t.to_owned();
            Draft::new(&ctx, id, &text, None).finish(&ctx, id, &mut text, said);
            (text, at(&ctx, id))
        };
        let said = " bonjour ";
        assert_eq!(s("", 0..0, said), ("bonjour".into(), 7));
        assert_eq!(s("Dis", 3..3, said), ("Dis bonjour".into(), 11));
        assert_eq!(s("Dis ", 4..4, said), ("Dis bonjour".into(), 11));
        assert_eq!(s("Dis toi", 4..4, said), ("Dis bonjour toi".into(), 11), "une espace après, le curseur avant elle");
        assert_eq!(s("Dis  toi", 4..4, said), ("Dis bonjour toi".into(), 11));
        assert_eq!(s("Dis.", 3..3, said), ("Dis bonjour.".into(), 11));
        assert_eq!(s("(", 1..1, said), ("(bonjour".into(), 8));
        assert_eq!(s("l’", 2..2, said), ("l’bonjour".into(), 9));
        assert_eq!(s("été chaud", 4..9, said), ("été bonjour".into(), 11), "la sélection est remplacée");
        assert_eq!(s("court", 40..90, said), ("court bonjour".into(), 13), "curseur d'un texte plus long");
        assert_eq!(s("Oui", 3..3, ", merci"), ("Oui, merci".into(), 10));
        assert_eq!(s("Oui", 1..1, "  "), ("Oui".into(), 1));
    }

    #[test]
    fn previews_replace_each_other_and_undo_in_one_step() {
        let ctx = Context::default();
        let id = field(&ctx, 8..8);
        let mut text = "Bonjour monde".to_owned();
        let mut d = Draft::new(&ctx, id, &text, None);
        d.write(&ctx, id, &mut text, "tout");
        assert_eq!((text.as_str(), at(&ctx, id)), ("Bonjour tout monde", 12));
        d.write(&ctx, id, &mut text, "tout le");
        assert_eq!((text.as_str(), at(&ctx, id)), ("Bonjour tout le monde", 15));
        assert_eq!(&text[d.end_range(2)], "le");
        d.finish(&ctx, id, &mut text, "le");
        assert_eq!((text.as_str(), at(&ctx, id)), ("Bonjour le monde", 10));
        assert_eq!(undone(&ctx, id, &text).as_deref(), Some("Bonjour monde"));
    }

    #[test]
    fn cancelling_gives_back_the_text_the_selection_and_the_cursor() {
        let ctx = Context::default();
        let id = field(&ctx, 4..9);
        let mut text = "été chaud".to_owned();
        let mut d = Draft::new(&ctx, id, &text, None);
        d.write(&ctx, id, &mut text, "froid et");
        assert_eq!(text, "été froid et");
        d.restore(&ctx, id, &mut text);
        assert_eq!((text.as_str(), at(&ctx, id)), ("été chaud", 9));
        assert_eq!(undone(&ctx, id, &text), None, "rien à annuler");
    }

    #[test]
    fn the_cursor_stays_where_the_user_corrects() {
        let ctx = Context::default();
        let id = field(&ctx, 0..0);
        let mut text = String::new();
        let mut d = Draft::new(&ctx, id, &text, None);
        d.write(&ctx, id, &mut text, "Un chas");
        // Retour arrière, puis la suite arrive avant la lettre suivante.
        text.pop();
        field(&ctx, 6..6);
        assert!(!d.follow(&text));
        let mut d = Draft::new(&ctx, id, &text, d.end_in(&text));
        d.write(&ctx, id, &mut text, "et");
        assert_eq!((text.as_str(), at(&ctx, id)), ("Un cha et", 6));
        text.insert(6, 't');
        field(&ctx, 7..7);
        assert!(d.follow(&text));
        d.write(&ctx, id, &mut text, "et la");
        assert_eq!((text.as_str(), at(&ctx, id)), ("Un chat et la", 7));
        d.finish(&ctx, id, &mut text, "et la suite.");
        assert_eq!((text.as_str(), at(&ctx, id)), ("Un chat et la suite.", 20), "la dictée finie, on continue au bout");
    }

    #[test]
    fn typing_around_the_dictated_text_is_kept() {
        let ctx = Context::default();
        let id = field(&ctx, 2..2);
        let mut text = "Un".to_owned();
        let mut d = Draft::new(&ctx, id, &text, None);
        d.write(&ctx, id, &mut text, "deux");
        // Après, puis avant ; le curseur de l'utilisateur ne bouge pas de sa place.
        text.push_str(" fin");
        assert!(d.follow(&text));
        let mut st = TextEdit::load_state(&ctx, id).unwrap();
        st.cursor.set_char_range(Some(caret(11)));
        st.store(&ctx, id);
        d.write(&ctx, id, &mut text, "deux trois");
        assert_eq!((text.as_str(), at(&ctx, id)), ("Un deux trois fin", 17));
        text.insert_str(0, "Oh ! ");
        assert!(d.follow(&text));
        d.write(&ctx, id, &mut text, "deux");
        assert_eq!(text, "Oh ! Un deux fin");
        // Le texte dicté lui-même : il n'est plus à la dictée, la suite vient après lui.
        text = text.replace("deux", "2");
        assert!(!d.follow(&text));
        assert_eq!(d.end_in(&text), Some(9));
        let mut next = Draft::new(&ctx, id, &text, d.end_in(&text));
        next.write(&ctx, id, &mut text, "trois");
        assert_eq!(text, "Oh ! Un 2 trois fin");
        text.clear();
        assert!(!next.follow(&text), "saisie vidée");
        next.restore(&ctx, id, &mut text);
        assert_eq!(text, "");
    }
}
