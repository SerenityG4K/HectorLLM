//! Séparation du raisonnement (`<think>…</think>`, `<thinking>…</thinking>`) et
//! de la réponse finale, comme `splitReasoning` de `Message.jsx`.

/// Contenu d'une réponse, découpé.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Split {
    /// Raisonnement (blocs joints par une ligne vide).
    pub reasoning: String,
    /// Réponse visible, sans les blocs de raisonnement.
    pub answer: String,
    /// Un bloc est ouvert sans être refermé (réflexion en cours).
    pub thinking: bool,
}

/// Cherche une balise ouvrante à partir de `from` ; renvoie (début, fin de balise).
fn find_open(lower: &str, from: usize) -> Option<(usize, usize)> {
    let mut at = from;
    while let Some(i) = lower[at..].find("<think") {
        let start = at + i;
        let rest = &lower[start + 6..];
        if rest.starts_with('>') {
            return Some((start, start + 7));
        }
        if rest.starts_with("ing>") {
            return Some((start, start + 10));
        }
        at = start + 6;
    }
    None
}

/// Première balise fermante à partir de `from` ; renvoie (début, fin de balise).
fn find_close(lower: &str, from: usize) -> Option<(usize, usize)> {
    let mut at = from;
    while let Some(i) = lower[at..].find("</think") {
        let start = at + i;
        let rest = &lower[start + 7..];
        if rest.starts_with('>') {
            return Some((start, start + 8));
        }
        if rest.starts_with("ing>") {
            return Some((start, start + 11));
        }
        at = start + 7;
    }
    None
}

/// Découpe `content` en raisonnement et réponse.
pub fn split_reasoning(content: &str) -> Split {
    // Les balises sont en ASCII : la version en minuscules garde les mêmes positions.
    let lower = content.to_ascii_lowercase();
    let mut parts: Vec<&str> = Vec::new();
    let mut answer = String::with_capacity(content.len());
    let mut thinking = false;
    let mut pos = 0;
    while let Some((open, body)) = find_open(&lower, pos) {
        answer.push_str(&content[pos..open]);
        match find_close(&lower, body) {
            Some((close, end)) => {
                parts.push(&content[body..close]);
                pos = end;
            }
            None => {
                parts.push(&content[body..]);
                thinking = true;
                pos = content.len();
                break;
            }
        }
    }
    answer.push_str(&content[pos..]);
    Split { reasoning: parts.join("\n\n"), answer, thinking }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_answer_is_untouched() {
        let s = split_reasoning("Bonjour **toi**");
        assert_eq!(s, Split { reasoning: String::new(), answer: "Bonjour **toi**".into(), thinking: false });
    }

    #[test]
    fn closed_block_is_extracted() {
        let s = split_reasoning("<think>Je réfléchis.</think>Voici la réponse.");
        assert_eq!(s.reasoning, "Je réfléchis.");
        assert_eq!(s.answer, "Voici la réponse.");
        assert!(!s.thinking);
    }

    #[test]
    fn open_block_means_thinking() {
        let s = split_reasoning("<think>Je cherche encore");
        assert_eq!(s.reasoning, "Je cherche encore");
        assert_eq!(s.answer, "");
        assert!(s.thinking);
        // Balise ouvrante seule (premier jeton du flux).
        let s = split_reasoning("<think>");
        assert!(s.thinking && s.reasoning.is_empty() && s.answer.is_empty());
    }

    #[test]
    fn variants_case_and_several_blocks() {
        let s = split_reasoning("A<THINKING>un</Thinking>B<think>deux</thinking>C");
        assert_eq!(s.reasoning, "un\n\ndeux");
        assert_eq!(s.answer, "ABC");
        assert!(!s.thinking);
    }

    #[test]
    fn lookalike_tags_stay_in_answer() {
        let s = split_reasoning("<thinker>pas une balise</thinker> et <think");
        assert_eq!(s.answer, "<thinker>pas une balise</thinker> et <think");
        assert!(s.reasoning.is_empty() && !s.thinking);
    }

    #[test]
    fn multibyte_text_around_tags() {
        let s = split_reasoning("été <think>œuf</think> ça");
        assert_eq!(s.reasoning, "œuf");
        assert_eq!(s.answer, "été  ça");
    }
}
