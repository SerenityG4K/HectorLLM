//! Tests des fonctions de mise en forme (mêmes cas que l'ancien client).

use serde_json::json;

use super::*;
use crate::types::{Block, Message, MessageKind, Role, ToolBlock, ToolStatus};

#[test]
fn reasoning_is_split_from_the_answer() {
    let r = split_reasoning("<think>Je réfléchis.</think>Réponse", false);
    assert_eq!((r.reasoning.as_str(), r.answer.as_str(), r.thinking), ("Je réfléchis.", "Réponse", false));
    // Balise ouvrante non fermée : le modèle réfléchit encore.
    let r = split_reasoning("Début <thinking>en cours", false);
    assert_eq!((r.reasoning.as_str(), r.answer.as_str(), r.thinking), ("en cours", "Début ", true));
    // Balise fermante orpheline en tête (Qwen3) : ce qui précède est du raisonnement.
    let r = split_reasoning("raisonnement</think>\n\nRéponse finale", false);
    assert_eq!((r.reasoning.as_str(), r.answer.as_str()), ("raisonnement", "Réponse finale"));
    // Balise citée dans du code : rien n'est ouvert.
    let r = split_reasoning("Utilisez `<think>` pour réfléchir.", false);
    assert_eq!(r.answer, "Utilisez `<think>` pour réfléchir.");
    assert!(r.reasoning.is_empty());
    let r = split_reasoning("```\n<think>\n```\nfin", false);
    assert!(r.reasoning.is_empty() && !r.thinking);
    // Flux : balise coupée en fin de texte masquée.
    assert_eq!(split_reasoning("Bonjour <thi", true).answer, "Bonjour ");
    let r = split_reasoning("<think>abc</thin", true);
    assert_eq!((r.reasoning.as_str(), r.thinking), ("abc", true));
    // Plusieurs parties.
    let r = split_reasoning("<think>a</think>x<THINK>b</THINK>y", false);
    assert_eq!((r.reasoning.as_str(), r.answer.as_str()), ("a\n\nb", "xy"));
}

#[test]
fn text_helpers() {
    assert_eq!(fmt_int(12345), "12\u{202F}345");
    assert_eq!(format_bytes(850.0), "850 o");
    assert_eq!(format_bytes(12.4 * 1024.0), "12 Ko");
    assert_eq!(format_bytes(3.45 * 1024.0 * 1024.0), "3,5 Mo");
    assert_eq!(format_bytes(-1.0), "");
    assert_eq!(as_text(&json!(["a", null, 2, {"x":1}])), "a, 2, {\"x\":1}");
    assert_eq!(as_text(&json!(3.0)), "3");
    assert_eq!(plural(0, "ligne", "lignes"), "0 ligne");
    assert_eq!(plural(1, "ligne", "lignes"), "1 ligne");
    assert_eq!(plural(2, "ligne", "lignes"), "2 lignes");
    assert_eq!(truncate("abcdef", 4), "abc…");
    assert_eq!(truncate("ab  cdef", 4), "ab…");
    assert_eq!(truncate("abc", 4), "abc");
    assert_eq!(split_lines("a\r\nb\rc\n"), ["a", "b", "c"]);
    assert!(split_lines("").is_empty());
    assert_eq!(split_lines("\n"), [""]);
    assert_eq!(first_line("\n  \nsuite\nx"), "suite");
    let lines: Vec<String> = (1..=5).map(|i| format!("l{i}")).collect();
    let l = limit_lines(&lines, Some(2), None, true);
    assert_eq!((l.text.as_str(), l.hidden_lines), ("l4\nl5", 3));
    let l = limit_lines(&lines, None, Some(4), false);
    assert_eq!((l.text.as_str(), l.hidden_chars), ("l1\nl", 10));
    assert_eq!(strip_error_tags("  <error>boum</error> "), "boum");
    assert_eq!(strip_error_tags("<tool_use_error> x </tool_use_error>"), "x");
    assert_eq!(strip_error_tags("<error>a</tool_use_error>"), "<error>a</tool_use_error>");
}

#[test]
fn durations() {
    assert_eq!(format_duration(850.0), "850 ms");
    assert_eq!(format_duration(3250.0), "3,3 s");
    assert_eq!(format_duration(12_900.0), "12 s");
    assert_eq!(format_duration(65_000.0), "1 min 05 s");
    assert_eq!(format_duration(3_720_000.0), "1 h 02 min");
    assert_eq!(format_duration(f64::NAN), "");
    assert_eq!(format_elapsed(7.9), "7 s");
    assert_eq!(format_elapsed(65.0), "1 min 05 s");
    assert_eq!(format_elapsed(-3.0), "0 s");
}

#[test]
fn paths() {
    assert!(is_win_path("C:\\x") && is_win_path("\\\\srv\\p") && !is_win_path("/home"));
    assert!(is_absolute_path("/home") && is_absolute_path("//srv/x") && !is_absolute_path("src/a.js"));
    assert_eq!(rel_path("C:\\Proj\\src\\a.js", "c:\\proj\\"), "src/a.js");
    assert_eq!(rel_path("C:\\proj", "C:\\proj"), ".");
    assert_eq!(rel_path("D:\\autre\\a.js", "C:\\proj"), "D:\\autre\\a.js");
    assert_eq!(rel_path("/home/u/p/x.rs", "/home/u/p"), "x.rs");
    assert_eq!(rel_path("/home/u/P/x.rs", "/home/u/p"), "/home/u/P/x.rs", "POSIX : sensible à la casse");
    assert_eq!(rel_path("src/a.js", "/root"), "src/a.js");
    assert_eq!(resolve_path("src/../lib/a.js", "C:\\proj"), "C:\\proj\\lib\\a.js");
    assert_eq!(resolve_path("/c/Users/x/a.txt", "C:\\proj"), "C:\\Users\\x\\a.txt");
    assert_eq!(resolve_path("/mnt/d/y", "C:\\proj"), "D:\\y");
    assert_eq!(resolve_path("\"./a b.md\"", "/home/u"), "/home/u/a b.md");
    assert_eq!(resolve_path("file:///C:/x/y.txt", ""), "C:\\x\\y.txt");
    assert_eq!(resolve_path("~/x", "/home"), "");
    assert_eq!(resolve_path("a.js", ""), "a.js");
    assert_eq!(resolve_path("../../x", "/a"), "/x");
}

#[test]
fn path_references_in_text() {
    let r = |s: &str| parse_path_ref(s).map(|p| (p.path, p.line));
    assert_eq!(r("src/app.js:12"), Some(("src/app.js".into(), Some(12))));
    assert_eq!(r("src/app.js:12:4"), Some(("src/app.js".into(), Some(12))));
    assert_eq!(r("README.md#L5-L9"), Some(("README.md".into(), Some(5))));
    assert_eq!(r("C:\\x\\y.ts"), Some(("C:\\x\\y.ts".into(), None)));
    assert_eq!(r("docs/résumé.md"), Some(("docs/résumé.md".into(), None)));
    assert_eq!(r(".env.local"), Some((".env.local".into(), None)));
    assert_eq!(r("Makefile"), Some(("Makefile".into(), None)));
    assert_eq!(r("src/LICENSE"), Some(("src/LICENSE".into(), None)));
    for no in ["console.log", "JSON.parse", "Node.js", "process.env", "github.com/o/r.git", "https://x.org/a.js", "a b.js", "src/dossier", "", ".map"] {
        assert_eq!(r(no), None, "{no}");
    }
}

#[test]
fn path_actions_never_run_programs() {
    assert_eq!(path_action("C:\\x\\setup.exe", true, true), Some(PathAction::Reveal));
    assert_eq!(path_action("C:\\x\\script.js", true, true), Some(PathAction::Reveal), "Windows Script Host");
    assert_eq!(path_action("/home/u/script.js", true, true), Some(PathAction::Open));
    assert_eq!(path_action("C:\\x\\a.txt", true, false), Some(PathAction::Open));
    assert_eq!(path_action("C:\\x\\a.bat", true, false), None);
    assert_eq!(path_action("relatif.txt", true, true), None);
    assert!(is_runnable_path(" x.LNK "));
}

#[test]
fn urls() {
    assert_eq!(safe_url("https://Example.org/a?b=1").as_deref(), Some("https://example.org/a?b=1"));
    assert_eq!(safe_url("http://example.org").as_deref(), Some("http://example.org/"));
    assert_eq!(safe_url("http://example.org:80/x").as_deref(), Some("http://example.org/x"));
    assert_eq!(safe_url("javascript:alert(1)"), None);
    assert_eq!(safe_url("file:///C:/x"), None);
    assert_eq!(safe_url("https://user:pw@example.org/"), None);
    assert_eq!(safe_url("pas une url"), None);
    assert_eq!(domain_of("https://www.Example.org:8080/x"), "example.org");
    assert_eq!(domain_of("nimporte"), "");
}

fn tool(id: &str, parent: Option<&str>) -> Block {
    Block::Tool(ToolBlock { id: id.into(), parent_id: parent.map(Into::into), ..Default::default() })
}

#[test]
fn blocks_and_messages() {
    assert_eq!(normalize_status(&ToolStatus::Waiting, false), ToolStatus::Cancelled);
    assert_eq!(normalize_status(&ToolStatus::Running, true), ToolStatus::Running);
    assert_eq!(normalize_status(&ToolStatus::Success, false), ToolStatus::Success);

    let blocks = vec![tool("task", None), Block::Text("x".into()), tool("c1", Some("task")), tool("c2", Some("absent"))];
    let nested = nest_blocks(&blocks);
    assert_eq!(nested.len(), 3);
    let task = nested[0].as_tool().unwrap();
    assert_eq!(task.children.len(), 1);
    assert_eq!(task.children[0].id, "c1");
    assert_eq!(nest_blocks(&blocks[..2]), blocks[..2].to_vec());
    let found = find_block(&nested, &|t| t.id == "c1").unwrap();
    assert_eq!(found.id, "c1");

    let m = Message { role: Role::Assistant, blocks: vec![Block::Text("<think>x</think>Réponse".into()), tool("t", None), Block::Text(" Suite ".into())], ..Default::default() };
    assert_eq!(assistant_text(&m), "Réponse\n\nSuite");
    let m = Message { role: Role::Assistant, content: "Contenu".into(), ..Default::default() };
    assert_eq!(assistant_text(&m), "Contenu");

    let now = 1_000_000_000;
    let users = vec![
        Message { role: Role::User, created_at: Some(now - 1000), kind: MessageKind::Prompt, ..Default::default() },
        Message { role: Role::Assistant, created_at: Some(now), ..Default::default() },
    ];
    assert_eq!(last_user_time(&users, now), Some(now - 1000));
    assert_eq!(last_user_time(&users, now + 2 * 86_400_000), None);

    let b = parse_bash_message("<bash-input>ls -la</bash-input>\n<bash-stdout>a\nb</bash-stdout>");
    assert_eq!((b.command.as_str(), b.stdout.as_deref(), b.structured), ("ls -la", Some("a\nb"), true));
    let b = parse_bash_message("!  git status");
    assert_eq!((b.command.as_str(), b.structured), ("git status", false));
}

#[test]
fn tool_inputs() {
    let input = json!({"path": "", "file_path": null, "filePath": "src/a.rs", "n": 3});
    assert_eq!(input_path(&input).as_deref(), Some("src/a.rs"));
    assert_eq!(pick(&input, &["n"]), Some(&json!(3)));
    assert!(is_true(Some(&json!("true"))) && is_true(Some(&json!(true))) && !is_true(Some(&json!("false"))));
    assert_eq!(first_string_arg(&json!({"a": 1, "b": "  ", "c": "ok", "d": "x"})), "ok");
}

#[test]
fn tool_outputs() {
    let out = "début\n\nThe tool call succeeded but its output was too long (1 234 lines, 56.7 KB). The full output is saved at C:\\data\\out.txt — use Read with offset.";
    let s = saved_output(out).unwrap();
    assert_eq!(s.file, "C:\\data\\out.txt");
    assert_eq!(s.lines, Some(1234));
    assert_eq!(s.size.as_deref(), Some("56,7 Ko"));
    assert_eq!(strip_saved_output_hint(out), "début");
    assert!(saved_output("Full output saved to: relatif.txt").is_none());
    assert_eq!(saved_output("Full output saved to: /tmp/x.log. Use Read").unwrap().file, "/tmp/x.log");

    let list = parse_file_list("Found 2 files\nsrc/a.rs\n\nsrc/b.rs\n(Results are truncated. Consider a narrower pattern.)");
    assert_eq!(list.files, ["src/a.rs", "src/b.rs"]);
    assert!(list.truncated);
    let g = parse_grep_output("src/a.rs:3:let x\nsrc/a.rs:9:let y\n--\nsrc/b.rs:1:z", "content");
    assert_eq!((g.total, g.files), (3, 2));
    let g = parse_grep_output("src/a.rs:3\nsrc/b.rs:4\n", "count");
    assert_eq!((g.total, g.files), (7, 2));
    let g = parse_grep_output("No files found", "files_with_matches");
    assert_eq!(g.total, 0);
    assert_eq!(strip_root_prefix("C:\\Proj\\src\\a.rs:1:x\nautre", "c:/proj"), "src\\a.rs:1:x\nautre");
    assert_eq!(count_tree_entries("- C:\\proj\\\n  - a.rs\n  - src\\\n    - b.rs"), 3);
    assert_eq!(count_tree_entries("- a\n- b"), 2);
    assert_eq!(count_directory_entries("Dossier :\na\n\nb"), 2);
    assert_eq!(count_cat_lines("     1\tfn main() {\n     2\t}\nnote"), 2);
    let p = parse_shell_poll("<status>completed</status>\n<exit_code>2</exit_code>\n<output>boum</output>");
    assert_eq!((p.status.as_deref(), p.exit_code, p.output.as_str()), (Some("completed"), Some(2), "boum"));
    assert_eq!(parse_shell_poll("rien").exit_code, None);
    assert_eq!(normalize_terminal("\x1b[32mvert\x1b[0m\r\n10%\r50%\r100%"), "vert\n100%");
    assert_eq!(clean_shell_output("sortie\n\nShell cwd was reset to C:\\proj\n\nExit code: 1\n"), "sortie");
    assert_eq!(clean_shell_output("(no output)\n\n[Command interrupted by user]"), "");
    assert_eq!(shell_cwd_reset("x\nShell cwd was reset to C:\\a\nShell cwd was reset to C:\\b "), Some("C:\\b".into()));
}

#[test]
fn web_outputs() {
    let r = parse_search_output("Résultats :\n1. [Rust](https://rust-lang.org)\n   Langage sûr\n   et rapide\n2. [Crates](https://crates.io)\n");
    assert_eq!(r.len(), 2);
    assert_eq!((r[0].title.as_str(), r[0].url.as_str(), r[0].snippet.as_str()), ("Rust", "https://rust-lang.org", "Langage sûr et rapide"));
    assert_eq!(r[1].snippet, "");
    let f = parse_fetch_output("URL: https://x.org\nTitle: Page X\n(Showing 1 000 of 12 345 characters. The full text is saved at C:\\w\\x.md: use Read)");
    assert_eq!((f.url.as_str(), f.title.as_str(), f.file.as_str(), f.characters), ("https://x.org", "Page X", "C:\\w\\x.md", Some(12345)));
}

#[test]
fn denials_plans_answers() {
    let d = parse_denied("<error>The user doesn't want to proceed with this tool use. The user provided the following feedback: Utilise plutôt pnpm</error>");
    assert!(d.by_user);
    assert_eq!(d.feedback, "Utilise plutôt pnpm");
    let d = parse_denied("Permission to use Bash has been denied. Règle de refus : rm");
    assert!(!d.by_user);
    assert_eq!(d.reason, "Règle de refus : rm");
    assert_eq!(parse_cancelled("Cancelled because a previous tool use was rejected"), "Annulé : un appel précédent a été refusé");
    assert_eq!(parse_cancelled("Interrupted by user."), "Interrompu");
    assert_eq!(parse_plan_feedback("The user rejected the plan. Feedback: Ajoute des tests. Stay in plan mode and revise."), "Ajoute des tests");
    assert_eq!(parse_plan_feedback("Feedback: (none). Stay in plan mode"), "");
    let qs = json!([{"question": "Quel \"framework\" ?"}, "Base ?", {"question": "Rien ?"}]);
    let out = r#"User has answered your questions: "Quel 'framework' ?"="Vue, React", "Base ?"="(no answer)", "Rien ?"="Oui". You can now continue with the user's answers in mind."#;
    let a = parse_answers(out, &qs);
    assert_eq!(a, vec![("Quel \"framework\" ?".to_owned(), "Vue, React".to_owned()), ("Rien ?".to_owned(), "Oui".to_owned())]);
}

#[test]
fn edits_diagnostics_loops() {
    assert_eq!(strategy_label(Some("exact")), None);
    assert_eq!(strategy_label(None), None);
    assert_eq!(strategy_label(Some("quotes")), Some("guillemets typographiques normalisés"));
    assert_eq!(strategy_label(Some("IndentationFlexible")), Some("indentation ajustée"));
    assert_eq!(strategy_label(Some("mystère")), Some("correspondance approximative"));

    let d = parse_diagnostics(Some(&json!({"diagnostics": "src/a.js:3:7: Unexpected token"})), "");
    assert_eq!((d[0].line, d[0].column), (Some(3), Some(7)));
    let d = parse_diagnostics(Some(&json!({"diagnostics": {"source": "esbuild", "errors": [{"message": "Fin inattendue", "line": "4"}, {"text": "info", "severity": "info"}]}})), "");
    assert_eq!(d.len(), 1);
    assert_eq!((d[0].line, d[0].source.as_deref()), (Some(4), Some("esbuild")));
    assert!(parse_diagnostics(Some(&json!({"diagnostics": {"ok": true}})), "Syntax check failed for a.js — x").is_empty());
    let d = parse_diagnostics(None, "Écrit.\nSyntax check failed for C:\\p\\a.json — fix this before continuing: Unexpected token at line 2 column 5\n");
    assert_eq!(d[0].file.as_deref(), Some("C:\\p\\a.json"));
    assert_eq!((d[0].line, d[0].column), (Some(2), Some(5)));
    assert_eq!(d[0].message, "Unexpected token at line 2 column 5");

    let mut b = ToolBlock { error: Some("Appel répété 3 fois à l’identique : tour arrêté.".into()), ..Default::default() };
    assert!(is_doom_loop(&b));
    b.error = Some("Tool call not executed: you called Read with exactly the same arguments 3 times".into());
    assert!(is_doom_loop(&b));
    b.error = Some("Fichier introuvable".into());
    assert!(!is_doom_loop(&b));
    let b = ToolBlock { output: Some("Refusé.\nThe user provided the following feedback: même appel encore".into()), ..Default::default() };
    assert!(!is_doom_loop(&b), "la consigne de l'utilisateur ne compte pas");
    let mut b = ToolBlock::default();
    b.extra.insert("doomLoop".into(), json!(true));
    assert!(is_doom_loop(&b));

    let mut b = ToolBlock::default();
    assert_eq!(auto_approval(&b), None);
    b.extra.insert("autoApproved".into(), json!("bypassPermissions"));
    assert_eq!(auto_approval(&b), Some(AutoApproval { mode: Some("bypassPermissions".into()), label: Some("Sans permissions"), reason: None, verifier: None }));
    let mut b = ToolBlock::default();
    b.extra.insert("permission".into(), json!({"auto": true, "mode": "acceptEdits"}));
    assert_eq!(auto_approval(&b).unwrap().label, Some("Auto"));
    b.extra.insert("autoApproved".into(), json!(false));
    assert_eq!(auto_approval(&b), None, "false n'est pas nul : la permission n'est pas consultée");
    // Mode Auto (n° 25) : action jugée sûre par le classifieur, avec sa raison.
    let mut b = ToolBlock::default();
    b.extra.insert("autoApproved".into(), json!({"mode": "acceptEdits", "by": "classifier", "reason": "Lance les tests demandés."}));
    assert_eq!(auto_approval(&b), Some(AutoApproval { mode: Some("acceptEdits".into()), label: Some("Auto"), reason: Some("Lance les tests demandés.".into()), verifier: None }));
    b.extra.insert("autoApproved".into(), json!({"mode": "acceptEdits", "by": "classifier"}));
    assert_eq!(auto_approval(&b).unwrap().reason.as_deref(), Some("action jugée sûre et dans la demande"));
    // Jugement en cours : seulement tant que l'appel est marqué, et jamais en attente.
    let mut r = ToolBlock { status: ToolStatus::Running, ..Default::default() };
    assert!(!is_reviewing(&r));
    r.extra.insert("reviewing".into(), json!(true));
    assert!(is_reviewing(&r));
    r.status = ToolStatus::Waiting;
    assert!(!is_reviewing(&r));
    // Verdict vérifié par le second modèle (code.autoModeVerifierModel).
    b.extra.insert("autoApproved".into(), json!({"mode": "acceptEdits", "by": "classifier", "reason": "Tests demandés.", "verifier": {"reason": "Lance seulement les tests."}}));
    assert_eq!(auto_approval(&b).unwrap().verifier.as_deref(), Some("Lance seulement les tests."));
    b.extra.insert("autoApproved".into(), json!({"mode": "acceptEdits", "by": "classifier", "verifier": {}}));
    assert_eq!(auto_approval(&b).unwrap().verifier.as_deref(), Some("verdict confirmé"));
    b.extra.insert("autoApproved".into(), json!({"mode": "acceptEdits", "by": "mode", "verifier": {"reason": "x"}}));
    assert_eq!(auto_approval(&b).unwrap().verifier, None, "seulement pour un verdict du classifieur");
}

#[test]
fn diffs() {
    let diff = json!({"hunks": [{"oldStart": 1, "oldLines": 3, "newStart": 1, "newLines": 3,
        "lines": [" fn main() {", "-    let total = compute(a);", "+    let total = compute(a, b);", " }", "\\ No newline at end of file"]}]});
    assert_eq!(diff_stats(&diff), (1, 1));
    assert_eq!(diff_stats(&json!({"added": 4, "removed": 2, "hunks": []})), (4, 2));
    let rows = build_diff_rows(&diff);
    assert_eq!(rows[0].text, "@@ -1,3 +1,3 @@");
    assert_eq!(rows[0].kind, DiffRowKind::Hunk);
    assert_eq!((rows[1].kind, rows[1].old_no, rows[1].new_no), (DiffRowKind::Ctx, Some(1), Some(1)));
    assert_eq!((rows[2].kind, rows[2].old_no), (DiffRowKind::Del, Some(2)));
    assert_eq!((rows[3].kind, rows[3].new_no), (DiffRowKind::Add, Some(2)));
    assert_eq!((rows[4].old_no, rows[4].new_no), (Some(3), Some(3)));
    assert_eq!((rows[5].kind, rows[5].text.as_str()), (DiffRowKind::Meta, "No newline at end of file"));
    // Préfixe et suffixe communs : seul l'ajout « , b » est surligné.
    assert_eq!(rows[2].mark, None);
    let add = rows[3].mark.unwrap();
    assert_eq!(&rows[3].text[add.0..add.1], ", b");
    assert_eq!(intra_line("même", "même"), None);
    assert_eq!(intra_line("abc", "xyz"), None, "rien de commun");
    let m = intra_line("été chaud", "été froid").unwrap();
    assert_eq!(&"été chaud"[m.del.unwrap().0..m.del.unwrap().1], "chaud");
    assert!(build_diff_rows(&json!({})).is_empty());
}

#[test]
fn work_indicator_constants() {
    assert_eq!(WORK_VERBS[0], "travaille");
    assert_eq!(SPINNER_FRAMES.len(), 10);
}
