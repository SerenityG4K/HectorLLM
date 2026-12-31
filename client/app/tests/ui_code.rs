//! Mode Code contre le vrai serveur (scénario `demo+code`, données et dossiers
//! jetables) : accueil sans session, nouvelle session par la boîte de dialogue,
//! tour qui lit un fichier, demande de permission acceptée (Maj+Tab : le serveur
//! réévalue la demande avec le nouveau mode), fichiers modifiés, retour en arrière,
//! menus « / » et « @ », menu des modèles, renommage et suppression d'une session,
//! citation d'un extrait d'un message, fichiers joints (leur chemin donné au modèle),
//! saisie en file envoyée tout de suite (« Envoyer maintenant »), retour au mode Chat.
//!
//! `HECTOR_CAPTURE=<dossier> timeout 1200 cargo test -p hectorllm --test ui_code`

mod support;

use std::path::PathBuf;
use std::time::{Duration, Instant};

use egui::{Key, Modifiers};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use hector_core::JsonExt;
use hectorllm::HectorApp;
use serde_json::Value;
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

/// Dossier de projet jetable (avec un LISEZMOI.md à lire).
fn project(tag: &str) -> PathBuf {
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("ui_code_{tag}_{}", std::process::id())).join("projet");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("LISEZMOI.md"), "# Projet de test\n\nUn petit projet pour Hector.\n").unwrap();
    root
}

fn label_exists(h: &Harness<'_, HectorApp>, label: &str) -> bool {
    h.query_all_by_label(label).next().is_some()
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

/// Lance l'application, passe en mode Code : accueil sans session.
fn open(tag: &str) -> (FixtureServer, Harness<'static, HectorApp>, PathBuf, Cleanup) {
    open_with(tag, "demo+code")
}

/// Comme [`open`], avec un autre scénario du serveur de test.
fn open_with(tag: &str, scenario: &str) -> (FixtureServer, Harness<'static, HectorApp>, PathBuf, Cleanup) {
    open_in(tag, scenario, test_theme())
}

/// Comme [`open_with`], dans un thème donné.
fn open_in(tag: &str, scenario: &str, theme: egui::Theme) -> (FixtureServer, Harness<'static, HectorApp>, PathBuf, Cleanup) {
    let server = FixtureServer::start(tag, scenario);
    let root = project(tag);
    let cleanup = Cleanup(root.parent().expect("dossier du test").to_path_buf());
    let mut h = harness_in(&server, SIZE, theme);
    settle(&mut h, "mode Chat", |h| label_exists(h, "Nouvelle discussion"));
    h.get_by_label("Code").click();
    settle(&mut h, "accueil du mode Code", |h| label_exists(h, "Ouvrir un dossier") && has_text(h, "Hector Code"));
    (server, h, root, cleanup)
}

/// Nouvelle session par la boîte de dialogue (chemin saisi à la main).
fn new_session(h: &mut Harness<'_, HectorApp>, opener: &str, root: &PathBuf, capture_as: Option<&str>) {
    click(h, opener);
    settle(h, "boîte « Nouvelle session »", |h| label_exists(h, "Créer la session") && label_exists(h, "Dossier"));
    h.get_by_role_and_label(egui::Role::TextInput, "Dossier").focus();
    h.step();
    h.get_by_role_and_label(egui::Role::TextInput, "Dossier").type_text(&root.display().to_string());
    h.step();
    h.step();
    if let Some(name) = capture_as {
        capture(h, name);
    }
    click(h, "Créer la session");
    settle(h, "session ouverte", |h| !label_exists(h, "Créer la session") && label_exists(h, COMPOSER) && label_exists(h, "Mode de permission : Normal"));
}

/// Cartes d'extraits joints (« Extrait cité : … ») dont le texte contient `text`.
fn quote_cards(h: &Harness<'_, HectorApp>, text: &str) -> usize {
    h.query_all_by_label_contains("Extrait cité : ")
        .filter(|n| {
            let a = n.accesskit_node();
            a.label().unwrap_or_default().contains(text) || a.value().unwrap_or_default().contains(text)
        })
        .count()
}

/// Tape un message dans la zone de saisie puis Entrée.
fn send(h: &mut Harness<'_, HectorApp>, text: &str) {
    h.get_by_label(COMPOSER).focus();
    h.step();
    h.step();
    h.get_by_label(COMPOSER).type_text(text);
    h.step();
    h.key_press(Key::Enter);
    h.step();
}

fn sessions(server: &FixtureServer) -> Vec<Value> {
    server.api().get("/api/code/sessions").expect("sessions").as_array().cloned().unwrap_or_default()
}

fn session(server: &FixtureServer, id: &str) -> Value {
    server.api().get(&format!("/api/code/sessions/{id}")).expect("session")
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

fn composer_text(h: &Harness<'_, HectorApp>) -> String {
    h.get_by_label(COMPOSER).value().unwrap_or_default()
}

#[test]
fn welcome_then_new_session() {
    let _gpu = gpu();
    let (server, mut h, root, _cleanup) = open("welcome");
    settle(&mut h, "liste des sessions lue", |h| has_text(h, "Aucune session. Ouvrez un dossier pour commencer."));
    for t in ["Nouvelle session", "Réglages", "Chat", "Code"] {
        assert!(has_text(&h, t), "« {t} » absent");
    }
    assert!(!label_exists(&h, COMPOSER), "pas de saisie sans session");
    capture(&mut h, "code-00-accueil");
    new_session(&mut h, "Ouvrir un dossier", &root, Some("code-01-nouvelle-session"));
    let list = sessions(&server);
    assert_eq!(list.len(), 1);
    let root_s = root.display().to_string();
    assert_eq!(list[0].str_of("root").to_lowercase(), root_s.to_lowercase());
    // En-tête : dossier, mode, modèle par défaut ; barre : groupe du dossier.
    assert!(has_text(&h, &root_s), "dossier dans l'en-tête");
    assert!(h.query_all_by_label_contains("Dossier projet (").next().is_some(), "groupe du dossier");
    assert!(h.query_all_by_label_contains("Modèle de la session : ").next().is_some());
    assert!(has_text(&h, "modele-test"));
    assert!(label_exists(&h, "Mode de permission : Normal"));
    capture(&mut h, "code-02-session-vide");
    assert_no_panic(&h);
}

#[test]
fn turn_permission_changes_and_rewind() {
    let _gpu = gpu();
    let (server, mut h, root, _cleanup) = open("turn");
    new_session(&mut h, "Nouvelle session", &root, None);
    let id = sessions(&server)[0].str_of("id").to_owned();

    // --- Tour 1 : lecture d'un fichier (sans permission) ------------------------------
    send(&mut h, "lis le fichier LISEZMOI.md");
    until_server(&mut h, "fin du tour de lecture", || {
        let s = session(&server, &id);
        !s.bool_of("busy") && s.arr_of("messages").len() == 2
    });
    settle(&mut h, "tour terminé dans l'interface", |h| !label_exists(h, "Stop") && label_exists(h, "Envoyer"));
    assert!(composer_text(&h).is_empty(), "saisie vidée après l'envoi");
    capture(&mut h, "code-03-tour-lecture");

    // --- Tour 2 : écriture soumise à permission ---------------------------------------
    send(&mut h, "écris le fichier bonjour.txt");
    settle(&mut h, "demande de permission", |h| has_text(h, "Hector attend votre réponse ci-dessus"));
    assert!(!root.join("bonjour.txt").exists());
    assert!(!session(&server, &id).get("pending").is_none_or(Value::is_null), "demande en attente côté serveur");
    capture(&mut h, "code-04-demande-permission");
    // Maj+Tab (le focus a quitté la saisie) : « Auto » ; le serveur
    // réévalue la demande affichée et l'accepte.
    h.key_press_modifiers(Modifiers::SHIFT, Key::Tab);
    h.step();
    until_server(&mut h, "écriture acceptée", || root.join("bonjour.txt").exists() && !session(&server, &id).bool_of("busy"));
    assert_eq!(std::fs::read_to_string(root.join("bonjour.txt")).unwrap(), "Bonjour, Hector !\n");
    assert_eq!(session(&server, &id).get("session").map(|s| s.str_of("mode").to_owned()).as_deref(), Some("acceptEdits"));
    settle(&mut h, "mode affiché", |h| label_exists(h, "Mode de permission : Auto") && !label_exists(h, "Stop"));
    capture(&mut h, "code-05-mode-accepter");

    // --- Fichiers modifiés pendant la session ------------------------------------------
    click(&mut h, "Fichiers modifiés pendant la session");
    settle(&mut h, "fichiers modifiés", |h| label_exists(h, "bonjour.txt") && has_text(h, "Créé"));
    capture(&mut h, "code-06-modifications");
    h.key_press(Key::Escape);
    settle(&mut h, "dialogue fermé", |h| !has_text(h, "Créé"));

    // --- Retour en arrière (Échap Échap sur une saisie vide) ---------------------------
    // (deux images : egui ne verrouille le focus d'une zone de texte qu'à la seconde)
    h.get_by_label(COMPOSER).focus();
    h.step();
    h.step();
    h.key_press(Key::Escape);
    h.step();
    h.key_press(Key::Escape);
    settle(&mut h, "dialogue de retour en arrière", |h| label_exists(h, "écris le fichier bonjour.txt") && has_text(h, "Choisissez le message auquel revenir"));
    capture(&mut h, "code-07-retour-liste");
    click(&mut h, "écris le fichier bonjour.txt");
    settle(&mut h, "options du retour", |h| label_exists(h, "Restaurer le code et la conversation"));
    capture(&mut h, "code-08-retour-options");
    click(&mut h, "Restaurer le code et la conversation");
    until_server(&mut h, "retour effectué", || !root.join("bonjour.txt").exists() && session(&server, &id).arr_of("messages").len() == 2);
    settle(&mut h, "saisie restaurée", |h| !label_exists(h, "Restaurer le code et la conversation") && composer_text(h).contains("écris le fichier bonjour.txt"));
    capture(&mut h, "code-09-apres-retour");

    // --- Tour 3 : retour en mode Normal (/mode), commande shell soumise à permission,
    // acceptée par la carte de la demande -------------------------------------------------
    h.key_combination_modifiers(Modifiers::COMMAND, &[Key::A]);
    h.step();
    h.get_by_label(COMPOSER).type_text("/mode normal");
    h.step();
    h.key_press(Key::Enter);
    until_server(&mut h, "mode Normal", || session(&server, &id).get("session").is_some_and(|s| s.str_of("mode") == "default"));
    send(&mut h, "lance la commande mkdir");
    settle(&mut h, "demande de permission (Bash)", |h| has_text(h, "Hector attend votre réponse ci-dessus") && label_exists(h, "Oui"));
    assert!(!root.join("dossier-test").exists());
    capture(&mut h, "code-09b-permission-commande");
    click(&mut h, "Oui");
    until_server(&mut h, "commande exécutée", || root.join("dossier-test").is_dir() && !session(&server, &id).bool_of("busy"));
    settle(&mut h, "tour terminé", |h| !label_exists(h, "Stop") && !has_text(h, "Hector attend votre réponse ci-dessus"));
    capture(&mut h, "code-09c-commande-acceptee");
    assert_no_panic(&h);
}

#[test]
fn slash_and_mention_menus_then_model() {
    let _gpu = gpu();
    let (server, mut h, root, _cleanup) = open("menus");
    new_session(&mut h, "Ouvrir un dossier", &root, None);
    let id = sessions(&server)[0].str_of("id").to_owned();

    // --- Menu « / » ------------------------------------------------------------------
    h.get_by_label(COMPOSER).focus();
    h.step();
    h.get_by_label(COMPOSER).type_text("/");
    settle(&mut h, "menu des commandes", |h| label_exists(h, "Commandes") && label_exists(h, "/help"));
    capture(&mut h, "code-10-menu-commandes");
    h.get_by_label(COMPOSER).type_text("mod");
    settle(&mut h, "commandes filtrées", |h| label_exists(h, "/model") && label_exists(h, "/mode") && !label_exists(h, "/help"));
    h.key_press(Key::ArrowDown);
    h.step();
    h.key_press(Key::Enter);
    // « /model » sans argument : menu des modèles de tous les fournisseurs.
    settle(&mut h, "menu des modèles", |h| label_exists(h, "Filtrer les modèles") && label_exists(h, "autre-modele"));
    assert!(composer_text(&h).is_empty(), "commande envoyée");
    capture(&mut h, "code-11-menu-modeles");
    click(&mut h, "autre-modele");
    until_server(&mut h, "modèle changé", || session(&server, &id).get("session").is_some_and(|s| s.str_of("model") == "autre-modele"));
    settle(&mut h, "menu fermé, modèle affiché", |h| !label_exists(h, "Filtrer les modèles") && h.query_all_by_label_contains("autre-modele").next().is_some());

    // --- Mention « @ » -------------------------------------------------------------------
    h.get_by_label(COMPOSER).focus();
    h.step();
    h.get_by_label(COMPOSER).type_text("lis @LISEZ");
    settle(&mut h, "fichiers proposés", |h| label_exists(h, "Mentions") && label_exists(h, "LISEZMOI.md"));
    capture(&mut h, "code-12-mention");
    h.key_press(Key::Tab);
    settle(&mut h, "mention insérée", |h| composer_text(h) == "lis @LISEZMOI.md " && !label_exists(h, "Mentions"));

    // --- Historique (↑) puis /mode -----------------------------------------------------
    h.key_combination_modifiers(Modifiers::COMMAND, &[Key::A]);
    h.step();
    h.get_by_label(COMPOSER).type_text("/mode plan");
    h.step();
    h.key_press(Key::Enter);
    until_server(&mut h, "mode plan", || session(&server, &id).get("session").is_some_and(|s| s.str_of("mode") == "plan"));
    settle(&mut h, "mode Plan affiché", |h| label_exists(h, "Mode de permission : Plan"));
    h.key_press(Key::ArrowUp);
    settle(&mut h, "historique", |h| composer_text(h) == "/mode plan");
    capture(&mut h, "code-13-historique-mode-plan");
    assert_no_panic(&h);
}

/// Hauteur du menu « @ » ou « / » ouvert (`label` : son nom).
fn menu_height(h: &Harness<'_, HectorApp>, label: &str) -> f32 {
    h.get_by_role_and_label(egui::Role::ListBox, label).rect().height()
}

/// Menu « @ » : assez haut pour une dizaine de fichiers dès l'ouverture, et de nouveau après
/// une recherche précise (egui garde la hauteur de l'image précédente : il restait à deux lignes).
#[test]
fn the_mention_menu_is_tall_and_grows_back() {
    let _gpu = gpu();
    let (_server, mut h, root, _cleanup) = open("menu_height");
    for i in 1..=14 {
        std::fs::write(root.join(format!("module-{i:02}.js")), "x\n").unwrap();
    }
    new_session(&mut h, "Ouvrir un dossier", &root, None);
    h.get_by_label(COMPOSER).focus();
    h.step();
    h.get_by_label(COMPOSER).type_text("lis @");
    settle(&mut h, "fichiers proposés", |h| label_exists(h, "Mentions") && label_exists(h, "module-01.js"));
    capture(&mut h, "code-25-menu-mentions");
    let tall = menu_height(&h, "Mentions");
    assert!(tall > 330.0, "menu trop petit : {tall} px");

    h.get_by_label(COMPOSER).type_text("module-07");
    settle(&mut h, "un seul fichier", |h| label_exists(h, "module-07.js") && !label_exists(h, "module-01.js"));
    let short = menu_height(&h, "Mentions");
    assert!(short < 60.0, "le menu suit ses résultats : {short} px");
    for _ in 0..2 {
        h.key_press(Key::Backspace);
        h.step();
    }
    settle(&mut h, "liste de nouveau longue", |h| label_exists(h, "module-01.js"));
    let again = menu_height(&h, "Mentions");
    assert!(again > 330.0, "menu resté petit : {again} px");
    // Posé juste au-dessus de la saisie, sans la recouvrir ni sortir de l'écran.
    let menu = h.get_by_role_and_label(egui::Role::ListBox, "Mentions").rect();
    let input = h.get_by_label(COMPOSER).rect();
    assert!(menu.top() >= 0.0 && menu.bottom() <= input.top(), "{menu:?} / {input:?}");
    assert_no_panic(&h);
}

/// Modèle rechargé dans LM Studio avec une autre fenêtre pendant que l'utilisateur est ailleurs :
/// le compteur de la session la montre dès son retour.
#[test]
fn the_meter_follows_a_reloaded_model() {
    let _gpu = gpu();
    let (server, mut h, root, _cleanup) = open("context");
    new_session(&mut h, "Ouvrir un dossier", &root, None);
    let limit = |h: &Harness<'_, HectorApp>, text: &str| h.query_all_by_label_contains(text).next().is_some();
    settle(&mut h, "fenêtre du modèle chargé", |h| limit(h, "/ 65\u{202F}536 tokens"));
    let away = |h: &mut Harness<'_, HectorApp>, n: Option<i64>| {
        h.input_mut().focused = false;
        h.step();
        server.api().post("/fixture/context", &serde_json::json!({ "loaded": n })).expect("réglage du serveur de test");
        h.input_mut().focused = true;
        h.step();
    };
    away(&mut h, Some(131_072));
    settle(&mut h, "nouvelle fenêtre au retour", |h| limit(h, "/ 131\u{202F}072 tokens"));
    away(&mut h, None);
    settle(&mut h, "modèle déchargé : aucune limite", |h| !limit(h, "/ 131\u{202F}072 tokens"));
    away(&mut h, Some(131_072));
    settle(&mut h, "fenêtre de nouveau connue", |h| limit(h, "/ 131\u{202F}072 tokens"));
    capture(&mut h, "code-24-fenetre-relue");
    assert_no_panic(&h);
}

/// Modèle chargé trop petit pour les instructions d'Hector Code : le bandeau le dit avant l'envoi,
/// suit la fenêtre, se ferme, et n'empêche pas d'envoyer ; le refus du modèle dit la même chose.
fn small_context(tag: &str, prefix: &str, theme: egui::Theme) {
    let _gpu = gpu();
    let (server, mut h, root, _cleanup) = open_in(tag, "demo+code", theme);
    let load = |n: Option<i64>| {
        server.api().post("/fixture/context", &serde_json::json!({ "loaded": n })).expect("réglage du serveur de test");
    };
    let back_with = |h: &mut Harness<'_, HectorApp>, n: Option<i64>| {
        h.input_mut().focused = false;
        h.step();
        load(n);
        h.input_mut().focused = true;
        h.step();
    };
    let told = |h: &Harness<'_, HectorApp>, text: &str| h.query_all_by_label_contains(text).next().is_some();
    load(Some(8192));
    new_session(&mut h, "Ouvrir un dossier", &root, None);
    settle(&mut h, "bandeau : rien ne tient", |h| told(h, "Ce modèle est chargé avec 8k de contexte. Hector Code en demande au moins 32k : rechargez-le dans LM Studio avec 64k ou plus."));
    let banner = h.query_all_by_label_contains("chargé avec 8k").next().unwrap().rect();
    let input = h.get_by_label(COMPOSER).rect();
    assert!(banner.bottom() <= input.top() && input.top() - banner.bottom() < 120.0, "près de la saisie : {banner:?} / {input:?}");
    capture(&mut h, &format!("{prefix}-1-impossible"));

    // On peut envoyer quand même : le refus du modèle dit quoi faire.
    send(&mut h, "Bonjour");
    settle(&mut h, "refus expliqué", |h| told(h, "rechargez-le dans LM Studio avec 64k ou plus, puis renvoyez votre message."));
    capture(&mut h, &format!("{prefix}-2-refus"));

    back_with(&mut h, Some(32768));
    settle(&mut h, "bandeau : presque plus de place", |h| told(h, "Ce modèle est chargé avec 32k de contexte, dont environ"));
    capture(&mut h, &format!("{prefix}-3-juste"));
    back_with(&mut h, None);
    settle(&mut h, "modèle déchargé : rien à dire", |h| !told(h, "chargé avec 32k"));
    back_with(&mut h, Some(16384));
    settle(&mut h, "rechargé, encore trop petit", |h| told(h, "chargé avec 16k"));
    h.get_by_label("Fermer").click();
    settle(&mut h, "bandeau fermé", |h| !told(h, "chargé avec 16k"));
    back_with(&mut h, Some(65536));
    settle(&mut h, "rechargé avec 64k", |h| told(h, "/ 65\u{202F}536 tokens"));
    assert!(!told(&h, "Pour avoir la place de travailler"));
    capture(&mut h, &format!("{prefix}-4-assez"));
    assert_no_panic(&h);
}

#[test]
fn a_model_loaded_too_small_is_announced_before_sending() {
    small_context("small_context", "code-50-contexte", egui::Theme::Light);
}

#[test]
fn dark_theme_model_loaded_too_small() {
    small_context("small_context_dark", "dark-code-50-contexte", egui::Theme::Dark);
}

/// Session créée ailleurs (orchestrateur MCP, tâche planifiée) : elle apparaît dans la liste
/// sans aucune action dans la fenêtre.
#[test]
fn sessions_created_elsewhere_appear_without_interaction() {
    let _gpu = gpu();
    let (server, mut h, root, _cleanup) = open("external");
    new_session(&mut h, "Ouvrir un dossier", &root, None);
    let created = server
        .api()
        .post("/api/code/sessions", &serde_json::json!({ "root": root.display().to_string(), "title": "Lancée par l’orchestrateur" }))
        .expect("session créée par l'API");
    assert_eq!(created.str_of("title"), "Lancée par l’orchestrateur");
    settle(&mut h, "session externe listée", |h| has_text(h, "Lancée par l’orchestrateur"));
    capture(&mut h, "code-40-session-externe");
    assert_no_panic(&h);
}

#[test]
fn rename_delete_and_back_to_chat() {
    let _gpu = gpu();
    let (server, mut h, root, _cleanup) = open("manage");
    new_session(&mut h, "Ouvrir un dossier", &root, None);
    let id = sessions(&server)[0].str_of("id").to_owned();
    let title = sessions(&server)[0].str_of("title").to_owned();
    assert_eq!(title, "Nouvelle session");

    // --- Renommer -----------------------------------------------------------------------
    click(&mut h, &format!("Renommer « {title} »"));
    settle(&mut h, "champ de renommage", |h| label_exists(h, "Nouveau titre de la session"));
    h.key_combination_modifiers(Modifiers::COMMAND, &[Key::A]);
    h.step();
    h.root().type_text("Refonte de l’API");
    h.step();
    capture(&mut h, "code-14-renommage");
    h.key_press(Key::Enter);
    until_server(&mut h, "titre enregistré", || sessions(&server).iter().any(|s| s.str_of("title") == "Refonte de l’API"));
    settle(&mut h, "titre affiché", |h| label_exists(h, "Refonte de l’API"));

    // --- Épingler -----------------------------------------------------------------------
    click(&mut h, "Épingler « Refonte de l’API »");
    until_server(&mut h, "épinglée", || sessions(&server)[0].bool_of("pinned"));
    settle(&mut h, "épingle affichée", |h| label_exists(h, "Désépingler « Refonte de l’API »"));

    // --- Supprimer (confirmation sur place) ------------------------------------------------
    click(&mut h, "Supprimer « Refonte de l’API »");
    settle(&mut h, "confirmation", |h| label_exists(h, "Confirmer la suppression") && has_text(h, "Les fichiers du dossier ne sont pas touchés."));
    capture(&mut h, "code-15-confirmation-suppression");
    click(&mut h, "Supprimer");
    until_server(&mut h, "session supprimée", || sessions(&server).is_empty());
    settle(&mut h, "retour à l'accueil", |h| label_exists(h, "Ouvrir un dossier") && !label_exists(h, COMPOSER));
    assert!(root.join("LISEZMOI.md").exists(), "fichiers du dossier intacts");
    // Le dossier reste dans les dossiers récents de l'accueil.
    let root_s = root.display().to_string();
    settle(&mut h, "dossier récent", |h| label_exists(h, &root_s));
    capture(&mut h, "code-16-accueil-dossier-recent");
    let _ = id;

    // --- Retour au mode Chat -----------------------------------------------------------------
    h.get_by_label("Chat").click();
    settle(&mut h, "mode Chat", |h| label_exists(h, "Nouvelle discussion") && has_text(h, "Question rapide"));
    capture(&mut h, "code-17-retour-chat");
    assert_no_panic(&h);
}

/// Supprimer un dossier de la barre latérale : la corbeille de son en-tête demande
/// confirmation sur place, puis toutes ses sessions partent ; l'autre dossier reste, les
/// fichiers ne sont pas touchés.
#[test]
fn delete_a_folder_and_its_sessions() {
    let _gpu = gpu();
    let (server, mut h, root, _cleanup) = open("folder");
    let other = root.parent().expect("dossier du test").join("autre");
    std::fs::create_dir_all(&other).unwrap();
    for (dir, title) in [(&root, "Première tâche"), (&root, "Deuxième tâche"), (&other, "Ailleurs")] {
        server.api().post("/api/code/sessions", &serde_json::json!({ "root": dir.display().to_string(), "title": title })).expect("session créée");
    }
    settle(&mut h, "sessions listées", |h| ["Première tâche", "Deuxième tâche", "Ailleurs"].iter().all(|t| label_exists(h, t)));
    click(&mut h, "Première tâche");
    settle(&mut h, "session ouverte", |h| label_exists(h, COMPOSER));

    // --- Confirmation sur place ----------------------------------------------------------
    click(&mut h, "Supprimer le dossier « projet » et ses sessions");
    settle(&mut h, "confirmation du dossier", |h| label_exists(h, "Confirmer la suppression du dossier") && has_text(h, "avec ses 2 sessions"));
    assert!(has_text(&h, "Les fichiers du dossier ne sont pas touchés."));
    capture(&mut h, "code-18-confirmation-dossier");
    // Annuler : rien ne part.
    click(&mut h, "Annuler");
    settle(&mut h, "confirmation fermée", |h| !label_exists(h, "Confirmer la suppression du dossier"));
    assert_eq!(sessions(&server).len(), 3);

    // --- Supprimer ---------------------------------------------------------------------------
    click(&mut h, "Supprimer le dossier « projet » et ses sessions");
    settle(&mut h, "confirmation du dossier", |h| label_exists(h, "Confirmer la suppression du dossier"));
    click(&mut h, "Supprimer le dossier");
    until_server(&mut h, "sessions du dossier supprimées", || sessions(&server).len() == 1);
    assert_eq!(sessions(&server)[0].str_of("title"), "Ailleurs", "l'autre dossier reste");
    settle(&mut h, "dossier retiré de la liste", |h| {
        !label_exists(h, "Première tâche") && !label_exists(h, "Deuxième tâche") && label_exists(h, "Ailleurs") && h.query_all_by_label_contains("Dossier projet (").next().is_none()
    });
    settle(&mut h, "plus de session ouverte", |h| !label_exists(h, COMPOSER));
    assert!(root.join("LISEZMOI.md").exists(), "fichiers du dossier intacts");
    capture(&mut h, "code-19-dossier-supprime");
    assert_no_panic(&h);
}

/// Pastilles d'état de la barre latérale : orange quand une demande attend (même pour
/// une session en arrière-plan), bleue quand elle a fini pendant qu'on était ailleurs,
/// effacée à l'ouverture de la session.
#[test]
fn status_dots_of_background_sessions() {
    let _gpu = gpu();
    let (server, mut h, root, _cleanup) = open("dots");
    let mut ids = Vec::new();
    for title in ["Écriture", "Autre travail"] {
        let v = server.api().post("/api/code/sessions", &serde_json::json!({ "root": root.display().to_string(), "title": title })).expect("session créée");
        ids.push(v.str_of("id").to_owned());
    }
    settle(&mut h, "sessions listées", |h| label_exists(h, "Écriture") && label_exists(h, "Autre travail"));
    click(&mut h, "Écriture");
    settle(&mut h, "session ouverte", |h| label_exists(h, COMPOSER));

    // Demande d'autorisation dans la session ouverte : pastille orange.
    send(&mut h, "écris le fichier bonjour.txt");
    settle(&mut h, "demande de permission", |h| has_text(h, "Hector attend votre réponse ci-dessus"));
    settle(&mut h, "pastille orange", |h| label_exists(h, "En attente"));

    // Ailleurs : la session qui attend garde sa pastille (liste relue en arrière-plan).
    click(&mut h, "Autre travail");
    settle(&mut h, "autre session ouverte", |h| !has_text(h, "Hector attend votre réponse ci-dessus"));
    settle(&mut h, "pastille orange en arrière-plan", |h| label_exists(h, "En attente"));
    assert!(h.state().shared().is_some_and(|s| s.toasts.is_empty()), "demande déjà vue à l'écran : pas annoncée une seconde fois");
    capture(&mut h, "code-20-pastille-attente");

    // Réponse donnée hors de l'interface : le tour finit, la pastille devient bleue.
    let pending = session(&server, &ids[0]);
    let request_id = pending["pending"]["requestId"].as_str().expect("demande en attente").to_owned();
    server
        .api()
        .post(&format!("/api/code/sessions/{}/respond", ids[0]), &serde_json::json!({ "requestId": request_id, "response": { "decision": "allow" } }))
        .expect("réponse acceptée");
    settle(&mut h, "pastille bleue", |h| label_exists(h, "Terminée") && !label_exists(h, "En attente"));
    capture(&mut h, "code-21-pastille-terminee");

    // Ouvrir la session : son résultat est vu, la pastille s'en va.
    click(&mut h, "Écriture");
    settle(&mut h, "pastille effacée", |h| !label_exists(h, "Terminée") && has_text(h, "bonjour.txt"));
    assert_no_panic(&h);
}

fn toasted(h: &Harness<'_, HectorApp>, text: &str) -> bool {
    h.state().shared().is_some_and(|s| s.toasts.iter().any(|t| t.text.contains(text)))
}

/// Mode Auto : pendant que le classifieur juge, l'interface dit ce qui se passe au lieu
/// d'annoncer une autorisation à donner ; s'il bloque, la carte s'affiche. La même demande,
/// arrivée pendant qu'on est dans le Chat, est annoncée par un message.
#[test]
fn auto_mode_review_then_request_reaches_the_user() {
    let _gpu = gpu();
    let (server, mut h, root, _cleanup) = open("auto_wait");
    new_session(&mut h, "Ouvrir un dossier", &root, None);
    let id = sessions(&server)[0].str_of("id").to_owned();
    server.api().patch(&format!("/api/code/sessions/{id}"), &serde_json::json!({ "mode": "acceptEdits", "title": "Rangement" })).expect("mode Auto");
    settle(&mut h, "mode Auto", |h| label_exists(h, "Mode de permission : Auto"));

    send(&mut h, "exécute le script");
    settle(&mut h, "jugement en cours", |h| has_text(h, "Le mode Auto vérifie cette action…"));
    assert!(!has_text(&h, "En attente de votre autorisation"), "rien à autoriser pendant le jugement");
    capture_now(&mut h, "code-22-auto-jugement");
    settle(&mut h, "carte de permission", |h| has_text(h, "Le mode Auto a bloqué cette action") && label_exists(h, "Oui"));
    assert!(!has_text(&h, "Le mode Auto vérifie cette action…"));
    assert!(!toasted(&h, "attend votre autorisation"), "carte à l'écran : pas de message en plus");
    capture(&mut h, "code-23-auto-demande");
    click(&mut h, "Oui");
    settle(&mut h, "tour terminé", |h| !label_exists(h, "Stop") && root.join("dossier-script").is_dir());
    assert!(!has_text(&h, "Le mode Auto vérifie cette action…"));

    // Même chose, parti dans le Chat pendant le jugement.
    send(&mut h, "exécute le script");
    settle(&mut h, "second jugement", |h| has_text(h, "Le mode Auto vérifie cette action…"));
    h.get_by_label("Chat").click();
    settle(&mut h, "mode Chat", |h| label_exists(h, "Nouvelle discussion"));
    settle(&mut h, "demande annoncée", |h| toasted(h, "Rangement\u{a0}» : Hector attend votre autorisation."));
    capture(&mut h, "code-24-demande-annoncee");
    h.get_by_label("Code").click();
    settle(&mut h, "carte retrouvée", |h| label_exists(h, "Oui") && has_text(h, "Hector attend votre réponse ci-dessus"));
    assert_no_panic(&h);
}

/// Sessions sans dossier : depuis l'accueil (un clic) ou la boîte « Nouvelle session »
/// (« Sans dossier », aucun chemin à donner) ; chacune a son espace, elles se rangent dans
/// un seul groupe « Sans dossier », et leur suppression efface leurs espaces.
#[test]
fn sessions_without_folder() {
    let _gpu = gpu();
    let (server, mut h, _root, _cleanup) = open("scratch");
    settle(&mut h, "liste des sessions lue", |h| has_text(h, "Aucune session. Ouvrez un dossier pour commencer."));

    // --- Depuis l'accueil : un clic ------------------------------------------------------
    click(&mut h, "Session sans dossier");
    settle(&mut h, "session sans dossier ouverte", |h| label_exists(h, COMPOSER) && has_text(h, "Sans dossier"));
    assert!(label_exists(&h, "Sessions sans dossier"), "groupe de la barre latérale");
    let first = sessions(&server);
    assert_eq!(first.len(), 1);
    assert!(first[0].bool_of("scratch"));
    let space_a = PathBuf::from(first[0].str_of("root"));
    assert!(space_a.is_dir(), "espace créé : {}", space_a.display());
    capture(&mut h, "code-22-session-sans-dossier");

    // --- Depuis la boîte « Nouvelle session » --------------------------------------------
    click(&mut h, "Nouvelle session");
    settle(&mut h, "boîte « Nouvelle session »", |h| label_exists(h, "Créer la session") && label_exists(h, "Sans dossier"));
    h.get_by_role_and_label(egui::Role::Tab, "Sans dossier").click();
    settle(&mut h, "choix « Sans dossier »", |h| !label_exists(h, "Dossier") && has_text(h, "espace vide qui n’appartient qu’à cette session"));
    capture(&mut h, "code-23-boite-sans-dossier");
    click(&mut h, "Créer la session");
    until_server(&mut h, "deuxième session sans dossier", || sessions(&server).len() == 2);
    settle(&mut h, "boîte fermée", |h| !label_exists(h, "Créer la session"));
    let list = sessions(&server);
    let space_b = list.iter().map(|s| PathBuf::from(s.str_of("root"))).find(|p| p != &space_a).expect("autre espace");
    assert!(list.iter().all(|s| s.bool_of("scratch")));
    assert_eq!(h.query_all_by_label("Sessions sans dossier").count(), 1, "un seul groupe pour les deux");

    // --- Suppression du groupe : les espaces partent avec les sessions ---------------------
    click(&mut h, "Supprimer les sessions sans dossier");
    settle(&mut h, "confirmation", |h| label_exists(h, "Confirmer la suppression du dossier") && has_text(h, "Leurs espaces de travail sont effacés avec elles."));
    click(&mut h, "Supprimer les sessions");
    until_server(&mut h, "sessions supprimées", || sessions(&server).is_empty());
    let deadline = Instant::now() + Duration::from_secs(10);
    while space_a.exists() || space_b.exists() {
        assert!(Instant::now() < deadline, "espaces de travail non effacés");
        h.step();
        std::thread::sleep(Duration::from_millis(30));
    }
    settle(&mut h, "retour à l'accueil", |h| label_exists(h, "Ouvrir un dossier") && !label_exists(h, COMPOSER));
    assert_no_panic(&h);
}

#[test]
fn memory_bypass_add_dir_queue_and_interrupt() {
    let _gpu = gpu();
    let (server, mut h, root, _cleanup) = open("dialogs");
    new_session(&mut h, "Ouvrir un dossier", &root, None);
    let id = sessions(&server)[0].str_of("id").to_owned();
    let mode_of = |server: &FixtureServer| session(server, &id).get("session").map(|s| s.str_of("mode").to_owned()).unwrap_or_default();

    // --- Mémoire du projet : HECTOR.md créé depuis le dialogue --------------------------
    click(&mut h, "Mémoire du projet (HECTOR.md)");
    settle(&mut h, "fichiers mémoire", |h| label_exists(h, "Contenu du fichier mémoire"));
    h.get_by_label("Contenu du fichier mémoire").focus();
    h.step();
    h.step();
    h.get_by_label("Contenu du fichier mémoire").type_text("# Notes\n\nTests avec cargo test.");
    h.step();
    capture(&mut h, "code-18-memoire");
    click(&mut h, "Enregistrer");
    until_server(&mut h, "HECTOR.md écrit", || std::fs::read_to_string(root.join("HECTOR.md")).is_ok_and(|t| t.contains("Tests avec cargo test.")));
    settle(&mut h, "enregistré", |h| h.query_all_by_label_contains("Enregistré : ").next().is_some());
    click(&mut h, "Fermer");
    settle(&mut h, "dialogue fermé", |h| !label_exists(h, "Contenu du fichier mémoire"));

    // --- « Sans permissions » : confirmation (annuler, puis accepter) -----------------------
    click(&mut h, "Mode de permission : Normal");
    settle(&mut h, "menu des modes", |h| label_exists(h, "Sans permissions"));
    click(&mut h, "Sans permissions");
    settle(&mut h, "confirmation", |h| label_exists(h, "Passer en « Sans permissions »"));
    capture(&mut h, "code-19-confirmation-sans-permissions");
    click(&mut h, "Annuler");
    settle(&mut h, "annulé", |h| !label_exists(h, "Passer en « Sans permissions »"));
    assert_eq!(mode_of(&server), "default", "annuler : rien ne change");
    send(&mut h, "/mode bypass");
    settle(&mut h, "confirmation (/mode)", |h| label_exists(h, "Passer en « Sans permissions »"));
    click(&mut h, "Passer en « Sans permissions »");
    until_server(&mut h, "mode sans permissions", || mode_of(&server) == "bypassPermissions");
    settle(&mut h, "mode affiché", |h| label_exists(h, "Mode de permission : Sans permissions"));
    capture(&mut h, "code-20-sans-permissions");

    // --- Dossier de travail introuvable : bandeau d'erreur ----------------------------------
    send(&mut h, r"/add-dir C:\dossier\introuvable\hector");
    settle(&mut h, "bandeau d'erreur", |h| label_exists(h, "Fermer"));
    capture(&mut h, "code-21-bandeau-erreur");
    click(&mut h, "Fermer");
    settle(&mut h, "bandeau fermé", |h| !label_exists(h, "Fermer"));

    // --- /add-dir : dialogue, navigateur de dossiers du serveur, ajout ----------------------
    let extra = root.parent().unwrap().join("partage");
    std::fs::create_dir_all(&extra).unwrap();
    send(&mut h, "/add-dir");
    settle(&mut h, "dialogue d'ajout", |h| label_exists(h, "Ajouter le dossier") && label_exists(h, "Dossier"));
    click(&mut h, "Naviguer dans les dossiers");
    settle(&mut h, "navigateur", |h| label_exists(h, "Choisir ce dossier") && label_exists(h, "Dossier parent") && !has_text(h, "Chargement…"));
    capture(&mut h, "code-22-navigateur-dossiers");
    h.get_by_role_and_label(egui::Role::TextInput, "Dossier").focus();
    h.step();
    h.step();
    h.get_by_role_and_label(egui::Role::TextInput, "Dossier").type_text(&extra.display().to_string());
    h.step();
    click(&mut h, "Ajouter le dossier");
    until_server(&mut h, "dossier ajouté", || session(&server, &id).get("session").is_some_and(|s| s.arr_of("dirs").len() == 1));
    settle(&mut h, "pastille du dossier", |h| label_exists(h, "+1 dossier") && !label_exists(h, "Ajouter le dossier"));

    // --- File d'attente pendant un tour, retrait, puis Échap ---------------------------------
    send(&mut h, "réponds lentement s’il te plaît");
    settle(&mut h, "tour en cours", |h| label_exists(h, "Stop"));
    send(&mut h, "message suivant en file");
    settle(&mut h, "file affichée", |h| label_exists(h, "Retirer de la file") && has_text(h, "En file :"));
    capture(&mut h, "code-23-file-attente");
    click(&mut h, "Retirer de la file");
    settle(&mut h, "file vidée", |h| !label_exists(h, "Retirer de la file"));
    h.get_by_label(COMPOSER).focus();
    h.step();
    h.step();
    h.key_press(Key::Escape);
    until_server(&mut h, "tour interrompu", || !session(&server, &id).bool_of("busy"));
    settle(&mut h, "interrompu dans l'interface", |h| !label_exists(h, "Stop"));
    capture(&mut h, "code-24-interrompu");
    assert_no_panic(&h);
}

/// Session de la graine `tasks` : tâches dans le registre de fond du serveur, worktree,
/// tâches planifiées. Événement diffusé à la session (comme le ferait un outil).
const TASKS_SESSION: &str = "s-taches";

fn emit(server: &FixtureServer, event: Value) {
    server.api().post(&format!("/fake/emit/{TASKS_SESSION}"), &event).expect("événement de test");
}

fn task_status(server: &FixtureServer, id: &str) -> String {
    let v = server.api().get(&format!("/api/code/sessions/{TASKS_SESSION}/tasks")).expect("tâches");
    v.arr_of("tasks").iter().find(|t| t.str_of("id") == id).map(|t| t.str_of("status").to_owned()).unwrap_or_default()
}

#[test]
fn background_tasks_worktree_and_notifications() {
    let _gpu = gpu();
    let (server, mut h, _root, _cleanup) = open_with("tasks", "demo+code+tasks");
    settle(&mut h, "session listée", |h| label_exists(h, "Refonte avec tâches"));
    click(&mut h, "Refonte avec tâches");
    // En-tête : pastille du worktree, bouton des tâches avec le nombre en cours.
    settle(&mut h, "en-tête de la session", |h| label_exists(h, "Worktree : hector/essai-paiement") && label_exists(h, "Tâches en arrière-plan : 1 en cours"));
    capture(&mut h, "code-30-entete-worktree-taches");

    // --- Panneau : tâches (genre, statut, durée, activité) et tâches planifiées ---------------
    click(&mut h, "Tâches en arrière-plan : 1 en cours");
    settle(&mut h, "panneau des tâches", |h| label_exists(h, "Détails de « npm run dev »") && has_text(h, "Du lundi au vendredi à 9 h"));
    assert!(label_exists(&h, "Arrêter « npm run dev »"), "commande en cours : arrêtable");
    assert!(!label_exists(&h, "Arrêter « explorateur »"), "agent terminé : rien à arrêter");
    for t in ["explorateur", "Surveiller les journaux du serveur", "Surveille les fichiers du projet", "En échec", "Terminée", "Prochaine exécution", "Une fois, le ", "« Vérifie la CI et résume les échecs éventuels. »", "0 9 * * 1-5"] {
        assert!(has_text(&h, t), "« {t} » absent du panneau");
    }
    assert!(h.query_all_by_label_contains("Agent · Explore · 12 étapes · 45 s").next().is_some());
    capture(&mut h, "code-31-panneau-taches");

    // --- Détail d'un agent terminé : rapport en Markdown, sortie récente ------------------------
    click(&mut h, "Détails de « explorateur »");
    settle(&mut h, "détail de l'agent", |h| has_text(h, "Module de paiement") && has_text(h, "Read src/paiement.rs"));
    assert!(label_exists(&h, "Ouvrir le fichier de sortie"));
    assert!(!label_exists(&h, "Arrêter"), "tâche terminée");
    capture(&mut h, "code-32-detail-agent");
    h.key_press(Key::Escape);
    settle(&mut h, "détail fermé", |h| !has_text(h, "Read src/paiement.rs"));

    // --- Commande en cours : sortie, arrêt depuis le détail -------------------------------------
    click(&mut h, "Tâches en arrière-plan : 1 en cours");
    settle(&mut h, "panneau rouvert", |h| label_exists(h, "Détails de « npm run dev »"));
    click(&mut h, "Détails de « npm run dev »");
    settle(&mut h, "détail de la commande", |h| has_text(h, "ready in 312 ms") && label_exists(h, "Arrêter"));
    capture(&mut h, "code-33-detail-commande");
    click(&mut h, "Arrêter");
    until_server(&mut h, "commande arrêtée", || task_status(&server, "shell_1") == "killed");
    settle(&mut h, "arrêt affiché", |h| label_exists(h, "Tâches en arrière-plan") && has_text(h, "Arrêtée") && !label_exists(h, "Arrêter"));
    capture(&mut h, "code-34-commande-arretee");
    h.key_press(Key::Escape);
    settle(&mut h, "détail fermé", |h| !has_text(h, "ready in 312 ms"));

    // --- Fin de tâche notifiée au modèle : tour autonome, ni historique ni retour en arrière -------
    until_server(&mut h, "tour autonome", || {
        let s = session(&server, TASKS_SESSION);
        !s.bool_of("busy") && s.arr_of("messages").iter().any(|m| m.str_of("kind") == "notification") && s.arr_of("messages").len() >= 2
    });
    settle(&mut h, "tour autonome affiché", |h| !label_exists(h, "Stop") && has_text(h, "Ceci est une réponse du modèle de test"));
    capture(&mut h, "code-35-tour-autonome");
    h.get_by_label(COMPOSER).focus();
    h.step();
    h.step();
    h.key_press(Key::ArrowUp);
    h.step();
    h.step();
    assert!(composer_text(&h).is_empty(), "une notification n'est pas une saisie de l'utilisateur");
    h.key_press(Key::Escape);
    h.step();
    h.key_press(Key::Escape);
    settle(&mut h, "retour en arrière sans candidat", |h| has_text(h, "Aucun message dans cette session."));
    h.key_press(Key::Escape);
    settle(&mut h, "dialogue fermé", |h| !has_text(h, "Aucun message dans cette session."));

    // --- Notification de bureau (PushNotification) ------------------------------------------------
    emit(&server, serde_json::json!({ "type": "push", "title": "Build terminé", "message": "Les 42 tests passent." }));
    settle(&mut h, "notification affichée", |h| has_text(h, "Build terminé — Les 42 tests passent."));
    capture(&mut h, "code-36-notification-bureau");

    // --- Tâches planifiées supprimées depuis le panneau (/crons delete) ----------------------------
    click(&mut h, "Tâches en arrière-plan");
    settle(&mut h, "panneau", |h| label_exists(h, "Supprimer la tâche planifiée « Du lundi au vendredi à 9 h »"));
    click(&mut h, "Supprimer la tâche planifiée « Du lundi au vendredi à 9 h »");
    until_server(&mut h, "tâche planifiée supprimée", || session(&server, TASKS_SESSION).arr_of("crons").len() == 1);
    settle(&mut h, "liste à jour", |h| !has_text(h, "Du lundi au vendredi à 9 h") && has_text(h, "Une fois, le "));
    let one_shot = h.query_all_by_label_contains("Supprimer la tâche planifiée « Une fois").next().map(|n| n.accesskit_node().label().unwrap_or_default()).expect("seconde tâche");
    click(&mut h, &one_shot);
    settle(&mut h, "plus de tâche planifiée", |h| has_text(h, "Aucune tâche planifiée."));
    // Sortie du worktree : la pastille disparaît.
    emit(&server, serde_json::json!({ "type": "worktree", "worktree": null }));
    settle(&mut h, "worktree quitté", |h| !label_exists(h, "Worktree : hector/essai-paiement"));
    capture(&mut h, "code-37-panneau-sans-planification");
    h.key_press(Key::Escape);
    settle(&mut h, "panneau fermé", |h| !has_text(h, "Aucune tâche planifiée."));
    assert_no_panic(&h);
}

/// Répondre à une partie d'un message : la sélection fait apparaître le bouton sur ce
/// message, et la citation arrive en tête de la zone de saisie.
#[test]
fn agent_exchanges_window() {
    // n° 50 : un sous-agent lancé par l'agent principal ; sa consigne est lisible dans le
    // bloc, « Voir les échanges » ouvre son fil (consigne, texte, appel, rapport) enregistré
    // par le serveur, et le bouton de l'en-tête rouvre la fenêtre.
    let _gpu = gpu();
    let (server, mut h, root, _cleanup) = open("agents");
    new_session(&mut h, "Ouvrir un dossier", &root, None);
    send(&mut h, "Délègue la lecture du fichier à un sous-agent.");
    settle(&mut h, "tour terminé", |h| has_text(h, "Le sous-agent a lu le fichier."));
    for t in ["Consigne de l’agent principal", "Lis le fichier LISEZMOI.md et résume-le en une phrase."] {
        assert!(has_text(&h, t), "« {t} » absent du bloc Agent");
    }
    let id = sessions(&server)[0].str_of("id").to_owned();
    let agents = server.api().get(&format!("/api/code/sessions/{id}/agents")).expect("agents");
    let list = agents["agents"].as_array().cloned().unwrap_or_default();
    assert_eq!(list.len(), 1, "{agents}");
    assert_eq!(list[0].str_of("status"), "completed");

    click(&mut h, "Voir les échanges");
    settle(&mut h, "fil du sous-agent", |h| has_text(h, "Agent principal → agent_1 · consigne") && has_text(h, "agent_1 → Agent principal · rapport"));
    for t in ["agent_1 écrit", "Je lis le fichier demandé.", "J’ai lu LISEZMOI.md : il présente le projet."] {
        assert!(has_text(&h, t), "« {t} » absent du fil");
    }
    assert!(h.query_all_by_label_contains("Read").next().is_some(), "appel Read du sous-agent");
    capture(&mut h, "code-agents-echanges");
    click(&mut h, "Fermer");
    settle(&mut h, "fenêtre fermée", |h| !has_text(h, "Agent principal → agent_1 · consigne"));
    // En-tête : la fenêtre des échanges de la session, sur le sous-agent le plus récent.
    click(&mut h, "Échanges entre agents");
    settle(&mut h, "fenêtre rouverte", |h| has_text(h, "Agent principal → agent_1 · consigne") && label_exists(h, "Agent agent_1"));
    assert_no_panic(&h);
}

#[test]
fn replying_to_a_selected_excerpt_quotes_it() {
    let _gpu = gpu();
    let (server, mut h, root, _cleanup) = open("quote");
    new_session(&mut h, "Nouvelle session", &root, None);
    let id = sessions(&server)[0].str_of("id").to_owned();
    send(&mut h, "lis le fichier LISEZMOI.md");
    until_server(&mut h, "fin du tour de lecture", || {
        let s = session(&server, &id);
        !s.bool_of("busy") && s.arr_of("messages").len() == 2
    });
    settle(&mut h, "tour terminé", |h| !label_exists(h, "Stop") && label_exists(h, "Envoyer"));
    let action = hector_core::quote::ACTION;
    assert!(!label_exists(&h, action), "bouton de citation montré sans sélection");

    // Sélection dans la réponse d'Hector.
    select_text(&mut h, "il présente le projet");
    settle(&mut h, "bouton de citation", |h| label_exists(h, action));
    assert_eq!(h.query_all_by_label(action).count(), 1, "le bouton doit être sur le message sélectionné seulement");
    capture(&mut h, "code-25-extrait-selectionne");

    h.get_by_label(action).click();
    let card = |h: &Harness<'_, HectorApp>| quote_cards(h, "il présente le projet");
    settle(&mut h, "extrait joint", |h| !label_exists(h, action) && card(h) == 1);
    assert_eq!(composer_text(&h), "", "l'extrait ne va plus dans le texte de la saisie");
    capture(&mut h, "code-26-extrait-joint");
    // Une commande « ! » part seule : l'extrait reste joint pour la demande suivante.
    send(&mut h, "!echo seul");
    until_server(&mut h, "commande exécutée", || session(&server, &id).arr_of("messages").len() >= 3);
    settle(&mut h, "commande terminée", |h| !label_exists(h, "Stop") && label_exists(h, "Envoyer"));
    assert_eq!(card(&h), 1, "l'extrait doit rester joint après une commande");
    // La demande ordinaire l'emporte, en citation en tête ; la transcription le remontre en carte.
    send(&mut h, "Résume-le en trois mots.");
    until_server(&mut h, "demande avec l'extrait", || {
        session(&server, &id).arr_of("messages").iter().any(|m| m.str_of("content").contains("Résume-le en trois mots."))
    });
    let sent = session(&server, &id).arr_of("messages").iter().map(|m| m.str_of("content").to_owned()).find(|c| c.contains("Résume-le en trois mots.")).unwrap();
    assert!(sent.starts_with("> ") && sent.contains("il présente le projet"), "extrait perdu à l'envoi : {sent:?}");
    assert!(sent.contains("il présente le projet.\n\nRésume-le en trois mots."), "{sent:?}");
    let echo = session(&server, &id).arr_of("messages").iter().map(|m| m.str_of("content").to_owned()).find(|c| c.contains("echo seul")).unwrap();
    assert!(!echo.contains("> "), "la commande est partie sans l'extrait : {echo:?}");
    settle(&mut h, "carte dans la transcription", |h| card(h) == 1 && composer_text(h).is_empty() && has_text(h, "Résume-le en trois mots."));
    assert!(!has_text(&h, "> J’ai lu"), "la citation Markdown ne doit pas s'afficher brute");
    settle(&mut h, "tour terminé", |h| !label_exists(h, "Stop") && label_exists(h, "Envoyer"));
    capture(&mut h, "code-26b-extrait-dans-la-demande");

    // La demande de l'utilisateur se cite aussi.
    select_text(&mut h, "lis le fichier LISEZMOI.md");
    settle(&mut h, "bouton de citation sur la demande", |h| label_exists(h, action));
    capture(&mut h, "code-27-extrait-demande");

    // Clic droit sur la sélection, aussitôt faite et sans bouger la souris : menu
    // « Joindre comme contexte » · « Copier ».
    let menu_item = |h: &Harness<'_, HectorApp>, label: &str| h.query_by_role_and_label(egui::accesskit::Role::MenuItem, label).is_some();
    select_then_right_click(&mut h, "lis le fichier LISEZMOI.md");
    settle(&mut h, "menu du clic droit", |h| menu_item(h, action) && menu_item(h, hector_core::quote::COPY));
    capture(&mut h, "code-27b-menu-clic-droit");
    h.get_by_role_and_label(egui::accesskit::Role::MenuItem, action).click();
    settle(&mut h, "extrait joint depuis le menu", |h| quote_cards(h, "lis le fichier LISEZMOI.md") == 1 && !menu_item(h, action) && !label_exists(h, action));
    assert_eq!(composer_text(&h), "", "l'extrait ne va pas dans le texte de la saisie");
    assert_no_panic(&h);
}

/// Fichier déposé sur la fenêtre (comme depuis l'explorateur).
#[derive(Debug)]
struct Dropped(PathBuf);

impl egui::DroppedFile for Dropped {
    fn path(&self) -> &std::path::Path {
        &self.0
    }

    fn bytes(&self) -> Result<Vec<u8>, String> {
        std::fs::read(&self.0).map_err(|e| e.to_string())
    }
}

/// Hector Code est un agent : un fichier joint pointe sur son emplacement. Une image
/// déposée s'affiche en miniature et part avec son chemin ; un autre fichier devient une
/// mention du chemin, sans copie. Le modèle reçoit les deux chemins (scénario
/// `demo+code+files` : dernière requête du faux fournisseur).
#[test]
fn joined_files_point_to_where_they_are() {
    let _gpu = gpu();
    let (server, mut h, root, _cleanup) = open_with("joindre", "demo+code+files");
    new_session(&mut h, "Nouvelle session", &root, None);
    let id = sessions(&server)[0].str_of("id").to_owned();
    let elsewhere = root.parent().unwrap().join("Ailleurs");
    std::fs::create_dir_all(&elsewhere).unwrap();
    let photo = elsewhere.join("photo de test.png");
    let mut img = image::RgbaImage::new(64, 40);
    for (x, y, p) in img.enumerate_pixels_mut() {
        *p = image::Rgba([200 - x as u8, 120 + y as u8, 90, 255]);
    }
    img.save(&photo).unwrap();
    let pdf = elsewhere.join("rapport.pdf");
    std::fs::write(&pdf, b"%PDF-1.4\n% faux\n").unwrap();

    // Dépôt sur la fenêtre : miniature pour l'image, mention pour le PDF.
    for p in [&photo, &pdf] {
        h.input_mut().dropped_files.push(std::sync::Arc::new(Dropped(p.clone())));
    }
    h.step();
    let pdf_token = hector_core::mentions::Mention::new(hector_core::mentions::MentionKind::File, pdf.display().to_string(), "rapport.pdf").token();
    settle(&mut h, "image et fichier joints", |h| label_exists(h, "Retirer l’image 1") && composer_text(h).contains(&pdf_token));
    assert!(label_exists(&h, "Joindre un fichier"));
    capture(&mut h, "code-28-fichiers-joints");
    h.get_by_label(COMPOSER).focus();
    h.step();
    h.step();
    h.get_by_label(COMPOSER).type_text("range ces fichiers");
    h.step();
    h.key_press(Key::Enter);
    h.step();
    until_server(&mut h, "tour terminé", || {
        let s = session(&server, &id);
        !s.bool_of("busy") && s.arr_of("messages").len() == 2
    });

    // Enregistré : l'image avec son fichier d'origine, le PDF en mention jointe.
    let s = session(&server, &id);
    let user = &s.arr_of("messages")[0];
    let atts = user.arr_of("attachments");
    assert_eq!(atts.len(), 1, "{user}");
    assert_eq!((atts[0].str_of("name"), atts[0].str_of("path")), ("photo de test.png", photo.to_str().unwrap()), "{user}");
    assert!(atts[0].str_of("dataUrl").starts_with("data:image/jpeg;base64,"));

    // Ce que le modèle a reçu : les deux chemins, rien du contenu du PDF.
    let last = server.api().get("/fixture/files/last").expect("requête du modèle");
    let sent = last.arr_of("messages").iter().rev().find(|m| m.str_of("role") == "user").cloned().unwrap_or_default();
    let text: String = sent.arr_of("content").iter().filter(|p| p.str_of("type") == "text").map(|p| p.str_of("text").to_owned()).collect();
    assert!(text.starts_with(&format!("{pdf_token} range ces fichiers")), "{text}");
    for needle in [
        format!("<attached_file path=\"{}\"", pdf.display()),
        "The user attached this file. It stays where it is".to_owned(),
        "<attached_images>".to_owned(),
        format!("- photo de test.png: {}", photo.display()),
    ] {
        assert!(text.contains(&needle), "« {needle} » absent de ce que le modèle a reçu :\n{text}");
    }
    assert!(!text.contains("% faux"), "le PDF n'est pas recopié : {text}");
    assert_eq!(sent.arr_of("content").iter().filter(|p| p.str_of("type") == "image_url").count(), 1, "{sent}");
    settle(&mut h, "tour affiché", |h| !label_exists(h, "Stop") && label_exists(h, "Envoyer") && label_exists(h, "photo de test.png"));
    capture(&mut h, "code-29-fichiers-envoyes");
    assert_no_panic(&h);
}

/// File d'attente : « Envoyer maintenant » coupe le tour en cours et ouvre celui de la
/// saisie ; le reste de la file attend la fin de ce nouveau tour.
#[test]
fn sending_a_queued_message_now_cuts_the_turn() {
    let _gpu = gpu();
    let (server, mut h, root, _cleanup) = open("push");
    new_session(&mut h, "Ouvrir un dossier", &root, None);
    let id = sessions(&server)[0].str_of("id").to_owned();
    let messages = |server: &FixtureServer| -> Vec<(String, String)> {
        let s = session(server, &id);
        s.arr_of("messages").iter().filter(|m| m.str_of("kind") != "notice").map(|m| (m.str_of("role").to_owned(), m.str_of("content").to_owned())).collect()
    };

    // Réponse lente : deux saisies attendent dans la file.
    send(&mut h, "réponds lentement s’il te plaît");
    settle(&mut h, "tour en cours", |h| label_exists(h, "Stop"));
    send(&mut h, "plus tard, le reste");
    send(&mut h, "!echo tout-de-suite");
    settle(&mut h, "file affichée", |h| h.query_all_by_label("Envoyer maintenant").count() == 2 && has_text(h, "En file :"));
    capture(&mut h, "code-41-file-envoyer-maintenant");

    // La seconde part tout de suite : le tour lent s'arrête, la première reste en file.
    h.query_all_by_label("Envoyer maintenant").last().unwrap().click();
    h.step();
    until_server(&mut h, "commande lancée à la place du tour", || messages(&server).iter().any(|(_, c)| c.contains("tout-de-suite")));
    settle(&mut h, "tour coupé affiché", |h| has_text(h, "tout-de-suite"));
    capture(&mut h, "code-42-tour-coupe");

    // Puis la première part d'elle-même, à la fin de ce nouveau tour.
    until_server(&mut h, "fin des tours", || {
        let list = messages(&server);
        list.len() == 5 && !session(&server, &id).bool_of("busy")
    });
    settle(&mut h, "tours terminés", |h| !label_exists(h, "Stop") && !has_text(h, "En file :"));
    let list = messages(&server);
    assert_eq!(list.iter().map(|(r, _)| r.as_str()).collect::<Vec<_>>(), ["user", "assistant", "user", "user", "assistant"], "{list:?}");
    assert!(list[2].1.contains("tout-de-suite") && list[3].1.starts_with("plus tard, le reste"), "{list:?}");
    assert_eq!(composer_text(&h), "", "rien ne revient dans la saisie");
    capture(&mut h, "code-43-apres-la-coupure");
    assert_no_panic(&h);
}

/// Thème sombre : accueil, boîte « Nouvelle session », tour de lecture, demande de
/// permission (carte et diff), écriture acceptée, menus « / » et des modèles, puis
/// en-tête avec worktree et panneau des tâches.
#[test]
fn dark_theme_workspace() {
    let _gpu = gpu();
    let (server, mut h, root, _cleanup) = open_in("dark", "demo+code", egui::Theme::Dark);
    settle(&mut h, "liste des sessions lue", |h| has_text(h, "Aucune session. Ouvrez un dossier pour commencer."));
    assert!(hector_core::theme::is_dark());
    capture(&mut h, "dark-code-00-accueil");
    new_session(&mut h, "Ouvrir un dossier", &root, Some("dark-code-01-nouvelle-session"));
    let id = sessions(&server)[0].str_of("id").to_owned();
    send(&mut h, "lis le fichier LISEZMOI.md");
    until_server(&mut h, "fin du tour de lecture", || {
        let s = session(&server, &id);
        !s.bool_of("busy") && s.arr_of("messages").len() == 2
    });
    settle(&mut h, "tour terminé", |h| !label_exists(h, "Stop") && label_exists(h, "Envoyer"));
    capture(&mut h, "dark-code-02-tour-lecture");
    send(&mut h, "écris le fichier bonjour.txt");
    settle(&mut h, "demande de permission", |h| has_text(h, "Hector attend votre réponse ci-dessus") && label_exists(h, "Oui"));
    capture(&mut h, "dark-code-03-demande-permission");
    click(&mut h, "Oui");
    until_server(&mut h, "écriture acceptée", || root.join("bonjour.txt").exists() && !session(&server, &id).bool_of("busy"));
    settle(&mut h, "tour terminé", |h| !label_exists(h, "Stop") && !has_text(h, "Hector attend votre réponse ci-dessus"));
    capture(&mut h, "dark-code-04-ecriture-acceptee");
    h.get_by_label(COMPOSER).focus();
    h.step();
    h.get_by_label(COMPOSER).type_text("/");
    settle(&mut h, "menu des commandes", |h| label_exists(h, "Commandes") && label_exists(h, "/help"));
    capture(&mut h, "dark-code-05-menu-commandes");
    h.get_by_label(COMPOSER).type_text("model");
    settle(&mut h, "commandes filtrées", |h| label_exists(h, "/model") && !label_exists(h, "/help"));
    h.key_press(Key::Enter);
    settle(&mut h, "menu des modèles", |h| label_exists(h, "Filtrer les modèles") && label_exists(h, "autre-modele"));
    capture(&mut h, "dark-code-06-menu-modeles");
    h.key_press(Key::Escape);
    settle(&mut h, "menu fermé", |h| !label_exists(h, "Filtrer les modèles"));
    assert!(hector_core::theme::is_dark());
    assert_no_panic(&h);
}

/// Thème sombre : pastille du worktree, tâches en arrière-plan et leur panneau.
#[test]
fn dark_theme_background_tasks() {
    let _gpu = gpu();
    let (_server, mut h, _root, _cleanup) = open_in("dark_tasks", "demo+code+tasks", egui::Theme::Dark);
    settle(&mut h, "session listée", |h| label_exists(h, "Refonte avec tâches"));
    click(&mut h, "Refonte avec tâches");
    settle(&mut h, "en-tête de la session", |h| label_exists(h, "Worktree : hector/essai-paiement") && label_exists(h, "Tâches en arrière-plan : 1 en cours"));
    capture(&mut h, "dark-code-30-entete-worktree-taches");
    click(&mut h, "Tâches en arrière-plan : 1 en cours");
    settle(&mut h, "panneau des tâches", |h| label_exists(h, "Détails de « npm run dev »") && has_text(h, "Du lundi au vendredi à 9 h"));
    capture(&mut h, "dark-code-31-panneau-taches");
    assert_no_panic(&h);
}

/// Questions à côté (« /btw ») : tapées dans la saisie ou dans leur panneau, pendant un tour
/// sans l'interrompre ; réponses dans le panneau, jamais dans la conversation ; effacement,
/// fermeture, réouverture par l'en-tête.
#[test]
fn side_questions_with_btw() {
    let _gpu = gpu();
    let (server, mut h, root, _cleanup) = open("btw");
    new_session(&mut h, "Nouvelle session", &root, None);
    let id = sessions(&server)[0].str_of("id").to_owned();
    send(&mut h, "lis le fichier LISEZMOI.md");
    until_server(&mut h, "fin du premier tour", || {
        let s = session(&server, &id);
        !s.bool_of("busy") && s.arr_of("messages").len() == 2
    });
    settle(&mut h, "tour terminé", |h| !label_exists(h, "Stop") && label_exists(h, "Envoyer"));
    let btw = |server: &FixtureServer| server.api().get(&format!("/api/code/sessions/{id}/btw")).expect("questions à côté");

    // /btw dans la saisie : panneau ouvert, réponse en flux, rien dans la conversation.
    send(&mut h, "/btw Que contient le projet ?");
    settle(&mut h, "réponse à côté", |h| has_text(h, "Réponse à côté : Que contient le projet ?"));
    assert!(label_exists(&h, "Fermer les questions à côté"), "panneau ouvert");
    assert!(composer_text(&h).is_empty(), "saisie vidée");
    assert_eq!(btw(&server).arr_of("exchanges").len(), 1);
    assert_eq!(session(&server, &id).arr_of("messages").len(), 2, "rien d’ajouté à la conversation");
    capture(&mut h, "code-btw-01-reponse");

    // Question de suivi dans le panneau, pendant un tour lent : il continue.
    send(&mut h, "réponds lentement");
    settle(&mut h, "tour en cours", |h| label_exists(h, "Stop"));
    h.get_by_label("Question à côté").focus();
    h.step();
    h.step();
    h.get_by_label("Question à côté").type_text("Et pendant ce temps ?");
    h.step();
    h.key_press(Key::Enter);
    h.step();
    settle(&mut h, "réponse pendant le tour", |h| has_text(h, "Réponse à côté : Et pendant ce temps ?"));
    assert!(session(&server, &id).bool_of("busy"), "le tour continue pendant la question à côté");
    capture(&mut h, "code-btw-02-pendant-un-tour");
    until_server(&mut h, "fin du tour lent", || !session(&server, &id).bool_of("busy"));
    assert_eq!(btw(&server).arr_of("exchanges").len(), 2);
    let done = session(&server, &id);
    let messages = done.arr_of("messages");
    assert_eq!(messages.len(), 4, "deux tours, sans les questions à côté");
    assert!(!serde_json::to_string(messages).unwrap().contains("pendant ce temps"));

    // Effacer, fermer, rouvrir par l'en-tête.
    click(&mut h, "Effacer les questions à côté");
    until_server(&mut h, "questions effacées", || btw(&server).arr_of("exchanges").is_empty());
    settle(&mut h, "panneau vide", |h| has_text(h, "Une question à côté ?"));
    capture(&mut h, "code-btw-03-vide");
    click(&mut h, "Fermer les questions à côté");
    settle(&mut h, "panneau fermé", |h| !label_exists(h, "Fermer les questions à côté"));
    click(&mut h, "Questions à côté");
    settle(&mut h, "panneau rouvert", |h| label_exists(h, "Fermer les questions à côté"));
    assert_no_panic(&h);
}
