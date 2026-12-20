//! Textes calculés de l'espace de travail (fonctions pures, testées) : export
//! Markdown de la transcription, compte rendu d'un retour en arrière, aperçu d'un
//! message, nom de fichier, dates à la française. Portage de `CodeWorkspace.jsx`.

use hector_code_model::format::rel_path;
use hector_code_model::{Block, Message, MessageKind, RewindReport, Role, SessionInfo, ToolBlock, ToolStatus};
use serde_json::Value;

/// Fichiers cités au plus dans un compte rendu.
pub const MAX_LISTED_FILES: usize = 8;

const MAIN_ARG_KEYS: [&str; 10] = ["file_path", "notebook_path", "command", "pattern", "url", "query", "description", "path", "bash_id", "shell_id"];

/// « 1 fichier », « 3 fichiers » (comme le JSX : pluriel au-delà de 1).
pub fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n > 1 { many } else { one })
}

/// Argument principal d'un appel d'outil (chemin, commande, motif…).
pub fn main_arg(input: &Value) -> String {
    let Some(m) = input.as_object() else { return String::new() };
    for k in MAIN_ARG_KEYS {
        if let Some(s) = m.get(k).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
            return s.to_owned();
        }
    }
    String::new()
}

/// Bloc de code clôturé par assez d'accents graves pour contenir `text`.
pub fn fence(text: &str) -> String {
    let mut f = "```".to_owned();
    while text.contains(&f) {
        f.push('`');
    }
    format!("{f}\n{text}\n{f}")
}

/// Retire le raisonnement `<think>…</think>` (même non refermé).
pub fn strip_think(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find("<think>") {
        out.push_str(&rest[..i]);
        let after = &rest[i + "<think>".len()..];
        match after.find("</think>") {
            Some(j) => rest = &after[j + "</think>".len()..],
            None => {
                rest = "";
                break;
            }
        }
    }
    out.push_str(rest);
    out.trim().to_owned()
}

/// Coupe un long texte (`n` caractères) en signalant la suite.
pub fn clip_text(s: &str, n: usize) -> String {
    let count = s.chars().count();
    if count <= n {
        return s.to_owned();
    }
    let head: String = s.chars().take(n).collect();
    format!("{head}\n… ({} caractères de plus)", count - n)
}

/// Première ligne non vide d'un texte (`firstLine`).
pub fn first_line(s: &str) -> &str {
    s.trim().split('\n').next().unwrap_or("")
}

/// Contenu d'une balise `<bash-input>`, `<bash-stdout>`… d'un message « ! ».
pub fn bash_part<'a>(content: &'a str, tag: &str) -> &'a str {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let Some(i) = content.find(&open) else { return "" };
    let after = &content[i + open.len()..];
    after.find(&close).map_or("", |j| &after[..j])
}

fn quote(text: &str) -> String {
    format!("> {}", text.replace('\n', "\n> "))
}

/// Nom donné par un orchestrateur (agent extérieur qui pilote la session par MCP) ;
/// None s'il ne s'est pas présenté (ou s'appelle « Orchestrateur »).
pub fn orchestrator_author(m: &Message) -> Option<&str> {
    m.author.as_deref().map(str::trim).filter(|a| !a.is_empty() && !a.eq_ignore_ascii_case("Orchestrateur"))
}

/// Message d'un orchestrateur exporté : « **Claude Code** (orchestrateur) : … » (texte
/// sur la ligne s'il tient en une ligne, sinon en dessous).
fn orchestrator_markdown(m: &Message) -> String {
    let lead = match orchestrator_author(m) {
        Some(a) => format!("**{}** (orchestrateur) :", a.replace('*', "\\*").replace('_', "\\_")),
        None => "**Orchestrateur** :".to_owned(),
    };
    let text = m.shown_text().trim();
    if text.contains('\n') { format!("{lead}\n\n{text}") } else { format!("{lead} {text}").trim_end().to_owned() }
}

fn tool_markdown(block: &ToolBlock, depth: usize) -> String {
    let pad = "  ".repeat(depth);
    let arg = main_arg(&block.input);
    let status = match block.status {
        ToolStatus::Error => " — erreur",
        ToolStatus::Denied => " — refusé",
        ToolStatus::Cancelled => " — annulé",
        _ => "",
    };
    if block.name == "TodoWrite" {
        if let Some(todos) = block.input.get("todos").and_then(Value::as_array) {
            let mut lines = vec![format!("{pad}- **Tâches**{status}")];
            for t in todos {
                let done = t.get("status").and_then(Value::as_str) == Some("completed");
                let content = match t.get("content") {
                    Some(Value::String(s)) => s.clone(),
                    Some(Value::Null) | None => String::new(),
                    Some(other) => other.to_string(),
                };
                lines.push(format!("{pad}  - [{}] {content}", if done { 'x' } else { ' ' }));
            }
            return lines.join("\n");
        }
    }
    let name = if block.name.is_empty() { "Outil" } else { &block.name };
    let arg_md = if arg.is_empty() {
        String::new()
    } else {
        let a = arg.replace('`', "ˋ");
        let first: String = a.split('\n').next().unwrap_or("").chars().take(200).collect();
        format!(" `{first}`")
    };
    let mut lines = vec![format!("{pad}- **{name}**{arg_md}{status}")];
    let out = block.error.as_deref().filter(|e| !e.is_empty()).or(block.output.as_deref()).unwrap_or("").trim().to_owned();
    if !out.is_empty() {
        lines.push(fence(&clip_text(&out, 2000)).split('\n').map(|l| format!("{pad}  {l}")).collect::<Vec<_>>().join("\n"));
    }
    for child in &block.children {
        lines.push(tool_markdown(child, depth + 1));
    }
    lines.join("\n")
}

/// Transcription d'une session en Markdown (`transcriptMarkdown`).
pub fn transcript_markdown(session: Option<&SessionInfo>, messages: &[Message], provider_label: &str, agent_name: &str, exported_at: &str) -> String {
    let title = session.map(|s| s.title.as_str()).filter(|t| !t.is_empty()).unwrap_or("Session Hector Code");
    let mut out: Vec<String> = vec![format!("# {title}"), String::new()];
    if let Some(s) = session {
        if !s.root.is_empty() {
            out.push(format!("- Dossier : `{}`", s.root));
        }
        let provider = if !provider_label.is_empty() { provider_label.to_owned() } else { s.provider_id.clone().unwrap_or_default() };
        if let Some(model) = s.model.as_deref().filter(|m| !m.is_empty()) {
            out.push(format!("- Modèle : {}{model}", if provider.is_empty() { String::new() } else { format!("{provider} · ") }));
        }
    }
    out.extend([format!("- Exporté le {exported_at}"), String::new(), "---".into(), String::new()]);
    for m in messages {
        if m.optimistic {
            continue;
        }
        match m.role {
            Role::User => match m.kind {
                MessageKind::Bash => {
                    let input = bash_part(&m.content, "bash-input");
                    let stdout = bash_part(&m.content, "bash-stdout");
                    let stderr = bash_part(&m.content, "bash-stderr");
                    let body = format!("$ {}\n{stdout}{}", input.trim(), if stderr.is_empty() { String::new() } else { format!("\n{stderr}") });
                    out.extend(["### Vous · commande shell".into(), String::new(), fence(&clip_text(body.trim(), 4000)), String::new()]);
                }
                MessageKind::Memory => out.extend(["### Vous · note mémoire".into(), String::new(), quote(m.shown_text()), String::new()]),
                // Tours autonomes : rien n'a été tapé ; le résumé français suffit (les
                // blocs <task-notification> bruts sont destinés au modèle).
                MessageKind::Notification => {
                    let text = m.display.as_deref().filter(|d| !d.trim().is_empty()).unwrap_or("Tâches en arrière-plan terminées");
                    out.extend(["### Notification · tâches en arrière-plan".into(), String::new(), quote(text), String::new()]);
                }
                MessageKind::Scheduled => {
                    out.extend(["### Tâche planifiée".into(), String::new(), quote(m.content.trim()), String::new()]);
                }
                // Agent extérieur (MCP) : jamais « Vous », toujours à son nom.
                MessageKind::Orchestrator => out.extend([orchestrator_markdown(m), String::new()]),
                _ => out.extend(["### Vous".into(), String::new(), m.shown_text().to_owned(), String::new()]),
            },
            Role::Assistant => {
                let mut parts: Vec<String> = Vec::new();
                for b in &m.blocks {
                    match b {
                        Block::Text(t) => {
                            let t = strip_think(t);
                            if !t.is_empty() {
                                parts.push(t);
                            }
                        }
                        Block::Tool(t) => parts.push(tool_markdown(t, 0)),
                        Block::Other(_) => {}
                    }
                }
                if parts.is_empty() && !m.content.is_empty() {
                    parts.push(strip_think(&m.content));
                }
                if let Some(e) = m.error.as_deref().filter(|e| !e.is_empty()) {
                    parts.push(format!("> Erreur : {e}"));
                }
                if !parts.is_empty() {
                    out.extend([format!("### {agent_name}"), String::new(), parts.join("\n\n"), String::new()]);
                }
            }
            Role::System => {
                if m.kind == MessageKind::Compact {
                    out.extend(["> **Contexte compacté** — résumé :".into(), ">".into(), quote(&m.content), String::new()]);
                } else if !m.content.is_empty() {
                    out.extend([quote(&m.content), String::new()]);
                }
            }
            Role::Other(_) => {}
        }
    }
    let mut text = out.join("\n");
    while text.contains("\n\n\n") {
        text = text.replace("\n\n\n", "\n\n");
    }
    text + "\n"
}

/// Nom de fichier lisible (« Réparer l’API » → « reparer-l-api »).
pub fn slug(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars().flat_map(char::to_lowercase) {
        let mapped: &str = match c {
            'à' | 'â' | 'ä' | 'á' | 'ã' | 'å' => "a",
            'ç' => "c",
            'é' | 'è' | 'ê' | 'ë' => "e",
            'î' | 'ï' | 'í' | 'ì' => "i",
            'ô' | 'ö' | 'ó' | 'ò' | 'õ' => "o",
            'ù' | 'û' | 'ü' | 'ú' => "u",
            'ÿ' | 'ý' => "y",
            'ñ' => "n",
            'œ' => "oe",
            'æ' => "ae",
            c if c.is_ascii_alphanumeric() => {
                out.push(c);
                continue;
            }
            _ => "-",
        };
        out.push_str(mapped);
    }
    let mut collapsed = String::new();
    for c in out.chars() {
        if c == '-' && collapsed.ends_with('-') {
            continue;
        }
        collapsed.push(c);
    }
    let trimmed: String = collapsed.trim_matches('-').chars().take(50).collect();
    if trimmed.is_empty() { "session".into() } else { trimmed }
}

/// Chemin entre accents graves (les accents du chemin sont remplacés).
pub fn code_span(s: &str) -> String {
    format!("`{}`", s.replace('`', "ˋ"))
}

/// Liste de fichiers (relatifs au projet), 8 au plus puis « et N autres ».
pub fn file_list(paths: &[String], root: &str) -> String {
    let shown: Vec<String> = paths.iter().take(MAX_LISTED_FILES).map(|p| code_span(&rel_path(p, root))).collect();
    let more = paths.len() - shown.len();
    let mut s = shown.join(", ");
    if more > 0 {
        s.push_str(&format!(" et {}", plural(more, "autre", "autres")));
    }
    s
}

/// Encart (Markdown) : ce que le retour en arrière a restauré (`rewindSummary`).
pub fn rewind_summary(r: &RewindReport, code: bool, conversation: bool, root: &str, agent_name: &str) -> String {
    let mut parts: Vec<String> = Vec::new();
    if conversation {
        parts.push("conversation restaurée".into());
    }
    if code {
        if !r.restored.is_empty() {
            parts.push(format!("{} : {}", plural(r.restored.len(), "fichier restauré", "fichiers restaurés"), file_list(&r.restored, root)));
        }
        if !r.deleted.is_empty() {
            let (one, many) = (format!("fichier créé par {agent_name} supprimé"), format!("fichiers créés par {agent_name} supprimés"));
            parts.push(format!("{} : {}", plural(r.deleted.len(), &one, &many), file_list(&r.deleted, root)));
        }
        if r.restored.is_empty() && r.deleted.is_empty() {
            parts.push(if r.failed.is_empty() { "aucun fichier n’avait besoin d’être restauré" } else { "aucun fichier restauré" }.into());
        }
    }
    if !conversation {
        parts.push("conversation conservée".into());
    } else if !code {
        parts.push("fichiers laissés dans leur état actuel".into());
    }
    format!("Retour en arrière effectué : {}.", parts.join(" ; "))
}

/// Encart d'avertissement : fichiers que le retour en arrière n'a pas pu restaurer.
pub fn rewind_failures(r: &RewindReport, root: &str) -> Option<String> {
    if r.failed.is_empty() {
        return None;
    }
    let list = r.failed.iter().take(MAX_LISTED_FILES).map(|f| format!("{} ({})", code_span(&rel_path(&f.path, root)), f.error)).collect::<Vec<_>>().join(" ; ");
    Some(format!("Restauration impossible pour {} : {list}", plural(r.failed.len(), "fichier", "fichiers")))
}

/// Aperçu d'une demande dans la liste du retour en arrière (`userPreview`) ; un message
/// d'orchestrateur est précédé du nom de l'agent (« Claude Code : Lance les tests »).
pub fn user_preview(m: &Message) -> String {
    if m.kind == MessageKind::Bash {
        return bash_part(&m.content, "bash-input").trim().to_owned();
    }
    let line = first_line(m.shown_text());
    let preview = if !line.is_empty() {
        line.to_owned()
    } else if !m.attachments.is_empty() {
        "Image".into()
    } else {
        "(vide)".into()
    };
    if m.kind == MessageKind::Orchestrator {
        return format!("{} : {preview}", orchestrator_author(m).unwrap_or("Orchestrateur"));
    }
    preview
}

/// Messages auxquels on peut revenir, le plus récent d'abord : les demandes tapées et
/// celles d'un orchestrateur (ni les notes « # », ni les tours autonomes : notifications
/// de tâches et tâches planifiées, dont le texte n'a rien à faire dans la zone de saisie).
pub fn rewind_candidates(messages: &[Message]) -> Vec<&Message> {
    messages
        .iter()
        .filter(|m| m.role == Role::User && !m.optimistic && !matches!(m.kind, MessageKind::Memory | MessageKind::Notification | MessageKind::Scheduled))
        .rev()
        .collect()
}

fn local(ms: i64) -> Option<time::OffsetDateTime> {
    let dt = time::OffsetDateTime::from_unix_timestamp(ms.div_euclid(1000)).ok()?;
    let offset = time::UtcOffset::current_local_offset().unwrap_or(time::UtcOffset::UTC);
    Some(dt.to_offset(offset))
}

/// Date et heure à la française (« 05/12/2026 14:03 », secondes en option).
pub fn fr_datetime(ms: i64, seconds: bool) -> String {
    let Some(d) = local(ms) else { return String::new() };
    let base = format!("{:02}/{:02}/{} {:02}:{:02}", d.day(), d.month() as u8, d.year(), d.hour(), d.minute());
    if seconds { format!("{base}:{:02}", d.second()) } else { base }
}

/// Date ISO locale (« 2026-12-05 ») du nom de fichier d'export.
pub fn iso_date(ms: i64) -> String {
    local(ms).map(|d| format!("{}-{:02}-{:02}", d.year(), d.month() as u8, d.day())).unwrap_or_default()
}

/// Nom du fichier d'export d'une session.
pub fn export_file_name(title: &str, now_ms: i64) -> String {
    format!("hector-code-{}-{}.md", slug(title), iso_date(now_ms))
}

#[cfg(test)]
mod tests {
    use super::*;
    use hector_code_model::RewindFailure;
    use serde_json::json;

    fn user(id: &str, kind: MessageKind, content: &str) -> Message {
        Message { id: id.into(), role: Role::User, kind, content: content.into(), ..Default::default() }
    }

    fn tool(v: Value) -> ToolBlock {
        ToolBlock::from_json(v.as_object().unwrap())
    }

    #[test]
    fn markdown_export_follows_the_old_client() {
        let session = SessionInfo { id: "s".into(), title: "Mon projet".into(), root: "C:\\dev\\app".into(), provider_id: Some("lm".into()), model: Some("qwen".into()), ..Default::default() };
        let read = tool(json!({"id":"t1","name":"Read","input":{"file_path":"src/a`b.rs"},"status":"success","output":"ligne 1\nligne 2"}));
        let todo = tool(json!({"id":"t2","name":"TodoWrite","input":{"todos":[{"content":"Lire","status":"completed"},{"content":"Écrire","status":"pending"}]},"status":"success"}));
        let failed = tool(json!({"id":"t3","name":"Bash","input":{"command":"npm test\nsuite"},"status":"error","error":"code 1","output":"ignoré"}));
        let msgs = vec![
            user("u1", MessageKind::Prompt, "Bonjour"),
            Message { id: "a1".into(), role: Role::Assistant, blocks: vec![Block::Text("<think>chut</think>Je lis.".into()), Block::Tool(read), Block::Tool(todo), Block::Tool(failed)], ..Default::default() },
            user("u2", MessageKind::Bash, "<bash-input>ls </bash-input><bash-stdout>a.txt</bash-stdout><bash-stderr></bash-stderr>"),
            Message { display: Some("#Retenir\nceci".into()), ..user("u3", MessageKind::Memory, "Retenir") },
            Message { id: "c".into(), role: Role::System, kind: MessageKind::Compact, content: "Résumé\nsuite".into(), ..Default::default() },
            Message { optimistic: true, ..user("u4", MessageKind::Prompt, "en vol") },
            Message { id: "a2".into(), role: Role::Assistant, error: Some("Modèle injoignable".into()), ..Default::default() },
        ];
        let md = transcript_markdown(Some(&session), &msgs, "LM Studio", "Hector", "05/12/2026 14:03:22");
        let expected = "# Mon projet\n\n- Dossier : `C:\\dev\\app`\n- Modèle : LM Studio · qwen\n- Exporté le 05/12/2026 14:03:22\n\n---\n\n### Vous\n\nBonjour\n\n### Hector\n\nJe lis.\n\n- **Read** `src/aˋb.rs`\n  ```\n  ligne 1\n  ligne 2\n  ```\n\n- **Tâches**\n  - [x] Lire\n  - [ ] Écrire\n\n- **Bash** `npm test` — erreur\n  ```\n  code 1\n  ```\n\n### Vous · commande shell\n\n```\n$ ls\na.txt\n```\n\n### Vous · note mémoire\n\n> #Retenir\n> ceci\n\n> **Contexte compacté** — résumé :\n>\n> Résumé\n> suite\n\n### Hector\n\n> Erreur : Modèle injoignable\n\n";
        assert_eq!(md, expected);
        assert!(!md.contains("en vol"), "message optimiste exclu");
        // Tours autonomes : présentés pour ce qu'ils sont, jamais comme « Vous ».
        let auto = vec![
            Message { display: Some("Commande shell_1 terminé".into()), ..user("n", MessageKind::Notification, "<task-notification>\n<task-id>shell_1</task-id>\n</task-notification>") },
            Message { display: Some("Tâche planifiée".into()), ..user("s", MessageKind::Scheduled, "Vérifie la CI") },
        ];
        let md = transcript_markdown(None, &auto, "", "Hector", "x");
        assert!(md.contains("### Notification · tâches en arrière-plan\n\n> Commande shell_1 terminé\n"), "{md}");
        assert!(md.contains("### Tâche planifiée\n\n> Vérifie la CI\n"), "{md}");
        assert!(!md.contains("### Vous") && !md.contains("task-notification"), "{md}");
        // Sans session ni modèle.
        assert!(transcript_markdown(None, &[], "", "Claude Code", "x").starts_with("# Session Hector Code\n\n- Exporté le x\n"));
    }

    #[test]
    fn orchestrator_messages_are_signed() {
        let orch = |id: &str, author: Option<&str>, content: &str| Message { author: author.map(Into::into), ..user(id, MessageKind::Orchestrator, content) };
        let msgs = vec![
            orch("o1", Some("Claude Code"), "Ajoute un test pour le cas vide."),
            Message { id: "a1".into(), role: Role::Assistant, blocks: vec![Block::Text("Fait.".into())], ..Default::default() },
            orch("o2", Some("Codex"), "Deux points :\n- relis `main.rs`\n- lance les tests"),
            orch("o3", None, "Continue."),
            orch("o4", Some("a*b_c"), "x"),
        ];
        let md = transcript_markdown(None, &msgs, "", "Hector", "x");
        assert!(md.contains("\n**Claude Code** (orchestrateur) : Ajoute un test pour le cas vide.\n\n### Hector\n\nFait.\n"), "{md}");
        assert!(md.contains("\n**Codex** (orchestrateur) :\n\nDeux points :\n- relis `main.rs`\n- lance les tests\n"), "{md}");
        assert!(md.contains("\n**Orchestrateur** : Continue.\n"), "{md}");
        assert!(md.contains("**a\\*b\\_c** (orchestrateur) : x"), "{md}");
        assert!(!md.contains("### Vous"), "jamais présenté comme l'utilisateur : {md}");
        // Retour en arrière : proposé, aperçu au nom de l'agent.
        assert_eq!(rewind_candidates(&msgs).iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), ["o4", "o3", "o2", "o1"]);
        assert_eq!(user_preview(&msgs[0]), "Claude Code : Ajoute un test pour le cas vide.");
        assert_eq!(user_preview(&msgs[2]), "Codex : Deux points :");
        assert_eq!(user_preview(&msgs[3]), "Orchestrateur : Continue.");
        assert_eq!(orchestrator_author(&orch("o", Some(" orchestrateur "), "x")), None);
    }

    #[test]
    fn fences_grow_and_texts_clip() {
        assert_eq!(fence("a ``` b"), "````\na ``` b\n````");
        assert_eq!(clip_text("abcdef", 4), "abcd\n… (2 caractères de plus)");
        assert_eq!(clip_text("abc", 4), "abc");
        assert_eq!(strip_think("<think>x</think> Réponse <think>en cours"), "Réponse");
        assert_eq!(main_arg(&json!({"description":"  ","pattern":"foo"})), "foo");
        assert_eq!(main_arg(&json!("x")), "");
    }

    #[test]
    fn slugs_are_ascii() {
        assert_eq!(slug("Réparer l’API — v2 !"), "reparer-l-api-v2");
        assert_eq!(slug("   "), "session");
        assert_eq!(slug(&"x".repeat(80)).len(), 50);
        assert_eq!(export_file_name("Cœur", 0).split('-').take(3).collect::<Vec<_>>(), ["hector", "code", "coeur"]);
    }

    #[test]
    fn rewind_summaries() {
        let root = "C:\\p";
        let r = RewindReport { text: "x".into(), restored: vec!["C:\\p\\a.rs".into()], deleted: vec!["C:\\p\\b.rs".into(), "C:\\p\\c.rs".into()], failed: vec![] };
        assert_eq!(
            rewind_summary(&r, true, true, root, "Hector"),
            "Retour en arrière effectué : conversation restaurée ; 1 fichier restauré : `a.rs` ; 2 fichiers créés par Hector supprimés : `b.rs`, `c.rs`."
        );
        let empty = RewindReport::default();
        assert_eq!(rewind_summary(&empty, true, false, root, "Hector"), "Retour en arrière effectué : aucun fichier n’avait besoin d’être restauré ; conversation conservée.");
        assert_eq!(rewind_summary(&empty, false, true, root, "Hector"), "Retour en arrière effectué : conversation restaurée ; fichiers laissés dans leur état actuel.");
        let failed = RewindReport { failed: vec![RewindFailure { path: "C:\\p\\d.rs".into(), error: "verrouillé".into() }], ..Default::default() };
        assert_eq!(rewind_summary(&failed, true, true, root, "Hector"), "Retour en arrière effectué : conversation restaurée ; aucun fichier restauré.");
        assert_eq!(rewind_failures(&failed, root).unwrap(), "Restauration impossible pour 1 fichier : `d.rs` (verrouillé)");
        let many: Vec<String> = (0..11).map(|i| format!("C:\\p\\f{i}")).collect();
        assert!(file_list(&many, root).ends_with("`f7` et 3 autres"));
    }

    #[test]
    fn previews_and_candidates() {
        let bash = user("b", MessageKind::Bash, "<bash-input> git status </bash-input>");
        assert_eq!(user_preview(&bash), "git status");
        assert_eq!(user_preview(&user("p", MessageKind::Prompt, "\n  Première\nseconde")), "Première");
        let img = Message { attachments: vec![Default::default()], ..user("i", MessageKind::Prompt, "") };
        assert_eq!(user_preview(&img), "Image");
        assert_eq!(user_preview(&user("v", MessageKind::Prompt, "")), "(vide)");
        let msgs = vec![
            user("1", MessageKind::Prompt, "a"),
            user("2", MessageKind::Memory, "b"),
            Message { role: Role::Assistant, ..Default::default() },
            user("3", MessageKind::Command, "/init"),
            user("4", MessageKind::Notification, "<task-notification>…</task-notification>"),
            user("5", MessageKind::Scheduled, "Vérifie la CI"),
        ];
        assert_eq!(rewind_candidates(&msgs).iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), ["3", "1"], "ni notes ni tours autonomes");
    }

    #[test]
    fn dates() {
        // 2026-12-05 12:00:00 UTC : le jour reste le 5 quel que soit le fuseau européen.
        let ms = 1_796_472_000_000;
        assert_eq!(iso_date(ms), "2026-12-05");
        assert!(fr_datetime(ms, false).starts_with("05/12/2026 "));
        assert_eq!(fr_datetime(ms, true).len(), "05/12/2026 13:00:00".len());
    }
}
