//! Bandeau au-dessus de la saisie quand le modèle de la session est chargé avec une fenêtre de
//! contexte trop petite : ses instructions et ses outils la remplissent avant le premier mot. Il
//! prévient avant l'envoi, sans l'empêcher (l'estimation peut se tromper), et s'en va tout seul
//! quand le modèle est rechargé plus grand. Ce que demande la session vient du serveur
//! ([`ContextNeed`]) ; la fenêtre, de la lecture qui sert au compteur de jetons.

use std::collections::HashSet;

use egui::Ui;
use hector_code_model::ContextNeed;
use hector_core::widgets::{self as w, Tone};

use crate::bar::BarView;

/// « 8k » : milliers de 1 024 jetons, comme dans LM Studio et Ollama.
fn short(n: i64) -> String {
    let k = if n % 1000 == 0 { n / 1000 } else { (n as f64 / 1024.0).round() as i64 };
    format!("{k}k")
}

/// Ce qu'il faut dire d'une fenêtre de `window` jetons : rien ne tient, ou presque plus rien
/// après les instructions. None : assez grande, ou inconnue (modèle pas chargé).
fn message(window: Option<i64>, need: Option<&ContextNeed>, remote: bool) -> Option<(Tone, String)> {
    let (window, need) = (window.filter(|n| *n > 0)?, need?);
    let has = format!("Ce modèle {} {} de contexte", if remote { "n’a que" } else { "est chargé avec" }, short(window));
    let advice = &need.advice;
    if window < need.minimum {
        Some((Tone::Warn, format!("{has}. Hector Code en demande au moins {} : {advice}.", short(need.minimum))))
    } else if window < need.comfortable {
        Some((Tone::Info, format!("{has}, dont environ {} pris par les instructions d’Hector Code. Pour avoir la place de travailler, {advice}.", short(need.fixed))))
    } else {
        None
    }
}

/// Bandeaux fermés par l'utilisateur, jusqu'à la fermeture de l'application.
#[derive(Default)]
pub struct ContextNotice {
    closed: HashSet<(Option<String>, Option<String>, Option<i64>)>,
}

impl ContextNotice {
    pub fn show(&mut self, ui: &mut Ui, bar: &BarView, need: Option<&ContextNeed>) {
        let Some((tone, text)) = message(bar.context, need, bar.remote) else { return };
        let key = (bar.effective.provider_id.clone(), bar.effective.model.clone(), bar.context);
        if self.closed.contains(&key) {
            return;
        }
        if w::banner(ui, tone, &text, true) {
            self.closed.insert(key);
        }
        // Place du bonnet d'Hector Buddy, posé sur la saisie.
        ui.add_space(6.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn need() -> ContextNeed {
        ContextNeed { fixed: 27458, minimum: 32768, comfortable: 53248, advice: "rechargez-le dans LM Studio avec 64k ou plus".into() }
    }

    #[test]
    fn it_warns_only_when_the_loaded_window_is_too_small() {
        let need = need();
        let say = |window| message(window, Some(&need), false);
        assert_eq!(say(Some(8192)), Some((Tone::Warn, "Ce modèle est chargé avec 8k de contexte. Hector Code en demande au moins 32k : rechargez-le dans LM Studio avec 64k ou plus.".into())));
        assert_eq!(
            say(Some(32768)),
            Some((Tone::Info, "Ce modèle est chargé avec 32k de contexte, dont environ 27k pris par les instructions d’Hector Code. Pour avoir la place de travailler, rechargez-le dans LM Studio avec 64k ou plus.".into()))
        );
        assert_eq!(say(Some(65536)), None);
        assert_eq!(say(None), None, "modèle pas chargé");
        assert_eq!(message(Some(8192), None, false), None, "session Claude Code, fenêtre supposée");
        assert!(message(Some(8192), Some(&need), true).unwrap().1.starts_with("Ce modèle n’a que 8k de contexte."));
    }

    #[test]
    fn sizes_are_short() {
        assert_eq!([4096, 32000, 10000, 131072].map(short), ["4k", "32k", "10k", "128k"]);
    }
}
