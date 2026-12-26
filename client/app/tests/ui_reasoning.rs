//! Raisonnement du modèle contre le vrai serveur (fournisseur de test de type LM Studio dont
//! l'API native ne répond pas : les sept niveaux, conservation fixée par LM Studio et montrée
//! sans choix ; pastilles de conservation avec le fournisseur OpenAI de test) : rangée sous
//! la zone de saisie (modèle, raisonnement, jauge), section
//! « Raisonnement » du menu du modèle d'Hector Code, bouton du raisonnement, `/effort`
//! (niveau, erreur, menu), nouvelle session qui reprend le dernier choix ; même rangée dans
//! le chat, discussion modifiée, nouvelle discussion qui reprend le dernier choix ; rangée
//! sans chevauchement ni débordement dans une fenêtre étroite (900 px) et large.
//!
//! `HECTOR_CAPTURE=<dossier> cargo test -p hectorllm --test ui_reasoning`
//! (et `HECTOR_TEST_THEME=dark` pour les captures en sombre).

mod support;

use std::path::PathBuf;
use std::time::{Duration, Instant};

use egui::Key;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use hector_core::JsonExt;
use hector_core::reasoning::{CHAT_PREF, CODE_PREF};
use hectorllm::HectorApp;
use serde_json::{Value, json};
use support::*;

const SIZE: egui::Vec2 = egui::vec2(1280.0, 820.0);
const COMPOSER: &str = "Message pour Hector";

/// Supprime le dossier de travail jetable à la fin du test.
struct Cleanup(PathBuf);

impl Drop for Cleanup {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn label_exists(h: &Harness<'_, HectorApp>, label: &str) -> bool {
    h.query_all_by_label(label).next().is_some()
}

fn label_contains(h: &Harness<'_, HectorApp>, text: &str) -> bool {
    h.query_all_by_label_contains(text).next().is_some()
}

/// Amène un élément à l'écran puis clique dessus.
fn click(h: &mut Harness<'_, HectorApp>, label: &str) {
    h.query_all_by_label(label).next().unwrap_or_else(|| panic!("« {label} » introuvable")).scroll_to_me();
    for _ in 0..3 {
        h.step();
    }
    h.query_all_by_label(label).next().unwrap().click();
    h.step();
}

/// Comme [`click`], sur le premier élément dont le libellé contient `text`.
fn click_contains(h: &mut Harness<'_, HectorApp>, text: &str) {
    h.query_all_by_label_contains(text).next().unwrap_or_else(|| panic!("« {text} » introuvable")).click();
    h.step();
}

/// Fait tourner l'interface jusqu'à ce que le serveur vérifie `ok` (30 s au plus).
fn until_server(h: &mut Harness<'_, HectorApp>, what: &str, ok: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !ok() {
        assert!(Instant::now() < deadline, "délai dépassé : {what}");
        h.step();
        std::thread::sleep(Duration::from_millis(30));
    }
    for _ in 0..6 {
        h.step();
    }
}

fn pref(h: &Harness<'_, HectorApp>, key: &str) -> Option<Value> {
    h.state().shared().and_then(|s| s.prefs.get(key).cloned())
}

// ---------------------------------------------------------------------------
// Hector Code

fn sessions(server: &FixtureServer) -> Vec<Value> {
    server.api().get("/api/code/sessions").expect("sessions").as_array().cloned().unwrap_or_default()
}

/// Champ `field` de la session `id` côté serveur.
fn session_field(server: &FixtureServer, id: &str, field: &str) -> String {
    server.api().get(&format!("/api/code/sessions/{id}")).ok().and_then(|v| v.get("session").map(|s| s.str_of(field).to_owned())).unwrap_or_default()
}

/// Tape une saisie dans la zone de saisie d'Hector Code puis Entrée.
fn send(h: &mut Harness<'_, HectorApp>, text: &str) {
    h.get_by_label(COMPOSER).focus();
    h.step();
    h.step();
    h.get_by_label(COMPOSER).type_text(text);
    h.step();
    h.key_press(Key::Enter);
    h.step();
}

#[test]
fn code_menu_header_and_effort() {
    let _gpu = gpu();
    let server = FixtureServer::start("reasoning_code", "demo+code");
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("ui_reasoning_code_{}", std::process::id())).join("projet");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let _cleanup = Cleanup(root.parent().expect("dossier du test").to_path_buf());
    let mut h = harness(&server, SIZE);
    settle(&mut h, "mode Chat", |h| label_exists(h, "Nouvelle discussion"));
    h.get_by_label("Code").click();
    settle(&mut h, "accueil du mode Code", |h| label_exists(h, "Ouvrir un dossier"));

    // --- Nouvelle session : « Par défaut », rien n'est rappelé dans l'en-tête -----------
    click(&mut h, "Ouvrir un dossier");
    settle(&mut h, "boîte « Nouvelle session »", |h| label_exists(h, "Créer la session") && label_exists(h, "Dossier"));
    h.get_by_role_and_label(egui::Role::TextInput, "Dossier").focus();
    h.step();
    h.get_by_role_and_label(egui::Role::TextInput, "Dossier").type_text(&root.display().to_string());
    h.step();
    click(&mut h, "Créer la session");
    settle(&mut h, "session ouverte", |h| !label_exists(h, "Créer la session") && label_exists(h, COMPOSER));
    let id = sessions(&server)[0].str_of("id").to_owned();
    assert_eq!(session_field(&server, &id, "reasoning"), "default", "nouvelle session sans choix : « Par défaut »");
    assert_eq!(session_field(&server, &id, "preserveThinking"), "turn");
    assert!(label_contains(&h, "Modèle de la session : ") && label_exists(&h, "Raisonnement du modèle : Par défaut"), "rangée sous la saisie");

    // --- Menu du modèle : section « Raisonnement » ---------------------------------------
    // Fournisseur LM Studio dont l'API native ne répond pas (/api/v1/models) : liste
    // générique des niveaux ; la conservation est réglée par LM Studio (rien à choisir ici).
    click_contains(&mut h, "Modèle de la session : ");
    settle(&mut h, "section du raisonnement", |h| label_exists(h, "Raisonnement : Très élevé") && label_exists(h, "Garder le raisonnement : Tour en cours"));
    for level in ["Par défaut", "Sans", "Faible", "Moyen", "Élevé", "Très élevé", "Max"] {
        assert!(label_exists(&h, &format!("Raisonnement : {level}")), "niveau « {level} » proposé");
    }
    assert!(!label_exists(&h, "Garder le raisonnement : Toute la session") && !label_exists(&h, "Garder le raisonnement : Jamais"), "LM Studio : pas de choix de conservation");
    assert!(has_text(&h, "LM Studio ne donne pas de réglage Preserve Thinking pour ce modèle."), "la note dit d'où vient la règle");
    capture(&mut h, "reasoning-code-01-menu");
    click(&mut h, "Raisonnement : Élevé");
    until_server(&mut h, "niveau enregistré", || session_field(&server, &id, "reasoning") == "high");
    assert!(label_exists(&h, "Filtrer les modèles"), "le menu reste ouvert");
    capture(&mut h, "reasoning-code-02-choix");
    h.key_press(Key::Escape);
    settle(&mut h, "menu fermé, niveau dans la rangée", |h| !label_exists(h, "Filtrer les modèles") && label_exists(h, "Raisonnement du modèle : Élevé"));
    capture(&mut h, "reasoning-code-03-rangee");
    // Bouton du raisonnement : son propre menu, ouvert vers le haut.
    click(&mut h, "Raisonnement du modèle : Élevé");
    settle(&mut h, "menu du raisonnement", |h| label_exists(h, "Raisonnement : Moyen") && !label_exists(h, "Filtrer les modèles"));
    let button = h.get_by_label("Raisonnement du modèle : Élevé").rect();
    let chip = h.get_by_label("Raisonnement : Moyen").rect();
    assert!(chip.bottom() < button.top(), "menu ouvert au-dessus du bouton");
    capture(&mut h, "reasoning-code-03b-bouton");
    click(&mut h, "Raisonnement : Moyen");
    until_server(&mut h, "niveau par le bouton", || session_field(&server, &id, "reasoning") == "medium");
    click(&mut h, "Raisonnement : Élevé");
    until_server(&mut h, "niveau rétabli", || session_field(&server, &id, "reasoning") == "high");
    h.key_press(Key::Escape);
    settle(&mut h, "menu du raisonnement fermé", |h| !label_exists(h, "Raisonnement : Moyen"));
    assert_eq!(pref(&h, CODE_PREF), Some(json!({ "reasoning": "high", "preserveThinking": "turn" })), "dernier choix retenu");

    // --- /effort <niveau> : changement avec encart, puis niveau inconnu -------------------
    send(&mut h, "/effort max");
    until_server(&mut h, "/effort max", || session_field(&server, &id, "reasoning") == "max");
    settle(&mut h, "encart de confirmation", |h| has_text(h, "Niveau de raisonnement de la session : Max.") && label_exists(h, "Raisonnement du modèle : Max"));
    send(&mut h, "/effort très élevé");
    until_server(&mut h, "/effort très élevé", || session_field(&server, &id, "reasoning") == "xhigh");
    send(&mut h, "/effort turbo");
    settle(&mut h, "niveau inconnu", |h| has_text(h, "Niveau de raisonnement inconnu : « turbo »"));
    assert_eq!(session_field(&server, &id, "reasoning"), "xhigh", "rien ne change");
    capture(&mut h, "reasoning-code-04-effort");

    // --- /effort seul : menu ouvert sur la section du raisonnement ------------------------
    send(&mut h, "/effort");
    settle(&mut h, "menu ouvert par /effort", |h| label_exists(h, "Filtrer les modèles") && label_exists(h, "Raisonnement : Très élevé"));
    capture(&mut h, "reasoning-code-05-effort-menu");
    h.key_press(Key::Escape);
    settle(&mut h, "menu fermé", |h| !label_exists(h, "Filtrer les modèles"));

    // --- /new : la nouvelle session reprend le dernier choix -------------------------------
    send(&mut h, "/new");
    until_server(&mut h, "nouvelle session", || sessions(&server).len() == 2);
    let created = sessions(&server).into_iter().find(|s| s.str_of("id") != id).expect("seconde session");
    assert_eq!(created.str_of("reasoning"), "xhigh", "dernier niveau choisi");
    assert_eq!(created.str_of("preserveThinking"), "turn", "conservation inchangée");
    settle(&mut h, "nouvelle session ouverte", |h| label_exists(h, "Raisonnement du modèle : Très élevé"));
    capture(&mut h, "reasoning-code-06-nouvelle-session");
    assert_no_panic(&h);
}

/// Modèle qui ne raisonne pas (OpenAI gpt-4.1 : « Par défaut » seulement) et session réglée
/// sur « Élevé » auparavant : la valeur reste montrée, choisie, avec sa note ; `/effort high`
/// est refusé avec la liste du modèle.
#[test]
fn code_level_outside_the_model_list() {
    let _gpu = gpu();
    let server = FixtureServer::start("reasoning_offlist", "demo+code");
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("ui_reasoning_offlist_{}", std::process::id())).join("projet");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let _cleanup = Cleanup(root.parent().expect("dossier du test").to_path_buf());
    // Fournisseur OpenAI branché sur le faux fournisseur local (aucun appel extérieur).
    let fake = format!("http://127.0.0.1:{}/fake/v1", server.port);
    let provider = server.api().post("/api/providers", &json!({ "type": "openai", "label": "OpenAI de test", "baseUrl": fake })).expect("fournisseur créé");
    let provider_id = provider.str_of("id").to_owned();
    let created = server
        .api()
        .post(
            "/api/code/sessions",
            &json!({ "root": root.display().to_string(), "title": "Session sans raisonnement", "providerId": provider_id, "model": "gpt-4.1", "reasoning": "high" }),
        )
        .expect("session créée");
    let id = created.str_of("id").to_owned();
    assert_eq!(session_field(&server, &id, "reasoning"), "high");

    let mut h = harness(&server, SIZE);
    settle(&mut h, "mode Chat", |h| label_exists(h, "Nouvelle discussion"));
    h.get_by_label("Code").click();
    settle(&mut h, "session listée", |h| label_exists(h, "Session sans raisonnement"));
    click(&mut h, "Session sans raisonnement");
    settle(&mut h, "session ouverte", |h| label_exists(h, COMPOSER) && label_contains(h, "gpt-4.1") && label_exists(h, "Raisonnement du modèle : Élevé"));
    click_contains(&mut h, "Modèle de la session : ");
    settle(&mut h, "niveaux du modèle", |h| label_exists(h, "Raisonnement : Par défaut") && has_text(h, "Ce niveau n’est pas proposé pour ce modèle."));
    assert!(label_exists(&h, "Raisonnement : Élevé"), "valeur actuelle montrée, hors liste");
    assert!(!label_exists(&h, "Raisonnement : Faible"), "niveaux du modèle seulement");
    capture(&mut h, "reasoning-code-10-hors-liste");
    // Hors LM Studio, la conservation se choisit ici (pastilles).
    click(&mut h, "Garder le raisonnement : Toute la session");
    until_server(&mut h, "conservation enregistrée", || session_field(&server, &id, "preserveThinking") == "session");
    h.key_press(Key::Escape);
    settle(&mut h, "menu fermé", |h| !label_exists(h, "Filtrer les modèles"));

    send(&mut h, "/effort low");
    settle(&mut h, "niveau refusé", |h| has_text(h, "« Faible » n’est pas proposé pour ce modèle."));
    assert_eq!(session_field(&server, &id, "reasoning"), "high", "rien ne change");
    send(&mut h, "/effort défaut");
    until_server(&mut h, "retour à « Par défaut »", || session_field(&server, &id, "reasoning") == "default");
    settle(&mut h, "niveau « Par défaut »", |h| label_exists(h, "Raisonnement du modèle : Par défaut") && has_text(h, "Niveau de raisonnement de la session : Par défaut."));
    capture(&mut h, "reasoning-code-11-effort-refuse");
    assert_no_panic(&h);
}

// ---------------------------------------------------------------------------
// Chat

fn conversations(server: &FixtureServer) -> Vec<Value> {
    server.api().get("/api/conversations").expect("liste").as_array().cloned().unwrap_or_default()
}

fn conversation_field(server: &FixtureServer, id: &str, field: &str) -> String {
    server.api().get(&format!("/api/conversations/{id}")).map(|v| v.str_of(field).to_owned()).unwrap_or_default()
}

#[test]
fn chat_header_selector_and_new_conversation() {
    let _gpu = gpu();
    let server = FixtureServer::start("reasoning_chat", "demo");
    let mut h = harness(&server, SIZE);
    settle(&mut h, "discussion active chargée", |h| has_text(h, "Question rapide") && has_text(h, "15 h"));
    let id = conversations(&server).iter().find(|c| c.str_of("title") == "Question rapide").map(|c| c.str_of("id").to_owned()).expect("discussion de démonstration");
    assert_eq!(conversation_field(&server, &id, "reasoning"), "default");

    // --- Rangée sous la zone de saisie -------------------------------------------------------
    settle(&mut h, "sélecteur du raisonnement", |h| label_exists(h, "Raisonnement du modèle : Par défaut"));
    let field = h.get_by_label("Votre message").rect();
    assert!(h.get_by_label("Raisonnement du modèle : Par défaut").rect().top() > field.bottom(), "sous la zone de saisie");
    assert!(label_contains(&h, " tokens"), "jauge de contexte");
    capture(&mut h, "reasoning-chat-01-rangee");
    click(&mut h, "Raisonnement du modèle : Par défaut");
    // Fournisseur LM Studio : la conservation est réglée par LM Studio, montrée sans choix.
    settle(&mut h, "menu du raisonnement", |h| label_exists(h, "Raisonnement : Faible") && label_exists(h, "Garder le raisonnement : Tour en cours"));
    assert!(!label_exists(&h, "Garder le raisonnement : Jamais"), "LM Studio : pas de choix de conservation");
    capture(&mut h, "reasoning-chat-02-menu");
    click(&mut h, "Raisonnement : Faible");
    until_server(&mut h, "niveau de la discussion", || conversation_field(&server, &id, "reasoning") == "low");
    capture(&mut h, "reasoning-chat-03-choix");
    h.key_press(Key::Escape);
    settle(&mut h, "menu fermé", |h| !label_exists(h, "Raisonnement : Faible") && label_exists(h, "Raisonnement du modèle : Faible"));
    capture(&mut h, "reasoning-chat-04-rangee-faible");
    assert_eq!(pref(&h, CHAT_PREF), Some(json!({ "reasoning": "low", "preserveThinking": "turn" })), "dernier choix retenu");
    assert_eq!(pref(&h, CODE_PREF), None, "une préférence par mode");

    // --- Nouvelle discussion : elle reprend le dernier choix --------------------------------
    let before: Vec<String> = conversations(&server).iter().map(|c| c.str_of("id").to_owned()).collect();
    click(&mut h, "Nouvelle discussion");
    until_server(&mut h, "discussion créée", || conversations(&server).len() == before.len() + 1);
    let created = conversations(&server).into_iter().find(|c| !before.contains(&c.str_of("id").to_owned())).expect("nouvelle discussion");
    assert_eq!(created.str_of("reasoning"), "low");
    assert_eq!(created.str_of("preserveThinking"), "turn");
    settle(&mut h, "en-tête de la nouvelle discussion", |h| label_exists(h, "Raisonnement du modèle : Faible"));
    capture(&mut h, "reasoning-chat-05-nouvelle-discussion");
    assert_no_panic(&h);
}

// ---------------------------------------------------------------------------
// Mise en page de la rangée

/// Rectangle de l'élément le plus bas dont le libellé contient `text` (la rangée sous la
/// saisie, pas un nom de modèle dans la transcription).
fn rect_of(h: &Harness<'_, HectorApp>, text: &str) -> egui::Rect {
    h.query_all_by_label_contains(text)
        .filter(|n| n.accesskit_node().bounding_box().is_some())
        .map(|n| n.rect())
        .max_by(|a, b| a.top().total_cmp(&b.top()))
        .unwrap_or_else(|| panic!("« {text} » introuvable"))
}

/// Les éléments ne se chevauchent pas et restent dans la fenêtre.
fn assert_apart(h: &Harness<'_, HectorApp>, size: egui::Vec2, texts: &[&str]) {
    let rects: Vec<(&str, egui::Rect)> = texts.iter().map(|t| (*t, rect_of(h, t))).collect();
    for (i, (a, ra)) in rects.iter().enumerate() {
        assert!(ra.left() >= 0.0 && ra.right() <= size.x && ra.bottom() <= size.y, "« {a} » déborde de la fenêtre ({ra:?}, {size:?})");
        for (b, rb) in &rects[i + 1..] {
            assert!(!ra.shrink(0.5).intersects(rb.shrink(0.5)), "« {a} » ({ra:?}) chevauche « {b} » ({rb:?})");
        }
    }
}

/// Rangée sous la saisie, en clair ou en sombre (selon `HECTOR_TEST_THEME`), dans une fenêtre
/// étroite puis large : Hector Code (mode, modèle, raisonnement, aide, compteur) et chat.
#[test]
fn bar_layout_narrow_and_wide() {
    let _gpu = gpu();
    let server = FixtureServer::start("reasoning_layout", "demo+code");
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("ui_reasoning_layout_{}", std::process::id())).join("projet");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let _cleanup = Cleanup(root.parent().expect("dossier du test").to_path_buf());
    server
        .api()
        .post("/api/code/sessions", &json!({ "root": root.display().to_string(), "title": "Mise en page", "reasoning": "xhigh" }))
        .expect("session créée");
    for (tag, size) in [("etroite", egui::vec2(900.0, 700.0)), ("large", egui::vec2(1600.0, 900.0))] {
        let mut h = harness(&server, size);
        settle(&mut h, "mode Chat", |h| label_exists(h, "Nouvelle discussion") && label_exists(h, "Raisonnement du modèle : Par défaut"));
        assert_apart(&h, size, &["modele-test", "Raisonnement du modèle : ", " tokens", "Envoyer", "Votre message"]);
        capture(&mut h, &format!("reasoning-layout-chat-{tag}"));
        h.get_by_label("Code").click();
        settle(&mut h, "session listée", |h| label_exists(h, "Mise en page"));
        click(&mut h, "Mise en page");
        settle(&mut h, "rangée de la session", |h| label_exists(h, COMPOSER) && label_exists(h, "Raisonnement du modèle : Très élevé"));
        assert_apart(&h, size, &["Modèle de la session : ", "Raisonnement du modèle : ", " tokens", "Mode de permission : Normal"]);
        // L'aide n'occupe que la place libre : absente d'une fenêtre étroite.
        assert_eq!(h.query_all_by_label_contains("/ commandes").count(), usize::from(tag == "large"));
        let field = rect_of(&h, COMPOSER);
        assert!(rect_of(&h, "Modèle de la session : ").top() > field.bottom(), "rangée sous la saisie");
        // L'en-tête garde le titre, le dossier et ses boutons ; le mode est sous la saisie.
        assert!(rect_of(&h, "Mode de permission : Normal").top() > field.bottom() && label_exists(&h, "Fichiers modifiés pendant la session"));
        assert_eq!(h.query_all_by_label_contains(" tokens").count(), 1, "une seule jauge");
        capture(&mut h, &format!("reasoning-layout-code-{tag}"));
        // Menu des modèles : ouvert vers le haut, dans la fenêtre.
        click_contains(&mut h, "Modèle de la session : ");
        settle(&mut h, "menu des modèles", |h| label_exists(h, "Filtrer les modèles") && label_exists(h, "Raisonnement : Très élevé"));
        let filter = rect_of(&h, "Filtrer les modèles");
        assert!(filter.top() >= 0.0 && filter.bottom() < rect_of(&h, "Modèle de la session : ").top(), "menu au-dessus du bouton, dans la fenêtre");
        capture(&mut h, &format!("reasoning-layout-code-menu-{tag}"));
        h.key_press(Key::Escape);
        settle(&mut h, "menu fermé", |h| !label_exists(h, "Filtrer les modèles"));
        assert_no_panic(&h);
    }
}
