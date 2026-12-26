//! Logique de la zone de saisie, sans dessin (portage de `CodeComposer.jsx`) :
//! menu « / » des commandes, mentions « @ » de fichiers, historique ↑/↓, textes
//! d'aide. Les positions sont comptées en caractères (comme le curseur d'egui).

use hector_code_model::{Agent, SlashCommand};
use hector_core::mentions;

/// Commandes montrées au plus dans le menu « / ».
pub const MAX_COMMANDS: usize = 40;
/// Fichiers montrés au plus dans le menu « @ ».
pub const MAX_FILES: usize = 50;

/// Position en octets du caractère d'indice `chars` (fin du texte au-delà).
pub fn byte_at(text: &str, chars: usize) -> usize {
    text.char_indices().nth(chars).map_or(text.len(), |(i, _)| i)
}

/// Nombre de caractères.
pub fn char_len(text: &str) -> usize {
    text.chars().count()
}

/// Classe les commandes pour la requête : nom exact, préfixe du nom, préfixe d'une
/// partie (« security-review » pour « rev »), contenu, puis description (3 lettres au moins).
pub fn rank_commands(commands: &[SlashCommand], query: &str) -> Vec<SlashCommand> {
    let q = query.to_lowercase();
    if q.is_empty() {
        return commands.iter().take(MAX_COMMANDS).cloned().collect();
    }
    let mut scored: Vec<(u8, &SlashCommand)> = Vec::new();
    for c in commands {
        let name = c.name.to_lowercase();
        let score = if name == q {
            0
        } else if name.starts_with(&q) {
            1
        } else if name.split([':', '-']).any(|part| part.starts_with(&q)) {
            2
        } else if name.contains(&q) {
            3
        } else if q.chars().count() >= 3 && c.description.to_lowercase().contains(&q) {
            4
        } else {
            continue;
        };
        scored.push((score, c));
    }
    scored.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.name.cmp(&b.1.name)));
    scored.into_iter().take(MAX_COMMANDS).map(|(_, c)| c.clone()).collect()
}

/// Menu à ouvrir d'après le texte et la position du curseur.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Trigger {
    /// « /nom » en tout début, curseur encore dans le nom : `end` = fin du mot.
    Slash { query: String, end: usize },
    /// « @chemin » précédé d'un blanc (ou en début) : `start` = position du « @ ». Un
    /// « @" » ouvre une requête entre guillemets, qui peut contenir des blancs
    /// (« @"C:\Program Files\ », sans guillemet fermant).
    Mention { query: String, start: usize, end: usize },
    None,
}

/// Fin du mot qui commence au curseur (caractères non blancs).
fn token_end(text: &str, caret: usize) -> usize {
    caret + text.chars().skip(caret).take_while(|c| !c.is_whitespace()).count()
}

/// Analyse le texte avant le curseur (`updatePopup`).
pub fn trigger(text: &str, caret: usize) -> Trigger {
    let caret = caret.min(char_len(text));
    let before: String = text.chars().take(caret).collect();
    let end = token_end(text, caret);
    if let Some(name) = before.strip_prefix('/') {
        if !name.chars().any(char::is_whitespace) {
            return Trigger::Slash { query: name.to_owned(), end };
        }
    }
    // « @ » : mêmes règles que le chat (`hector_core::mentions::trigger`).
    match mentions::trigger(text, caret) {
        Some((query, start, end)) => Trigger::Mention { query, start, end },
        None => Trigger::None,
    }
}

/// Un argument est-il facultatif (« [consignes] ») ou absent ?
pub fn argument_optional(hint: &str) -> bool {
    let h = hint.trim();
    h.is_empty() || h.starts_with('[')
}

/// Résultat du choix d'une commande dans le menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Accepted {
    /// Entrée sur une commande complète : l'envoyer telle quelle.
    Submit(String),
    /// Nouveau texte et position du curseur.
    Text(String, usize),
}

/// Choix d'une commande : Entrée exécute si l'argument est facultatif et que rien ne
/// suit ; sinon « /nom » est inséré, curseur après l'espace.
pub fn accept_command(text: &str, end: usize, command: &SlashCommand, has_images: bool, submit_if_complete: bool) -> Accepted {
    let rest = text[byte_at(text, end)..].trim_start().to_owned();
    if submit_if_complete && argument_optional(&command.argument_hint) && rest.is_empty() && !has_images {
        return Accepted::Submit(format!("/{}", command.name));
    }
    let head = format!("/{} ", command.name);
    let caret = char_len(&head);
    Accepted::Text(head + &rest, caret)
}

/// Choix d'un fichier : « @chemin » (entre guillemets s'il contient un blanc) suivi d'un espace.
pub fn accept_file(text: &str, start: usize, end: usize, file: &str) -> (String, usize) {
    let token = if file.chars().any(char::is_whitespace) { format!("@\"{file}\"") } else { format!("@{file}") };
    accept_token(text, start, end, &token)
}

pub use hector_core::mentions::{accept_token, descend};

/// Nom et dossier d'un fichier proposé (« src/app/main.rs » → (« main.rs », « src/app »)).
pub fn split_file(path: &str) -> (String, String) {
    let trimmed = path.trim_end_matches(['/', '\\']);
    let parts: Vec<&str> = trimmed.split(['/', '\\']).collect();
    let name = parts.last().copied().unwrap_or(trimmed).to_owned();
    (name, parts[..parts.len().saturating_sub(1)].join("/"))
}

/// Entrée de dossier (« src/ ») ?
pub fn is_dir_entry(path: &str) -> bool {
    path.ends_with('/') || path.ends_with('\\')
}

/// Navigation dans l'historique : nouvel index et texte, ou None (rien à faire).
pub fn history_up(history: &[String], index: Option<usize>) -> Option<(usize, String)> {
    if history.is_empty() {
        return None;
    }
    let idx = match index {
        None => history.len() - 1,
        Some(0) => return None,
        Some(i) => i - 1,
    };
    Some((idx, history[idx].clone()))
}

/// ↓ : entrée suivante ; au-delà de la dernière, le brouillon d'avant (`None`).
pub fn history_down(history: &[String], index: usize) -> Option<(usize, String)> {
    let next = index + 1;
    (next < history.len()).then(|| (next, history[next].clone()))
}

/// Préfixe de la saisie.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Prefix {
    /// « ! » : commande shell directe.
    Bash,
    /// « # » : note mémoire.
    Memory,
    None,
}

pub fn prefix(text: &str) -> Prefix {
    if text.starts_with('!') {
        Prefix::Bash
    } else if text.starts_with('#') {
        Prefix::Memory
    } else {
        Prefix::None
    }
}

/// Texte d'attente de la zone de saisie.
pub fn placeholder(disabled: bool, running: bool, prefix: Prefix, agent: &Agent) -> String {
    if disabled {
        return "Ouvrez une session pour commencer…".into();
    }
    match prefix {
        Prefix::Bash => "Commande exécutée directement dans le shell du projet…".into(),
        Prefix::Memory => format!("Note à retenir, ajoutée à {}…", agent.memory),
        // Claude Code tient son tour dans le binaire officiel : rien à y glisser en route.
        Prefix::None if running && *agent == hector_code_model::CLAUDE_AGENT => format!("{} travaille… le message part à la fin du tour", agent.name),
        Prefix::None if running => format!("{} travaille… le message part à la fin du tour, ou tout de suite depuis la file", agent.name),
        Prefix::None => format!("Que doit faire {} ?", agent.name),
    }
}

/// Mot d'aide sous la zone de saisie, et ce que son infobulle ajoute.
#[derive(Clone, Debug, PartialEq)]
pub struct Hint {
    pub text: String,
    pub tip: String,
}

/// Aide sous la zone de saisie.
pub fn foot_hint(running: bool, has_pending: bool, prefix: Prefix, agent: &Agent) -> Hint {
    let hint = |text: &str, tip: &str| Hint { text: text.to_owned(), tip: tip.to_owned() };
    if running {
        return if has_pending {
            hint(&format!("{} attend votre réponse ci-dessus", agent.name), "")
        } else {
            hint("Échap pour interrompre", "Entrée met le message en file : il part à la fin du tour, ou tout de suite depuis la file.")
        };
    }
    match prefix {
        Prefix::Bash => hint("Commande exécutée telle quelle", "La commande ne passe pas par le modèle."),
        Prefix::Memory => hint("Note ajoutée à la mémoire", &format!("La note va dans la mémoire du projet ({}).", agent.memory)),
        Prefix::None => hint(
            "/ commandes · @ mentions",
            "/ : commandes\n@ : mentions\n! : commande shell\n# : note en mémoire\nMaj+Tab : mode de permission\n↑ : historique\nÉchap Échap : revenir en arrière",
        ),
    }
}

/// Coupe un texte à `n` caractères (« … »).
pub fn clip(s: &str, n: usize) -> String {
    if s.chars().count() > n { format!("{}…", s.chars().take(n.saturating_sub(1)).collect::<String>()) } else { s.to_owned() }
}

/// Texte d'une saisie en file (blancs réduits, « Image » si vide).
pub fn queue_label(text: &str) -> String {
    // La demande, pas l'extrait qui l'accompagne.
    let text = hector_core::quote::split(text).1;
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    clip(if flat.is_empty() { "Image" } else { &flat }, 60)
}

/// Brouillon remis dans la zone : il passe devant le texte en cours.
pub fn merge_draft(current: &str, incoming: &str) -> String {
    if current.trim().is_empty() {
        incoming.to_owned()
    } else if incoming.is_empty() {
        current.to_owned()
    } else {
        format!("{incoming}\n\n{current}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hector_code_model::HECTOR_AGENT;

    fn cmd(name: &str, description: &str, hint: &str) -> SlashCommand {
        SlashCommand { name: name.into(), description: description.into(), argument_hint: hint.into(), source: "builtin".into() }
    }

    fn names(list: &[SlashCommand]) -> Vec<&str> {
        list.iter().map(|c| c.name.as_str()).collect()
    }

    #[test]
    fn commands_are_ranked_like_the_old_menu() {
        let list = vec![
            cmd("security-review", "Revue de sécurité", ""),
            cmd("review", "Relire les modifications", ""),
            cmd("model", "Changer de modèle", "[modèle]"),
            cmd("mode", "Changer de mode", "[normal|accept|plan|bypass]"),
            cmd("memory", "Fichiers de mémoire", ""),
            cmd("compact", "Compacter le contexte", "[consignes]"),
        ];
        assert_eq!(names(&rank_commands(&list, "")), names(&list), "sans requête : ordre d'origine");
        assert_eq!(names(&rank_commands(&list, "mode")), ["mode", "model"]);
        assert_eq!(names(&rank_commands(&list, "rev")), ["review", "security-review"]);
        assert_eq!(names(&rank_commands(&list, "MO")), ["mode", "model", "memory"], "préfixes puis contenu");
        assert_eq!(names(&rank_commands(&list, "ode")), ["mode", "model"], "contenu du nom");
        assert_eq!(names(&rank_commands(&list, "contexte")), ["compact"], "description, 3 lettres au moins");
        assert!(rank_commands(&list, "co").iter().all(|c| c.name != "mode"), "« co » ne cherche pas dans les descriptions");
        let many: Vec<SlashCommand> = (0..60).map(|i| cmd(&format!("c{i:02}"), "", "")).collect();
        assert_eq!(rank_commands(&many, "").len(), MAX_COMMANDS);
    }

    #[test]
    fn triggers_follow_the_caret() {
        assert_eq!(trigger("/mo", 3), Trigger::Slash { query: "mo".into(), end: 3 });
        assert_eq!(trigger("/model gpt", 3), Trigger::Slash { query: "mo".into(), end: 6 }, "curseur dans le nom");
        assert_eq!(trigger("/model gpt", 10), Trigger::None, "curseur dans l'argument");
        assert_eq!(trigger("lis @src/ma", 11), Trigger::Mention { query: "src/ma".into(), start: 4, end: 11 });
        assert_eq!(trigger("@", 1), Trigger::Mention { query: String::new(), start: 0, end: 1 });
        assert_eq!(trigger("a@b", 3), Trigger::None, "adresse : pas de mention");
        assert_eq!(trigger("lis @src/ma.rs puis", 19), Trigger::None);
        assert_eq!(trigger("é @fi chier", 5), Trigger::Mention { query: "fi".into(), start: 2, end: 5 }, "positions en caractères");
        assert_eq!(trigger("bonjour", 7), Trigger::None);
        // Entre guillemets : les blancs sont permis jusqu'au guillemet fermant.
        assert_eq!(trigger("vois @\"C:\\Program Files\\", 24), Trigger::Mention { query: "C:\\Program Files\\".into(), start: 5, end: 24 });
        assert_eq!(trigger("@\"Mes docs\" puis", 16), Trigger::None, "guillemet fermé");
        assert_eq!(trigger("@session:\"Refonte du formulaire\" ", 33), Trigger::None, "jeton inséré");
    }

    #[test]
    fn accepting_a_command() {
        let model = cmd("model", "", "[modèle]");
        let add = cmd("add-dir", "", "<chemin>");
        assert_eq!(accept_command("/mo", 3, &model, false, true), Accepted::Submit("/model".into()));
        assert_eq!(accept_command("/mo", 3, &model, true, true), Accepted::Text("/model ".into(), 7), "image jointe : pas d'envoi direct");
        assert_eq!(accept_command("/mo", 3, &model, false, false), Accepted::Text("/model ".into(), 7), "Tab insère");
        assert_eq!(accept_command("/ad", 3, &add, false, true), Accepted::Text("/add-dir ".into(), 9), "argument requis");
        assert_eq!(accept_command("/mo   gpt", 3, &model, false, true), Accepted::Text("/model gpt".into(), 7), "la suite est gardée");
    }

    #[test]
    fn accepting_a_file() {
        assert_eq!(accept_file("lis @src/ma et", 4, 11, "src/main.rs"), ("lis @src/main.rs et".into(), 17));
        assert_eq!(accept_file("@", 0, 1, "Mes documents/a.txt"), ("@\"Mes documents/a.txt\" ".into(), 23));
        assert_eq!(accept_file("é @x", 2, 4, "x.rs"), ("é @x.rs ".into(), 8));
        assert_eq!(split_file("src/app/main.rs"), ("main.rs".into(), "src/app".into()));
        assert_eq!(split_file("docs/"), ("docs".into(), String::new()));
        assert!(is_dir_entry("docs/") && !is_dir_entry("a.rs"));
        assert_eq!(accept_token("ouvre @ble et", 6, 10, "@app:Blender"), ("ouvre @app:Blender et".into(), 19));
        assert_eq!(descend("@C:\\Us", 0, 6, "C:\\Users"), ("@C:\\Users\\".into(), 10));
        assert_eq!(descend("@\"C:\\Pro", 0, 8, "C:\\Program Files"), ("@\"C:\\Program Files\\".into(), 19));
        assert_eq!(descend("@~/d puis", 0, 4, "/home/a/docs/"), ("@/home/a/docs/ puis".into(), 14));
        assert_eq!(descend("@C:", 0, 3, "C:\\"), ("@C:\\".into(), 4), "racine d'un lecteur");
    }

    #[test]
    fn history_navigation() {
        let h: Vec<String> = ["un", "deux", "trois"].iter().map(|s| (*s).to_owned()).collect();
        assert_eq!(history_up(&h, None), Some((2, "trois".into())));
        assert_eq!(history_up(&h, Some(2)), Some((1, "deux".into())));
        assert_eq!(history_up(&h, Some(0)), None, "début de l'historique");
        assert_eq!(history_up(&[], None), None);
        assert_eq!(history_down(&h, 1), Some((2, "trois".into())));
        assert_eq!(history_down(&h, 2), None, "retour au brouillon");
    }

    #[test]
    fn texts_and_prefixes() {
        let a = HECTOR_AGENT;
        assert_eq!(prefix("!ls"), Prefix::Bash);
        assert_eq!(prefix("#note"), Prefix::Memory);
        assert_eq!(prefix(" !ls"), Prefix::None);
        assert_eq!(placeholder(false, false, Prefix::None, &a), "Que doit faire Hector ?");
        assert_eq!(placeholder(false, true, Prefix::None, &a), "Hector travaille… le message part à la fin du tour, ou tout de suite depuis la file");
        assert_eq!(placeholder(false, true, Prefix::None, &hector_code_model::CLAUDE_AGENT), "Claude Code travaille… le message part à la fin du tour");
        assert_eq!(placeholder(false, false, Prefix::Memory, &a), "Note à retenir, ajoutée à HECTOR.md…");
        assert_eq!(placeholder(true, false, Prefix::Bash, &a), "Ouvrez une session pour commencer…");
        assert_eq!(foot_hint(true, true, Prefix::None, &a).text, "Hector attend votre réponse ci-dessus");
        assert_eq!(foot_hint(false, false, Prefix::Bash, &a).text, "Commande exécutée telle quelle");
        assert!(foot_hint(false, false, Prefix::Memory, &a).tip.contains(&*a.memory));
        assert_eq!(queue_label("  un\n\ndeux  "), "un deux");
        assert_eq!(queue_label(""), "Image");
        assert_eq!(clip("abcdef", 4), "abc…");
        assert_eq!(merge_draft("  ", "repris"), "repris");
        assert_eq!(merge_draft("en cours", "repris"), "repris\n\nen cours");
        assert_eq!(merge_draft("en cours", ""), "en cours");
        assert!(argument_optional("[x]") && argument_optional("") && !argument_optional("<chemin>"));
        assert_eq!(byte_at("éa", 1), 2);
        assert_eq!(byte_at("éa", 9), 3);
    }
}
