//! Import d'une mémoire (fenêtre Mémoire, colonne de droite) : ce qu'un autre assistant garde
//! de l'utilisateur (ChatGPT, Claude, Gemini…) ou les fichiers mémoire d'un agent (Claude Code,
//! Codex…). Le guide (sources, prompt d'export à coller dans l'autre assistant, taille maximale)
//! vient du serveur (`GET /api/memory/import`) ; l'import part en flux SSE
//! (`POST /api/memory/import`), où l'agent mémoire range l'export partie par partie sans rien
//! retirer. Les fichiers sont lus ICI, sur la machine de l'utilisateur, et leur texte part au
//! serveur (qui peut être sur une autre machine).

use std::path::{Path, PathBuf};

use egui::{Frame, Key, Label, Margin, Modifiers, RichText, ScrollArea, Stroke, TextEdit, Ui};
use hector_core::api::{Cancel, Flow, StreamOptions};
use hector_core::task::{self, Inbox, Task};
use hector_core::theme::*;
use hector_core::widgets::{self, Btn};
use hector_core::{ApiError, JsonExt, Shared, icons, native, util};
use serde_json::{Value, json};

use crate::ui;

/// Fichiers lus au plus par ajout, et taille lue par fichier.
const MAX_FILES: usize = 200;
const MAX_FILE_BYTES: u64 = 512 * 1024;
const TEXT_EXTS: [&str; 6] = ["md", "markdown", "txt", "json", "jsonl", "mdc"];

/// Source proposée (identifiant, libellé, où trouver la mémoire).
#[derive(Clone, Debug, PartialEq)]
pub struct Source {
    pub id: String,
    pub label: String,
    pub hint: String,
}

/// Sources si le serveur ne répond pas (ancienne version) : libellés seulement.
fn fallback_sources() -> Vec<Source> {
    [("chatgpt", "ChatGPT"), ("claude", "Claude"), ("gemini", "Gemini"), ("other", "Autre")]
        .iter()
        .map(|(id, label)| Source { id: (*id).into(), label: (*label).into(), hint: String::new() })
        .collect()
}

/// Guide du serveur → (sources, prompt d'export, taille maximale).
pub fn parse_guide(v: &Value) -> (Vec<Source>, String, usize) {
    let sources: Vec<Source> = v
        .arr_of("sources")
        .iter()
        .filter_map(|s| {
            let id = s.opt_str("id")?;
            Some(Source { id: id.to_owned(), label: s.opt_str("label").unwrap_or(id).to_owned(), hint: s.str_of("hint").to_owned() })
        })
        .collect();
    let max = v.get("maxChars").and_then(Value::as_u64).unwrap_or(200_000) as usize;
    (if sources.is_empty() { fallback_sources() } else { sources }, v.str_of("prompt").to_owned(), max)
}

/// Fichiers à lire : les fichiers texte choisis, ou ceux d'un dossier (sans descendre).
pub fn text_files(paths: &[PathBuf]) -> Vec<PathBuf> {
    let is_text = |p: &Path| p.extension().and_then(|e| e.to_str()).is_some_and(|e| TEXT_EXTS.contains(&e.to_ascii_lowercase().as_str()));
    let mut out = Vec::new();
    for p in paths {
        if p.is_dir() {
            let mut inner: Vec<PathBuf> = std::fs::read_dir(p).map(|d| d.filter_map(Result::ok).map(|e| e.path()).filter(|f| f.is_file() && is_text(f)).collect()).unwrap_or_default();
            inner.sort();
            out.extend(inner);
        } else if p.is_file() {
            out.push(p.clone());
        }
        if out.len() >= MAX_FILES {
            break;
        }
    }
    out.truncate(MAX_FILES);
    out
}

/// Bloc ajouté au texte pour un fichier : son nom, puis son contenu.
pub fn file_block(name: &str, content: &str) -> String {
    format!("### {name}\n{}", content.trim())
}

/// Lit les fichiers (texte, au plus `MAX_FILE_BYTES` chacun) : (nom, contenu).
fn read_files(paths: Vec<PathBuf>) -> Vec<(String, String)> {
    text_files(&paths)
        .into_iter()
        .filter_map(|p| {
            let name = p.file_name()?.to_string_lossy().into_owned();
            let bytes = std::fs::read(&p).ok()?;
            let cut = &bytes[..bytes.len().min(MAX_FILE_BYTES as usize)];
            let text = String::from_utf8_lossy(cut).into_owned();
            (!text.trim().is_empty()).then_some((name, text))
        })
        .collect()
}

#[derive(Debug)]
enum Msg {
    Step(String),
    Progress(u64, u64),
    Memory(String),
    Message(String),
    Done,
    Error(String),
}

/// Ce que la fenêtre Mémoire doit faire après une image de l'import.
#[derive(Default)]
pub struct ImportOut {
    /// Nouveau contenu de MEMORY.md (pendant l'import).
    pub memory: Option<String>,
    /// Import fini : relire le journal.
    pub finished: bool,
    /// Retour à l'agent mémoire.
    pub back: bool,
}

pub struct MemoryImport {
    guide_task: Option<Task<Result<Value, ApiError>>>,
    sources: Vec<Source>,
    prompt: String,
    max_chars: usize,
    source: String,
    text: String,
    files: Vec<(String, usize)>,
    pick_task: Option<Task<Vec<PathBuf>>>,
    dir_task: Option<Task<Option<PathBuf>>>,
    read_task: Option<Task<Vec<(String, String)>>>,
    running: bool,
    progress: Option<(u64, u64)>,
    steps: Vec<String>,
    result: Option<String>,
    error: Option<String>,
    copied_at: Option<f64>,
    cancel: Option<Cancel>,
    inbox: Inbox<Msg>,
}

impl MemoryImport {
    pub fn new(shared: &Shared) -> Self {
        let api = shared.api.clone();
        MemoryImport {
            guide_task: Some(Task::spawn(&shared.ctx, move || api.get("/api/memory/import"))),
            sources: fallback_sources(),
            prompt: String::new(),
            max_chars: 200_000,
            source: "chatgpt".into(),
            text: String::new(),
            files: Vec::new(),
            pick_task: None,
            dir_task: None,
            read_task: None,
            running: false,
            progress: None,
            steps: Vec::new(),
            result: None,
            error: None,
            copied_at: None,
            cancel: None,
            inbox: Inbox::new(&shared.ctx),
        }
    }

    fn start(&mut self, shared: &Shared, provider: Option<&str>, model: Option<&str>) {
        let text = self.text.trim().to_owned();
        if text.is_empty() || self.running {
            return;
        }
        let body = json!({ "source": self.source, "text": text, "providerId": provider, "model": model });
        let cancel = Cancel::new();
        self.cancel = Some(cancel.clone());
        self.running = true;
        self.progress = None;
        self.steps.clear();
        self.result = None;
        self.error = None;
        let api = shared.api.clone();
        self.inbox.sender().spawn(move |out| {
            let mut finished = false;
            let opts = StreamOptions { cancel: Some(cancel.clone()), idle_timeout: None };
            let res = api.stream("POST", "/api/memory/import", Some(&body), &opts, |ev| {
                let data = ev.json();
                match ev.event.as_str() {
                    "step" => {
                        out.send(Msg::Step(data.str_of("summary").to_owned()));
                    }
                    "progress" => {
                        let n = |k: &str| data.get(k).and_then(Value::as_u64).unwrap_or(0);
                        out.send(Msg::Progress(n("part"), n("parts")));
                    }
                    "memory" => {
                        out.send(Msg::Memory(data.str_of("content").to_owned()));
                    }
                    "message" => {
                        out.send(Msg::Message(data.str_of("text").to_owned()));
                    }
                    "done" => {
                        finished = true;
                        out.send(Msg::Done);
                        return Flow::Stop;
                    }
                    "error" => {
                        finished = true;
                        out.send(Msg::Error(data.opt_str("message").unwrap_or("Erreur inconnue").to_owned()));
                        return Flow::Stop;
                    }
                    _ => {}
                }
                Flow::Continue
            });
            if !finished {
                match res {
                    _ if cancel.is_cancelled() => out.send(Msg::Error("Import arrêté : ce qui était déjà rangé reste en mémoire (et au journal).".into())),
                    Err(e) => out.send(Msg::Error(e.message)),
                    Ok(_) => out.send(Msg::Done),
                };
            }
        });
    }

    fn poll(&mut self, out: &mut ImportOut) {
        if let Some(res) = task::poll(&mut self.guide_task)
            && let Ok(v) = res
        {
            let (sources, prompt, max) = parse_guide(&v);
            self.sources = sources;
            self.prompt = prompt;
            self.max_chars = max;
        }
        if let Some(files) = self.read_task.as_mut().and_then(Task::take) {
            self.read_task = None;
            for (name, content) in files {
                if !self.text.trim().is_empty() {
                    self.text.push_str("\n\n");
                }
                self.text.push_str(&file_block(&name, &content));
                self.files.push((name, content.chars().count()));
            }
        }
        for m in self.inbox.drain() {
            match m {
                Msg::Step(s) => {
                    self.steps.push(s);
                    let extra = self.steps.len().saturating_sub(6);
                    self.steps.drain(..extra);
                }
                Msg::Progress(p, n) => self.progress = Some((p, n)),
                Msg::Memory(c) => out.memory = Some(c),
                Msg::Message(t) => self.result = Some(t),
                Msg::Done => {
                    self.running = false;
                    self.cancel = None;
                    out.finished = true;
                }
                Msg::Error(e) => {
                    self.running = false;
                    self.cancel = None;
                    self.error = Some(e);
                    out.finished = true;
                }
            }
        }
    }

    fn take_paths(&mut self, ctx: &egui::Context) {
        let mut paths = Vec::new();
        if let Some(list) = self.pick_task.as_mut().and_then(Task::take) {
            self.pick_task = None;
            paths.extend(list);
        }
        if let Some(dir) = self.dir_task.as_mut().and_then(Task::take) {
            self.dir_task = None;
            paths.extend(dir);
        }
        if !paths.is_empty() {
            self.read_task = Some(Task::spawn(ctx, move || read_files(paths)));
        }
    }

    /// Dessine la colonne de l'import.
    pub fn show(&mut self, ui: &mut Ui, shared: &Shared, provider: Option<&str>, model: Option<&str>, height: f32) -> ImportOut {
        let mut out = ImportOut::default();
        self.poll(&mut out);
        self.take_paths(ui.ctx());
        ui.spacing_mut().item_spacing.y = 8.0;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            icons::show(ui, "download", 15.0, TEXT_DIM);
            ui.label(RichText::new("Importer une mémoire").font(strong(13.0)).color(TEXT_DIM));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if Btn::ghost("Retour à l’agent").small().icon("arrow-left").enabled(!self.running).show(ui).clicked() {
                    out.back = true;
                }
            });
        });
        let footer_h = 40.0 + if self.running || self.result.is_some() || self.error.is_some() { 96.0 } else { 0.0 };
        let body_h = (height - 24.0 - 8.0 - footer_h).max(120.0);
        ScrollArea::vertical().id_salt("memory-import").max_height(body_h).min_scrolled_height(body_h).auto_shrink([false, false]).show(ui, |ui| {
            ui.set_width(ui.available_width() - 4.0);
            ui.spacing_mut().item_spacing.y = 8.0;
            ui.add(Label::new(RichText::new("Récupérez ce qu’un autre assistant ou agent sait de vous : l’agent mémoire le range dans votre mémoire, sans doublon et sans rien supprimer. Chaque import entre au journal, où vous pouvez l’annuler.").size(12.5).color(TEXT_DIM)).wrap());
            let options: Vec<(String, &str, Option<&str>)> = self.sources.iter().map(|s| (s.id.clone(), s.label.as_str(), None)).collect();
            ui.add_enabled_ui(!self.running, |ui| widgets::segmented(ui, &mut self.source, &options));

            ui.label(RichText::new("1. Récupérez votre mémoire").font(strong(13.0)).color(TEXT));
            if let Some(s) = self.sources.iter().find(|s| s.id == self.source).filter(|s| !s.hint.is_empty()) {
                ui.add(Label::new(RichText::new(&s.hint).size(12.5).color(TEXT_DIM)).wrap());
            }
            if !self.prompt.is_empty() {
                let now = ui.input(|i| i.time);
                let copied = self.copied_at.is_some_and(|t| now - t < 2.0);
                ui.horizontal(|ui| {
                    if Btn::new(if copied { "Prompt copié" } else { "Copier le prompt d’export" }).small().icon(if copied { "check" } else { "copy" }).show(ui).clicked() {
                        ui.ctx().copy_text(self.prompt.clone());
                        self.copied_at = Some(now);
                        ui.ctx().request_repaint_after(std::time::Duration::from_millis(2100));
                    }
                });
            }

            ui.label(RichText::new("2. Collez-la ici, ou ajoutez des fichiers").font(strong(13.0)).color(TEXT));
            Frame::new().fill(*BG_ELEV_2).stroke(Stroke::new(1.0, BORDER)).corner_radius(RADIUS_SM).inner_margin(Margin::symmetric(10, 8)).show(ui, |ui| {
                let w = ui.available_width();
                let resp = ui.add_enabled(
                    !self.running,
                    TextEdit::multiline(&mut self.text)
                        .id(ui.make_persistent_id("memory-import-text"))
                        .font(mono(12.0))
                        .text_color(*TEXT)
                        .hint_text(RichText::new("La réponse de l’autre assistant, vos souvenirs copiés, ou le contenu de fichiers mémoire…").color(MUTED))
                        .desired_rows(7)
                        .frame(Frame::NONE)
                        .desired_width(w),
                );
                resp.accessible_name("Mémoire à importer");
            });
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let idle = !self.running && self.pick_task.is_none() && self.dir_task.is_none() && self.read_task.is_none();
                if Btn::new("Ajouter des fichiers…").small().icon("file-plus").enabled(idle).show(ui).clicked() {
                    self.pick_task = Some(native::pick_files(ui.ctx(), "Fichiers mémoire à importer", &[("Texte, Markdown ou JSON", &TEXT_EXTS)]));
                }
                if Btn::new("Ajouter un dossier…").small().icon("folder").enabled(idle).show(ui).clicked() {
                    self.dir_task = Some(native::pick_directory(ui.ctx(), "Dossier de mémoire à importer", None));
                }
                if self.read_task.is_some() {
                    widgets::spinner(ui, 14.0);
                }
                let n = self.text.chars().count();
                let over = n > self.max_chars;
                let count = format!("{} / {} caractères", util::format_int(n as i64), util::format_int(self.max_chars as i64));
                ui.label(RichText::new(count).size(11.5).color(if over { *DANGER } else { *MUTED }));
            });
            if !self.files.is_empty() {
                let names: Vec<&str> = self.files.iter().map(|(n, _)| n.as_str()).collect();
                ui.add(Label::new(RichText::new(format!("Fichiers ajoutés : {}", names.join(", "))).size(12.5).color(TEXT_DIM)).wrap());
            }
        });

        // Pied : progression, bilan, bouton.
        if self.running {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                widgets::spinner(ui, 14.0);
                let what = match self.progress {
                    Some((p, n)) if n > 1 => format!("Import en cours… partie {p} sur {n}"),
                    _ => "Import en cours…".to_owned(),
                };
                ui.label(RichText::new(what).size(13.0).color(TEXT));
            });
            if let Some(last) = self.steps.last() {
                ui.label(RichText::new(last).size(12.5).color(TEXT_DIM));
            }
        }
        if let Some(r) = &self.result {
            Frame::new().fill(*BG_ELEV).stroke(Stroke::new(1.0, BORDER)).corner_radius(RADIUS).inner_margin(Margin::symmetric(10, 8)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ScrollArea::vertical().id_salt("memory-import-result").max_height(70.0).show(ui, |ui| {
                    ui.add(Label::new(RichText::new(r).size(12.5).color(TEXT)).wrap());
                });
            });
        }
        if let Some(e) = self.error.clone() {
            ui::error_line(ui, &e, 13.0);
        }
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            if self.running {
                if Btn::new("Arrêter l’import").icon("stop").show(ui).clicked()
                    && let Some(c) = &self.cancel
                {
                    c.cancel();
                }
            } else {
                let has_model = provider.is_some() && model.is_some();
                let n = self.text.chars().count();
                let ok = has_model && !self.text.trim().is_empty() && n <= self.max_chars;
                let ctrl_enter = ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Enter));
                if Btn::primary("Importer").icon("download").enabled(ok).show(ui).clicked() || (ctrl_enter && ok) {
                    self.start(shared, provider, model);
                }
                if !has_model {
                    ui::error_line(ui, "Choisissez un fournisseur et un modèle actifs (Réglages) pour importer.", 12.5);
                }
            }
        });
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_guide_of_the_server_is_read_with_a_fallback() {
        let v = json!({ "sources": [{ "id": "chatgpt", "label": "ChatGPT", "hint": "Paramètres" }, { "id": "x" }, { "label": "sans id" }], "prompt": "Liste tout", "maxChars": 1000 });
        let (sources, prompt, max) = parse_guide(&v);
        assert_eq!(sources.len(), 2);
        assert_eq!(sources[0], Source { id: "chatgpt".into(), label: "ChatGPT".into(), hint: "Paramètres".into() });
        assert_eq!(sources[1].label, "x");
        assert_eq!((prompt.as_str(), max), ("Liste tout", 1000));
        let (fallback, prompt, max) = parse_guide(&json!({}));
        assert_eq!(fallback.iter().map(|s| s.label.as_str()).collect::<Vec<_>>(), ["ChatGPT", "Claude", "Gemini", "Autre"]);
        assert_eq!((prompt.as_str(), max), ("", 200_000));
    }

    #[test]
    fn files_of_a_folder_are_the_text_ones_sorted() {
        let dir = std::env::temp_dir().join(format!("hector-memimport-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sous-dossier")).unwrap();
        for (name, body) in [("b_feedback.md", "- Préfère le tutoiement"), ("a_user.md", "---\nname: user\n---\nDéveloppeur Rust"), ("image.png", "x"), ("MEMORY.json", "{}")] {
            std::fs::write(dir.join(name), body).unwrap();
        }
        let files = text_files(std::slice::from_ref(&dir));
        let names: Vec<String> = files.iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
        assert_eq!(names, ["MEMORY.json", "a_user.md", "b_feedback.md"]);
        let read = read_files(vec![dir.clone()]);
        assert_eq!(read.len(), 3);
        assert_eq!(file_block(&read[1].0, &read[1].1), "### a_user.md\n---\nname: user\n---\nDéveloppeur Rust");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
