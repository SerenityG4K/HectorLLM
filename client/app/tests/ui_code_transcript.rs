//! Transcription d'Hector Code et demandes en attente, rendues hors écran SANS
//! l'espace de travail : harnais egui_kittest direct qui appelle `transcript`,
//! `pending_prompt`, `todo_panel` et `diff_view` sur des `CodeState` construits à
//! partir d'états REST réalistes (tous les genres de blocs), puis contre le vrai
//! serveur de test (scénario `demo+code`) piloté par un `CodeStore`.
//!
//! `HECTOR_CAPTURE=<dossier> timeout 1200 cargo test -p hectorllm --test ui_code_transcript`
//! puis regardez les PNG.

mod support;

use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use egui::{Key, Vec2, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use hector_code_model::*;
use hector_code_transcript::*;
use hector_core::Api;
use hector_core::prefs::Prefs;
use serde_json::{Value, json};
use support::{FixtureServer, gpu};

const ROOT: &str = r"C:\Projets\demo";

fn abs(rel: &str) -> String {
    format!(r"{ROOT}\{}", rel.replace('/', r"\"))
}

fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as i64
}

// ---------------------------------------------------------------------------
// Harnais

/// Transcription seule.
struct Scene {
    state: CodeState,
    view: TranscriptView,
    agent: Agent,
    actions: Vec<TranscriptAction>,
}

fn builder<S>(size: Vec2) -> egui_kittest::HarnessBuilder<S> {
    builder_in(size, support::test_theme())
}

/// Harnais dans un thème donné (jetons et visuels egui).
fn builder_in<S>(size: Vec2, t: egui::Theme) -> egui_kittest::HarnessBuilder<S> {
    Harness::builder()
        .with_size(size)
        .with_step_dt(0.05)
        .with_max_steps(400)
        .allow_missing_glyphs()
        .with_theme(t)
        .with_context_setup(move |ctx| {
            hector_core::install(ctx);
            support::apply_theme(ctx, t);
        })
        .wgpu()
}

fn scene(state: CodeState, size: Vec2) -> Harness<'static, Scene> {
    scene_in(state, size, support::test_theme())
}

fn scene_in(state: CodeState, size: Vec2, t: egui::Theme) -> Harness<'static, Scene> {
    let agent = agent_for(state.session.as_ref());
    builder_in(size, t).build_ui_state(
        |ui, s: &mut Scene| {
            let ctx = TranscriptCtx { state: &s.state, root: ROOT, agent: &s.agent };
            let actions = transcript(ui, &mut s.view, &ctx);
            s.actions.extend(actions);
        },
        Scene { state, view: TranscriptView::default(), agent, actions: Vec::new() },
    )
}

/// Carte de demande seule (dans un cadre de la largeur du dock).
struct Card {
    request: PendingRequest,
    view: PromptView,
    agent: Agent,
    responses: Vec<RequestResponse>,
}

fn card(request: Value, size: Vec2) -> Harness<'static, Card> {
    card_in(request, size, support::test_theme())
}

fn card_in(request: Value, size: Vec2, t: egui::Theme) -> Harness<'static, Card> {
    let request = PendingRequest::from_value(&request).expect("demande lisible");
    builder_in(size, t).build_ui_state(
        |ui, s: &mut Card| {
            egui::Frame::new().inner_margin(egui::Margin::symmetric(28, 16)).show(ui, |ui| {
                if let Some(r) = pending_prompt(ui, &mut s.view, &s.request, &s.agent) {
                    s.responses.push(r);
                }
            });
        },
        Card { request, view: PromptView::default(), agent: HECTOR_AGENT, responses: Vec::new() },
    )
}

fn steps<S>(h: &mut Harness<'_, S>, n: usize) {
    for _ in 0..n {
        h.step();
    }
}

fn has<S>(h: &Harness<'_, S>, text: &str) -> bool {
    h.query_all_by_label_contains(text).next().is_some()
}

fn exact<S>(h: &Harness<'_, S>, text: &str) -> bool {
    h.query_all_by_label(text).next().is_some()
}

/// Amène un élément à l'écran puis clique dessus.
fn click<S>(h: &mut Harness<'_, S>, label: &str) {
    h.query_all_by_label(label).next().unwrap_or_else(|| panic!("« {label} » introuvable")).scroll_to_me();
    steps(h, 3);
    h.query_all_by_label(label).next().unwrap().click();
    steps(h, 2);
}

fn shot<S>(h: &mut Harness<'_, S>, name: &str) {
    let Some(dir) = std::env::var_os("HECTOR_CAPTURE") else { return };
    // Les entrées des messages finissent avant la capture.
    steps(h, support::SETTLE_STEPS);
    let dir = PathBuf::from(dir);
    std::fs::create_dir_all(&dir).unwrap();
    let image = h.render().expect("rendu");
    image.save(dir.join(format!("{name}.png"))).unwrap();
}

/// Laisse passer le délai d'armement des cartes (250 ms).
fn arm<S>(h: &mut Harness<'_, S>) {
    steps(h, 8);
}

// ---------------------------------------------------------------------------
// États de session

fn session(id: &str) -> Value {
    json!({ "id": id, "title": "Démo", "root": ROOT, "cwd": ROOT, "mode": "default", "engine": "hector", "model": "modele-test" })
}

fn state(messages: Value, busy: bool, shells: Value, todos: Value) -> CodeState {
    let mut s = session("s1");
    s["todos"] = todos;
    let snap = SessionSnapshot::from_value(&json!({ "session": s, "messages": messages, "busy": busy, "shells": shells })).expect("état");
    let mut st = CodeState::new(Some("s1".into()));
    st.apply_snapshot(&snap, SnapshotOptions::default());
    st
}

fn tool(id: &str, name: &str, input: Value, status: &str, output: &str, display: Value) -> Value {
    let mut t = json!({ "type": "tool", "id": id, "name": name, "input": input, "status": status, "startedAt": 1_764_936_000_000i64, "finishedAt": 1_764_936_002_400i64 });
    if !output.is_empty() {
        t["output"] = json!(output);
    }
    if !display.is_null() {
        t["display"] = display;
    }
    t
}

fn text(t: &str) -> Value {
    json!({ "type": "text", "text": t })
}

fn user(id: &str, content: &str) -> Value {
    json!({ "id": id, "role": "user", "kind": "prompt", "content": content, "createdAt": 1_764_936_000_000i64 })
}

fn assistant(id: &str, blocks: Value) -> Value {
    json!({ "id": id, "role": "assistant", "kind": "turn", "blocks": blocks })
}

fn diff(old_start: i64, lines: &[&str]) -> Value {
    let added = lines.iter().filter(|l| l.starts_with('+')).count();
    let removed = lines.iter().filter(|l| l.starts_with('-')).count();
    let old_lines = lines.len() - added;
    let new_lines = lines.len() - removed;
    json!({ "hunks": [{ "oldStart": old_start, "oldLines": old_lines, "newStart": old_start, "newLines": new_lines, "lines": lines }], "added": added, "removed": removed })
}

fn files_state() -> CodeState {
    let read_out: String = (1..=80).map(|i| format!("{i:>6}\tligne {i} du formulaire\n")).collect();
    let edit_diff = diff(
        12,
        &[
            " function submit(form) {",
            "-  const value = form.email.value",
            "+  const value = form.email.value.trim()",
            "+  if (!isEmail(value)) {",
            "+    return showError('Adresse invalide')",
            "+  }",
            "   send(value)",
            " }",
        ],
    );
    let new_file = json!({ "hunks": [{ "oldStart": 0, "oldLines": 0, "newStart": 1, "newLines": 3, "lines": ["+export function isEmail(v) {", "+  return /^[^@\\s]+@[^@\\s]+$/.test(v)", "+}"] }], "added": 3, "removed": 0 });
    let multi = json!({ "hunks": [
        { "oldStart": 3, "oldLines": 3, "newStart": 3, "newLines": 3, "lines": [" import { submit } from '../src/form.js'", "-test('envoie', () => {", "+test('envoie une adresse valide', () => {", "   expect(submit(form)).toBe(true)"] },
        { "oldStart": 20, "oldLines": 2, "newStart": 20, "newLines": 5, "lines": [" })", "+", "+test('refuse une adresse invalide', () => {", "+  expect(submit(bad)).toBe(false)", "+})"] }
    ], "added": 5, "removed": 1 });
    let mut auto_edit = tool("t8", "Edit", json!({ "file_path": "src/dom.js", "old_string": "a", "new_string": "b" }), "success", "ok", json!({ "path": abs("src/dom.js"), "displayPath": "src/dom.js", "replacements": 1, "diff": diff(5, &["-const a = 1", "+const a = 2"]) }));
    auto_edit["autoApproved"] = json!("acceptEdits");
    // Mode Auto : lecture hors du projet jugée par le classifieur, verdict vérifié par le second modèle.
    let mut auto_read = tool("t9", "Read", json!({ "file_path": "../notes/plan.md" }), "success", "1\t# Plan", json!({ "path": abs("../notes/plan.md"), "displayPath": "../notes/plan.md", "kind": "text", "startLine": 1, "endLine": 1, "totalLines": 1 }));
    auto_read["autoApproved"] = json!({ "mode": "acceptEdits", "by": "classifier", "reason": "Lit le plan cité dans la demande.", "verifier": { "reason": "Simple lecture, demandée." } });
    state(
        json!([
            user("u1", "Ajoute une validation du formulaire et corrige le test."),
            assistant("a1", json!([
                text("<think>Je dois d'abord lire le formulaire, puis écrire un validateur.</think>Je commence par lire le formulaire actuel."),
                tool("t1", "Read", json!({ "file_path": "src/form.js", "offset": 1, "limit": 80 }), "success", &read_out, json!({ "path": abs("src/form.js"), "displayPath": "src/form.js", "kind": "text", "startLine": 1, "endLine": 80, "totalLines": 212 })),
                tool("t2", "Edit", json!({ "file_path": "src/form.js", "old_string": "x", "new_string": "y" }), "success", "The file has been updated.", json!({ "path": abs("src/form.js"), "displayPath": "src/form.js", "isNew": false, "replacements": 1, "strategy": "whitespace", "diff": edit_diff, "diagnostics": [{ "message": "Unexpected token (14:5)", "line": 14, "column": 5, "source": "acorn" }] })),
                tool("t3", "Write", json!({ "file_path": "src/validate.js", "content": "export function isEmail(v) {\n  return true\n}\n" }), "success", "File created successfully", json!({ "path": abs("src/validate.js"), "displayPath": "src/validate.js", "isNew": true, "lines": 3, "diff": new_file })),
                tool("t4", "MultiEdit", json!({ "file_path": "test/form.test.js", "edits": [{}, {}] }), "success", "ok", json!({ "path": abs("test/form.test.js"), "displayPath": "test/form.test.js", "edits": 2, "diff": multi })),
                tool("t5", "Read", json!({ "file_path": "config/secret.json" }), "error", "", json!(null)),
                tool("t6", "Write", json!({ "file_path": "README.md", "content": "x" }), "denied", "The user doesn't want to proceed with this tool use. The tool use was rejected. The user provided the following feedback: Ne touche pas au README.", json!(null)),
                tool("t7", "NotebookEdit", json!({ "notebook_path": "analyse.ipynb", "cell_id": "c3", "edit_mode": "insert" }), "success", "ok", json!({ "path": abs("analyse.ipynb"), "displayPath": "analyse.ipynb", "editMode": "insert", "diff": diff(1, &["+print('total', df.sum())"]) })),
                auto_edit,
                auto_read,
                text("La validation est en place : `src/validate.js` exporte `isEmail`, appelée dans `src/form.js:14`. Les tests restent à lancer avec `npm test`.")
            ]))
        ]),
        false,
        json!([]),
        json!([]),
    )
    .with_error("t5", "<tool_use_error>File does not exist: C:\\Projets\\demo\\config\\secret.json</tool_use_error>")
}

/// Tâches en arrière-plan de la session (liste tenue par l'événement `tasks`).
trait WithTasks {
    fn with_tasks(self, tasks: Value) -> Self;
}

impl WithTasks for CodeState {
    fn with_tasks(mut self, tasks: Value) -> Self {
        self.tasks = BackgroundTask::list(Some(&tasks)).expect("tâches");
        self
    }
}

/// Pose une erreur sur un bloc (les erreurs ne passent pas par `tool()`).
trait WithError {
    fn with_error(self, id: &str, error: &str) -> Self;
}

impl WithError for CodeState {
    fn with_error(mut self, id: &str, error: &str) -> Self {
        for m in &mut self.messages {
            for b in &mut m.blocks {
                if let Block::Tool(t) = b {
                    if t.id == id {
                        t.error = Some(error.into());
                    }
                }
            }
        }
        self
    }
}

fn search_state() -> CodeState {
    let tree = "- C:\\Projets\\demo\\src/\n  - dom.js\n  - form.js\n  - validate.js\n  - utils/\n    - date.js\n";
    state(
        json!([
            user("u1", "Où sont les TODO et que dit la doc d’egui ?"),
            assistant("a1", json!([
                tool("g1", "Glob", json!({ "pattern": "**/*.test.js", "path": "test" }), "success", "", json!({ "count": 3, "files": [abs("test/form.test.js"), abs("test/dom.test.js"), abs("test/utils/date.test.js")], "truncated": false })),
                tool("g2", "Grep", json!({ "pattern": "TODO|FIXME", "output_mode": "content", "glob": "*.js", "-i": true }), "success", &format!("{}:12:  // TODO: gérer le cas vide\n{}:40:  // fixme : fuseau horaire\n{}:7:// TODO tester", abs("src/form.js"), abs("src/utils/date.js"), abs("test/dom.test.js")), json!({ "mode": "content", "numFiles": 3, "count": 3 })),
                tool("g3", "Grep", json!({ "pattern": "localStorage" }), "success", "No matches found", json!({ "mode": "files_with_matches", "numFiles": 0 })),
                tool("g4", "LS", json!({ "path": "src" }), "success", tree, json!({ "entries": 5 })),
                tool("w1", "WebSearch", json!({ "query": "egui ScrollArea stick_to_bottom", "allowed_domains": ["docs.rs"] }), "success", "", json!({ "results": [
                    { "title": "ScrollArea in egui::containers - Rust", "url": "https://docs.rs/egui/latest/egui/containers/scroll_area/struct.ScrollArea.html", "snippet": "Add vertical and/or horizontal scrolling to a contained Ui. stick_to_bottom: the scroll handle will stick to the bottom position even while the content size changes dynamically." },
                    { "title": "egui - Rust", "url": "https://docs.rs/egui", "snippet": "egui: an easy-to-use immediate mode GUI in pure Rust." }
                ] })),
                tool("w2", "WebFetch", json!({ "url": "http://docs.rs/egui", "prompt": "Comment coller la vue en bas ?" }), "success", "", json!({ "url": "http://docs.rs/egui", "finalUrl": "https://docs.rs/egui/latest/egui/", "title": "egui - Rust", "characters": 48210, "file": "C:\\Users\\demo\\.hectorllm\\fetch\\egui.md" })),
                text("Trois TODO trouvés ; la doc confirme `stick_to_bottom`.")
            ]))
        ]),
        false,
        json!([]),
        json!([]),
    )
}

fn shell_state() -> CodeState {
    let test_out: String = (1..=14).map(|i| format!("  ✓ cas {i} ({} ms)\n", i * 3)).collect::<String>() + "\nTests : 14 réussis";
    let saved = "ligne 1\nligne 2\n\nThe tool call succeeded but the output was too long (1234 lines, 1.2 MB). The full output is saved at C:\\Users\\demo\\.hectorllm\\out\\bash-17.txt — use Read with an offset to see more.";
    state(
        json!([
            { "id": "u0", "role": "user", "kind": "bash", "content": "<bash-input>git status --short</bash-input><bash-stdout> M src/form.js\n?? src/validate.js</bash-stdout><bash-stderr></bash-stderr>" },
            user("u1", "Lance les tests puis le serveur de dev."),
            assistant("a1", json!([
                tool("b1", "Bash", json!({ "command": "npm test", "description": "Lance les tests" }), "success", "", json!({ "command": "npm test", "description": "Lance les tests", "output": test_out, "exitCode": 0, "timedOut": false, "interrupted": false, "background": null })),
                tool("b2", "Bash", json!({ "command": "npm run lint" }), "error", "", json!({ "command": "npm run lint", "output": "src/form.js\n  14:5  error  Parsing error: Unexpected token\n\n✖ 1 problem (1 error, 0 warnings)", "exitCode": 1, "timedOut": false, "interrupted": false, "background": null })),
                tool("b3", "Bash", json!({ "command": "for f in src/*.js; do\n  node --check \"$f\"\ndone" }), "success", saved, json!(null)),
                tool("b4", "Bash", json!({ "command": "sleep 200" }), "error", "Command timed out after 120s and was killed.", json!({ "command": "sleep 200", "output": "", "exitCode": null, "timedOut": true, "interrupted": false, "background": null })),
                tool("b5", "Bash", json!({ "command": "npm run dev", "run_in_background": true }), "success", "Command running in background with ID: sh_1.", json!({ "command": "npm run dev", "output": "", "exitCode": null, "timedOut": false, "interrupted": false, "background": "sh_1" })),
                tool("b6", "BashOutput", json!({ "bash_id": "sh_1" }), "success", "", json!({ "id": "sh_1", "command": "npm run dev", "status": "running", "exitCode": null, "output": "VITE v5.4 ready in 312 ms\n  ➜  Local:   http://localhost:5173/" })),
                tool("b7", "KillShell", json!({ "shell_id": "sh_0" }), "success", "", json!({ "id": "sh_0", "command": "npm run watch", "status": "completed", "killed": false })),
                tool("b8", "PowerShell", json!({ "command": "Get-ChildItem src | Select-Object Name" }), "success", "", json!({ "command": "Get-ChildItem src | Select-Object Name", "output": "Name\n----\ndom.js\nform.js\nvalidate.js", "exitCode": 0, "timedOut": false })),
                tool("b9", "Bash", json!({ "command": "npm run e2e" }), "cancelled", "[Command interrupted by user]", json!({ "command": "npm run e2e", "output": "Lancement de 12 scénarios…\n  ✓ connexion\n  ✓ inscription", "exitCode": null, "timedOut": false, "interrupted": true })),
                // Resté « en cours » hors du tour : interrompu.
                tool("b10", "Read", json!({ "file_path": "CHANGELOG.md" }), "running", "", json!(null)),
                text("Les tests passent ; le serveur tourne sur http://localhost:5173/.")
            ]))
        ]),
        false,
        json!([{ "id": "sh_1", "command": "npm run dev", "shell": "bash", "cwd": ROOT, "status": "running", "startedAt": 1_764_936_000_000i64 }]),
        json!([]),
    )
}

fn png_data_url() -> String {
    let mut img = image::RgbaImage::new(160, 100);
    for (x, y, p) in img.enumerate_pixels_mut() {
        *p = image::Rgba([224 - (x / 2) as u8, 175 + (y / 4) as u8, 160, 255]);
    }
    let mut bytes = Vec::new();
    img.write_to(&mut std::io::Cursor::new(&mut bytes), image::ImageFormat::Png).unwrap();
    format!("data:image/png;base64,{}", b64(&bytes))
}

fn b64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            if i <= c.len() {
                out.push(T[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

fn meta_state() -> CodeState {
    let child = |id: &str, name: &str, input: Value, out: &str, display: Value| {
        let mut c = tool(id, name, input, "success", out, display);
        c["parentId"] = json!("task1");
        c
    };
    let details: String = (1..=10).map(|i| format!("- Étape {i} : vérifier le module n° {i} et noter ses dépendances\n")).collect();
    let report = format!("## Rapport\n\nLes tests sont dans `test/` et se lancent avec `npm test`.\n\n- `test/form.test.js` : 4 cas\n- `test/dom.test.js` : 2 cas\n\n### Détail\n\n{details}");
    let mut task = tool("task1", "Task", json!({ "description": "Explorer les tests", "prompt": "Trouve où sont les tests et comment les lancer.", "subagent_type": "Explore" }), "success", "", json!({ "toolCalls": 3, "report": report }));
    task["startedAt"] = json!(1_764_936_000_000i64);
    task["finishedAt"] = json!(1_764_936_012_500i64);
    task["children"] = json!([
        child("c1", "Glob", json!({ "pattern": "test/**/*.js" }), "", json!({ "count": 2, "files": [abs("test/form.test.js"), abs("test/dom.test.js")] })),
        child("c2", "Read", json!({ "file_path": "package.json" }), "     1\t{\n     2\t  \"scripts\": {}\n", json!({ "path": abs("package.json"), "displayPath": "package.json", "kind": "text", "startLine": 1, "endLine": 24, "totalLines": 24 })),
        child("c3", "Grep", json!({ "pattern": "describe\\(" }), "", json!({ "mode": "files_with_matches", "numFiles": 2, "files": [abs("test/form.test.js"), abs("test/dom.test.js")] }))
    ]);
    let todos = json!([
        { "content": "Lire le formulaire", "status": "completed", "activeForm": "Lecture du formulaire" },
        { "content": "Écrire le validateur", "status": "in_progress", "activeForm": "Écriture du validateur" },
        { "content": "Lancer les tests", "status": "pending", "activeForm": "Lancement des tests" }
    ]);
    state(
        json!([
            { "id": "u1", "role": "user", "kind": "command", "display": "/init", "content": "Analyse ce dépôt et crée un fichier HECTOR.md décrivant les commandes et l’architecture.", "createdAt": 1_764_936_000_000i64 },
            assistant("a1", json!([
                tool("m1", "TodoWrite", json!({ "todos": todos }), "success", "", json!({ "todos": todos })),
                tool("m2", "AskUserQuestion", json!({ "questions": [{ "question": "Quel gestionnaire de paquets ?", "header": "Paquets", "options": [{ "label": "npm" }, { "label": "pnpm" }] }, { "question": "Faut-il documenter Docker ?", "header": "Docker", "options": [] }] }), "success", "", json!({ "questions": [{ "question": "Quel gestionnaire de paquets ?", "header": "Paquets" }, { "question": "Faut-il documenter Docker ?", "header": "Docker" }], "answers": { "Quel gestionnaire de paquets ?": "pnpm" } })),
                tool("m3", "ExitPlanMode", json!({ "plan": "# Plan\n\n1. Lire `package.json` et les scripts\n2. Décrire l’architecture de `src/`\n3. Écrire **HECTOR.md**" }), "success", "User has approved your plan.", json!({ "plan": "# Plan\n\n1. Lire `package.json` et les scripts\n2. Décrire l’architecture de `src/`\n3. Écrire **HECTOR.md**", "approved": true, "mode": "acceptEdits" })),
                task,
                text("HECTOR.md est prêt.")
            ])),
            { "id": "c1", "role": "system", "kind": "compact", "content": "## Résumé\n\nL’utilisateur veut une validation du formulaire ; `src/validate.js` a été créé.", "auto": true },
            { "id": "u2", "role": "user", "kind": "memory", "content": "# Toujours lancer les tests avant de valider" },
            { "id": "u3", "role": "user", "kind": "prompt", "content": "Voici la maquette, adapte le style.", "attachments": [{ "name": "maquette.png", "type": "image/png", "dataUrl": png_data_url() }] },
            { "id": "a2", "role": "assistant", "kind": "turn", "blocks": [text("Je regarde la maquette…")], "error": "Le fournisseur a renvoyé une erreur 500 (surcharge)." },
            { "id": "n1", "role": "system", "kind": "notice", "level": "warn", "content": "Le contexte est rempli à 90 % : pensez à /compact.", "markdown": false },
            { "id": "n2", "role": "system", "kind": "notice", "level": "info", "content": "**Mode Plan** activé : Hector propose un plan avant toute modification.", "markdown": true }
        ]),
        false,
        json!([]),
        todos,
    )
}

/// Tour en cours : réflexion, commande en direct, sous-agent actif, permission en attente.
fn running_state() -> CodeState {
    let now = now_ms();
    let mut bash = tool("r1", "Bash", json!({ "command": "npm test -- --watch=false" }), "running", "", json!(null));
    bash["startedAt"] = json!(now - 7_400);
    bash["liveOutput"] = json!((1..=12).map(|i| format!("  ✓ cas {i}")).collect::<Vec<_>>().join("\n"));
    let mut task = tool("r2", "Task", json!({ "description": "Relire les modifications", "subagent_type": "general-purpose" }), "running", "", json!(null));
    task["startedAt"] = json!(now - 15_000);
    let mut grep = tool("r2c2", "Grep", json!({ "pattern": "isEmail" }), "running", "", json!(null));
    grep["startedAt"] = json!(now - 3_000);
    grep["parentId"] = json!("r2");
    task["children"] = json!([tool("r2c1", "Read", json!({ "file_path": "src/form.js" }), "success", "", json!({ "path": abs("src/form.js"), "displayPath": "src/form.js", "kind": "text", "startLine": 1, "endLine": 30, "totalLines": 30 })), grep]);
    let write = tool("r3", "Write", json!({ "file_path": "src/config.js", "content": "export default {}\n" }), "waiting", "", json!(null));
    let mut msgs: Vec<Value> = Vec::new();
    for i in 0..6 {
        msgs.push(user(&format!("old{i}"), &format!("Demande précédente n° {i}")));
        msgs.push(assistant(&format!("olda{i}"), json!([text(&format!("Réponse {i} : rien de particulier à signaler, tout est en ordre dans le module."))])));
    }
    msgs.push(json!({ "id": "u1", "role": "user", "kind": "prompt", "content": "Vérifie et ajoute la configuration.", "createdAt": now - 20_000 }));
    msgs.push(assistant("a1", json!([text("Je relance les tests puis j’ajoute la configuration."), bash, task, write])));
    state(Value::Array(msgs), true, json!([]), json!([]))
}

/// Réflexion `<think>` encore ouverte en fin de message.
fn thinking_state() -> CodeState {
    state(
        json!([user("u1", "Pourquoi le test échoue ?"), assistant("a1", json!([text("<think>Le test compare une chaîne non nettoyée ; il faut vérifier `src/form.js:14` puis")]))]),
        true,
        json!([]),
        json!([]),
    )
}

// ---------------------------------------------------------------------------
// Transcription

#[test]
fn file_tools_and_diffs() {
    let _gpu = gpu();
    let mut h = scene(files_state(), vec2(980.0, 1900.0));
    steps(&mut h, 6);
    for t in [
        "Read(src/form.js) lignes 1–80",
        "Lignes 1–80 lues sur 212",
        "Fichier créé · 3 lignes",
        "2 modifications appliquées",
        "Correspondance tolérante : espaces de fin de ligne ignorés",
        "Erreur de syntaxe détectée (ligne 14, colonne 5) : Unexpected token (14:5)",
        "Refusé par l’utilisateur",
        "Consigne transmise : « Ne touche pas au README. »",
        "Cellule insérée",
        "autorisé automatiquement",
        "Raisonnement",
    ] {
        assert!(has(&h, t), "« {t} » absent");
    }
    assert!(has(&h, "File does not exist"), "erreur de Read");
    assert!(has(&h, "Modifications : 4 lignes ajoutées, 1 supprimée"), "diff d'Edit");
    // Verdict du mode Auto vérifié par le second modèle : les deux raisons dans la marque.
    assert!(
        has(&h, "autorisé automatiquement (jugée sûre par le mode Auto : Lit le plan cité dans la demande. (vérification d’accord : Simple lecture, demandée.))"),
        "marque du verdict vérifié"
    );
    shot(&mut h, "transcript_files");

    // Lien de chemin de l'en-tête : ouvre le fichier (chemin absolu)…
    click(&mut h, "analyse.ipynb");
    assert!(h.state().actions.contains(&TranscriptAction::OpenPath { path: abs("analyse.ipynb"), line: None }), "{:?}", h.state().actions);
    // … sauf un script que Windows exécuterait (.js) : montré dans l'explorateur.
    click(&mut h, "src/validate.js");
    assert!(h.state().actions.contains(&TranscriptAction::RevealPath { path: abs("src/validate.js") }), "{:?}", h.state().actions);

    // Détails repliables : la sortie de Read se déplie.
    click(&mut h, "Lignes 1–80 lues sur 212");
    assert!(has(&h, "ligne 80 du formulaire"));
    // Le raisonnement se déplie.
    click(&mut h, "Raisonnement");
    assert!(has(&h, "écrire un validateur"));
    // Le diagnostic complet se déplie.
    click(&mut h, "Erreur de syntaxe détectée (ligne 14, colonne 5) : Unexpected token (14:5)");
    assert!(has(&h, "[acorn] Unexpected token"));
    h.state_mut().view.scroll_to_bottom();
    steps(&mut h, 4);
    shot(&mut h, "transcript_files_open");
}

#[test]
fn search_and_web_tools() {
    let _gpu = gpu();
    let mut h = scene(search_state(), vec2(980.0, 900.0));
    steps(&mut h, 6);
    for t in ["3 fichiers trouvés", "dans test", "3 lignes correspondantes dans 3 fichiers", "*.js · sans casse", "Aucune correspondance", "5 éléments", "2 résultats", "sur docs.rs", "« egui - Rust » · 48\u{202F}210 caractères"] {
        assert!(has(&h, t), "« {t} » absent");
    }
    click(&mut h, "3 fichiers trouvés");
    assert!(exact(&h, "test/dom.test.js"), "liste des fichiers");
    click(&mut h, "test/dom.test.js");
    assert!(h.state().actions.contains(&TranscriptAction::RevealPath { path: abs("test/dom.test.js") }), "{:?}", h.state().actions);
    click(&mut h, "3 lignes correspondantes dans 3 fichiers");
    assert!(has(&h, r"src\form.js:12:  // TODO"), "préfixe de la racine retiré");
    assert!(!has(&h, r"C:\Projets\demo\src\form.js:12"), "préfixe de la racine retiré");
    click(&mut h, "2 résultats");
    assert!(exact(&h, "ScrollArea in egui::containers - Rust"));
    click(&mut h, "« egui - Rust » · 48\u{202F}210 caractères");
    assert!(has(&h, "(redirigée depuis http://docs.rs/egui)"));
    h.state_mut().view.scroll_to_bottom();
    steps(&mut h, 4);
    shot(&mut h, "transcript_search_web");
}

#[test]
fn shell_tools_and_background_shells() {
    let _gpu = gpu();
    let mut h = scene(shell_state(), vec2(980.0, 1500.0));
    steps(&mut h, 6);
    for t in [
        "git status --short",
        "Bash(npm test)",
        "cas 1 (3 ms)",
        "Code de sortie 1",
        "Commande complète (3 lignes)",
        "Sortie complète (1\u{202F}234 lignes, 1,2 Mo) : ",
        "Délai dépassé (120 s) : processus arrêté",
        "Lancée en arrière-plan",
        "Toujours en cours",
        "Rien à arrêter : shell déjà terminé",
        "inscription",
        "Read(CHANGELOG.md)",
        "Interrompu",
        "arrière-plan",
    ] {
        assert!(has(&h, t), "« {t} » absent");
    }
    // Sortie longue repliée : « … +N lignes ».
    assert!(!has(&h, "Tests : 14 réussis"), "sortie de npm test repliée");
    click(&mut h, "… +11 lignes");
    assert!(exact(&h, "Réduire"));
    assert!(has(&h, "Tests : 14 réussis"));
    // Le shell encore actif peut être arrêté depuis son bloc.
    let kills = h.query_all_by_label("Arrêter").count();
    assert_eq!(kills, 2, "bloc Bash en arrière-plan et BashOutput");
    h.query_all_by_label("Arrêter").next().unwrap().click();
    steps(&mut h, 2);
    assert!(h.state().actions.contains(&TranscriptAction::KillShell { shell_id: "sh_1".into() }));
    // Revenir ici sur la commande « ! ».
    click(&mut h, "Revenir ici");
    assert!(h.state().actions.contains(&TranscriptAction::Rewind { message_id: "u0".into() }));
    shot(&mut h, "transcript_shell");
}

#[test]
fn meta_tools_messages_and_notices() {
    let _gpu = gpu();
    let mut h = scene(meta_state(), vec2(980.0, 1700.0));
    steps(&mut h, 8);
    for t in [
        "/init",
        "commande",
        "1/3 terminée",
        "Écriture du validateur",
        "Quel gestionnaire de paquets ?",
        "pnpm",
        "Sans réponse",
        "Plan approuvé · modifications acceptées automatiquement",
        "Task(Explorer les tests) Explore",
        "Terminé · 3 appels d’outils · 12 s",
        "Contexte compacté automatiquement",
        "Note ajoutée à la mémoire (HECTOR.md)",
        "Le fournisseur a renvoyé une erreur 500",
        "Le contexte est rempli à 90 %",
        "maquette.png",
    ] {
        assert!(has(&h, t), "« {t} » absent");
    }
    assert!(has(&h, "Les tests sont dans"), "rapport du sous-agent");
    assert!(exact(&h, "Afficher tout"), "rapport long borné en hauteur");
    shot(&mut h, "transcript_meta_top");
    click(&mut h, "Terminé · 3 appels d’outils · 12 s");
    assert!(has(&h, "Glob(test/**/*.js)"), "appels imbriqués");
    click(&mut h, "Voir le prompt envoyé au modèle");
    assert!(has(&h, "décrivant les commandes"));
    click(&mut h, "Contexte compacté automatiquement");
    assert!(has(&h, "a été créé"));
    h.state_mut().view.scroll_to_bottom();
    steps(&mut h, 6);
    shot(&mut h, "transcript_meta");
}

#[test]
fn running_turn_follows_the_bottom() {
    let _gpu = gpu();
    let mut h = scene(running_state(), vec2(980.0, 760.0));
    steps(&mut h, 10);
    assert!(has(&h, "En attente de votre autorisation…"));
    assert!(has(&h, "Relire les modifications"));
    assert!(has(&h, "Grep(isEmail)"), "appel imbriqué en cours");
    assert!(exact(&h, "En cours"), "pastille animée");
    assert!(has(&h, "cas 12"), "sortie en direct");
    assert!(!exact(&h, "Suivre la progression"), "on suit le bas");
    shot(&mut h, "transcript_running");
    // Remonter : le bouton de retour apparaît.
    h.event(egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: vec2(0.0, 2000.0), phase: egui::TouchPhase::Move, source: egui::MouseWheelSource::Wheel, modifiers: Default::default() });
    h.hover_at(egui::pos2(400.0, 300.0));
    steps(&mut h, 12);
    assert!(exact(&h, "Suivre la progression"), "bouton de retour");
    shot(&mut h, "transcript_running_away");
    click(&mut h, "Suivre la progression");
    steps(&mut h, 4);
    assert!(!exact(&h, "Suivre la progression"));

    let mut t = scene(thinking_state(), vec2(980.0, 420.0));
    steps(&mut t, 12);
    assert!(has(&t, "Hector réfléchit…"), "réflexion en direct");
    assert!(exact(&t, "Hector travaille"), "indicateur de travail");
    assert!(has(&t, "src/form.js:14"), "raisonnement déplié pendant la réflexion");
    shot(&mut t, "transcript_thinking");

    // Question en attente : bloc et indicateur.
    let ask = tool("q1", "AskUserQuestion", json!({ "questions": [{ "question": "Quel port ?", "header": "Port", "options": [{ "label": "5173" }, { "label": "3000" }] }] }), "waiting", "", json!(null));
    let mut q = scene(state(json!([user("u1", "Configure le serveur."), assistant("a1", json!([ask]))]), true, json!([]), json!([])), vec2(980.0, 420.0));
    steps(&mut q, 6);
    assert_eq!(q.query_all_by_label("En attente de votre réponse…").count(), 1, "ligne du bloc");
    assert!(exact(&q, "En attente de votre réponse"), "indicateur (sans points de suspension)");
    assert!(has(&q, "Quel port ?"));
    shot(&mut q, "transcript_question_waiting");
}

#[test]
fn long_sessions_render_a_window_and_empty_state() {
    let _gpu = gpu();
    let msgs: Vec<Value> = (0..150).flat_map(|i| [user(&format!("u{i}"), &format!("Question {i}")), assistant(&format!("a{i}"), json!([text(&format!("Réponse {i}"))]))]).collect();
    let mut h = scene(state(Value::Array(msgs), false, json!([]), json!([])), vec2(900.0, 700.0));
    steps(&mut h, 6);
    assert!(has(&h, "Afficher 120 messages précédents"));
    assert!(has(&h, "180 messages masqués"));
    assert!(!exact(&h, "Vous : Question 10"));
    assert!(exact(&h, "Vous : Question 90"));
    click(&mut h, "Afficher 120 messages précédents");
    steps(&mut h, 4);
    assert!(has(&h, "60 messages masqués"));

    let mut e = scene(state(json!([]), false, json!([]), json!([])), vec2(900.0, 560.0));
    steps(&mut e, 4);
    assert!(has(&e, "Décrivez ce que Hector doit faire dans ce dossier."));
    assert!(has(&e, "crée un HECTOR.md"));
    shot(&mut e, "transcript_empty");
}

// ---------------------------------------------------------------------------
// Outils ajoutés (transposition des outils de Claude Code) et tours autonomes

/// Appel imbriqué d'un bloc parent.
fn child_of(parent: &str, id: &str, name: &str, input: Value, out: &str, display: Value) -> Value {
    let mut c = tool(id, name, input, "success", out, display);
    c["parentId"] = json!(parent);
    c
}

fn agents_state() -> CodeState {
    let mut fg = tool(
        "ag1",
        "Agent",
        json!({ "description": "Explorer les tests", "prompt": "Trouve les tests et lance-les.", "subagent_type": "Explore", "name": "testeur", "isolation": "worktree" }),
        "success",
        "",
        json!({ "description": "Explorer les tests", "subagentType": "Explore", "toolCalls": 2, "report": "Les tests passent : **14 cas**, voir `test/form.test.js`.", "agentId": "agent_1", "name": "testeur", "worktree": { "path": abs(".hector/worktrees/agent_1"), "branch": "hector/agent_1", "changed": true, "kept": true } }),
    );
    fg["finishedAt"] = json!(1_764_936_012_500i64);
    fg["children"] = json!([
        child_of("ag1", "ag1c1", "Glob", json!({ "pattern": "test/**/*.js" }), "", json!({ "count": 2, "files": [abs("test/form.test.js"), abs("test/dom.test.js")] })),
        child_of("ag1", "ag1c2", "Bash", json!({ "command": "npm test" }), "", json!({ "command": "npm test", "output": "14 réussis", "exitCode": 0, "timedOut": false }))
    ]);
    let bg = tool(
        "ag2",
        "Agent",
        json!({ "description": "Relire les modifications", "prompt": "Relis le diff.", "run_in_background": true, "name": "relecteur" }),
        "success",
        "Async agent launched successfully.\nagentId: agent_2 (name: relecteur)",
        json!({ "description": "Relire les modifications", "subagentType": "general-purpose", "background": true, "agentId": "agent_2", "name": "relecteur" }),
    );
    let mut send = tool("sm1", "SendMessage", json!({ "to": "agent_1", "message": "Ajoute un test pour le cas vide.", "summary": "Test du cas vide" }), "success", "", json!({ "to": "agent_1", "summary": "Test du cas vide", "agentId": "agent_1", "status": "completed", "report": "Test ajouté dans `test/form.test.js`." }));
    send["children"] = json!([child_of("sm1", "sm1c1", "Edit", json!({ "file_path": "test/form.test.js" }), "ok", json!({ "path": abs("test/form.test.js"), "displayPath": "test/form.test.js", "replacements": 1, "diff": diff(20, &["+test('vide', () => {})"]) }))]);
    let mut repl = tool(
        "rp1",
        "REPL",
        json!({ "code": "const files = await Glob({ pattern: 'src/*.js' })\nfor (const f of files) await Read({ file_path: f })\nconsole.log(`${files.length} fichiers`)\nreturn files.length", "description": "Compter les fichiers source" }),
        "success",
        "",
        json!({ "description": "Compter les fichiers source", "logs": "3 fichiers", "result": "3", "calls": 1 }),
    );
    repl["children"] = json!([
        child_of("rp1", "rp1c1", "Glob", json!({ "pattern": "src/*.js" }), "", json!({ "count": 3, "files": [abs("src/a.js"), abs("src/b.js"), abs("src/c.js")] }))
    ]);
    let notes = "<task-notification>\n<task-id>agent_2</task-id>\n<task-type>agent</task-type>\n<status>completed</status>\n<summary>Agent &quot;Relire les modifications&quot; completed</summary>\n<result>\n## Relecture\n\nRien à signaler, sauf `src/form.js:14`.\n</result>\n<output-file>C:/Users/demo/.hectorllm/tasks/agent_2.log</output-file>\n</task-notification>\n<task-notification>\n<task-id>shell_3</task-id>\n<task-type>shell</task-type>\n<status>failed</status>\n<summary>Background command &quot;npm run build&quot; failed with exit code 1</summary>\n<result>\nError: Cannot find module 'vite'\n</result>\n</task-notification>";
    state(
        json!([
            user("u1", "Explore les tests en parallèle et relis mes modifications."),
            assistant("a1", json!([
                fg,
                bg,
                send,
                tool("sm2", "SendMessage", json!({ "to": "relecteur", "message": "Regarde aussi le CSS." }), "success", "Message delivered to agent_2: it will read it before its next step.", json!({ "to": "relecteur", "summary": "", "agentId": "agent_2", "status": "running", "report": null })),
                tool("la1", "ListAgents", json!({}), "success", "", json!({ "agents": [
                    { "id": "agent_2", "name": "relecteur", "subagentType": "general-purpose", "description": "Relire les modifications", "status": "running", "background": true, "startedAt": 1, "finishedAt": null, "resumable": false },
                    { "id": "agent_1", "name": "testeur", "subagentType": "Explore", "description": "Explorer les tests", "status": "completed", "background": false, "startedAt": 1, "finishedAt": 2, "resumable": true }
                ] })),
                tool("to1", "TaskOutput", json!({ "task_id": "agent_1" }), "success", "", json!({ "id": "agent_1", "kind": "agent", "name": "testeur", "command": "Explorer les tests", "status": "completed", "exitCode": null, "output": "## Rapport\n\nTous les tests passent.", "outputFile": "C:/t/agent_1.log" })),
                tool("to2", "TaskOutput", json!({ "task_id": "shell_3", "filter": "error" }), "success", "", json!({ "id": "shell_3", "kind": "shell", "command": "npm run build", "status": "running", "exitCode": null, "output": "error: module manquant", "filter": "error", "outputFile": "C:/t/shell_3.log" })),
                tool("ts1", "TaskStop", json!({ "task_id": "monitor_1" }), "success", "", json!({ "id": "monitor_1", "kind": "monitor", "command": "Erreurs du serveur", "status": "killed", "killed": true })),
                tool("wf1", "Workflow", json!({ "name": "migration" }), "success", "", json!({ "name": "migration", "description": "Migre les tests vers Vitest.", "taskId": "workflow_1", "phases": [{ "title": "Inventaire", "detail": "lister les fichiers de test" }, { "title": "Conversion" }, { "title": "Vérification", "detail": "lancer la suite complète" }] })),
                repl,
                tool("rp2", "REPL", json!({ "code": "await Read({ file_path: undefinedVar })" }), "error", "", json!({ "logs": "", "result": "", "calls": 0, "error": "ReferenceError: undefinedVar is not defined" })),
                tool("ag3", "Agent", json!({ "description": "Analyser les logs", "prompt": "Analyse." }), "error", "", json!(null)),
                text("Le sous-agent de relecture travaille encore en arrière-plan.")
            ])),
            { "id": "n1", "role": "user", "kind": "notification", "content": notes, "display": "Sous-agent agent_2 terminé · Commande shell_3 en échec", "createdAt": 1_764_936_100_000i64 },
            assistant("a2", json!([text("La relecture est terminée ; la compilation échoue faute de `vite`.")])),
            { "id": "s1", "role": "user", "kind": "scheduled", "content": "Vérifie que le site est en ligne et résume les erreurs du journal.", "display": "cron_1 · toutes les 5 minutes", "createdAt": 1_764_936_400_000i64 },
            assistant("a3", json!([text("Le site répond normalement.")]))
        ]),
        false,
        json!([{ "id": "shell_3", "command": "npm run build", "shell": "bash", "cwd": ROOT, "status": "running", "startedAt": 1_764_936_000_000i64 }]),
        json!([]),
    )
    .with_error("ag3", "<tool_use_error>Subagent failed: the model stopped responding.</tool_use_error>")
    .with_tasks(json!([
        { "id": "agent_1", "kind": "agent", "name": "testeur", "description": "Explorer les tests", "status": "completed" },
        { "id": "agent_2", "kind": "agent", "name": "relecteur", "description": "Relire les modifications", "status": "running" },
        { "id": "shell_3", "kind": "shell", "command": "npm run build", "status": "running" },
        { "id": "monitor_1", "kind": "monitor", "description": "Erreurs du serveur", "status": "killed" },
        { "id": "workflow_1", "kind": "workflow", "description": "Migre les tests vers Vitest.", "status": "running" }
    ]))
}

#[test]
fn agent_exchanges_are_readable_in_the_blocks() {
    // n° 50 : la consigne envoyée au sous-agent et le message d'un SendMessage sont visibles
    // dans le bloc (plus seulement en info-bulle) ; « Voir les échanges » ouvre le fil de
    // l'agent, depuis le bloc comme depuis la notification de fin.
    let _gpu = gpu();
    let mut h = scene(agents_state(), vec2(980.0, 2600.0));
    steps(&mut h, 8);
    for t in ["Consigne de l’agent principal", "Trouve les tests et lance-les.", "Relis le diff.", "Message de l’agent principal", "Ajoute un test pour le cas vide.", "Regarde aussi le CSS."] {
        assert!(has(&h, t), "« {t} » absent");
    }
    shot(&mut h, "transcript_agent_exchanges");
    let buttons = h.query_all_by_label("Voir les échanges").count();
    assert!(buttons >= 4, "bouton sur les blocs Agent et SendMessage : {buttons}");
    h.query_all_by_label("Voir les échanges").next().unwrap().click();
    steps(&mut h, 2);
    assert!(h.state().actions.contains(&TranscriptAction::OpenAgents { agent_id: Some("agent_1".into()) }), "{:?}", h.state().actions);
    // Notification de fin d'un sous-agent : son fil aussi.
    h.state_mut().actions.clear();
    click(&mut h, "Notification : Sous-agent agent_2 terminé · Commande shell_3 en échec");
    let n = h.query_all_by_label("Voir les échanges").count();
    h.query_all_by_label("Voir les échanges").nth(n - 1).unwrap().click();
    steps(&mut h, 2);
    assert!(h.state().actions.contains(&TranscriptAction::OpenAgents { agent_id: Some("agent_2".into()) }), "{:?}", h.state().actions);
}

#[test]
fn agents_background_tasks_and_autonomous_turns() {
    let _gpu = gpu();
    let mut h = scene(agents_state(), vec2(980.0, 2300.0));
    steps(&mut h, 8);
    for t in [
        "Agent(Explorer les tests) Explore · « testeur » · worktree",
        "Terminé · 2 appels d’outils · 12 s",
        "Modifications gardées dans le worktree",
        "hector/agent_1",
        "Les tests passent",
        "Agent(Relire les modifications) « relecteur » · arrière-plan",
        "Lancé en arrière-plan",
        "son rapport arrivera par notification",
        "SendMessage(agent_1 · Test du cas vide)",
        "Test ajouté dans",
        "Message transmis à",
        "il le lira avant sa prochaine étape",
        "ListAgents",
        "2 sous-agents · 1 en cours",
        "TaskOutput(agent_1) sous-agent · « testeur »",
        "Tous les tests passent.",
        "TaskOutput(shell_3) filtre error",
        "Toujours en cours",
        "TaskStop(monitor_1)",
        "Moniteur arrêté",
        "Workflow(migration) arrière-plan",
        "Workflow lancé en arrière-plan",
        "Inventaire",
        "lancer la suite complète",
        "Code(Compter les fichiers source)",
        "Code (4 lignes)",
        "1 appel d’outil",
        "3 fichiers",
        "Valeur rendue : ",
        "Code(await Read({ file_path: undefinedVar }))",
        "ReferenceError: undefinedVar is not defined",
        "Subagent failed",
        "Sous-agent agent_2 terminé · Commande shell_3 en échec",
        "Tâche planifiée · cron_1 · toutes les 5 minutes",
    ] {
        assert!(has(&h, t), "« {t} » absent");
    }
    assert!(!has(&h, "Le sous-agent n’a pas rendu de rapport"), "lancement en arrière-plan : pas de rapport attendu");
    // Toute tâche de fond encore active s'arrête depuis la transcription : sous-agent lancé en
    // arrière-plan, commande suivie par TaskOutput, workflow (pas le moniteur déjà arrêté).
    assert_eq!(h.query_all_by_label("Arrêter").count(), 3);
    shot(&mut h, "transcript_agents_top");
    for i in 0..3 {
        h.query_all_by_label("Arrêter").nth(i).unwrap().click();
        steps(&mut h, 2);
    }
    for id in ["agent_2", "shell_3", "workflow_1"] {
        assert!(h.state().actions.contains(&TranscriptAction::KillShell { shell_id: id.into() }), "arrêt de {id} : {:?}", h.state().actions);
    }

    // Appels imbriqués du sous-agent, liste des agents.
    click(&mut h, "Terminé · 2 appels d’outils · 12 s");
    assert!(has(&h, "Glob(test/**/*.js)"));
    click(&mut h, "2 sous-agents · 1 en cours");
    assert!(has(&h, "relançable"));
    // Code Mode : appels imbriqués et code coloré.
    click(&mut h, "1 appel d’outil");
    assert!(has(&h, "Glob(src/*.js)"));
    click(&mut h, "Code (4 lignes)");
    assert!(has(&h, "return files.length"));
    // Lien du worktree : ouvre le dossier.
    click(&mut h, ".hector/worktrees/agent_1");
    assert!(h.state().actions.contains(&TranscriptAction::OpenPath { path: abs(".hector/worktrees/agent_1"), line: None }), "{:?}", h.state().actions);

    // Notification : dépliée, résumés en français, rapport du sous-agent.
    assert!(!has(&h, "Rien à signaler"));
    click(&mut h, "Notification : Sous-agent agent_2 terminé · Commande shell_3 en échec");
    for t in ["Sous-agent « Relire les modifications » terminé", "Commande « npm run build » en échec (code 1)", "Rien à signaler", "Cannot find module", "Sortie complète : "] {
        assert!(has(&h, t), "« {t} » absent (notification dépliée)");
    }
    // Tâche planifiée : prompt complet.
    click(&mut h, "Tâche planifiée · cron_1 · toutes les 5 minutes");
    assert!(has(&h, "résume les erreurs du journal"));
    h.state_mut().view.scroll_to_bottom();
    steps(&mut h, 6);
    shot(&mut h, "transcript_agents_open");

    // « Revenir ici » sur la notification (2e message de l'utilisateur).
    let rewinds = h.query_all_by_label("Revenir ici").count();
    assert_eq!(rewinds, 3, "demande, notification et tâche planifiée");
    h.query_all_by_label("Revenir ici").nth(1).unwrap().click();
    steps(&mut h, 2);
    assert!(h.state().actions.contains(&TranscriptAction::Rewind { message_id: "n1".into() }), "{:?}", h.state().actions);
}

fn planning_state() -> CodeState {
    let now = now_ms();
    state(
        json!([
            user("u1", "Organise le travail et surveille le serveur."),
            assistant("a1", json!([
                tool("pm1", "EnterPlanMode", json!({}), "success", "Entered plan mode.", json!({ "entered": true })),
                tool("tc1", "TaskCreate", json!({ "subject": "Écrire les tests", "description": "Couvrir le cas vide et l’adresse invalide." }), "success", "", json!({ "task": { "id": "3", "subject": "Écrire les tests", "description": "Couvrir le cas vide et l’adresse invalide.", "status": "pending", "activeForm": "Écriture des tests", "blockedBy": ["1"], "blocks": [] } })),
                tool("tu1", "TaskUpdate", json!({ "taskId": "3", "status": "in_progress", "owner": "agent_1" }), "success", "", json!({ "task": { "id": "3", "subject": "Écrire les tests", "status": "in_progress", "activeForm": "Écriture des tests", "owner": "agent_1", "blockedBy": [], "blocks": ["4"] }, "changes": ["status", "owner"] })),
                tool("tu2", "TaskUpdate", json!({ "taskId": "5", "status": "deleted" }), "success", "", json!({ "task": { "id": "5" }, "changes": [], "deleted": true })),
                tool("tg1", "TaskGet", json!({ "taskId": "1" }), "success", "", json!({ "task": { "id": "1", "subject": "Lire le formulaire", "description": "Repérer la validation existante.", "status": "completed", "blockedBy": [], "blocks": ["3"] } })),
                tool("tl1", "TaskList", json!({}), "success", "", json!({ "tasks": [
                    { "id": "1", "subject": "Lire le formulaire", "status": "completed", "blockedBy": [], "blocks": ["3"] },
                    { "id": "3", "subject": "Écrire les tests", "status": "in_progress", "activeForm": "Écriture des tests", "owner": "agent_1", "blockedBy": [], "blocks": ["4"] },
                    { "id": "4", "subject": "Livrer", "status": "pending", "blockedBy": ["1", "3"], "blocks": [] }
                ] })),
                tool("sk1", "Skill", json!({ "skill": "revue-securite", "args": "src/auth" }), "success", "", json!({ "skill": "revue-securite", "args": "src/auth", "description": "Passe le code en revue sous l’angle de la sécurité.", "path": abs(".hector/skills/revue-securite/SKILL.md"), "source": "project" })),
                tool("tsr1", "ToolSearch", json!({ "query": "cron planifier" }), "success", "", json!({ "query": "cron planifier", "tools": ["CronCreate", "CronDelete", "CronList", "ScheduleWakeup"] })),
                tool("tsr2", "ToolSearch", json!({ "query": "tableur" }), "success", "", json!({ "query": "tableur", "tools": [] })),
                tool("cc1", "CronCreate", json!({ "cron": "*/5 * * * *", "prompt": "Vérifie que le site répond et résume les erreurs." }), "success", "", json!({ "id": "cron_1", "cron": "*/5 * * * *", "schedule": "toutes les 5 minutes", "prompt": "Vérifie que le site répond et résume les erreurs.", "recurring": true, "nextRun": now + 4 * 60_000 + 10_000 })),
                tool("cl1", "CronList", json!({}), "success", "", json!({ "jobs": [
                    { "id": "cron_1", "cron": "*/5 * * * *", "schedule": "toutes les 5 minutes", "prompt": "Vérifie que le site répond.", "recurring": true, "nextRun": now + 4 * 60_000 + 10_000, "createdAt": now, "lastFiredAt": now - 120_000, "loop": true },
                    { "id": "cron_2", "cron": "0 9 * * 1", "schedule": "le lundi à 9 h", "prompt": "Fais le point de la semaine.", "recurring": false, "nextRun": null, "createdAt": now }
                ] })),
                tool("cd1", "CronDelete", json!({ "id": "cron_9" }), "success", "", json!({ "id": "cron_9", "deleted": false })),
                tool("cc2", "CronCreate", json!({ "cron": "toutes les minutes" }), "error", "", json!(null)),
                tool("sw1", "ScheduleWakeup", json!({ "delaySeconds": 300, "reason": "attendre la fin du déploiement", "prompt": "Reprends la vérification." }), "success", "", json!({ "delaySeconds": 300, "wakeAt": now + 300_000 + 10_000, "reason": "attendre la fin du déploiement", "prompt": "Reprends la vérification." })),
                tool("mo1", "Monitor", json!({ "description": "Erreurs du serveur", "command": "tail -f logs/server.log | grep --line-buffered ERROR", "timeout": 600000 }), "success", "", json!({ "taskId": "monitor_1", "command": "tail -f logs/server.log | grep --line-buffered ERROR", "description": "Erreurs du serveur", "timeoutMs": 600000, "shell": "bash" })),
                tool("mo2", "Monitor", json!({ "description": "Page d’état", "url": "https://status.example.org/api" }), "success", "", json!({ "taskId": "monitor_2", "url": "https://status.example.org/api", "description": "Page d’état", "timeoutMs": 0 })),
                tool("pn1", "PushNotification", json!({ "title": "Déploiement terminé", "message": "Le site est en ligne." }), "success", "", json!({ "title": "Déploiement terminé", "message": "Le site est en ligne.", "delivered": true })),
                tool("pn2", "PushNotification", json!({ "title": "Rappel", "message": "x" }), "success", "", json!({ "title": "Rappel", "message": "x", "delivered": false })),
                text("Tout est planifié.")
            ]))
        ]),
        false,
        json!([]),
        json!([]),
    )
    .with_error("cc2", "<tool_use_error>Invalid cron expression \"toutes les minutes\": use 5 fields.</tool_use_error>")
    .with_tasks(json!([
        { "id": "monitor_1", "kind": "monitor", "description": "Erreurs du serveur", "status": "running" },
        { "id": "monitor_2", "kind": "monitor", "description": "Page d’état", "status": "completed" }
    ]))
}

#[test]
fn planning_task_and_schedule_tools() {
    let _gpu = gpu();
    let mut h = scene(planning_state(), vec2(980.0, 1900.0));
    steps(&mut h, 8);
    for t in [
        "Mode plan activé",
        "TaskCreate(Écrire les tests)",
        "#3",
        "bloquée par #1",
        "Couvrir le cas vide",
        "TaskUpdate(#3) statut, responsable",
        "#3 Écriture des tests (En cours), bloque #4, confiée à agent_1",
        "Modifié : statut, responsable",
        "TaskUpdate(#5) suppression",
        " supprimée",
        "#1 Lire le formulaire (Terminée), bloque #3",
        "TaskList 1/3 terminée",
        "#4 Livrer (À faire), bloquée par #3",
        "Skill(revue-securite) projet",
        "Compétence chargée : Passe le code en revue",
        "Arguments : ",
        ".hector/skills/revue-securite/SKILL.md",
        "ToolSearch(\"cron planifier\")",
        "4 outils chargés",
        "ScheduleWakeup",
        "Aucun outil trouvé",
        "CronCreate(toutes les 5 minutes) récurrente",
        "prochaine exécution dans 4 min",
        "« Vérifie que le site répond et résume les erreurs. »",
        "CronList",
        "Aucune tâche planifiée avec cet identifiant",
        "Invalid cron expression",
        "ScheduleWakeup(dans 5 min)",
        "Réveil prévu dans 5 min · attendre la fin du déploiement",
        "Monitor(Erreurs du serveur)",
        "Surveillance en arrière-plan",
        "monitor_1",
        "s’arrête après 10 min",
        "status.example.org",
        "sans limite de durée",
        "Notification envoyée : « Le site est en ligne. »",
        "Notification déjà envoyée",
    ] {
        assert!(has(&h, t), "« {t} » absent");
    }
    // Le moniteur encore actif s'arrête depuis son bloc ; le second est terminé.
    assert_eq!(h.query_all_by_label("Arrêter").count(), 1);
    shot(&mut h, "transcript_planning");
    h.query_all_by_label("Arrêter").next().unwrap().click();
    steps(&mut h, 2);
    assert!(h.state().actions.contains(&TranscriptAction::KillShell { shell_id: "monitor_1".into() }), "{:?}", h.state().actions);
    click(&mut h, "2 tâches planifiées");
    assert!(has(&h, "le lundi à 9 h"));
    assert!(has(&h, "une seule fois"));
    assert!(has(&h, "boucle · prochaine exécution dans 4 min · dernière exécution il y a 2 min"));
    // Lien du fichier de la compétence.
    click(&mut h, ".hector/skills/revue-securite/SKILL.md");
    assert!(h.state().actions.contains(&TranscriptAction::OpenPath { path: abs(".hector/skills/revue-securite/SKILL.md"), line: None }), "{:?}", h.state().actions);
    h.state_mut().view.scroll_to_bottom();
    steps(&mut h, 4);
    shot(&mut h, "transcript_planning_open");
}

fn workspace_state() -> CodeState {
    let mcp_md = "## 2 tickets ouverts\n\n- **#12** Le formulaire accepte une adresse vide\n- **#15** Erreur 500 à l’envoi\n\nVoir [le dépôt](https://github.com/demo/site).";
    state(
        json!([
            user("u1", "Isole le travail, trouve les usages de isEmail et fais une revue."),
            assistant("a1", json!([
                tool("ew1", "EnterWorktree", json!({ "name": "validation" }), "success", "", json!({ "path": abs(".hector/worktrees/validation"), "branch": "hector/validation", "created": true, "base": "main" })),
                tool("lsp1", "LSP", json!({ "operation": "findReferences", "filePath": "src/validate.js", "line": 1, "character": 17 }), "success", "", json!({ "operation": "findReferences", "filePath": abs("src/validate.js"), "line": 1, "character": 17, "server": "typescript", "count": 3, "locations": [
                    { "path": abs("src/validate.js"), "line": 1, "character": 17, "preview": "export function isEmail(v) {" },
                    { "path": abs("src/form.ts"), "line": 14, "character": 8, "preview": "  if (!isEmail(value)) {" },
                    { "path": abs("test/form.test.js"), "line": 22, "character": 10, "preview": "expect(isEmail('a@b.c')).toBe(true)" }
                ] })),
                tool("lsp2", "LSP", json!({ "operation": "hover", "filePath": "src/validate.js", "line": 1, "character": 17 }), "success", "", json!({ "operation": "hover", "filePath": abs("src/validate.js"), "line": 1, "character": 17, "server": "typescript", "count": 1, "hover": "```ts\nfunction isEmail(v: string): boolean\n```\nVérifie la forme d’une adresse électronique." })),
                tool("lsp3", "LSP", json!({ "operation": "documentSymbol", "filePath": "src/form.ts" }), "success", "", json!({ "operation": "documentSymbol", "filePath": abs("src/form.ts"), "line": null, "server": "typescript", "count": 2, "symbols": [
                    { "name": "submit", "kind": 12, "path": abs("src/form.ts"), "line": 12 },
                    { "name": "Form", "kind": "Class", "path": abs("src/form.ts"), "line": 3, "container": "module" }
                ] })),
                tool("lsp4", "LSP", json!({ "operation": "goToDefinition", "filePath": "src/inconnu.js", "line": 3, "character": 1 }), "success", "", json!({ "operation": "goToDefinition", "filePath": abs("src/inconnu.js"), "line": 3, "character": 1, "server": "typescript", "count": 0, "locations": [] })),
                tool("lsp5", "LSP", json!({ "operation": "hover", "filePath": "README.md", "line": 1 }), "error", "", json!(null)),
                tool("rf1", "ReportFindings", json!({}), "success", "", json!({ "findings": [
                    { "file": abs("src/form.ts"), "line": 14, "summary": "L’adresse vide passe la validation", "failure_scenario": "Un formulaire soumis sans adresse appelle `send('')` et le serveur répond 500.", "severity": "important", "category": "correction" },
                    { "file": abs("src/dom.ts"), "line": 40, "summary": "Fuseau horaire ignoré à l’affichage", "failure_scenario": "Déjà présent avant ce changement.", "severity": "pre_existing" },
                    { "file": abs("src/validate.js"), "line": 2, "summary": "Expression régulière dupliquée", "failure_scenario": "", "severity": "nit" }
                ] })),
                tool("uf1", "SendUserFile", json!({ "files": ["docs/rapport.md", "dist", "scripts/build.js", "absent.txt"], "caption": "Le rapport de revue et la version construite." }), "success", "", json!({ "files": [
                    { "path": abs("docs/rapport.md"), "name": "rapport.md", "size": 12_700, "isDir": false, "exists": true },
                    { "path": abs("dist"), "name": "dist", "size": null, "isDir": true, "exists": true },
                    { "path": abs("scripts/build.js"), "name": "build.js", "size": 2048, "isDir": false, "exists": true },
                    { "path": abs("absent.txt"), "name": "absent.txt", "size": null, "isDir": false, "exists": false }
                ], "caption": "Le rapport de revue et la version construite." })),
                tool("mcp1", "mcp__github__search_issues", json!({ "query": "is:open label:bug" }), "success", "", json!({ "server": "github", "tool": "search_issues", "isError": false, "content": [{ "type": "text", "text": mcp_md }, { "type": "image", "mimeType": "image/png" }] })),
                tool("mcp2", "mcp__github__create_issue", json!({ "title": "x" }), "error", "", json!({ "server": "github", "tool": "create_issue", "isError": true, "content": [{ "type": "text", "text": "Bad credentials" }] })),
                tool("mcp3", "mcp__notes__ping", json!({}), "success", "", json!({ "server": "notes", "tool": "ping", "isError": false, "content": [{ "type": "text", "text": "{\"ok\":true,\"latency\":12}" }] })),
                tool("lr1", "ListMcpResourcesTool", json!({}), "success", "", json!({ "resources": [
                    { "server": "docs", "uri": "docs://guide/install", "name": "Installation", "mimeType": "text/markdown", "description": "Guide d’installation" },
                    { "server": "notes", "uri": "notes://today", "name": "Notes du jour", "mimeType": "text/plain", "description": "" }
                ] })),
                tool("rr1", "ReadMcpResourceTool", json!({ "server": "docs", "uri": "docs://guide/install" }), "success", "", json!({ "server": "docs", "uri": "docs://guide/install", "contents": [{ "uri": "docs://guide/install", "mimeType": "text/markdown", "text": "# Installation\n\n1. Cloner le dépôt\n2. `npm install`" }, { "uri": "docs://guide/logo", "mimeType": "image/png" }] })),
                tool("xw0", "ExitWorktree", json!({ "action": "remove" }), "success", "", json!({ "path": null, "branch": null, "action": null, "removed": null, "returnedTo": null })),
                tool("xw1", "ExitWorktree", json!({ "action": "keep" }), "success", "", json!({ "path": abs(".hector/worktrees/validation"), "branch": "hector/validation", "action": "keep", "removed": false, "returnedTo": ROOT })),
                text("Revue terminée : un problème important à corriger.")
            ]))
        ]),
        false,
        json!([]),
        json!([]),
    )
    .with_error("lsp5", "<tool_use_error>No language server available for .md files.</tool_use_error>")
}

#[test]
fn workspace_lsp_findings_files_and_mcp() {
    let _gpu = gpu();
    let mut h = scene(workspace_state(), vec2(980.0, 2000.0));
    steps(&mut h, 8);
    for t in [
        "EnterWorktree(hector/validation)",
        "Worktree créé : ",
        ".hector/worktrees/validation",
        "depuis ",
        "LSP(src/validate.js:1) références · typescript",
        "3 références",
        "function isEmail(v: string): boolean",
        "2 symboles",
        "Aucune définition trouvée",
        "No language server available",
        "3 constats · 1 important · 1 préexistant · 1 mineur",
        "Important : L’adresse vide passe la validation",
        "Préexistant : Fuseau horaire ignoré à l’affichage",
        "Mineur : Expression régulière dupliquée",
        "SendUserFile(4 fichiers)",
        "4 fichiers remis · 1 introuvable : Le rapport de revue et la version construite.",
        "rapport.md (12,4 Ko · docs/rapport.md)",
        "dist (Dossier · dist)",
        "absent.txt (Introuvable · absent.txt)",
        "github · search_issues(is:open label:bug)",
        "2 tickets ouverts",
        "[image]",
        "github · create_issue",
        "Bad credentials",
        "notes · ping",
        "\"latency\": 12",
        "2 ressources · 2 serveurs",
        "ReadMcpResourceTool(docs://guide/install) docs",
        "Cloner le dépôt",
        "[contenu binaire]",
        "ExitWorktree(garder)",
        "Worktree conservé : ",
        "Retour à ",
        "Aucun worktree actif : rien à quitter",
    ] {
        assert!(has(&h, t), "« {t} » absent");
    }
    // Fichiers : « Ouvrir » sauf un script que Windows exécuterait, rien pour un absent.
    assert!(exact(&h, "Ouvrir rapport.md") && exact(&h, "Afficher rapport.md dans l’explorateur"));
    assert!(!exact(&h, "Ouvrir build.js") && exact(&h, "Afficher build.js dans l’explorateur"));
    assert!(!exact(&h, "Ouvrir absent.txt") && !exact(&h, "Afficher absent.txt dans l’explorateur"));
    assert!(!has(&h, "Un formulaire soumis sans adresse"), "constat replié");
    shot(&mut h, "transcript_workspace");

    click(&mut h, "Ouvrir rapport.md");
    assert!(h.state().actions.contains(&TranscriptAction::OpenPath { path: abs("docs/rapport.md"), line: None }), "{:?}", h.state().actions);
    click(&mut h, "Afficher build.js dans l’explorateur");
    assert!(h.state().actions.contains(&TranscriptAction::RevealPath { path: abs("scripts/build.js") }));
    // Références LSP : chaque emplacement s'ouvre à sa ligne.
    click(&mut h, "3 références");
    click(&mut h, "src/form.ts:14");
    assert!(h.state().actions.contains(&TranscriptAction::OpenPath { path: abs("src/form.ts"), line: Some(14) }), "{:?}", h.state().actions);
    click(&mut h, "2 symboles");
    assert!(has(&h, "ligne 12"));
    // Constat déplié : scénario d'échec ; son emplacement s'ouvre à la ligne.
    click(&mut h, "Important : L’adresse vide passe la validation");
    assert!(has(&h, "Un formulaire soumis sans adresse"));
    assert!(has(&h, "Catégorie : correction"));
    h.state_mut().actions.clear();
    let loc = h.query_all_by_label("src/dom.ts:40").next().expect("emplacement du constat");
    loc.click();
    steps(&mut h, 2);
    assert!(h.state().actions.contains(&TranscriptAction::OpenPath { path: abs("src/dom.ts"), line: Some(40) }), "{:?}", h.state().actions);
    assert!(!has(&h, "Déjà présent avant ce changement."), "le lien n'a pas déplié le constat");
    click(&mut h, "2 ressources · 2 serveurs");
    assert!(has(&h, "Guide d’installation"));
    h.state_mut().view.scroll_to_bottom();
    steps(&mut h, 4);
    shot(&mut h, "transcript_workspace_open");
}

/// Blocs en cours, en attente, interrompus, sans display (arguments approximatifs).
#[test]
fn new_tools_while_running_and_without_display() {
    let _gpu = gpu();
    let now = now_ms();
    let mut bg = tool("r1", "Agent", json!({ "description": "Lire la doc", "run_in_background": true }), "running", "", json!(null));
    bg["startedAt"] = json!(now - 3_000);
    let mut repl = tool("r2", "REPL", json!({ "code": "await Read({ file_path: 'a' })" }), "running", "", json!(null));
    repl["startedAt"] = json!(now - 5_000);
    let mut read = tool("r2c1", "Read", json!({ "file_path": "a" }), "running", "", json!(null));
    read["parentId"] = json!("r2");
    repl["children"] = json!([read]);
    let mut read_started = repl["children"][0].clone();
    read_started["startedAt"] = json!(now - 1_000);
    repl["children"] = json!([read_started]);
    let mut monitor = tool("r3", "Monitor", json!({ "description": "Journal" }), "running", "", json!(null));
    monitor["startedAt"] = json!(now - 1_000);
    let mut mcp = tool("r4", "mcp__github__list_repos", json!({ "org": "demo" }), "running", "", json!(null));
    mcp["startedAt"] = json!(now - 12_000);
    let wt = tool("r5", "EnterWorktree", json!({ "name": "essai" }), "waiting", "", json!(null));
    let msgs = json!([
        user("u1", "Lance tout."),
        assistant("a0", json!([
            // Anciennes sessions / arguments approximatifs : sans display.
            tool("o1", "Task", json!({ "description": "Ancien sous-agent", "subagent_type": "Explore" }), "success", "Rapport ancien.\n\nagentId: agent_9 (use SendMessage with to: 'agent_9' to continue this agent)", json!(null)),
            tool("o2", "ListAgents", json!({}), "success", "Subagents of this session (most recent first):\n- agent_9 [completed] Explore: Ancien sous-agent", json!(null)),
            tool("o3", "CronList", json!({}), "success", "No scheduled tasks.", json!(null)),
            tool("o4", "mcp__fs__read", json!("{\"path\": \"a.txt\""), "success", "contenu brut du fichier", json!(null)),
            tool("o5", "ReportFindings", json!({ "findings": [{ "file": "src/a.js", "line": 3, "summary": "Variable inutilisée" }] }), "success", "", json!(null)),
            tool("o6", "TaskCreate", json!({ "subject": "Tâche sans retour" }), "cancelled", "[Request interrupted by user]", json!(null)),
            tool("o7", "SendUserFile", json!({ "files": ["docs/a.md"] }), "denied", "The user doesn't want to proceed with this tool use.", json!(null))
        ])),
        user("u2", "Et maintenant ?"),
        assistant("a1", json!([bg, repl, monitor, mcp, wt]))
    ]);
    let mut h = scene(state(msgs, true, json!([]), json!([])), vec2(980.0, 1100.0));
    steps(&mut h, 10);
    for t in [
        "Rapport ancien.",
        "1 sous-agent",
        "No scheduled tasks.",
        "fs · read",
        "contenu brut du fichier",
        "1 constat",
        "Variable inutilisée",
        "Interrompu",
        "Refusé par l’utilisateur",
        "Lancement en arrière-plan…",
        "Read(a)",
        "Démarrage de la surveillance…",
        "github · list_repos(demo)",
        "En attente de votre autorisation…",
    ] {
        assert!(has(&h, t), "« {t} » absent");
    }
    assert!(!has(&h, "agentId: agent_9"), "pied technique retiré du rapport");
    assert!(has(&h, "Terminé · 2,4 s") && !has(&h, "0 appel"), "aucun appel connu : pas de décompte");
    shot(&mut h, "transcript_new_tools_running");
}

// ---------------------------------------------------------------------------
// Diff seul et panneau des tâches

#[test]
fn diff_view_expands_by_steps() {
    let _gpu = gpu();
    let lines: Vec<String> = (0..700).map(|i| if i % 7 == 0 { format!("-ancienne ligne {i}") } else { format!("+nouvelle ligne {i} avec un peu de texte") }).collect();
    let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
    let d = diff(1, &refs);
    let mut h = builder::<Value>(vec2(860.0, 760.0)).build_ui_state(
        |ui, d: &mut Value| {
            egui::Frame::new().inner_margin(egui::Margin::same(20)).show(ui, |ui| {
                diff_view(ui, d, "src/gros.js", 30);
                ui.add_space(8.0);
                ui.horizontal(|ui| diff_stat(ui, 12, 3));
            });
        },
        d,
    );
    steps(&mut h, 4);
    assert!(has(&h, "Modifications de src/gros.js : 600 lignes ajoutées, 100 supprimées"));
    assert!(exact(&h, "Afficher 670 lignes de plus"), "le reste du diff en une fois (pas ≥ 1 500)");
    shot(&mut h, "diff_view");
    click(&mut h, "Afficher 670 lignes de plus");
    assert!(exact(&h, "Réduire"));
}

#[test]
fn todo_panel_collapses_and_remembers() {
    let _gpu = gpu();
    let todos = Todo::list(Some(&json!([
        { "content": "Lire le code", "status": "completed", "activeForm": "Lecture du code" },
        { "content": "Écrire les tests", "status": "in_progress", "activeForm": "Écriture des tests" },
        { "content": "Livrer", "status": "pending", "activeForm": "Livraison" }
    ])))
    .unwrap();
    struct T {
        todos: Vec<Todo>,
        prefs: Prefs,
    }
    let mut h = builder::<T>(vec2(860.0, 220.0)).build_ui_state(
        |ui, s: &mut T| {
            egui::Frame::new().inner_margin(egui::Margin::same(20)).show(ui, |ui| todo_panel(ui, &s.todos, &mut s.prefs));
        },
        T { todos, prefs: Prefs::in_memory() },
    );
    steps(&mut h, 4);
    assert!(has(&h, "Écriture des tests (En cours)"));
    assert!(has(&h, "Tâches 1/3"));
    shot(&mut h, "todo_panel_open");
    click(&mut h, "Tâches 1/3");
    assert_eq!(h.state().prefs.bool(TODOS_COLLAPSED_KEY), Some(true));
    assert!(!has(&h, "Livrer (À faire)"));
    shot(&mut h, "todo_panel_collapsed");
    // Toutes terminées : rien n'est dessiné.
    h.state_mut().todos.iter_mut().for_each(|t| t.status = TodoStatus::Completed);
    steps(&mut h, 2);
    assert!(!has(&h, "Tâches"));
}

// ---------------------------------------------------------------------------
// Demandes en attente

fn write_request() -> Value {
    json!({
        "type": "permission_request", "requestId": "p1", "toolUseId": "t9", "tool": "Write", "label": "Écriture",
        "input": { "file_path": "src/config.js", "content": "export default { port: 5173 }\n" },
        "preview": { "type": "diff", "path": abs("src/config.js"), "displayPath": "src/config.js", "isNew": true, "diff": { "hunks": [{ "oldStart": 0, "oldLines": 0, "newStart": 1, "newLines": 3, "lines": ["+export default {", "+  port: 5173,", "+}"] }], "added": 3, "removed": 0 } },
        "suggestions": [{ "rule": "Write(src/**)", "scope": "session" }, { "mode": "acceptEdits" }]
    })
}

fn bash_request() -> Value {
    json!({
        "type": "permission_request", "requestId": "p2", "tool": "Bash", "label": "Commande",
        "input": { "command": "rm -rf dist && npm run build", "description": "Reconstruit le site", "run_in_background": false },
        "preview": { "type": "command", "shell": "bash", "command": "rm -rf dist && npm run build", "description": "Reconstruit le site", "danger": "suppression récursive (rm -rf)" },
        "reason": "La commande n’est pas dans la liste des commandes sûres.",
        "suggestions": [{ "rule": "Bash(npm run build:*)", "scope": "project" }],
        "agent": { "name": "Explore", "description": "explore le dépôt" }
    })
}

/// Touches pour un programme du terminal intégré (TerminalTabs « keys », aperçu `keys`).
fn terminal_keys_request() -> Value {
    json!({
        "type": "permission_request", "requestId": "pk", "tool": "TerminalTabs", "label": "Onglets du terminal",
        "input": { "action": "keys", "tabId": "term-2", "keys": ["Down*2", "Enter"] },
        "preview": { "type": "keys", "sequence": [{ "key": "Down", "repeat": 2 }, { "key": "Enter" }, { "text": "mon-projet" }], "description": "Pour « npm create vite@latest », onglet « npm create »" },
        "reason": "Appuyer sur « Down×2 Enter \"mon-projet\" » dans l’onglet « npm create » (programme en cours : npm create vite@latest)",
        "suggestions": []
    })
}

#[test]
fn permission_card_terminal_keys() {
    let _gpu = gpu();
    for t in [egui::Theme::Light, egui::Theme::Dark] {
        let mut h = card_in(terminal_keys_request(), vec2(900.0, 700.0), t);
        arm(&mut h);
        for l in ["Touches dans le terminal", "Voulez-vous envoyer ces touches ?", "Pour « npm create vite@latest », onglet « npm create »", "↓ ×2 · Entrée · « mon-projet »"] {
            assert!(has(&h, l), "« {l} » absent");
        }
        shot(&mut h, if t == egui::Theme::Dark { "dark-prompt-permission-terminal-keys" } else { "prompt-permission-terminal-keys" });
    }
}

#[test]
fn permission_card_keys_and_suggestions() {
    let _gpu = gpu();
    let mut h = card(write_request(), vec2(900.0, 1100.0));
    steps(&mut h, 3);
    for t in ["Création de fichier", "Voulez-vous créer config.js ?", "Oui", "Oui, et ne plus demander pour Write(src/**) pour cette session", "Oui, et passer en mode « Auto »", "Non, et dire à Hector quoi faire", "Modifications de src/config.js : 3 lignes ajoutées, 0 supprimée"] {
        assert!(has(&h, t), "« {t} » absent");
    }
    arm(&mut h);
    // Touche déjà en vol à l'apparition d'une nouvelle demande : ignorée.
    h.state_mut().request.request_id = "p1-bis".into();
    h.key_press(Key::Num2);
    steps(&mut h, 2);
    assert!(h.state().responses.is_empty(), "armement de 250 ms");
    arm(&mut h);
    shot(&mut h, "prompt_permission_write");
    h.key_press(Key::Num2);
    steps(&mut h, 2);
    assert_eq!(h.state().responses, [RequestResponse::Permission { allow: true, rule: Some("Write(src/**)".into()), scope: Some("session".into()), mode: None, feedback: None }]);
    // Une seule réponse : la carte est inactive ensuite.
    h.key_press(Key::Enter);
    steps(&mut h, 2);
    assert_eq!(h.state().responses.len(), 1);

    // Entrée = Oui.
    let mut h = card(write_request(), vec2(900.0, 1100.0));
    arm(&mut h);
    h.key_press(Key::Enter);
    steps(&mut h, 2);
    assert_eq!(h.state().responses, [RequestResponse::allow()]);

    // Échap = Non.
    let mut h = card(write_request(), vec2(900.0, 1100.0));
    arm(&mut h);
    h.key_press(Key::Escape);
    steps(&mut h, 2);
    assert_eq!(h.state().responses, [RequestResponse::deny(None)]);

    // Refus avec consigne : dernière option, saisie, Entrée.
    let mut h = card(write_request(), vec2(900.0, 1100.0));
    arm(&mut h);
    click(&mut h, "Non, et dire à Hector quoi faire");
    steps(&mut h, 2);
    assert!(exact(&h, "Consigne pour Hector"), "zone de consigne ouverte");
    h.get_by_label("Consigne pour Hector").type_text("Mets le port dans .env");
    steps(&mut h, 2);
    assert!(exact(&h, "Refuser et envoyer la consigne"));
    shot(&mut h, "prompt_permission_feedback");
    h.key_press(Key::Enter);
    steps(&mut h, 2);
    assert_eq!(h.state().responses, [RequestResponse::deny(Some("Mets le port dans .env".into()))]);
}

#[test]
fn dangerous_command_needs_an_explicit_choice() {
    let _gpu = gpu();
    let mut h = card(bash_request(), vec2(900.0, 1100.0));
    arm(&mut h);
    for t in ["Commande Bash", "Bash — Reconstruit le site", "Commande potentiellement destructrice :", "Demande du sous-agent", "Commande à risque : Entrée désactivée, choisissez 1 pour confirmer", "Oui, et ne plus demander pour Bash(npm run build:*) pour ce projet"] {
        assert!(has(&h, t), "« {t} » absent");
    }
    shot(&mut h, "prompt_permission_danger");
    h.key_press(Key::Enter);
    steps(&mut h, 2);
    assert!(h.state().responses.is_empty(), "Entrée désactivée");
    // Flèches : focus sur les options ; Entrée sur l'option focalisée y répond.
    h.key_press(Key::ArrowDown);
    steps(&mut h, 2);
    h.key_press(Key::ArrowDown);
    steps(&mut h, 2);
    h.key_press(Key::Enter);
    steps(&mut h, 2);
    assert_eq!(h.state().responses, [RequestResponse::Permission { allow: true, rule: Some("Bash(npm run build:*)".into()), scope: Some("project".into()), mode: None, feedback: None }]);

    // Aperçus de lecture web et de paramètres, boucle.
    let mut h = card(json!({ "type": "permission_request", "requestId": "p3", "tool": "WebFetch", "input": { "url": "https://ex.org/doc", "prompt": "Résume la page" }, "preview": { "type": "fetch", "url": "https://ex.org/doc", "domain": "ex.org" } }), vec2(900.0, 760.0));
    steps(&mut h, 4);
    assert!(has(&h, "Voulez-vous autoriser la lecture de ex.org ?"));
    assert!(has(&h, "Résume la page"));
    shot(&mut h, "prompt_permission_fetch");
    let mut h = card(json!({ "type": "permission_request", "requestId": "p4", "tool": "Read", "label": "Lecture", "input": { "file_path": "C:\\Autre\\notes.txt", "limit": 40 }, "reason": "Fichier hors des dossiers de travail." }), vec2(900.0, 760.0));
    steps(&mut h, 4);
    assert!(has(&h, "C:\\Autre\\notes.txt"));
    let mut h = card(json!({ "type": "permission_request", "requestId": "p5", "tool": "doom_loop", "input": { "tool": "Read", "input": { "file_path": "src/form.js" } }, "reason": "Trois appels identiques de suite." }), vec2(900.0, 760.0));
    arm(&mut h);
    assert!(has(&h, "Hector semble tourner en rond. Le laisser continuer ?"));
    assert!(has(&h, "Read({\"file_path\":\"src/form.js\"})"));
    shot(&mut h, "prompt_doom_loop");
    h.key_press(Key::Enter);
    steps(&mut h, 2);
    assert!(h.state().responses.is_empty(), "pas de choix par défaut");
    h.key_press(Key::Escape);
    steps(&mut h, 2);
    assert_eq!(h.state().responses, [RequestResponse::deny(None)]);
}

#[test]
fn mcp_config_permission_preview() {
    let _gpu = gpu();
    let mut h = card(
        json!({ "type": "permission_request", "requestId": "pmcp", "tool": "McpConfig", "label": "Serveurs MCP", "input": { "action": "add", "scope": "user" }, "reason": "Pour lire les notes du projet.", "preview": { "type": "mcp_config", "action": "add", "scope": "user", "server": { "name": "notes", "type": "stdio", "enabled": true, "command": "npx -y @exemple/notes-mcp", "env": ["NOTES_API_KEY"] }, "reason": "Pour lire les notes du projet." } }),
        vec2(900.0, 620.0),
    );
    arm(&mut h);
    for t in ["Serveur MCP", "Autorisez-vous Hector à ajouter ce serveur MCP ?", "notes", "npx -y @exemple/notes-mcp", "NOTES_API_KEY", "Ce serveur lancera cette commande sur votre ordinateur à chaque session.", "Pour lire les notes du projet."] {
        assert!(has(&h, t), "« {t} » absent");
    }
    shot(&mut h, "prompt_permission_mcp_config");

    // Connecteur (partagé avec le chat) : portée, disponibilité, connexion du compte annoncée.
    let mut h = card(
        json!({ "type": "permission_request", "requestId": "pcon", "tool": "McpConfig", "label": "Connecteurs", "input": { "action": "add", "scope": "connector" }, "reason": "Pour suivre vos tickets.", "preview": { "type": "mcp_config", "action": "add", "scope": "connector", "server": { "name": "Linear", "type": "http", "enabled": true, "url": "https://mcp.linear.app/mcp", "headers": [] }, "connector": { "id": "linear", "chat": true, "code": true, "catalog": "linear" }, "reason": "Pour suivre vos tickets." } }),
        vec2(900.0, 620.0),
    );
    arm(&mut h);
    for t in ["Connecteur", "Autorisez-vous Hector à ajouter ce connecteur ?", "Linear", "connecteur", "https://mcp.linear.app/mcp", "chat et Hector Code", "Si le service demande un compte, sa page de connexion s’ouvrira ensuite dans votre navigateur.", "Pour suivre vos tickets."] {
        assert!(has(&h, t), "« {t} » absent");
    }
    shot(&mut h, "prompt_permission_mcp_config_connector");
}

#[test]
fn monitor_and_workflow_permission_previews() {
    let _gpu = gpu();
    let mut h = card(
        json!({ "type": "permission_request", "requestId": "pm1", "tool": "Monitor", "label": "Surveillance", "input": { "url": "wss://flux.example.org/ws", "description": "Erreurs du service de paiement" }, "preview": { "type": "monitor", "url": "wss://flux.example.org/ws", "description": "Erreurs du service de paiement" } }),
        vec2(900.0, 640.0),
    );
    arm(&mut h);
    for t in ["Surveillance WebSocket", "Voulez-vous surveiller les messages WebSocket de flux.example.org ?", "Surveiller les messages WebSocket de wss://flux.example.org/ws", "Erreurs du service de paiement"] {
        assert!(has(&h, t), "« {t} » absent");
    }
    shot(&mut h, "prompt_permission_monitor");
    let script: String = (1..=60).map(|i| format!("await agent({{ prompt: `Convertis le lot {i}` }})
")).collect::<String>() + "// … (1 200 more characters)";
    let mut h = card(
        json!({ "type": "permission_request", "requestId": "pw1", "tool": "Workflow", "label": "Workflow", "input": { "name": "migration" }, "preview": { "type": "workflow", "name": "migration", "description": "Migre les tests de Jest vers Vitest, lot par lot.", "phases": [{ "title": "Inventaire", "detail": "lister les fichiers de test" }, { "title": "Conversion" }, { "title": "Vérification", "detail": "lancer la suite complète" }], "script": script } }),
        vec2(900.0, 1000.0),
    );
    arm(&mut h);
    for t in ["Voulez-vous lancer le workflow « migration » ?", "Migre les tests de Jest vers Vitest", "1. Inventaire — lister les fichiers de test", "3. Vérification", "Script (61 lignes)", "Convertis le lot 1"] {
        assert!(has(&h, t), "« {t} » absent");
    }
    shot(&mut h, "prompt_permission_workflow");
    click(&mut h, "Script (61 lignes)");
    assert!(!has(&h, "Convertis le lot 1"), "script replié");
    // Entrée = Oui.
    h.key_press(Key::Enter);
    steps(&mut h, 2);
    assert_eq!(h.state().responses, [RequestResponse::allow()]);
}

fn question_request() -> Value {
    json!({
        "type": "question_request", "requestId": "q1",
        "questions": [
            { "question": "Quel framework ?", "header": "Framework", "multiSelect": false, "options": [{ "label": "React", "description": "Bibliothèque d’interface" }, { "label": "Vue", "description": "Cadre progressif" }] },
            { "question": "Quelles vérifications ?", "header": "Qualité", "multiSelect": true, "options": [{ "label": "Tests" }, { "label": "Lint" }, { "label": "Types" }] }
        ]
    })
}

#[test]
fn question_card_answers_with_keys_and_free_text() {
    let _gpu = gpu();
    let mut h = card(question_request(), vec2(900.0, 1300.0));
    arm(&mut h);
    assert!(has(&h, "Hector a quelques questions"));
    assert!(has(&h, "Il reste 2 questions sans réponse."));
    assert!(has(&h, "Plusieurs réponses possibles."));
    // « 2 » : option 2 de la première question sans réponse.
    h.key_press(Key::Num2);
    steps(&mut h, 2);
    assert!(has(&h, "Choisissez une réponse ou écrivez la vôtre."));
    // Le focus est sur l'option choisie : les chiffres visent sa question. Échap le
    // retire ; « 1 » vise alors la première question sans réponse, puis « 3 » la même.
    h.key_press(Key::Escape);
    steps(&mut h, 2);
    h.key_press(Key::Num1);
    steps(&mut h, 2);
    h.key_press(Key::Num3);
    steps(&mut h, 2);
    assert!(has(&h, "Entrée pour envoyer."));
    shot(&mut h, "prompt_questions");
    h.key_press(Key::Enter);
    steps(&mut h, 2);
    let RequestResponse::Question { answers } = &h.state().responses[0] else { panic!("{:?}", h.state().responses) };
    assert_eq!(answers, &[("Quel framework ?".to_owned(), "Vue".to_owned()), ("Quelles vérifications ?".to_owned(), "Tests, Types".to_owned())]);

    // Réponse libre « Autre » : le chiffre suivant la dernière option.
    let mut h = card(json!({ "type": "question_request", "requestId": "q2", "questions": [{ "question": "Quel nom ?", "header": "Nom", "options": [{ "label": "app" }] }] }), vec2(900.0, 760.0));
    arm(&mut h);
    assert!(has(&h, "Hector a une question"));
    h.key_press(Key::Num2);
    steps(&mut h, 3);
    h.get_by_label("Autre réponse : Quel nom ?").type_text("vitrine");
    steps(&mut h, 2);
    click(&mut h, "Envoyer la réponse");
    assert_eq!(h.state().responses, [RequestResponse::Question { answers: vec![("Quel nom ?".into(), "vitrine".into())] }]);
}

#[test]
fn plan_card_approves_or_keeps_planning() {
    let _gpu = gpu();
    let plan = "# Plan\n\n1. Ajouter `src/validate.js`\n2. Brancher la validation dans `submit`\n3. Écrire deux tests\n\n> Aucun fichier existant n’est supprimé.";
    let req = json!({ "type": "plan_request", "requestId": "pl1", "plan": plan });
    let mut h = card(req.clone(), vec2(900.0, 1150.0));
    arm(&mut h);
    for t in ["Plan proposé", "Hector attend votre accord avant de modifier quoi que ce soit.", "Voulez-vous lancer ce plan ?", "Approuver en mode Auto", "Continuer à planifier"] {
        assert!(has(&h, t), "« {t} » absent");
    }
    shot(&mut h, "prompt_plan");
    click(&mut h, "Approuver en mode Auto");
    assert_eq!(h.state().responses, [RequestResponse::Plan { approved: true, mode: Some("acceptEdits".into()), feedback: String::new() }]);

    // Échap : « Continuer à planifier » avec une consigne.
    let mut h = card(req, vec2(900.0, 1250.0));
    arm(&mut h);
    h.key_press(Key::Escape);
    steps(&mut h, 3);
    assert!(exact(&h, "Consigne pour revoir le plan"));
    h.get_by_label("Consigne pour revoir le plan").type_text("Ajoute un test pour le cas vide");
    steps(&mut h, 2);
    shot(&mut h, "prompt_plan_feedback");
    h.key_press(Key::Enter);
    steps(&mut h, 2);
    assert_eq!(h.state().responses, [RequestResponse::Plan { approved: false, mode: Some("plan".into()), feedback: "Ajoute un test pour le cas vide".into() }]);
}

// ---------------------------------------------------------------------------
// Contre le vrai serveur

struct Live {
    api: Api,
    store: Option<CodeStore>,
    prefs: Prefs,
    view: TranscriptView,
    prompt: PromptView,
    actions: Vec<TranscriptAction>,
}

impl Live {
    fn store(&mut self) -> &mut CodeStore {
        self.store.as_mut().expect("magasin créé à la première image")
    }
}

fn live_ui(ui: &mut egui::Ui, s: &mut Live) {
    let store = s.store.get_or_insert_with(|| CodeStore::new(s.api.clone(), ui.ctx(), &s.prefs));
    store.poll(&mut s.prefs);
    let _ = store.take_outcomes();
    let agent = store.agent();
    let root = store.session().map(|x| x.root.clone()).unwrap_or_default();
    egui::Panel::bottom("dock").frame(egui::Frame::new().fill(*hector_core::theme::BG).inner_margin(egui::Margin { left: 28, right: 28, top: 4, bottom: 14 })).show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 8.0;
        if let Some(p) = store.pending().cloned() {
            if let Some(r) = pending_prompt(ui, &mut s.prompt, &p, &agent) {
                store.respond(&p.request_id, &r);
            }
        }
        todo_panel_for(ui, &store.state().todos, &mut s.prefs, &agent);
        ui.add_space(30.0);
    });
    egui::CentralPanel::no_frame().show(ui, |ui| {
        let ctx = TranscriptCtx { state: store.state(), root: &root, agent: &agent };
        let a = transcript(ui, &mut s.view, &ctx);
        s.actions.extend(a);
    });
}

fn until(h: &mut Harness<'_, Live>, what: &str, ok: impl Fn(&Harness<'_, Live>) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        h.step();
        if ok(h) {
            steps(h, 4);
            return;
        }
        assert!(Instant::now() < deadline, "délai dépassé : {what}");
        std::thread::sleep(Duration::from_millis(15));
    }
}

fn idle(h: &Harness<'_, Live>) -> bool {
    h.state().store.as_ref().is_some_and(|s| !s.running() && !s.busy())
}

// ---------------------------------------------------------------------------
// Thème sombre

/// Thème sombre : diffs (ajouts, suppressions, mots changés), code coloré, sorties de
/// commandes, bandeaux info / avertissement / erreur, sous-agents, tâches, outils de
/// l'espace de travail, cartes de demande et panneau des tâches.
#[test]
fn dark_theme_transcript_and_prompts() {
    let _gpu = gpu();
    let dark = egui::Theme::Dark;
    let mut h = scene_in(files_state(), vec2(980.0, 1900.0), dark);
    steps(&mut h, 6);
    assert!(hector_core::theme::is_dark(), "jetons en thème sombre");
    assert_eq!(h.ctx.theme(), egui::Theme::Dark);
    click(&mut h, "Lignes 1–80 lues sur 212");
    click(&mut h, "Raisonnement");
    shot(&mut h, "dark-transcript-files");
    for (state, height, name) in [
        (shell_state(), 1500.0, "dark-transcript-shell"),
        (meta_state(), 1700.0, "dark-transcript-meta"),
        (agents_state(), 2300.0, "dark-transcript-agents"),
        (planning_state(), 1900.0, "dark-transcript-planning"),
        (workspace_state(), 2000.0, "dark-transcript-workspace"),
        (search_state(), 900.0, "dark-transcript-search"),
        (running_state(), 700.0, "dark-transcript-running"),
    ] {
        let mut h = scene_in(state, vec2(980.0, height), dark);
        steps(&mut h, 8);
        shot(&mut h, name);
        assert!(hector_core::theme::is_dark());
    }
    let plan = "# Plan

1. Ajouter `src/validate.js`
2. Brancher la validation dans `submit`

> Aucun fichier existant n’est supprimé.";
    for (req, height, name) in [
        (write_request(), 1100.0, "dark-prompt-permission-write"),
        (bash_request(), 1100.0, "dark-prompt-permission-danger"),
        (question_request(), 1300.0, "dark-prompt-questions"),
        (json!({ "type": "plan_request", "requestId": "pl1", "plan": plan }), 1150.0, "dark-prompt-plan"),
    ] {
        let mut h = card_in(req, vec2(900.0, height), dark);
        arm(&mut h);
        shot(&mut h, name);
    }
    let lines: Vec<String> = (0..40).map(|i| if i % 5 == 0 { format!("-ancienne ligne {i}") } else { format!("+nouvelle ligne {i} avec du texte") }).collect();
    let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
    let mut h = builder_in::<Value>(vec2(860.0, 700.0), dark).build_ui_state(
        |ui, d: &mut Value| {
            egui::Frame::new().inner_margin(egui::Margin::same(20)).show(ui, |ui| {
                diff_view(ui, d, "src/gros.js", 30);
                ui.add_space(8.0);
                ui.horizontal(|ui| diff_stat(ui, 12, 3));
            });
        },
        diff(1, &refs),
    );
    steps(&mut h, 4);
    shot(&mut h, "dark-diff-view");
    let todos = Todo::list(Some(&json!([
        { "content": "Lire le code", "status": "completed", "activeForm": "Lecture du code" },
        { "content": "Écrire les tests", "status": "in_progress", "activeForm": "Écriture des tests" },
        { "content": "Livrer", "status": "pending", "activeForm": "Livraison" }
    ])))
    .unwrap();
    let mut h = builder_in::<(Vec<Todo>, Prefs)>(vec2(860.0, 220.0), dark).build_ui_state(
        |ui, s: &mut (Vec<Todo>, Prefs)| {
            egui::Frame::new().inner_margin(egui::Margin::same(20)).show(ui, |ui| todo_panel(ui, &s.0, &mut s.1));
        },
        (todos, Prefs::in_memory()),
    );
    steps(&mut h, 4);
    shot(&mut h, "dark-todo-panel");
}

#[test]
fn real_session_from_the_fixture_server() {
    let _gpu = gpu();
    let server = FixtureServer::start("code_transcript", "demo+code");
    let work = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("code_transcript_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&work);
    let root = work.join("projet");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("LISEZMOI.md"), "# Projet de test\n\nUn petit projet pour Hector.\n").unwrap();

    let mut h = builder::<Live>(vec2(1000.0, 860.0)).build_ui_state(
        live_ui,
        Live { api: server.api(), store: None, prefs: Prefs::in_memory(), view: TranscriptView::default(), prompt: PromptView::default(), actions: Vec::new() },
    );
    until(&mut h, "démarrage", |h| h.state().store.as_ref().is_some_and(|s| s.booted() && s.sessions_loaded()));
    h.state_mut().store().create_session(&NewSession { root: root.display().to_string(), ..Default::default() });
    until(&mut h, "session ouverte", |h| h.state().store.as_ref().is_some_and(|s| s.active_id().is_some() && !s.loading() && s.connection() == Connection::Open));
    assert!(has(&h, "Décrivez ce que Hector doit faire dans ce dossier."));

    // Lecture (sans permission).
    h.state_mut().store().send("lis le fichier LISEZMOI.md", Vec::new());
    until(&mut h, "lecture terminée", |h| idle(h) && has(h, "J’ai lu LISEZMOI.md"));
    assert!(has(&h, "Read(LISEZMOI.md)"));
    assert!(has(&h, "3 lignes lues"));

    // Écriture : carte de permission, « Oui » au clic.
    h.state_mut().store().send("écris le fichier bonjour.txt", Vec::new());
    until(&mut h, "demande de permission", |h| has(h, "Voulez-vous créer bonjour.txt ?"));
    assert!(has(&h, "En attente de votre autorisation…"));
    steps(&mut h, 8);
    shot(&mut h, "live_permission");
    click(&mut h, "Oui");
    until(&mut h, "écriture terminée", |h| idle(h) && has(h, "Fichier bonjour.txt créé."));
    assert_eq!(std::fs::read_to_string(root.join("bonjour.txt")).unwrap(), "Bonjour, Hector !\n");
    assert!(has(&h, "Fichier créé · 1 ligne"));

    // Question : choix au clavier puis Entrée.
    h.state_mut().store().send("pose-moi une question", Vec::new());
    until(&mut h, "question posée", |h| has(h, "Hector a une question"));
    steps(&mut h, 8);
    shot(&mut h, "live_question");
    h.key_press(Key::Num2);
    steps(&mut h, 2);
    h.key_press(Key::Enter);
    until(&mut h, "réponse transmise", |h| idle(h) && has(h, "Merci pour la réponse."));
    assert!(has(&h, "Vue"), "réponse affichée dans le bloc");

    // Commande : permission acceptée au clavier (Entrée = Oui).
    h.state_mut().store().send("lance la commande", Vec::new());
    until(&mut h, "permission de la commande", |h| has(h, "Voulez-vous exécuter cette commande ?"));
    steps(&mut h, 8);
    h.key_press(Key::Enter);
    until(&mut h, "commande terminée", |h| idle(h) && has(h, "Commande terminée."));
    assert!(root.join("dossier-test").is_dir());

    // Liste de tâches : bloc et panneau.
    h.state_mut().store().send("planifie les tâches", Vec::new());
    until(&mut h, "tâches", |h| idle(h) && has(h, "Liste de tâches à jour."));
    assert!(has(&h, "1/3 terminée"));
    assert!(has(&h, "Tâches 1/3"));
    steps(&mut h, 6);
    shot(&mut h, "live_session");

    // Revenir ici : remonte à l'espace de travail.
    let first = h.state().store.as_ref().unwrap().messages().iter().find(|m| m.role == Role::User).unwrap().id.clone();
    click(&mut h, "Revenir ici");
    assert!(h.state().actions.contains(&TranscriptAction::Rewind { message_id: first }));
    drop(h);
    let _ = std::fs::remove_dir_all(&work);
}

/// Textes peints dans une image.
fn painted_texts(shapes: &[egui::epaint::ClippedShape]) -> String {
    fn walk(shape: &egui::Shape, out: &mut String) {
        match shape {
            egui::Shape::Text(t) => {
                out.push_str(t.galley.text());
                out.push('\n');
            }
            egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
            _ => {}
        }
    }
    let mut out = String::new();
    shapes.iter().for_each(|c| walk(&c.shape, &mut out));
    out
}

#[test]
fn offscreen_messages_are_skipped_without_accessibility() {
    // 200 messages lourds (diffs, sorties) : fenêtre de 120, dont seuls ceux proches
    // de la zone visible sont redessinés quand l'arbre d'accessibilité n'est pas
    // construit (cas de l'application sans lecteur d'écran).
    let base = files_state();
    let shell = shell_state();
    let mut msgs = Vec::new();
    for i in 0..40 {
        for (k, m) in base.messages.iter().chain(shell.messages.iter()).enumerate() {
            let mut m = m.clone();
            m.id = format!("{}-{i}-{k}", m.id);
            if m.role == Role::User && m.kind == MessageKind::Prompt {
                m.content = format!("Demande {i} : {}", m.content);
            }
            msgs.push(m);
        }
    }
    let mut st = base.clone();
    st.messages = msgs;
    let count = st.messages.len();

    let agent = HECTOR_AGENT;
    // Une image : textes peints et nombre de widgets enregistrés pendant la passe.
    let frame = |ctx: &egui::Context, view: &mut TranscriptView| {
        let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(1000.0, 900.0))), ..Default::default() };
        let mut widgets = 0;
        let mut out = ctx.run_ui(input, |ui| {
            let c = TranscriptCtx { state: &st, root: ROOT, agent: &agent };
            assert!(transcript(ui, view, &c).is_empty());
            widgets = ui.ctx().viewport(|v| v.this_pass.widgets.layers().map(|(_, w)| w.len()).sum::<usize>());
        });
        out.textures_delta.clear();
        (widgets, painted_texts(&out.shapes))
    };
    let install = || {
        let ctx = egui::Context::default();
        hector_core::install(&ctx);
        ctx
    };
    // Repère : avec un lecteur d'écran, toute la fenêtre (messages 80 et suivants) est dessinée.
    let read = install();
    read.enable_accesskit();
    let (full, _) = frame(&read, &mut TranscriptView::default());

    // À l'ouverture, seul le bas est mesuré, et c'est lui qu'on voit dès la première image.
    let ctx = install();
    let mut view = TranscriptView::default();
    let (first, text) = frame(&ctx, &mut view);
    assert!(text.contains("Les tests passent"), "la 1re image montre le bas de la session");
    assert!(!text.contains("Demande 16 :"));
    assert!(first * 4 < full, "{first} widgets à la 1re image contre {full}");
    // Les autres messages sont mesurés ensuite : la vue reste en bas.
    let mut later = 0;
    let t = Instant::now();
    for _ in 0..40 {
        let (n, text) = frame(&ctx, &mut view);
        assert!(text.contains("Les tests passent"), "la vue est en bas et le dernier message dessiné");
        assert!(!text.contains("Demande 16 :"));
        later = n;
    }
    let spent = t.elapsed() / 40;
    assert!(later * 4 < full, "{later} widgets contre {full}");
    eprintln!("{count} messages : {full} widgets en tout, {first} à la 1re image, {later} ensuite ({spent:?} par image)");
}
