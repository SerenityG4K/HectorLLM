//! Tests du réducteur : séquences d'événements réalistes (formes reprises du
//! serveur : `server/endpoints/code.js`, `utils/code/runtime.js`, `engine.js`).

use serde_json::{Value, json};

use super::*;
use crate::tasks::{TaskKind, TaskStatus};

fn ev(v: Value) -> CodeEvent {
    CodeEvent::from_value(&v).expect("événement valide")
}

fn apply_all(state: &mut CodeState, events: &[Value]) {
    for e in events {
        state.apply_event(&ev(e.clone()));
    }
}

fn snapshot(v: Value) -> SessionSnapshot {
    SessionSnapshot::from_value(&v).expect("snapshot valide")
}

fn session_json(id: &str) -> Value {
    json!({"id": id, "title": "Nouvelle session", "root": "C:\\proj", "cwd": "C:\\proj", "dirs": [], "providerId": "lmstudio",
           "model": "m", "mode": "default", "todos": [], "tokenCount": 0, "pinned": false, "engine": "hector", "busy": false,
           "createdAt": 1, "updatedAt": 2, "allowRules": []})
}

fn tool<'a>(m: &'a Message, i: usize) -> &'a ToolBlock {
    m.blocks[i].as_tool().expect("bloc outil")
}

fn ids(state: &CodeState) -> Vec<String> {
    state.messages.iter().map(|m| format!("{}:{}", m.role.id(), m.id)).collect()
}

/// Tour complet avec permission : forme exacte des événements du serveur.
fn permission_turn() -> Vec<Value> {
    vec![
        json!({"type":"turn_start","seq":101,"sessionId":"s1","turnId":"T1","userMessage":{"attachments":[],"id":"u1","kind":"prompt","content":"Crée hello.txt","display":"Crée hello.txt","createdAt":1000,"role":"user"},"assistantMessageId":"a1"}),
        json!({"type":"title","seq":102,"sessionId":"s1","title":"Crée hello.txt"}),
        json!({"type":"token","seq":103,"sessionId":"s1","messageId":"a1","text":"Je vais "}),
        json!({"type":"token","seq":104,"sessionId":"s1","messageId":"a1","text":"créer le fichier."}),
        json!({"type":"tool_start","seq":105,"sessionId":"s1","messageId":"a1","block":{"type":"tool","id":"call_1","name":"Write","label":"Écriture","input":{"file_path":"hello.txt","content":"Bonjour\n"},"status":"waiting","startedAt":1100,"preview":{"type":"diff"}}}),
        json!({"type":"permission_request","seq":106,"sessionId":"s1","requestId":"R1","toolUseId":"call_1","tool":"Write","label":"Écriture","input":{"file_path":"hello.txt"},"preview":{"type":"diff"},"reason":"Création de hello.txt","suggestions":[{"rule":"Write(*)","scope":"session"}]}),
        json!({"type":"request_resolved","seq":107,"sessionId":"s1","requestId":"R1","response":{"decision":"allow"}}),
        json!({"type":"tool_start","seq":108,"sessionId":"s1","messageId":"a1","block":{"type":"tool","id":"call_1","name":"Write","label":"Écriture","input":{"file_path":"hello.txt","content":"Bonjour\n"},"status":"running","startedAt":1100,"preview":{"type":"diff"}}}),
        json!({"type":"tool_end","seq":109,"sessionId":"s1","messageId":"a1","id":"call_1","status":"success","output":"File created successfully at: hello.txt","display":{"type":"diff","added":1},"finishedAt":1200}),
        json!({"type":"token","seq":110,"sessionId":"s1","messageId":"a1","text":"Fichier créé."}),
        json!({"type":"usage","seq":111,"sessionId":"s1","promptTokens":120,"completionTokens":8,"totalTokens":128,"contextLength":32768}),
        json!({"type":"turn_end","seq":112,"sessionId":"s1","status":"completed"}),
    ]
}

#[test]
fn full_turn_with_permission() {
    let mut s = CodeState::new(Some("s1".into()));
    s.apply_snapshot(&snapshot(json!({"session": session_json("s1"), "messages": [], "busy": false, "pending": null, "seq": 100, "shells": [], "contextLength": 32768})), SnapshotOptions::default());
    let events = permission_turn();
    // Jusqu'à la demande : tour en cours, bloc en attente, demande exposée.
    apply_all(&mut s, &events[..6]);
    assert!(s.running);
    assert_eq!(s.turn_id.as_deref(), Some("T1"));
    assert_eq!(s.session.as_ref().unwrap().title, "Crée hello.txt");
    let p = s.pending.as_ref().expect("demande");
    assert_eq!(p.request_id, "R1");
    assert_eq!(p.tool_use_id.as_deref(), Some("call_1"));
    assert_eq!(tool(&s.messages[1], 1).status, ToolStatus::Waiting);
    assert_eq!(s.messages[1].blocks[0], Block::Text("Je vais créer le fichier.".into()));

    apply_all(&mut s, &events[6..]);
    assert_eq!(ids(&s), ["user:u1", "assistant:a1"]);
    let a = &s.messages[1];
    assert_eq!(a.blocks.len(), 3);
    let t = tool(a, 1);
    assert_eq!(t.status, ToolStatus::Success);
    assert_eq!(t.output.as_deref(), Some("File created successfully at: hello.txt"));
    assert_eq!(t.display, Some(json!({"type":"diff","added":1})));
    assert_eq!(t.finished_at, Some(1200));
    assert_eq!(t.preview, Some(json!({"type":"diff"})), "champs gardés par la fusion");
    assert_eq!(a.blocks[2], Block::Text("Fichier créé.".into()));
    assert!(!s.running && s.pending.is_none());
    assert_eq!(s.usage, Some(Usage { prompt_tokens: Some(120), completion_tokens: Some(8), total_tokens: Some(128) }));
    assert_eq!(s.session.as_ref().unwrap().token_count, 128);
    let lt = s.last_turn.as_ref().unwrap();
    assert_eq!((lt.status.clone(), lt.turn_id.as_deref(), lt.assistant_message_id.as_deref()), (TurnStatus::Completed, Some("T1"), Some("a1")));
    assert_eq!(s.reload_nonce, 1, "fin de tour : relecture demandée");
    assert_eq!(s.epoch, 1);
}

/// Chargement REST pendant un tour puis rejeu complet (since=0) : même résultat qu'en direct.
#[test]
fn replay_over_busy_snapshot_rebuilds_the_same_transcript() {
    let events = permission_turn();
    let mut live = CodeState::new(Some("s1".into()));
    live.apply_snapshot(&snapshot(json!({"session": session_json("s1"), "messages": [], "busy": false})), SnapshotOptions::default());
    apply_all(&mut live, &events[..7]);

    // Le serveur a persisté une version en retard du message assistant.
    let mut other = CodeState::new(Some("s1".into()));
    other.apply_snapshot(
        &snapshot(json!({"session": session_json("s1"), "busy": true, "seq": 107,
            "pending": null,
            "messages": [
                {"id":"u1","role":"user","kind":"prompt","content":"Crée hello.txt","display":"Crée hello.txt","blocks":[],"history":[],"attachments":[],"error":null,"createdAt":1000,"seq":1},
                {"id":"a1","role":"assistant","kind":"turn","content":"","blocks":[{"type":"text","text":"Je vais "}],"history":[{"role":"assistant"}],"attachments":[],"error":null,"createdAt":1000,"seq":2}
            ]})),
        SnapshotOptions::default(),
    );
    assert!(other.running);
    apply_all(&mut other, &events[..7]);
    assert_eq!(other.messages[1].blocks, live.messages[1].blocks, "le rejeu reconstruit les blocs");
    apply_all(&mut other, &events[7..]);
    apply_all(&mut live, &events[7..]);
    assert_eq!(ids(&other), ids(&live));
    assert_eq!(other.messages[1].blocks, live.messages[1].blocks);
}

#[test]
fn subagent_calls_are_nested_under_their_task() {
    let mut s = CodeState::new(Some("s".into()));
    apply_all(
        &mut s,
        &[
            json!({"type":"turn_start","seq":1,"turnId":"T","userMessage":{"id":"u","content":"x","role":"user"},"assistantMessageId":"a"}),
            json!({"type":"tool_start","seq":2,"messageId":"a","block":{"type":"tool","id":"task1","name":"Task","label":"Sous-agent","input":{"description":"Explorer"},"status":"running"}}),
            json!({"type":"tool_start","seq":3,"messageId":"a","block":{"type":"tool","id":"g1","name":"Grep","input":{"pattern":"x"},"status":"running","parentId":"task1"}}),
            json!({"type":"tool_start","seq":4,"messageId":"a","block":{"type":"tool","id":"b1","name":"Bash","input":{"command":"ls"},"status":"running","parentId":"task1"}}),
            json!({"type":"tool_progress","seq":5,"id":"b1","output":"a.txt\n"}),
            json!({"type":"tool_progress","seq":6,"id":"b1","output":"b.txt\n"}),
            json!({"type":"tool_end","seq":7,"messageId":"a","id":"g1","status":"success","output":"Found 1 file"}),
            // Mise à jour du Task : ses enfants restent.
            json!({"type":"tool_start","seq":8,"messageId":"a","block":{"type":"tool","id":"task1","name":"Task","status":"running","display":{"toolCalls":2}}}),
        ],
    );
    let a = &s.messages[1];
    assert_eq!(a.blocks.len(), 1, "les appels du sous-agent ne sont pas au premier niveau");
    let task = tool(a, 0);
    assert_eq!(task.children.len(), 2);
    assert_eq!(task.children[0].status, ToolStatus::Success);
    assert_eq!(task.children[1].live_output.as_deref(), Some("a.txt\nb.txt\n"));
    assert_eq!(task.display, Some(json!({"toolCalls":2})));
    assert_eq!(task.input, json!({"description":"Explorer"}));
    // Interruption : appels ouverts clos (enfants compris), sortie en direct retirée.
    s.apply_event(&ev(json!({"type":"turn_end","seq":9,"status":"interrupted"})));
    let task = tool(&s.messages[1], 0);
    assert_eq!(task.status, ToolStatus::Cancelled);
    assert_eq!(task.children[1].status, ToolStatus::Cancelled);
    assert_eq!(task.children[1].live_output, None);
    assert_eq!(task.children[0].status, ToolStatus::Success);
}

#[test]
fn parent_not_found_falls_back_to_top_level() {
    let mut s = CodeState::new(None);
    apply_all(
        &mut s,
        &[
            json!({"type":"message_start","message":{"id":"a","role":"assistant","kind":"turn","blocks":[],"createdAt":5}}),
            json!({"type":"tool_start","messageId":"a","block":{"id":"c","name":"Read","status":"running","parentId":"absent"}}),
        ],
    );
    let t = tool(&s.messages[0], 0);
    assert_eq!(t.parent_id.as_deref(), Some("absent"));
    assert_eq!(s.turn_assistant_id.as_deref(), Some("a"));
    assert_eq!(s.epoch, 1);
}

#[test]
fn tool_end_without_start_creates_the_block() {
    let mut s = CodeState::new(None);
    s.apply_event(&ev(json!({"type":"tool_end","messageId":"a9","id":"x","status":"error","error":"boum","receivedAt":77})));
    assert_eq!(ids(&s), ["assistant:a9"]);
    assert_eq!(s.messages[0].created_at, Some(77));
    let t = tool(&s.messages[0], 0);
    assert_eq!((t.name.as_str(), t.label.as_str(), &t.status), ("Tool", "Outil", &ToolStatus::Error));
    assert_eq!(t.input, json!({}));
    assert_eq!(t.error.as_deref(), Some("boum"));
    // Sans messageId : rien à faire.
    let before = s.clone();
    s.apply_event(&ev(json!({"type":"tool_end","id":"y"})));
    assert_eq!(s, before);
    // Statut absent : succès ; sortie trop longue tronquée.
    s.apply_event(&ev(json!({"type":"tool_end","messageId":"a9","id":"x","output":"a".repeat(UI_OUTPUT_MAX + 10)})));
    let t = tool(&s.messages[0], 0);
    assert_eq!(t.status, ToolStatus::Success);
    assert!(t.output.as_deref().unwrap().contains("[… 10 caractères masqués …]"));
}

#[test]
fn tokens_open_text_blocks_and_fallback_to_last_assistant() {
    let mut s = CodeState::new(None);
    apply_all(
        &mut s,
        &[
            json!({"type":"token","messageId":"a","text":"Bon"}),
            json!({"type":"token","text":"jour"}),
            json!({"type":"tool_start","block":{"id":"t","name":"Read","status":"running"}}),
            json!({"type":"token","messageId":"a","text":"Suite"}),
            json!({"type":"token","messageId":"a","text":""}),
        ],
    );
    let a = &s.messages[0];
    assert_eq!(a.role, Role::Assistant);
    assert_eq!(a.blocks.len(), 3);
    assert_eq!(a.blocks[0], Block::Text("Bonjour".into()));
    assert_eq!(a.blocks[2], Block::Text("Suite".into()));
    // Aucun message assistant connu : jeton ignoré.
    let mut empty = CodeState::new(None);
    empty.apply_event(&ev(json!({"type":"token","text":"x"})));
    assert!(empty.messages.is_empty());
}

/// Commande « ! » : les blocs d'outil vivent dans le message utilisateur.
#[test]
fn bash_command_blocks_live_in_the_user_message() {
    let block = json!({"type":"tool","id":"bash_1","name":"Bash","label":"Commande","input":{"command":"ls"},"status":"running","preview":{"type":"command","shell":"bash","command":"ls"},"startedAt":10});
    let mut s = CodeState::new(Some("s".into()));
    apply_all(
        &mut s,
        &[
            json!({"type":"turn_start","seq":1,"turnId":"T","userMessage":{"attachments":[],"id":"u","kind":"bash","content":"<bash-input>ls</bash-input>","display":"!ls","blocks":[block],"createdAt":10,"role":"user"},"assistantMessageId":null}),
            json!({"type":"tool_start","seq":2,"messageId":"u","block":block}),
            json!({"type":"tool_progress","seq":3,"id":"bash_1","output":"a.txt\n"}),
            json!({"type":"cwd","seq":4,"cwd":"C:\\proj\\src"}),
            json!({"type":"tool_end","seq":5,"messageId":"u","id":"bash_1","status":"success","output":"a.txt","display":{"command":"ls","exitCode":0},"finishedAt":20}),
            json!({"type":"turn_end","seq":6,"status":"completed"}),
        ],
    );
    assert_eq!(ids(&s), ["user:u"]);
    let u = &s.messages[0];
    assert_eq!(u.kind, MessageKind::Bash);
    assert_eq!(u.blocks.len(), 1);
    let t = tool(u, 0);
    assert_eq!(t.status, ToolStatus::Success);
    assert_eq!(t.live_output, None);
    assert_eq!(s.session.as_ref().unwrap().cwd, "C:\\proj\\src");
    assert_eq!(s.turn_assistant_id, None);
}

#[test]
fn turn_errors_go_on_the_turn_reply_or_in_a_kept_notice() {
    let mut s = CodeState::new(None);
    apply_all(
        &mut s,
        &[
            json!({"type":"turn_start","seq":1,"turnId":"T1","userMessage":{"id":"u1","role":"user","content":"a"},"assistantMessageId":"a1"}),
            json!({"type":"tool_start","seq":2,"messageId":"a1","block":{"id":"t","name":"Bash","status":"waiting"}}),
            json!({"type":"permission_request","seq":3,"requestId":"R","tool":"Bash"}),
            json!({"type":"turn_end","seq":4,"status":"error","error":"Modèle injoignable"}),
        ],
    );
    assert_eq!(s.messages[1].error.as_deref(), Some("Modèle injoignable"));
    assert_eq!(tool(&s.messages[1], 0).status, ToolStatus::Cancelled);
    assert!(s.pending.is_none());
    // Un nouveau tour rouvre le message : l'erreur sera ré-émise par le rejeu.
    s.apply_event(&ev(json!({"type":"turn_start","seq":5,"turnId":"T1","userMessage":{"id":"u1","role":"user","content":"a"},"assistantMessageId":"a1"})));
    assert_eq!(s.messages[1].error, None);
    assert!(s.messages[1].blocks.is_empty());

    // Tour sans message assistant (/compact) : encart d'erreur gardé.
    let mut c = CodeState::new(None);
    apply_all(
        &mut c,
        &[
            json!({"type":"turn_start","seq":10,"turnId":"T2","userMessage":{"id":"u2","role":"user","kind":"command","content":"/compact"},"assistantMessageId":null}),
            json!({"type":"turn_end","seq":11,"status":"error","error":"Résumé vide"}),
        ],
    );
    let n = c.messages.last().unwrap();
    assert_eq!(n.id, "turn-error-T2");
    assert!(n.keep && n.transient && n.is_notice());
    assert_eq!(n.level, NoticeLevel::Error);
    assert_eq!(n.content, "Le tour a échoué : Résumé vide");
    assert_eq!(n.anchor.as_deref(), Some("u2"));
    assert_eq!(c.notices.len(), 1);
}

#[test]
fn notices_are_deduplicated_by_seq_and_by_turn() {
    let mut s = CodeState::new(None);
    let notice = json!({"type":"notice","seq":7,"level":"warn","text":"Attention","markdown":false});
    s.apply_event(&ev(notice.clone()));
    s.apply_event(&ev(notice));
    assert_eq!(s.messages.len(), 1);
    assert_eq!(s.messages[0].id, "notice-7");
    assert_eq!(s.messages[0].level, NoticeLevel::Warn);
    assert_eq!(s.notices.len(), 1, "doublon ignoré, même dans la liste des encarts");

    // Encart déjà persisté dans le tour en cours (rejeu après chargement REST).
    let mut r = CodeState::new(Some("s".into()));
    r.apply_snapshot(
        &snapshot(json!({"session": session_json("s"), "busy": true, "messages": [
            {"id":"u","role":"user","kind":"prompt","content":"x"},
            {"id":"n1","role":"system","kind":"notice","content":"Limite atteinte"}
        ]})),
        SnapshotOptions::default(),
    );
    r.apply_event(&ev(json!({"type":"notice","seq":20,"level":"warn","text":"Limite atteinte"})));
    assert_eq!(r.messages.len(), 2);
    assert_eq!(r.notices.len(), 1);
    // Encart local sans seq : identifiant local.
    r.apply_event(&ev(json!({"type":"notice","localId":"notice-abc","text":"Autre"})));
    assert_eq!(r.messages.last().unwrap().id, "notice-abc");
    assert_eq!(r.messages.last().unwrap().anchor.as_deref(), Some("n1"));
    // Texte vide : ignoré.
    r.apply_event(&ev(json!({"type":"notice","seq":30,"text":""})));
    assert_eq!(r.messages.len(), 3);
}

#[test]
fn auto_resolved_request_leaves_a_notice_once() {
    let mut s = CodeState::new(None);
    s.session = Some(SessionInfo { id: "s".into(), mode: PermissionMode::Plan, ..Default::default() });
    apply_all(
        &mut s,
        &[
            json!({"type":"permission_request","seq":1,"requestId":"R","tool":"Write"}),
            json!({"type":"mode","seq":2,"mode":"bypassPermissions"}),
            json!({"type":"request_resolved","seq":3,"requestId":"R","response":{"decision":"allow","auto":true,"mode":"bypassPermissions"}}),
            json!({"type":"request_resolved","seq":3,"requestId":"R","response":{"decision":"allow","auto":true,"mode":"bypassPermissions"}}),
        ],
    );
    assert!(s.pending.is_none());
    assert!(s.running, "une demande n'existe que pendant un tour");
    assert_eq!(s.messages.len(), 1);
    assert_eq!(s.messages[0].id, "auto-R");
    assert_eq!(s.messages[0].content, "Autorisé automatiquement (mode Sans permissions)");
    // Refus d'office, mode inconnu dans la réponse : mode de la session.
    s.apply_event(&ev(json!({"type":"request_resolved","requestId":"Q","response":{"decision":"deny","auto":true}})));
    assert_eq!(s.messages[1].content, "Refusé automatiquement (mode Sans permissions)");
    // Sans session connue : sans mode.
    let mut t = CodeState::new(None);
    t.apply_event(&ev(json!({"type":"request_resolved","requestId":"Z","response":{"decision":"deny","auto":true}})));
    assert_eq!(t.messages[0].content, "Refusé automatiquement");
    // Réponse ordinaire : aucune trace.
    t.apply_event(&ev(json!({"type":"request_resolved","requestId":"Y","response":{"decision":"allow"}})));
    assert_eq!(t.messages.len(), 1);
}

#[test]
fn auto_compaction_before_the_turn_is_placed_before_the_request() {
    let mut s = CodeState::new(None);
    apply_all(
        &mut s,
        &[
            json!({"type":"turn_start","seq":1,"turnId":"T","userMessage":{"id":"u","role":"user","content":"x"},"assistantMessageId":"a"}),
            json!({"type":"compact","seq":2,"message":{"id":"c","role":"system","kind":"compact","content":"Résumé","createdAt":3},"auto":true}),
        ],
    );
    assert_eq!(ids(&s), ["system:c", "user:u", "assistant:a"]);
    assert!(s.messages[0].auto);
    // Compaction manuelle (ou après une sortie du modèle) : en fin de liste.
    apply_all(
        &mut s,
        &[json!({"type":"token","messageId":"a","text":"ok"}), json!({"type":"compact","seq":3,"message":{"id":"c2","content":"R2"},"auto":true})],
    );
    assert_eq!(ids(&s).last().unwrap(), "system:c2");
    assert_eq!(s.messages.last().unwrap().kind, MessageKind::Compact);
}

#[test]
fn idle_after_a_missed_turn_end_requests_a_reload() {
    let mut s = CodeState::new(None);
    s.apply_event(&ev(json!({"type":"idle","seq":5})));
    assert_eq!(s.reload_nonce, 0, "rien à faire sans tour");
    s.apply_event(&ev(json!({"type":"turn_start","seq":6,"turnId":"T","userMessage":{"id":"u","role":"user"},"assistantMessageId":"a"})));
    s.apply_event(&ev(json!({"type":"idle","seq":9})));
    assert!(!s.running);
    assert_eq!(s.turn_id, None);
    assert_eq!(s.reload_nonce, 1);
}

#[test]
fn usage_totals_and_todos() {
    let mut s = CodeState::new(None);
    s.apply_event(&ev(json!({"type":"usage","promptTokens":100,"completionTokens":20})));
    assert_eq!(s.usage.unwrap().total_tokens, Some(120));
    assert_eq!(s.context_length, None);
    s.apply_event(&ev(json!({"type":"usage","promptTokens":0,"completionTokens":0,"contextLength":4096})));
    assert_eq!(s.usage.unwrap().total_tokens, None);
    assert_eq!(s.context_length, Some(4096));
    s.apply_event(&ev(json!({"type":"todos","todos":[{"content":"Tester","status":"in_progress","activeForm":"Test en cours"},{"content":"Livrer","status":"pending"}]})));
    assert_eq!(s.todos.len(), 2);
    assert_eq!(s.todos[0].status, TodoStatus::InProgress);
    assert_eq!(s.todos[0].active_form.as_deref(), Some("Test en cours"));
    s.apply_event(&ev(json!({"type":"todos","todos":"illisible"})));
    assert!(s.todos.is_empty());
}

#[test]
fn merge_transient_keeps_local_messages_in_place() {
    let server = |ids: &[&str]| -> Vec<Message> { ids.iter().map(|id| Message { id: (*id).into(), role: Role::User, ..Default::default() }).collect() };
    let notice = |id: &str, anchor: Option<&str>, keep: bool| Message {
        id: id.into(),
        role: Role::System,
        kind: MessageKind::Notice,
        content: format!("texte {id}"),
        transient: true,
        anchor: anchor.map(Into::into),
        keep,
        ..Default::default()
    };
    let optimistic = Message { id: "opt".into(), role: Role::User, transient: true, optimistic: true, ..Default::default() };
    let prev = vec![
        Message { id: "m1".into(), ..Default::default() },
        notice("n1", Some("m1"), false),
        Message { id: "m2".into(), ..Default::default() },
        notice("n2", Some("m2"), false),
        notice("n3", Some("gone"), true),
        notice("n4", Some("gone"), false),
        notice("n0", None, false),
        optimistic,
    ];
    let out = merge_transient(server(&["m1", "m2", "m3"]), &prev, false);
    let got: Vec<&str> = out.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(got, ["n0", "m1", "n1", "m2", "n2", "m3", "n3", "opt"]);
    // Après un retour en arrière : les orphelins disparaissent, même gardés.
    let out = merge_transient(server(&["m1"]), &prev, true);
    let got: Vec<&str> = out.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(got, ["n0", "m1", "n1", "opt"]);
    // Encart désormais persisté (même texte) : pas de doublon.
    let mut persisted = server(&["m1"]);
    persisted.push(Message { id: "srv".into(), role: Role::System, kind: MessageKind::Notice, content: "texte n1".into(), ..Default::default() });
    let out = merge_transient(persisted, &prev[..2], false);
    assert_eq!(out.len(), 2);
}

#[test]
fn context_need_follows_each_reading() {
    let mut s = CodeState::new(Some("s1".into()));
    let mut read = |need: serde_json::Value| {
        s.apply_snapshot(&snapshot(json!({"session": session_json("s1"), "messages": [], "busy": false, "contextNeed": need})), SnapshotOptions::default());
        s.context_need.clone()
    };
    let need = json!({"fixed": 27458, "minimum": 32768, "comfortable": 53248, "advice": "rechargez-le"});
    assert_eq!(read(need), Some(ContextNeed { fixed: 27458, minimum: 32768, comfortable: 53248, advice: "rechargez-le".into() }));
    assert_eq!(read(json!(null)), None, "Claude Code, fenêtre supposée");
    assert_eq!(read(json!({"fixed": 1})), None, "forme inconnue");
}

#[test]
fn stale_or_soft_snapshots_do_not_overwrite_live_events() {
    let mut s = CodeState::new(Some("s1".into()));
    s.apply_snapshot(&snapshot(json!({"session": session_json("s1"), "messages": [], "busy": false, "contextLength": 8192})), SnapshotOptions::default());
    let epoch = s.epoch;
    apply_all(&mut s, &permission_turn()[..4]);
    // Relecture lancée avant le tour : seules les métadonnées passent, titre vivant gardé.
    let mut stale = session_json("s1");
    stale["title"] = json!("Ancien titre");
    stale["pinned"] = json!(true);
    s.apply_snapshot(&snapshot(json!({"session": stale, "messages": [], "busy": false, "contextLength": 16384})), SnapshotOptions { epoch: Some(epoch), soft: true, drop_orphans: false });
    assert_eq!(s.messages.len(), 2);
    assert_eq!(s.session.as_ref().unwrap().title, "Crée hello.txt");
    assert!(s.session.as_ref().unwrap().pinned);
    assert_eq!(s.context_length, Some(16384));
    // Relecture souple pendant le tour : messages locaux gardés, demande reprise.
    s.apply_snapshot(
        &snapshot(json!({"session": session_json("s1"), "messages": [{"id":"u1","role":"user"}], "busy": true,
            "pending": {"kind":"permission","requestId":"R9","tool":"Bash"}})),
        SnapshotOptions { epoch: Some(s.epoch), soft: true, drop_orphans: false },
    );
    assert_eq!(s.messages.len(), 2);
    assert_eq!(s.pending.as_ref().unwrap().request_id, "R9");
    // Autre session : ignoré.
    let before = s.clone();
    s.apply_snapshot(&snapshot(json!({"session": session_json("autre"), "messages": []})), SnapshotOptions::default());
    assert_eq!(s, before);
}

#[test]
fn failed_turn_never_saved_restores_the_draft() {
    let mut s = CodeState::new(Some("s1".into()));
    s.apply_snapshot(&snapshot(json!({"session": session_json("s1"), "messages": [], "busy": false})), SnapshotOptions::default());
    s.reduce(Action::LocalUser(Box::new(Message {
        id: "u1".into(),
        role: Role::User,
        kind: MessageKind::Prompt,
        content: "Ma demande".into(),
        attachments: vec![Attachment { name: Some("photo.png".into()), mime: Some("image".into()), data_url: "data:image/png;base64,AA".into(), path: Some("C:\\Images\\photo.png".into()) }],
        ..Default::default()
    })));
    apply_all(
        &mut s,
        &[
            json!({"type":"turn_start","seq":1,"turnId":"T","userMessage":{"id":"u1","role":"user","content":"Ma demande","attachments":[{"type":"image","dataUrl":"data:image/png;base64,AA","name":"photo.png","path":"C:\\Images\\photo.png"}]},"assistantMessageId":"a1"}),
            json!({"type":"turn_end","seq":2,"status":"error","error":"Fournisseur introuvable"}),
        ],
    );
    assert_eq!(s.messages[1].error.as_deref(), Some("Fournisseur introuvable"));
    // Relecture : le serveur n'a rien enregistré.
    s.apply_snapshot(&snapshot(json!({"session": session_json("s1"), "messages": [], "busy": false})), SnapshotOptions { epoch: Some(s.epoch), soft: true, drop_orphans: false });
    assert_eq!(ids(&s), ["system:turn-error-T"]);
    assert!(s.messages[0].keep);
    let r = s.restore_draft.as_ref().expect("saisie restaurée");
    assert_eq!((r.id, r.key.as_deref(), r.text.as_str()), (1, Some("u1"), "Ma demande"));
    // L'image revient avec son fichier : renvoyée, elle garde son chemin.
    assert_eq!(r.images.iter().map(|a| (a.data_url.as_str(), a.path.as_deref())).collect::<Vec<_>>(), [("data:image/png;base64,AA", Some("C:\\Images\\photo.png"))]);
    assert!(s.last_turn.as_ref().unwrap().noted);
    // Une seconde relecture ne recommence pas.
    s.apply_snapshot(&snapshot(json!({"session": session_json("s1"), "messages": [], "busy": false})), SnapshotOptions::default());
    assert_eq!(s.restore_draft.as_ref().unwrap().id, 1);
    assert_eq!(s.messages.len(), 1);
}

#[test]
fn local_actions() {
    let mut s = CodeState::new(Some("s".into()));
    let user = Message { id: "u".into(), role: Role::User, content: "x".into(), ..Default::default() };
    s.reduce(Action::LocalUser(Box::new(user.clone())));
    s.reduce(Action::LocalUser(Box::new(user)));
    assert_eq!(s.messages.len(), 1);
    assert!(s.messages[0].optimistic && s.messages[0].transient);
    // turn_start remplace le message optimiste (plus transitoire).
    s.apply_event(&ev(json!({"type":"turn_start","turnId":"T","userMessage":{"id":"u","role":"user","content":"x"},"assistantMessageId":"a"})));
    assert!(!s.messages[0].optimistic && !s.messages[0].transient);
    // 202 après turn_start : ignoré.
    s.apply_event(&ev(json!({"type":"turn_end","status":"completed"})));
    s.reduce(Action::LocalTurn("T".into()));
    assert!(!s.running);
    s.reduce(Action::LocalTurn("T2".into()));
    assert!(s.running);
    assert_eq!(s.turn_id.as_deref(), Some("T2"));
    s.reduce(Action::LocalRemove("u".into()));
    assert_eq!(ids(&s), ["assistant:a"]);
    s.reduce(Action::LocalNotice { id: "l1".into(), level: NoticeLevel::Info, text: "Bonjour".into(), markdown: true, at: Some(3), keep: false });
    assert!(s.messages[1].markdown && s.messages[1].anchor.as_deref() == Some("a"));
    s.reduce(Action::LocalSession(SessionPatch { mode: Some(PermissionMode::Plan), ..Default::default() }));
    assert_eq!(s.session.as_ref().unwrap().mode, PermissionMode::Plan);
    s.reduce(Action::Reload);
    assert_eq!(s.reload_nonce, 2);
    // Événements d'une autre session : ignorés.
    s.reduce(Action::Events(vec![ev(json!({"type":"title","sessionId":"autre","title":"X"}))]));
    assert_eq!(s.session.as_ref().unwrap().title, "");
    // Reset : même session = gardé ; autre = cache ou état vide.
    let keep = s.clone();
    s.reduce(Action::Reset { session_id: Some("s".into()), cached: None });
    assert_eq!(s, keep);
    s.reduce(Action::Reset { session_id: Some("t".into()), cached: Some(Box::new(keep.clone())) });
    assert_eq!(s, CodeState::new(Some("t".into())), "cache d'une autre session ignoré");
    s.reduce(Action::Reset { session_id: Some("s".into()), cached: Some(Box::new(keep.clone())) });
    assert_eq!(s, keep);
}

#[test]
fn local_resolve_and_rebuild() {
    let events: Vec<CodeEvent> = permission_turn()[..6].iter().cloned().map(ev).collect();
    let mut s = rebuild_state(&events, CodeState::new(Some("s1".into())));
    assert!(s.pending.is_some());
    s.reduce(Action::LocalResolve("autre".into()));
    assert!(s.pending.is_some());
    s.reduce(Action::LocalResolve("R1".into()));
    assert!(s.pending.is_none());
}

#[test]
fn clip_output_keeps_head_and_tail() {
    let text: String = (0..30000).map(|i| char::from(b'a' + (i % 26) as u8)).collect();
    let out = clip_output(&text, 100);
    assert!(out.starts_with(&text[..70]));
    assert!(out.ends_with(&text[text.len() - 30..]));
    assert!(out.contains("[… 29900 caractères masqués …]"));
    assert_eq!(clip_output("court", 100), "court");
    let live = clip_live("é".repeat(LIVE_OUTPUT_MAX + 5));
    assert!(live.starts_with('…'));
    assert_eq!(live.chars().count(), LIVE_OUTPUT_MAX + 1);
}

// --- Espace de travail : tâches en arrière-plan, worktree, tâches planifiées, notifications

fn task_json(id: &str, kind: &str, status: &str) -> Value {
    json!({"id": id, "kind": kind, "name": null, "description": format!("tâche {id}"), "command": "npm run dev", "status": status,
           "exitCode": null, "startedAt": 1000, "finishedAt": null, "outputFile": format!("C:/data/task-{id}.log"), "activity": "", "steps": 0})
}

fn workspace_snapshot(seq: u64, state: Value) -> SessionSnapshot {
    let mut s = session_json("s1");
    s["state"] = state;
    snapshot(json!({"session": s, "messages": [], "busy": false, "pending": null, "seq": seq,
                    "shells": [{"id": "shell_1", "command": "npm run dev", "shell": "bash", "status": "running"}],
                    "tasks": [task_json("agent_1", "agent", "completed"), task_json("shell_1", "shell", "running")]}))
}

#[test]
fn snapshot_reads_tasks_worktree_and_crons() {
    let mut s = CodeState::new(Some("s1".into()));
    let state = json!({"worktree": {"path": "C:/proj/.hector/worktrees/essai", "branch": "hector/essai", "base": "main"},
                       "crons": [{"id": "c1", "cron": "*/5 * * * *", "schedule": "toutes les 5 minutes", "prompt": "Vérifie la CI", "recurring": true, "nextRun": 9000}],
                       "taskSeq": {"shell": 1}});
    s.apply_snapshot(&workspace_snapshot(200, state), SnapshotOptions::default());
    assert_eq!(s.tasks.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(), ["agent_1", "shell_1"]);
    assert_eq!(s.worktree.as_ref().map(|w| w.name()), Some("hector/essai"));
    assert_eq!(s.crons.len(), 1);
    assert_eq!(s.crons[0].schedule, "toutes les 5 minutes");
    assert_eq!(s.snapshot_seq, Some(200));
    assert!(s.shells[0].is_running());
    // Relecture sans `state` (serveur plus ancien) : worktree et tâches planifiées gardés.
    let mut bare = session_json("s1");
    bare.as_object_mut().unwrap().remove("state");
    s.apply_snapshot(&snapshot(json!({"session": bare, "messages": [], "busy": false, "seq": 150})), SnapshotOptions::default());
    assert!(s.worktree.is_some() && s.crons.len() == 1 && s.tasks.len() == 2, "champs absents : rien n'est effacé");
    assert_eq!(s.snapshot_seq, Some(200), "le plus grand seq est gardé");
    // État vide : plus de worktree ni de tâche planifiée.
    s.apply_snapshot(&workspace_snapshot(210, json!({})), SnapshotOptions::default());
    assert!(s.worktree.is_none() && s.crons.is_empty());
}

#[test]
fn tasks_events_replace_the_list_and_drive_shells() {
    let mut s = CodeState::new(Some("s1".into()));
    s.apply_snapshot(&workspace_snapshot(200, json!({})), SnapshotOptions::default());
    // Rejeu d'un événement antérieur à l'état REST : ignoré.
    apply_all(&mut s, &[json!({"type": "tasks", "seq": 150, "sessionId": "s1", "tasks": []})]);
    assert_eq!(s.tasks.len(), 2, "événement rejoué ignoré");
    // Arrêt de la commande : la liste et le shell suivent (le bouton « Arrêter » disparaît).
    let mut killed = task_json("shell_1", "shell", "killed");
    killed["finishedAt"] = json!(5000);
    apply_all(&mut s, &[json!({"type": "tasks", "seq": 201, "sessionId": "s1", "tasks": [task_json("monitor_1", "monitor", "running"), killed, task_json("agent_1", "agent", "completed")]})]);
    assert_eq!(s.tasks[0].kind, TaskKind::Monitor);
    assert_eq!(s.tasks[1].status, TaskStatus::Killed);
    assert!(!s.shells[0].is_running());
    assert_eq!(s.shells[0].finished_at, Some(5000));
    assert_eq!(s.shells.len(), 1, "les tâches qui ne sont pas des commandes n'ajoutent pas de shell");
    // Nouvelle commande en arrière-plan : connue de la transcription tout de suite.
    apply_all(&mut s, &[json!({"type": "tasks", "seq": 202, "sessionId": "s1", "tasks": [task_json("shell_2", "shell", "running")]})]);
    assert!(s.shells.iter().any(|x| x.id == "shell_2" && x.is_running()));
    assert_eq!(s.tasks.len(), 1);
    // Champ illisible : liste gardée.
    apply_all(&mut s, &[json!({"type": "tasks", "seq": 203, "sessionId": "s1", "tasks": "?"})]);
    assert_eq!(s.tasks.len(), 1);
}

#[test]
fn worktree_and_crons_events() {
    let mut s = CodeState::new(Some("s1".into()));
    apply_all(
        &mut s,
        &[
            json!({"type": "worktree", "seq": 1, "sessionId": "s1", "worktree": {"path": "C:/w/essai", "branch": "hector/essai", "originalCwd": "C:/proj"}}),
            json!({"type": "crons", "seq": 2, "sessionId": "s1", "jobs": [{"id": "c1", "schedule": "chaque jour à 9 h", "prompt": "Résume", "recurring": true}]}),
        ],
    );
    assert_eq!(s.worktree.as_ref().and_then(|w| w.original_cwd.as_deref()), Some("C:/proj"));
    assert_eq!(s.crons[0].prompt, "Résume");
    apply_all(&mut s, &[json!({"type": "worktree", "seq": 3, "sessionId": "s1", "worktree": null}), json!({"type": "crons", "seq": 4, "sessionId": "s1", "jobs": []})]);
    assert!(s.worktree.is_none(), "sortie du worktree");
    assert!(s.crons.is_empty());
}

#[test]
fn push_notifications_are_counted_once() {
    let mut s = CodeState::new(Some("s1".into()));
    s.apply_snapshot(&workspace_snapshot(200, json!({})), SnapshotOptions::default());
    let push = |seq: u64, title: &str| json!({"type": "push", "seq": seq, "sessionId": "s1", "title": title, "message": "Le build est terminé."});
    apply_all(&mut s, &[push(190, "Ancienne"), push(201, "Build"), push(201, "Build"), json!({"type": "push", "seq": 202, "sessionId": "s1", "title": " ", "message": ""})]);
    assert_eq!(s.push_total, 1, "rejouée, en double ou vide : ignorée");
    assert_eq!(s.pushes[0].id, "push-201");
    assert_eq!(s.pushes[0].text(), "Build — Le build est terminé.");
    for i in 0..30 {
        apply_all(&mut s, &[push(300 + i, "Suite")]);
    }
    assert_eq!(s.push_total, 31);
    assert_eq!(s.pushes.len(), PUSHES_MAX, "les plus anciennes sont oubliées");
    // Sans seq (événement local) : identifiant local.
    let mut local = ev(json!({"type": "push", "title": "Local", "message": "x"}));
    local.local_id = Some("push-l".into());
    s.apply_event(&local);
    assert_eq!(s.pushes.last().map(|p| p.id.as_str()), Some("push-l"));
}

#[test]
fn snapshot_prefers_the_cron_list_of_the_response() {
    let mut s = CodeState::new(Some("s1".into()));
    let mut session = session_json("s1");
    // Forme stockée (sans fréquence en clair ni prochaine exécution) dans l'état…
    session["state"] = json!({"crons": [{"id": "c1", "cron": "0 9 * * 1-5", "prompt": "Point du matin", "recurring": true, "createdAt": 1}]});
    // … et forme CronList calculée par le serveur au premier niveau : elle l'emporte.
    let snap = snapshot(json!({"session": session, "messages": [], "busy": false, "seq": 10,
        "crons": [{"id": "c1", "cron": "0 9 * * 1-5", "schedule": "du lundi au vendredi à 9 h", "prompt": "Point du matin", "recurring": true, "nextRun": 5000, "createdAt": 1, "expiresAt": 9000, "lastFiredAt": null, "loop": false}]}));
    s.apply_snapshot(&snap, SnapshotOptions::default());
    assert_eq!(s.crons[0].schedule, "du lundi au vendredi à 9 h");
    assert_eq!((s.crons[0].next_run, s.crons[0].expires_at), (Some(5000), Some(9000)));
    // Serveur plus ancien (pas de champ `crons`) : l'état de la session sert encore.
    let mut old = session_json("s1");
    old["state"] = json!({"crons": [{"id": "c2", "cron": "0 8 * * *", "prompt": "x", "recurring": true, "createdAt": 1}]});
    s.apply_snapshot(&snapshot(json!({"session": old, "messages": [], "busy": false, "seq": 11})), SnapshotOptions::default());
    assert_eq!((s.crons[0].id.as_str(), s.crons[0].schedule.as_str()), ("c2", ""));
}

#[test]
fn tool_progress_can_carry_a_provisional_display() {
    let mut s = CodeState::new(Some("s".into()));
    apply_all(
        &mut s,
        &[
            json!({"type":"turn_start","seq":1,"turnId":"T","userMessage":{"id":"u","content":"x","role":"user"},"assistantMessageId":"a"}),
            json!({"type":"tool_start","seq":2,"messageId":"a","block":{"type":"tool","id":"m1","name":"McpConfig","input":{"action":"add","scope":"connector","name":"Wiki"},"status":"running"}}),
            json!({"type":"tool_progress","seq":3,"id":"m1","output":"Sign-in page opened\n","display":{"signin":{"name":"Wiki","url":"https://auth.example.com/authorize","open":true}}}),
            // Affichage seul (sans sortie) : appliqué aussi ; un affichage non objet est ignoré.
            json!({"type":"tool_progress","seq":4,"id":"m1","display":"x"}),
        ],
    );
    let b = tool(&s.messages[1], 0);
    assert_eq!(b.display, Some(json!({"signin":{"name":"Wiki","url":"https://auth.example.com/authorize","open":true}})));
    assert_eq!(b.live_output.as_deref(), Some("Sign-in page opened\n"));
    // Fin de l'appel : l'affichage final remplace le provisoire.
    s.apply_event(&ev(json!({"type":"tool_end","seq":5,"messageId":"a","id":"m1","status":"success","output":"Added","display":{"action":"add","status":"connected"}})));
    assert_eq!(tool(&s.messages[1], 0).display, Some(json!({"action":"add","status":"connected"})));
}
