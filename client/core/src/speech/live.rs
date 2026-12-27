//! La parole transcrite au fur et à mesure : pendant l'écoute, l'enregistrement est redonné au
//! serveur environ une fois par seconde, et le texte rendu remplace le précédent.
//!
//! Une dictée longue ne se retranscrit pas en entier : une phrase finie depuis un moment se fige
//! (`settled`), et la suite repart après elle (`from`). Sans fin de phrase, l'audio est coupé
//! d'office à l'endroit le plus calme. À la fin, il ne reste que quelques secondes à transcrire.
//! Un aperçu qui échoue n'empêche rien : la fin de la dictée transcrit tout ce qui reste.

use std::ops::Range;
use std::time::{Duration, Instant};

use super::{LEVEL_STEP, Recorder, Reply, SAMPLE_RATE, Store, recognize};
use crate::api::ApiResult;
use crate::http::Cancel;
use crate::task::Task;

/// Première demande : en dessous, un modèle invente plus qu'il n'entend.
const FIRST: usize = SAMPLE_RATE * 8 / 10;
/// Nouveau son attendu avant de redemander.
const STEP: usize = SAMPLE_RATE / 2;
/// Audio à partir duquel les phrases finies se figent.
const SETTLE: usize = SAMPLE_RATE * 8;
/// Une phrase finie depuis ce temps ne changera plus.
const CALM: usize = SAMPLE_RATE * 3 / 2;
/// Audio le plus long d'une demande : au-delà, coupe d'office.
const LONGEST: usize = SAMPLE_RATE * 20;
/// Volume (0 → 1, −50 dB) en dessous duquel rien de nouveau n'a été dit.
const VOICE: f32 = 0.003;
/// Répit entre deux demandes ; plus long si le moteur est lent, pour laisser la machine respirer.
const PAUSE: Duration = Duration::from_millis(200);

struct Ask {
    task: Task<ApiResult<Reply>>,
    cancel: Cancel,
    range: Range<usize>,
    /// Coupe d'office : ce morceau ne sera pas redemandé.
    last: bool,
    at: Instant,
}

impl Drop for Ask {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

#[derive(Default)]
pub(super) struct Live {
    /// Texte des phrases figées.
    settled: String,
    /// Texte de la suite, qui peut encore changer.
    tail: String,
    /// Premier échantillon de la suite.
    from: usize,
    /// Fin de ce qui a été entendu dans la dernière réponse.
    heard: usize,
    asked: Option<Ask>,
    next: Option<Instant>,
    failures: u8,
}

impl Live {
    pub fn text(&self) -> String {
        join(&self.settled, &self.tail)
    }

    pub fn settled(&self) -> &str {
        &self.settled
    }

    pub fn tail(&self) -> &str {
        &self.tail
    }

    /// Premier échantillon encore à transcrire.
    pub fn from(&self) -> usize {
        self.from
    }

    /// Plus d'aperçu : la demande en vol est abandonnée.
    pub fn hush(&mut self) {
        self.asked = None;
    }

    /// Le texte écrit reste tel quel ; la suite repart après ce qui a été entendu. Rend le
    /// nombre de mots qui pouvaient encore changer.
    pub fn freeze(&mut self) -> usize {
        let words = self.tail.split_whitespace().count();
        *self = Live { from: self.heard.max(self.from), heard: self.heard, next: self.next, failures: self.failures, ..Live::default() };
        words
    }

    /// À chaque image de l'écoute : réponse reçue, demande suivante. Vrai si le texte a changé.
    pub fn step(&mut self, ctx: &egui::Context, store: &Store, recorder: &Recorder) -> bool {
        let mut changed = false;
        if let Some(result) = self.asked.as_mut().and_then(|a| a.task.take()) {
            let Some(ask) = self.asked.take() else { return false };
            self.next = Some(Instant::now() + (ask.at.elapsed() / 2).max(PAUSE));
            match result {
                Ok(reply) => {
                    self.failures = 0;
                    let before = self.text();
                    self.receive(reply, &ask.range, ask.last);
                    changed = self.text() != before;
                }
                Err(_) => self.failures += 1,
            }
        }
        // Deux refus de suite : la fin de la dictée dira pourquoi.
        if self.asked.is_none() && self.failures < 2 && self.next.is_none_or(|t| Instant::now() >= t) {
            if let Some((range, last)) = recorder.with_levels(|levels, len| self.wanted(levels, len)) {
                let (samples, cancel) = (recorder.copy(range.clone()), Cancel::new());
                let (store, c) = (store.clone(), cancel.clone());
                self.asked = Some(Ask { task: Task::spawn(ctx, move || recognize(&store, &samples, &c, "partial")), cancel, range, last, at: Instant::now() });
            }
        }
        changed
    }

    /// Ce qu'il faut demander maintenant, et si c'est une coupe d'office.
    fn wanted(&self, levels: &[f32], len: usize) -> Option<(Range<usize>, bool)> {
        let length = len.saturating_sub(self.from);
        if length >= LONGEST {
            return Some((self.from..quietest(levels, self.from + LONGEST / 2..self.from + LONGEST), true));
        }
        let since = self.heard.max(self.from);
        let new = levels.get(since / LEVEL_STEP..).unwrap_or_default();
        (length >= FIRST && len >= since + STEP && new.iter().any(|l| *l >= VOICE)).then_some((self.from..len, false))
    }

    fn receive(&mut self, reply: Reply, range: &Range<usize>, last: bool) {
        self.heard = range.end;
        if last {
            // L'aperçu allait plus loin que la coupe : la suite reste à l'écran jusqu'au prochain.
            let words = reply.text.split_whitespace().count();
            self.tail = self.tail.split_whitespace().skip(words).collect::<Vec<_>>().join(" ");
            self.settled = join(&self.settled, &reply.text);
            self.from = range.end;
            return;
        }
        let at = |secs: f32| (range.start + (secs.max(0.0) * SAMPLE_RATE as f32) as usize).min(range.end);
        let done = reply.segments.iter().rposition(|s| ends_sentence(&s.text) && at(s.end) + CALM <= range.end);
        if let Some(done) = done.filter(|_| range.len() >= SETTLE) {
            let (said, rest) = reply.segments.split_at(done + 1);
            let end = at(said[done].end);
            self.from = rest.first().map_or(end + CALM / 2, |next| (end + at(next.start).max(end)) / 2);
            self.settled = said.iter().fold(std::mem::take(&mut self.settled), |all, s| join(&all, &s.text));
            self.tail = unfinished(&rest.iter().fold(String::new(), |all, s| join(&all, &s.text)));
        } else {
            self.tail = unfinished(&reply.text);
        }
    }
}

/// Deux morceaux de texte, séparés d'une espace.
pub(super) fn join(a: &str, b: &str) -> String {
    let (a, b) = (a.trim(), b.trim());
    if a.is_empty() || b.is_empty() { format!("{a}{b}") } else { format!("{a} {b}") }
}

fn ends_sentence(text: &str) -> bool {
    let text = text.trim_end_matches(['"', '\'', '»', '”', '’', ')', ']', ' ']);
    text.ends_with(['.', '?', '!']) && !text.ends_with("...")
}

/// Les modèles finissent une phrase coupée par « ... » : ce n'est pas ce qui a été dit.
fn unfinished(text: &str) -> String {
    text.trim_end().trim_end_matches("...").trim_end_matches('…').trim_end().to_owned()
}

/// Le milieu des 300 ms les plus calmes de cette partie de l'enregistrement.
fn quietest(levels: &[f32], within: Range<usize>) -> usize {
    const WIDTH: usize = 6;
    let (start, end) = (within.start / LEVEL_STEP, (within.end / LEVEL_STEP).min(levels.len()));
    (start..end.saturating_sub(WIDTH))
        .min_by(|a, b| {
            let sum = |i: usize| levels[i..i + WIDTH].iter().sum::<f32>();
            sum(*a).total_cmp(&sum(*b))
        })
        .map_or(within.end, |i| (i + WIDTH / 2) * LEVEL_STEP)
}

#[cfg(test)]
mod tests {
    use super::super::Segment;
    use super::*;

    const S: usize = SAMPLE_RATE;

    fn reply(parts: &[(f32, f32, &str)]) -> Reply {
        Reply { text: parts.iter().map(|p| p.2).collect::<Vec<_>>().join(" "), segments: parts.iter().map(|p| Segment { start: p.0, end: p.1, text: p.2.to_owned() }).collect() }
    }

    fn levels(parts: &[(f32, f32)]) -> Vec<f32> {
        parts.iter().flat_map(|(secs, level)| vec![*level; (secs * 20.0).round() as usize]).collect()
    }

    #[test]
    fn asks_again_only_when_something_new_was_said() {
        let mut l = Live::default();
        assert_eq!(l.wanted(&levels(&[(0.5, 0.1)]), S / 2), None, "trop court");
        assert_eq!(l.wanted(&levels(&[(1.0, 0.1)]), S), Some((0..S, false)));
        assert_eq!(l.wanted(&levels(&[(3.0, 0.0005)]), 3 * S), None, "personne n'a parlé");
        l.receive(reply(&[(0.0, 0.9, "Bonjour...")]), &(0..S), false);
        assert_eq!((l.text().as_str(), l.wanted(&levels(&[(1.2, 0.1)]), S * 12 / 10)), ("Bonjour", None), "pas assez de nouveau");
        assert_eq!(l.wanted(&levels(&[(1.0, 0.1), (4.0, 0.001)]), 5 * S), None, "un silence n'est pas redemandé");
        assert_eq!(l.wanted(&levels(&[(1.0, 0.1), (4.0, 0.001), (0.5, 0.1)]), 5 * S + S / 2), Some((0..5 * S + S / 2, false)));
    }

    #[test]
    fn finished_sentences_settle_and_the_rest_goes_on() {
        let mut l = Live::default();
        // Trop tôt : tout peut encore changer.
        l.receive(reply(&[(0.0, 3.0, "Une phrase."), (3.4, 5.0, "Et une")]), &(0..5 * S), false);
        assert_eq!((l.settled(), l.tail(), l.from()), ("", "Une phrase. Et une", 0));
        l.receive(reply(&[(0.0, 3.0, "Une phrase."), (3.4, 6.0, "Et une autre."), (6.4, 9.0, "Puis la...")]), &(0..9 * S), false);
        assert_eq!((l.settled(), l.tail()), ("Une phrase. Et une autre.", "Puis la"));
        assert!((l.from() as f32 / S as f32 - 6.2).abs() < 0.01, "coupé au milieu du silence");
        // La suite compte depuis la coupe.
        let from = l.from();
        l.receive(reply(&[(0.0, 4.0, "Puis la dernière.")]), &(from..from + 9 * S), false);
        assert_eq!((l.settled(), l.tail(), l.from()), ("Une phrase. Et une autre. Puis la dernière.", "", from + 4 * S + CALM / 2));
        // Une phrase qui vient de finir peut encore continuer.
        let mut l = Live::default();
        l.receive(reply(&[(0.0, 8.5, "Je voudrais une correction.")]), &(0..9 * S), false);
        assert_eq!((l.settled(), l.tail()), ("", "Je voudrais une correction."));
    }

    #[test]
    fn endless_speech_is_cut_where_it_is_calmest() {
        let mut l = Live::default();
        let talk = levels(&[(13.0, 0.1), (0.5, 0.01), (7.0, 0.1)]);
        l.receive(reply(&[(0.0, 19.0, "un deux trois quatre cinq")]), &(0..19 * S), false);
        let (range, last) = l.wanted(&talk, 20 * S + S / 2).unwrap();
        assert!(last && (13 * S..13 * S + S / 2).contains(&range.end), "{range:?}");
        l.receive(reply(&[(0.0, 13.0, "un deux trois")]), &range, last);
        assert_eq!((l.text().as_str(), l.settled(), l.from()), ("un deux trois quatre cinq", "un deux trois", range.end), "rien ne disparaît de l'écran");
        assert_eq!(l.wanted(&talk, 20 * S + S / 2), Some((range.end..20 * S + S / 2, false)));
    }

    #[test]
    fn a_correction_freezes_what_is_written() {
        let mut l = Live::default();
        l.receive(reply(&[(0.0, 2.0, "Un deux trois")]), &(0..2 * S), false);
        assert_eq!(l.freeze(), 3);
        assert_eq!((l.text().as_str(), l.from()), ("", 2 * S));
        assert_eq!(l.wanted(&levels(&[(3.0, 0.1)]), 3 * S), Some((2 * S..3 * S, false)));
    }

    #[test]
    fn knows_the_end_of_a_sentence() {
        assert!(ends_sentence("Oui.") && ends_sentence("« Vraiment ? »") && ends_sentence("Non !"));
        assert!(!ends_sentence("Je voudrais...") && !ends_sentence("oui,") && !ends_sentence(""));
        assert_eq!((unfinished("Je voudrais..."), unfinished("Oui."), join("", " a "), join("a ", "b")), ("Je voudrais".into(), "Oui.".into(), "a".into(), "a b".into()));
    }
}
