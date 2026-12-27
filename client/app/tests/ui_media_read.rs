//! Rendu d'un audio ou d'une vidéo lus par Read (docs/contrat-voix.md, §3), hors écran et sans
//! serveur : avancement, résumé, transcription dépliée, reconnaissance vocale absente.
//!
//! `HECTOR_CAPTURE=<dossier> cargo test -p hectorllm --test ui_media_read`, puis regardez le PNG.

mod support;

use std::path::PathBuf;

use egui::vec2;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use hector_code_model::*;
use hector_code_transcript::*;
use serde_json::{Value, json};

const ROOT: &str = r"C:\Projets\demo";

struct Scene {
    state: CodeState,
    view: TranscriptView,
    agent: Agent,
}

fn read(id: &str, file: &str, time: Option<&str>, status: &str, output: &str, mut display: Value) -> Value {
    let path = format!(r"{ROOT}\{file}");
    display["path"] = json!(path);
    display["displayPath"] = json!(file);
    let mut input = json!({ "file_path": path });
    if let Some(t) = time {
        input["time"] = json!(t);
    }
    json!({ "type": "tool", "id": id, "name": "Read", "input": input, "status": status, "output": output, "display": display,
        "startedAt": 1_764_936_000_000i64, "finishedAt": 1_764_936_009_400i64 })
}

fn scene() -> Harness<'static, Scene> {
    let transcript_text = "Video file C:\\Projets\\demo\\réunion.mp4 (48211034 bytes): 45:00 long, 1920x1080. Part read: 1:00-3:30.\n3 pictures of the video, taken at 01:00, 01:50, 02:40, in this order (shown to you as images if the model supports vision).\n\nTranscript (language: fr), each line with its time in the file:\n[01:00] Bonjour à tous, on commence par le budget.\n[01:07] Le devis est accepté.";
    let messages = json!([
        { "id": "u1", "role": "user", "kind": "prompt", "content": "Résume ces enregistrements.", "createdAt": 1_764_936_000_000i64 },
        { "id": "a1", "role": "assistant", "kind": "turn", "blocks": [
            read("t1", "note vocale.m4a", None, "success", "Audio file", json!({"kind":"audio","durationMs":192_000,"part":null,"width":null,"height":null,"images":0,"transcript":"ok","language":"fr"})),
            read("t2", "réunion.mp4", Some("1:00-3:30"), "success", transcript_text, json!({"kind":"video","durationMs":2_700_000,"part":{"start":60,"end":210},"width":1920,"height":1080,"images":3,"transcript":"ok","language":"fr"})),
            read("t3", "démo.webm", None, "success", "Video file", json!({"kind":"video","durationMs":42_000,"part":null,"width":1280,"height":720,"images":20,"transcript":"not_installed","language":null})),
            read("t4", "musique.flac", None, "success", "Audio file", json!({"kind":"audio","durationMs":215_000,"part":null,"width":null,"height":null,"images":0,"transcript":"silent","language":null})),
            read("t5", "cours.mkv", Some("30:00-"), "running", "", json!({"kind":"video","stage":"transcribe","progress":0.42})),
        ] }
    ]);
    let session = json!({ "id": "s1", "title": "Démo", "root": ROOT, "cwd": ROOT, "mode": "default", "engine": "hector", "model": "modele-test" });
    let snap = SessionSnapshot::from_value(&json!({ "session": session, "messages": messages, "busy": true, "shells": [] })).expect("état");
    let mut state = CodeState::new(Some("s1".into()));
    state.apply_snapshot(&snap, SnapshotOptions::default());
    let agent = agent_for(state.session.as_ref());
    let theme = support::test_theme();
    Harness::builder()
        .with_size(vec2(860.0, 620.0))
        .with_step_dt(0.05)
        .with_max_steps(400)
        .allow_missing_glyphs()
        .with_theme(theme)
        .with_context_setup(move |ctx| {
            hector_core::install(ctx);
            support::apply_theme(ctx, theme);
        })
        .wgpu()
        .build_ui_state(
            |ui, s: &mut Scene| {
                transcript(ui, &mut s.view, &TranscriptCtx { state: &s.state, root: ROOT, agent: &s.agent });
            },
            Scene { state, view: TranscriptView::default(), agent },
        )
}

#[test]
fn media_reads() {
    let _gpu = support::gpu();
    let mut h = scene();
    for _ in 0..support::SETTLE_STEPS {
        h.step();
    }
    let has = |h: &Harness<'_, Scene>, text: &str| h.query_all_by_label_contains(text).next().is_some();
    for t in [
        "Audio lu · 3 min 12 s · transcription",
        "Read(réunion.mp4) 1:00–3:30",
        "Vidéo lue · 1:00–3:30 sur 45 min 00 s · 1920 × 1080 · transcription · 3 images",
        "Vidéo lue · 42 s · 1280 × 720 · sans transcription · 20 images",
        "installez la reconnaissance vocale dans Réglages › Voix",
        "Audio lu · 3 min 35 s · aucune parole reconnue",
        "Read(cours.mkv) dès 30:00",
        "Transcription… 42 %",
    ] {
        assert!(has(&h, t), "« {t} » absent");
    }
    // La transcription se déplie.
    let line = "Vidéo lue · 1:00–3:30 sur 45 min 00 s · 1920 × 1080 · transcription · 3 images";
    h.query_all_by_label(line).next().unwrap().click();
    for _ in 0..support::SETTLE_STEPS {
        h.step();
    }
    assert!(has(&h, "[01:07] Le devis est accepté."));
    if let Some(dir) = std::env::var_os("HECTOR_CAPTURE") {
        let dir = PathBuf::from(dir);
        std::fs::create_dir_all(&dir).unwrap();
        h.render().expect("rendu").save(dir.join("media_read.png")).unwrap();
    }
}
