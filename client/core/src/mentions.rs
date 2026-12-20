//! Mentions « @ » des zones de saisie (chat et Hector Code). L'utilisateur désigne un
//! fichier, un dossier, une session Hector Code, une conversation, une application ou une
//! fenêtre ouverte. Ce module fournit :
//!  - les candidats du menu « @ » : le serveur (`GET /api/mentions`) cherche les chemins, les
//!    sessions, les conversations et les applications ; le client liste les fenêtres
//!    ([`crate::desktop`]). Dans le chat, les chemins sont cherchés sur cette machine
//!    ([`SearchOpts::local_paths`]) : le chat envoie lui-même le contenu des fichiers et la
//!    liste des dossiers, le serveur (peut-être sur un autre ordinateur) ne lit jamais son disque ;
//!  - le jeton inséré dans le texte (« @session:"Refonte" », « @"C:\Mes documents\a.txt" ») ;
//!  - la liste envoyée au serveur avec le message, et les captures des fenêtres, jointes en
//!    images. Le serveur rédige ensuite le contexte transmis au modèle (`server/utils/mentions.js`).

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::api::{Api, ApiResult, enc};
use crate::desktop;
use crate::task::Task;

/// Mentions envoyées au plus avec un message (comme le serveur).
pub const MAX_MENTIONS: usize = 10;
/// Fenêtres proposées au plus dans le menu.
const MAX_WINDOWS: usize = 10;
/// Longueur maximale d'un libellé dans un jeton.
const TOKEN_LABEL: usize = 60;

/// Genre d'élément mentionné.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MentionKind {
    File,
    Folder,
    Session,
    Conversation,
    App,
    Window,
}

impl MentionKind {
    /// Nom du genre dans l'API du serveur.
    pub fn id(self) -> &'static str {
        match self {
            MentionKind::File => "file",
            MentionKind::Folder => "folder",
            MentionKind::Session => "session",
            MentionKind::Conversation => "conversation",
            MentionKind::App => "app",
            MentionKind::Window => "window",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Some(match id {
            "file" | "path" => MentionKind::File,
            "folder" => MentionKind::Folder,
            "session" => MentionKind::Session,
            "conversation" => MentionKind::Conversation,
            "app" => MentionKind::App,
            "window" => MentionKind::Window,
            _ => return None,
        })
    }

    /// Icône (`hector_core::icons`).
    pub fn icon(self) -> &'static str {
        match self {
            MentionKind::File => "file-code",
            MentionKind::Folder => "folder",
            MentionKind::Session => "terminal",
            MentionKind::Conversation => "message-square",
            MentionKind::App => "layout-grid",
            MentionKind::Window => "app-window",
        }
    }

    /// Nom du genre pour l'interface.
    pub fn label(self) -> &'static str {
        match self {
            MentionKind::File => "Fichier",
            MentionKind::Folder => "Dossier",
            MentionKind::Session => "Session",
            MentionKind::Conversation => "Conversation",
            MentionKind::App => "Application",
            MentionKind::Window => "Fenêtre",
        }
    }

    /// Titre de groupe dans le menu « @ ».
    pub fn group(self) -> &'static str {
        match self {
            MentionKind::File | MentionKind::Folder => "Chemins",
            MentionKind::Session => "Sessions Hector Code",
            MentionKind::Conversation => "Conversations",
            MentionKind::App => "Applications",
            MentionKind::Window => "Fenêtres ouvertes",
        }
    }

    /// Préfixe du jeton (« @session:… ») ; aucun pour un chemin.
    fn prefix(self) -> Option<&'static str> {
        match self {
            MentionKind::File | MentionKind::Folder => None,
            MentionKind::Session => Some("session"),
            MentionKind::Conversation => Some("conversation"),
            MentionKind::App => Some("app"),
            MentionKind::Window => Some("fenêtre"),
        }
    }
}

/// Élément mentionné.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mention {
    pub kind: MentionKind,
    /// Chemin, identifiant de session ou de conversation, commande de lancement d'une
    /// application ; vide pour une fenêtre.
    pub value: String,
    pub label: String,
    /// Précision du menu : dossier parent, projet, exécutable…
    pub detail: String,
    /// Exécutable d'une fenêtre (« Code.exe »).
    pub app: Option<String>,
    /// Raccourci du menu Démarrer d'une application.
    pub shortcut: Option<String>,
    /// Fenêtre : identifiant système, pour la capture.
    pub window: Option<u64>,
    /// Fenêtre réduite (pas de capture possible).
    pub minimized: bool,
    /// Fichier joint dans la saisie d'Hector Code (trombone, glisser-déposer) plutôt que
    /// choisi dans le menu « @ » : le serveur ne donne au modèle que son chemin, sans le lire.
    pub attached: bool,
}

impl Mention {
    pub fn new(kind: MentionKind, value: impl Into<String>, label: impl Into<String>) -> Self {
        Mention { kind, value: value.into(), label: label.into(), detail: String::new(), app: None, shortcut: None, window: None, minimized: false, attached: false }
    }

    /// Jeton inséré dans le texte : « @chemin » (entre guillemets s'il contient un blanc) ou
    /// « @genre:libellé » (libellé entre guillemets s'il contient un blanc).
    pub fn token(&self) -> String {
        match self.kind.prefix() {
            None => quoted_if_needed(&self.value),
            Some(prefix) => {
                let clean: String = self.label.chars().map(|c| if c == '"' { '\'' } else if c.is_control() { ' ' } else { c }).collect();
                let clean = clean.split_whitespace().collect::<Vec<_>>().join(" ");
                let clean = if clean.chars().count() > TOKEN_LABEL { format!("{}…", clean.chars().take(TOKEN_LABEL - 1).collect::<String>().trim_end()) } else { clean };
                format!("@{prefix}:{}", quoted_if_needed(&clean)[1..].to_owned())
            }
        }
    }

    /// Corps envoyé au serveur (`captured` : résultat de la capture d'une fenêtre).
    pub fn to_json(&self, captured: Option<bool>) -> Value {
        let mut v = json!({ "kind": self.kind.id(), "value": self.value, "label": self.label });
        if let Some(app) = &self.app {
            v["app"] = json!(app);
        }
        if let Some(s) = &self.shortcut {
            v["shortcut"] = json!(s);
        }
        if captured == Some(false) {
            v["captured"] = json!(false);
        }
        if self.attached {
            v["attached"] = json!(true);
        }
        v
    }

    /// Mention relue d'un corps envoyé (brouillon rendu à la saisie). Les fenêtres ne sont
    /// pas relues : leur capture est déjà dans les images.
    pub fn from_json(v: &Value) -> Option<Self> {
        let kind = MentionKind::from_id(v.get("kind")?.as_str()?)?;
        if kind == MentionKind::Window {
            return None;
        }
        let s = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_owned);
        let mut m = Mention::new(kind, s("value")?, s("label").unwrap_or_default());
        m.app = s("app");
        m.shortcut = s("shortcut");
        m.attached = v.get("attached").and_then(Value::as_bool) == Some(true);
        Some(m)
    }

    /// Élément de la réponse de `GET /api/mentions`.
    pub fn from_search(v: &Value) -> Option<Self> {
        let kind = MentionKind::from_id(v.get("kind")?.as_str()?)?;
        let s = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_owned);
        let value = s("value")?;
        let mut m = Mention::new(kind, value.clone(), s("label").unwrap_or(value));
        m.detail = s("detail").unwrap_or_default();
        m.shortcut = s("shortcut");
        Some(m)
    }

    /// Fenêtre du bureau.
    pub fn from_window(w: &desktop::WindowInfo) -> Self {
        let mut m = Mention::new(MentionKind::Window, "", w.title.clone());
        m.detail = if w.minimized { format!("{} · réduite, sans capture", w.app) } else { w.app.clone() };
        m.app = Some(w.app.clone());
        m.window = Some(w.id);
        m.minimized = w.minimized;
        m
    }
}

// --- Saisie : déclenchement et insertion (positions en caractères, comme le curseur d'egui) ---

/// Position en octets du caractère d'indice `chars` (fin du texte au-delà).
pub fn byte_at(text: &str, chars: usize) -> usize {
    text.char_indices().nth(chars).map_or(text.len(), |(i, _)| i)
}

fn char_len(text: &str) -> usize {
    text.chars().count()
}

/// Requête « @ » sous le curseur : `(requête, début, fin)`. Le « @ » est le dernier avant le
/// curseur, précédé d'un blanc (ou en début) et suivi de caractères sans blanc, « @ » ni
/// guillemet ; ou « @" » suivi de caractères sans guillemet ni retour à la ligne (requête
/// entre guillemets, qui peut contenir des blancs : « @"C:\Program Files\ »). `fin` : fin
/// du mot sous le curseur.
pub fn trigger(text: &str, caret: usize) -> Option<(String, usize, usize)> {
    let caret = caret.min(char_len(text));
    let chars: Vec<char> = text.chars().take(caret).collect();
    let end = caret + text.chars().skip(caret).take_while(|c| !c.is_whitespace()).count();
    let at = chars.iter().rposition(|c| *c == '@')?;
    let after = &chars[at + 1..];
    let boundary = at == 0 || chars[at - 1].is_whitespace();
    if !boundary {
        return None;
    }
    if after.first() == Some(&'"') && after[1..].iter().all(|c| *c != '"' && *c != '\n') {
        return Some((after[1..].iter().collect(), at, end));
    }
    after.iter().all(|c| !c.is_whitespace() && *c != '@' && *c != '"').then(|| (after.iter().collect(), at, end))
}

/// Remplace la requête « @… » (`start`..`end`) par `token` suivi d'un espace ; renvoie le
/// texte et la position du curseur.
pub fn accept_token(text: &str, start: usize, end: usize, token: &str) -> (String, usize) {
    let token = format!("{token} ");
    let after = text[byte_at(text, end)..].trim_start();
    let before = &text[..byte_at(text, start)];
    let caret = char_len(before) + char_len(&token);
    (format!("{before}{token}{after}"), caret)
}

/// Tab sur un dossier : la requête devient son chemin suivi du séparateur, sans espace, pour
/// continuer la complétion à l'intérieur (« @"C:\Program Files\ » s'il contient un blanc).
pub fn descend(text: &str, start: usize, end: usize, folder: &str) -> (String, usize) {
    let sep = if folder.contains('\\') || !folder.contains('/') { '\\' } else { '/' };
    let mut path = folder.trim_end_matches(['/', '\\']).to_owned();
    path.push(sep);
    let token = if path.chars().any(char::is_whitespace) { format!("@\"{path}") } else { format!("@{path}") };
    let after = &text[byte_at(text, end)..];
    let before = &text[..byte_at(text, start)];
    let caret = char_len(before) + char_len(&token);
    (format!("{before}{token}{after}"), caret)
}

/// « @texte », ou « @"texte" » si le texte contient un blanc ou un guillemet.
fn quoted_if_needed(text: &str) -> String {
    if text.is_empty() || text.chars().any(|c| c.is_whitespace() || c == '"') {
        format!("@\"{}\"", text.replace('"', "'"))
    } else {
        format!("@{text}")
    }
}

/// La saisie ressemble-t-elle à un chemin (absolu, « ~ », ou avec un séparateur) ?
/// Même règle que le serveur.
pub fn is_path_like(q: &str) -> bool {
    is_absolute_like(q) || q.contains(['/', '\\']) || q.starts_with("./") || q.starts_with(".\\") || q.starts_with("../") || q.starts_with("..\\")
}

/// Chemin absolu (« C:\ », « C: », « / », « \ ») ou depuis le dossier personnel (« ~ »).
pub fn is_absolute_like(q: &str) -> bool {
    let b = q.as_bytes();
    (b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':') || q.starts_with(['/', '\\', '~'])
}

/// Minuscules sans accents (comparaisons du menu).
pub fn fold(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars().flat_map(char::to_lowercase) {
        match c {
            'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' => out.push('a'),
            'ç' => out.push('c'),
            'è' | 'é' | 'ê' | 'ë' => out.push('e'),
            'ì' | 'í' | 'î' | 'ï' => out.push('i'),
            'ñ' => out.push('n'),
            'ò' | 'ó' | 'ô' | 'õ' | 'ö' => out.push('o'),
            'ù' | 'ú' | 'û' | 'ü' => out.push('u'),
            'ý' | 'ÿ' => out.push('y'),
            'œ' => out.push_str("oe"),
            'æ' => out.push_str("ae"),
            _ => out.push(c),
        }
    }
    out
}

/// Tous les mots de la requête apparaissent-ils dans le texte (sans accents ni casse) ?
pub fn matches(text: &str, q: &str) -> bool {
    let t = fold(text);
    fold(q).split_whitespace().all(|w| t.contains(w))
}

/// Fenêtres ouvertes correspondant à la requête (titre ou exécutable).
pub fn windows_matching(list: &[desktop::WindowInfo], q: &str) -> Vec<Mention> {
    list.iter().filter(|w| matches(&format!("{} {}", w.title, w.app), q)).take(MAX_WINDOWS).map(Mention::from_window).collect()
}

/// Options d'une recherche « @ ».
#[derive(Clone, Debug, Default)]
pub struct SearchOpts {
    /// Genres demandés au serveur (« path,session,conversation,app »).
    pub kinds: &'static str,
    /// Session Hector Code : chemins relatifs résolus depuis son dossier.
    pub session_id: Option<String>,
    /// Les chemins relatifs sont déjà couverts par la recherche des fichiers du projet :
    /// on ne les demande pas au serveur.
    pub skip_relative_paths: bool,
    /// Proposer aussi les fenêtres ouvertes.
    pub windows: bool,
    /// Chemins cherchés sur cette machine et non sur celle du serveur (chat : le serveur peut
    /// tourner ailleurs, et le contenu des fichiers part avec le message). `kinds` ne doit
    /// alors pas demander « path » au serveur.
    pub local_paths: bool,
}

/// Genres demandés au serveur par défaut.
pub const SERVER_KINDS: &str = "path,session,conversation,app";

/// Genres demandés au serveur quand les chemins sont cherchés sur cette machine (chat).
pub const SERVER_KINDS_NO_PATH: &str = "session,conversation,app";

/// Recherche bloquante (fil de travail) : serveur, puis fenêtres placées avant les applications.
pub fn search_blocking(api: &Api, q: &str, opts: &SearchOpts) -> Vec<Mention> {
    if opts.local_paths && is_path_like(q) {
        return search_local_paths(q);
    }
    let relative_path = is_path_like(q) && !is_absolute_like(q);
    let mut items = if opts.local_paths && q.is_empty() { local_starting_points() } else { Vec::new() };
    if !(opts.skip_relative_paths && relative_path) {
        items.extend(search_server(api, q, opts).unwrap_or_default());
    }
    if opts.windows && !is_path_like(q) {
        let wins = windows_matching(&desktop::windows(), q);
        let at = items.iter().position(|m| m.kind == MentionKind::App).unwrap_or(items.len());
        items.splice(at..at, wins);
    }
    items
}

// --- Chemins de cette machine (chat) ------------------------------------------------------------

/// Éléments proposés au plus par une recherche de chemins (comme le serveur).
const MAX_PATH_ITEMS: usize = 40;
/// Entrées d'un dossier mentionné, au plus.
pub const MAX_FOLDER_ENTRIES: usize = 300;

fn home_dir() -> PathBuf {
    std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."))
}

/// Chemin absolu d'une saisie (« ~ » : dossier personnel ; relatif : depuis le dossier
/// personnel ; « C: » : racine du lecteur).
fn resolve_input(q: &str) -> PathBuf {
    let t = q.trim().trim_matches(['"', '\'']);
    let home = home_dir();
    let p = if t == "~" {
        home
    } else if let Some(rest) = t.strip_prefix("~/").or_else(|| t.strip_prefix("~\\")) {
        home.join(rest)
    } else if t.len() == 2 && t.as_bytes()[0].is_ascii_alphabetic() && t.as_bytes()[1] == b':' {
        PathBuf::from(format!("{t}\\"))
    } else {
        let p = PathBuf::from(t);
        if p.is_absolute() || is_absolute_like(t) { p } else { home.join(p) }
    };
    p
}

fn is_dir_entry(e: &std::fs::DirEntry) -> bool {
    match e.file_type() {
        Ok(t) if t.is_symlink() => std::fs::metadata(e.path()).is_ok_and(|m| m.is_dir()),
        Ok(t) => t.is_dir(),
        Err(_) => false,
    }
}

/// Complétion de chemin sur cette machine : entrées du dossier tapé qui commencent par le
/// dernier segment (sans accents ni casse) ; dossiers d'abord.
pub fn search_local_paths(q: &str) -> Vec<Mention> {
    let ends_with_sep = q.ends_with(['/', '\\']);
    let abs = resolve_input(if q.is_empty() { "~" } else { q });
    let (dir, prefix) = if ends_with_sep || q.is_empty() {
        (abs, String::new())
    } else {
        let prefix = abs.file_name().map(|n| fold(&n.to_string_lossy())).unwrap_or_default();
        (abs.parent().map(Path::to_path_buf).unwrap_or(abs), prefix)
    };
    let Ok(entries) = std::fs::read_dir(&dir) else { return Vec::new() };
    let detail = dir.to_string_lossy().into_owned();
    let mut out: Vec<(bool, String, Mention)> = Vec::new();
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if prefix.is_empty() && name.starts_with('.') {
            continue;
        }
        if !prefix.is_empty() && !fold(&name).starts_with(&prefix) {
            continue;
        }
        let is_dir = is_dir_entry(&e);
        let mut m = Mention::new(if is_dir { MentionKind::Folder } else { MentionKind::File }, e.path().to_string_lossy().into_owned(), name.clone());
        m.detail = detail.clone();
        out.push((is_dir, fold(&name), m));
    }
    out.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    out.into_iter().take(MAX_PATH_ITEMS).map(|(_, _, m)| m).collect()
}

/// Points de départ quand rien n'est tapé : dossiers usuels de cette machine.
pub fn local_starting_points() -> Vec<Mention> {
    let home = home_dir();
    let mut list = Vec::new();
    for (name, label) in [("Desktop", "Bureau"), ("Documents", "Documents"), ("Downloads", "Téléchargements")] {
        let p = home.join(name);
        if p.is_dir() {
            let mut m = Mention::new(MentionKind::Folder, p.to_string_lossy().into_owned(), label);
            m.detail = p.to_string_lossy().into_owned();
            list.push(m);
        }
    }
    let mut m = Mention::new(MentionKind::Folder, home.to_string_lossy().into_owned(), "Dossier personnel");
    m.detail = home.to_string_lossy().into_owned();
    list.push(m);
    list
}

/// Liste d'un dossier de cette machine envoyée avec le message (dossiers d'abord, « nom/ »).
pub fn folder_listing(path: &Path) -> Result<String, String> {
    let entries = std::fs::read_dir(path).map_err(|e| format!("Dossier illisible : {e}"))?;
    let mut list: Vec<(bool, String, String)> = entries
        .flatten()
        .map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let dir = is_dir_entry(&e);
            (dir, fold(&name), if dir { format!("{name}/") } else { name })
        })
        .collect();
    list.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    let total = list.len();
    let mut out: Vec<String> = list.into_iter().take(MAX_FOLDER_ENTRIES).map(|(_, _, n)| n).collect();
    if total > MAX_FOLDER_ENTRIES {
        out.push(format!("[… {} more entries]", total - MAX_FOLDER_ENTRIES));
    }
    Ok(out.join("\n"))
}

/// `GET /api/mentions`.
pub fn search_server(api: &Api, q: &str, opts: &SearchOpts) -> ApiResult<Vec<Mention>> {
    let kinds = if opts.kinds.is_empty() { SERVER_KINDS } else { opts.kinds };
    let mut path = format!("/api/mentions?q={}&kinds={}", enc(q), enc(kinds));
    if let Some(id) = &opts.session_id {
        path.push_str(&format!("&sessionId={}", enc(id)));
    }
    let v = api.get(&path)?;
    Ok(v.get("items").and_then(Value::as_array).map(|a| a.iter().filter_map(Mention::from_search).collect()).unwrap_or_default())
}

/// Recherche « @ » en cours : une requête à la fois, résultats de la dernière seulement.
#[derive(Default)]
pub struct MentionSearch {
    task: Option<(String, Task<Vec<Mention>>)>,
    /// Requête des résultats affichés (ou en cours).
    pub query: String,
    pub items: Vec<Mention>,
    pub loading: bool,
}

impl MentionSearch {
    /// Résultats déjà connus (tests, valeurs fixes).
    pub fn with_results(query: impl Into<String>, items: Vec<Mention>) -> Self {
        MentionSearch { task: None, query: query.into(), items, loading: false }
    }

    /// Lance la recherche de `q` (la précédente est abandonnée).
    pub fn start(&mut self, ctx: &egui::Context, api: &Api, q: &str, opts: SearchOpts) {
        let (api, query) = (api.clone(), q.to_owned());
        self.query = query.clone();
        self.loading = true;
        self.task = Some((query.clone(), Task::spawn(ctx, move || search_blocking(&api, &query, &opts))));
    }

    /// Relève les résultats arrivés ; vrai s'ils ont changé.
    pub fn poll(&mut self) -> bool {
        let Some((q, task)) = self.task.as_mut() else { return false };
        match task.take() {
            Some(items) => {
                if *q == self.query {
                    self.items = items;
                    self.loading = false;
                }
                self.task = None;
                true
            }
            None if task.is_pending() => false,
            None => {
                self.task = None;
                self.loading = false;
                true
            }
        }
    }
}

/// Mentions dont le jeton figure encore dans le texte, dans l'ordre du texte (sans doublon,
/// au plus [`MAX_MENTIONS`]).
pub fn collect(text: &str, known: &[Mention]) -> Vec<Mention> {
    let mut found: Vec<(usize, Mention)> = Vec::new();
    for m in known {
        let token = m.token();
        if found.iter().any(|(_, f)| f.token() == token) {
            continue;
        }
        if let Some(at) = find_token(text, &token) {
            found.push((at, m.clone()));
        }
    }
    found.sort_by_key(|(at, _)| *at);
    found.into_iter().map(|(_, m)| m).take(MAX_MENTIONS).collect()
}

/// Position d'un jeton entier : précédé d'un blanc (ou en début) et, s'il ne finit pas par
/// un guillemet, suivi d'un blanc, d'une ponctuation ou de la fin.
fn find_token(text: &str, token: &str) -> Option<usize> {
    let mut from = 0;
    while let Some(i) = text[from..].find(token) {
        let at = from + i;
        let before_ok = text[..at].chars().next_back().is_none_or(char::is_whitespace);
        let after = text[at + token.len()..].chars().next();
        let after_ok = token.ends_with('"') || after.is_none_or(|c| c.is_whitespace() || ".,;:!?)]}»'\"".contains(c));
        if before_ok && after_ok {
            return Some(at);
        }
        from = at + token.len();
    }
    None
}

/// Mentions prêtes à partir : corps JSON pour le serveur et captures (data URLs JPEG).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Prepared {
    pub mentions: Vec<Value>,
    pub images: Vec<String>,
    /// Titre de la fenêtre de chaque capture (même ordre que `images`).
    pub titles: Vec<String>,
}

/// Faut-il capturer des fenêtres (donc préparer sur un fil de travail) ?
pub fn needs_capture(list: &[Mention]) -> bool {
    list.iter().any(|m| m.kind == MentionKind::Window && m.window.is_some() && !m.minimized)
}

/// Prépare l'envoi : capture les fenêtres (bloquant si [`needs_capture`]).
pub fn prepare(list: &[Mention]) -> Prepared {
    let mut out = Prepared::default();
    for m in list.iter().take(MAX_MENTIONS) {
        let captured = match (m.kind, m.window) {
            (MentionKind::Window, Some(id)) if !m.minimized => match desktop::capture_data_url(id) {
                Ok(url) => {
                    out.images.push(url);
                    out.titles.push(m.label.clone());
                    Some(true)
                }
                Err(_) => Some(false),
            },
            (MentionKind::Window, _) => Some(false),
            _ => None,
        };
        out.mentions.push(m.to_json(captured));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_paths_complete_on_this_machine_and_folders_list_themselves() {
        let dir = std::env::temp_dir().join(format!("hector-local-paths-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("Été")).unwrap();
        std::fs::write(dir.join("été.txt"), "x").unwrap();
        std::fs::write(dir.join("Autre.md"), "x").unwrap();
        std::fs::write(dir.join(".cache"), "x").unwrap();
        let sep = std::path::MAIN_SEPARATOR;
        let all = search_local_paths(&format!("{}{sep}", dir.display()));
        assert_eq!(all.iter().map(|m| (m.kind, m.label.as_str())).collect::<Vec<_>>(), [(MentionKind::Folder, "Été"), (MentionKind::File, "Autre.md"), (MentionKind::File, "été.txt")], "dossiers d'abord, fichiers cachés omis");
        let prefix = search_local_paths(&format!("{}{sep}ETE", dir.display()));
        assert_eq!(prefix.iter().map(|m| m.label.as_str()).collect::<Vec<_>>(), ["Été", "été.txt"], "préfixe sans accents ni casse");
        assert_eq!(folder_listing(&dir).unwrap(), "Été/\n.cache\nAutre.md\nété.txt");
        assert!(folder_listing(&dir.join("absent")).is_err());
        assert!(local_starting_points().last().is_some_and(|m| m.label == "Dossier personnel"));
        // Recherche du chat : un chemin ne part jamais au serveur (ici injoignable).
        let opts = SearchOpts { kinds: SERVER_KINDS_NO_PATH, local_paths: true, ..Default::default() };
        assert_eq!(search_blocking(&Api::local(9), &format!("{}{sep}Au", dir.display()), &opts).len(), 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn win(id: u64, title: &str, app: &str, minimized: bool) -> desktop::WindowInfo {
        desktop::WindowInfo { id, title: title.into(), app: app.into(), path: None, minimized }
    }

    #[test]
    fn tokens_quote_only_when_needed() {
        assert_eq!(Mention::new(MentionKind::File, "C:\\src\\a.rs", "a.rs").token(), "@C:\\src\\a.rs");
        assert_eq!(Mention::new(MentionKind::Folder, "C:\\Mes documents", "Mes documents").token(), "@\"C:\\Mes documents\"");
        assert_eq!(Mention::new(MentionKind::Session, "s1", "Refonte du formulaire").token(), "@session:\"Refonte du formulaire\"");
        assert_eq!(Mention::new(MentionKind::App, "C:\\b.exe", "Blender").token(), "@app:Blender");
        assert_eq!(Mention::new(MentionKind::Conversation, "c1", "Dit \"bonjour\"\n").token(), "@conversation:\"Dit 'bonjour'\"");
        let long = Mention::new(MentionKind::Window, "", "x".repeat(80)).token();
        assert_eq!(long.chars().count(), "@fenêtre:".chars().count() + TOKEN_LABEL);
        assert!(long.ends_with('…'));
    }

    #[test]
    fn json_round_trip_and_search_items() {
        let mut app = Mention::new(MentionKind::App, "C:\\b.exe", "Blender");
        app.shortcut = Some("C:\\menu\\Blender.lnk".into());
        let v = app.to_json(None);
        assert_eq!(v, json!({"kind": "app", "value": "C:\\b.exe", "label": "Blender", "shortcut": "C:\\menu\\Blender.lnk"}));
        assert_eq!(Mention::from_json(&v), Some(app));
        let w = Mention::from_window(&win(7, "main.rs — Code", "Code.exe", false));
        assert_eq!(w.to_json(Some(false)), json!({"kind": "window", "value": "", "label": "main.rs — Code", "app": "Code.exe", "captured": false}));
        assert_eq!(Mention::from_json(&w.to_json(Some(true))), None, "fenêtre : capture déjà jointe");
        let item = json!({"kind": "folder", "label": "src", "detail": "C:\\p", "value": "C:\\p\\src"});
        let m = Mention::from_search(&item).unwrap();
        assert_eq!((m.kind, m.label.as_str(), m.detail.as_str()), (MentionKind::Folder, "src", "C:\\p"));
        assert!(Mention::from_search(&json!({"kind": "inconnu", "value": "x"})).is_none());
    }

    #[test]
    fn path_detection_matches_the_server() {
        for p in ["C:\\Users", "C:", "~/x", "/etc", "src/a", "..\\b"] {
            assert!(is_path_like(p), "{p}");
        }
        for p in ["formul", "", "main.rs"] {
            assert!(!is_path_like(p), "{p}");
        }
        assert!(is_absolute_like("D:\\") && is_absolute_like("~") && !is_absolute_like("src/a"));
    }

    #[test]
    fn windows_are_filtered_without_accents() {
        let list = vec![win(1, "Réglages — HectorLLM", "HectorLLM.exe", false), win(2, "main.rs — Visual Studio Code", "Code.exe", true)];
        assert_eq!(windows_matching(&list, "reglages").len(), 1);
        let code = windows_matching(&list, "code main");
        assert_eq!(code.len(), 1);
        assert!(code[0].minimized && code[0].detail.contains("réduite"));
        assert_eq!(windows_matching(&list, "").len(), 2);
        assert_eq!(fold("ÉCOLE Œuvre"), "ecole oeuvre");
    }

    #[test]
    fn collect_keeps_tokens_still_in_the_text() {
        let s = Mention::new(MentionKind::Session, "s1", "Refonte du formulaire");
        let a = Mention::new(MentionKind::App, "b.exe", "Blender");
        let f = Mention::new(MentionKind::File, "C:\\a.txt", "a.txt");
        let known = vec![s.clone(), a.clone(), f.clone(), a.clone()];
        let text = "Ouvre @app:Blender, puis reprends @session:\"Refonte du formulaire\"";
        assert_eq!(collect(text, &known), vec![a.clone(), s.clone()], "ordre du texte, sans doublon ni jeton effacé");
        assert!(collect("@app:Blender2", &known).is_empty(), "jeton plus long : autre chose");
        assert!(collect("x@app:Blender", &known).is_empty());
        assert_eq!(collect("@C:\\a.txt.", &known), vec![f]);
    }

    #[test]
    fn triggers_and_insertion() {
        assert_eq!(trigger("lis @src/ma", 11), Some(("src/ma".into(), 4, 11)));
        assert_eq!(trigger("@", 1), Some((String::new(), 0, 1)));
        assert_eq!(trigger("a@b", 3), None, "adresse : pas de mention");
        assert_eq!(trigger("lis @src/ma.rs puis", 19), None);
        assert_eq!(trigger("é @fi chier", 5), Some(("fi".into(), 2, 5)), "positions en caractères");
        assert_eq!(trigger("vois @\"C:\\Program Files\\", 24), Some(("C:\\Program Files\\".into(), 5, 24)));
        assert_eq!(trigger("@\"Mes docs\" puis", 16), None, "guillemet fermé");
        assert_eq!(accept_token("ouvre @ble et", 6, 10, "@app:Blender"), ("ouvre @app:Blender et".into(), 19));
        assert_eq!(descend("@C:\\Us", 0, 6, "C:\\Users"), ("@C:\\Users\\".into(), 10));
        assert_eq!(descend("@\"C:\\Pro", 0, 8, "C:\\Program Files"), ("@\"C:\\Program Files\\".into(), 19));
        assert_eq!(descend("@~/d puis", 0, 4, "/home/a/docs/"), ("@/home/a/docs/ puis".into(), 14));
    }

    #[test]
    fn prepare_without_capture() {
        let mut w = Mention::from_window(&win(1, "Réduite", "x.exe", true));
        assert!(!needs_capture(std::slice::from_ref(&w)), "réduite : rien à capturer");
        let p = prepare(&[w.clone(), Mention::new(MentionKind::Session, "s1", "S")]);
        assert_eq!(p.mentions.len(), 2);
        assert_eq!(p.mentions[0]["captured"], json!(false));
        assert!(p.mentions[1].get("captured").is_none() && p.images.is_empty());
        w.minimized = false;
        assert!(needs_capture(&[w]));
    }
}
