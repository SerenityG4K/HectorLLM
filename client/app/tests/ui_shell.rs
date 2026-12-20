//! Coquille : premier démarrage, puis bascule Chat ↔ Code.

mod support;

use egui_kittest::kittest::Queryable;
use support::*;

#[test]
fn first_launch_then_modes() {
    let _gpu = gpu();
    let server = FixtureServer::start("shell_fresh", "fresh");
    let mut h = harness(&server, egui::vec2(1200.0, 780.0));
    settle(&mut h, "assistant de bienvenue", |h| has_text(h, "Bienvenue"));
    capture(&mut h, "shell-00-bienvenue");
    assert_no_panic(&h);
}

#[test]
fn demo_opens_in_chat_mode() {
    let _gpu = gpu();
    let server = FixtureServer::start("shell_demo", "demo");
    let mut h = harness(&server, egui::vec2(1200.0, 780.0));
    settle(&mut h, "mode Chat", |h| has_text(h, "Chat"));
    capture(&mut h, "shell-01-chat");
    h.get_by_label("Code").click();
    settle(&mut h, "mode Code", |h| has_text(h, "Hector Code"));
    capture(&mut h, "shell-02-code");
    assert_no_panic(&h);
}
