//! Mode Chat contre le vrai serveur (données jetables) : barre latérale,
//! discussion riche, envoi en flux, arrêt, renommage/épingle, projets, actions
//! sur les messages, activité des outils et widgets, citation d'un extrait, file
//! d'attente et discussions qui répondent en parallèle, choix du modèle, recherche,
//! résumé d'une longue discussion.

mod support;

use egui::{Key, Modifiers};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use hector_core::JsonExt;
use hectorllm::HectorApp;
use serde_json::Value;
use support::*;

const SIZE: egui::Vec2 = egui::vec2(1280.0, 820.0);

fn open(tag: &str, scenario: &str) -> (FixtureServer, Harness<'static, HectorApp>) {
    let server = FixtureServer::start(tag, scenario);
    let mut h = harness(&server, SIZE);
    settle(&mut h, "discussion active chargée", |h| has_text(h, "Question rapide") && has_text(h, "15 h"));
    (server, h)
}

fn label_exists(h: &Harness<'_, HectorApp>, label: &str) -> bool {
    h.query_all_by_label(label).next().is_some()
}

/// Amène un élément à l'écran puis clique dessus.
fn click(h: &mut Harness<'_, HectorApp>, label: &str) {
    h.query_all_by_label(label).next().unwrap_or_else(|| panic!("« {label} » introuvable")).scroll_to_me();
    for _ in 0..4 {
        h.step();
    }
    h.query_all_by_label(label).next().unwrap().click();
    h.step();
}

/// Tape un message dans la zone de saisie puis Entrée.
fn send(h: &mut Harness<'_, HectorApp>, text: &str) {
    h.get_by_label("Votre message").focus();
    h.step();
    h.get_by_label("Votre message").type_text(text);
    h.step();
    h.key_press(Key::Enter);
    h.step();
}

fn conversation(server: &FixtureServer, id: &str) -> Value {
    server.api().get(&format!("/api/conversations/{id}")).expect("discussion")
}

fn conversations(server: &FixtureServer) -> Vec<Value> {
    server.api().get("/api/conversations").expect("liste").as_array().cloned().unwrap_or_default()
}

fn by_title<'a>(list: &'a [Value], title: &str) -> Option<&'a Value> {
    list.iter().find(|c| c.str_of("title") == title)
}

fn composer_text(h: &Harness<'_, HectorApp>) -> String {
    h.get_by_label("Votre message").value().unwrap_or_default()
}

fn select_all(h: &mut Harness<'_, HectorApp>) {
    h.key_combination_modifiers(Modifiers::COMMAND, &[Key::A]);
    h.step();
}

#[test]
fn sidebar_is_populated() {
    let _gpu = gpu();
    let (_server, mut h) = open("chat_sidebar", "demo");
    for t in ["Réponse riche en Markdown", "Site vitrine", "Thèse", "Nouvelle discussion", "Nouveau projet", "Réglages", "Chat", "Code"] {
        assert!(has_text(&h, t), "« {t} » absent");
    }
    // La discussion active (la plus récente, épinglée) est ouverte, son projet replié.
    assert!(has_text(&h, "15 h"), "réponse de « Question rapide »");
    assert!(!label_exists(&h, "Maquette de la page d’accueil"), "projet replié");
    assert!(has_text(&h, "Désépingler « Question rapide »"));
    // Déplier un projet.
    h.get_by_label("Site vitrine").click();
    settle(&mut h, "projet déplié", |h| label_exists(h, "Maquette de la page d’accueil"));
    assert!(label_exists(&h, "Nouvelle discussion dans « Site vitrine »"));
    // Ouvrir une discussion du projet : badge du projet dans l'en-tête.
    h.get_by_label("Maquette de la page d’accueil").click();
    settle(&mut h, "discussion du projet", |h| has_text(h, "Propose une structure de page."));
    assert!(h.query_all_by_label("Site vitrine").count() >= 2, "badge du projet dans l'en-tête");
    capture(&mut h, "chat-00-barre-laterale");
    // Zone utilisateur : ouvre les réglages (fenêtre de la coquille).
    h.get_by_label("Réglages").click();
    settle(&mut h, "réglages", |h| label_exists(h, "Fermer"));
    assert_no_panic(&h);
}

#[test]
fn rich_conversation_with_folded_reasoning() {
    let _gpu = gpu();
    let (_server, mut h) = open("chat_rich", "demo");
    h.get_by_label("Réponse riche en Markdown").click();
    settle(&mut h, "réponse riche", |h| has_text(h, "Plan proposé"));
    assert!(has_text(&h, "Raisonnement"), "raisonnement historique : libellé simple");
    assert!(!has_text(&h, "Je prépare un exemple complet."), "raisonnement replié");
    assert!(has_text(&h, "Une citation pour finir"));
    capture(&mut h, "chat-01-discussion-riche");
    h.get_by_label("Raisonnement").click();
    settle(&mut h, "raisonnement déplié", |h| has_text(h, "Je prépare un exemple complet."));
    capture(&mut h, "chat-02-raisonnement-deplie");
    assert_no_panic(&h);
}

#[test]
fn send_streams_until_done() {
    let _gpu = gpu();
    let (server, mut h) = open("chat_send", "demo");
    h.get_by_label("Nouvelle discussion").click();
    settle(&mut h, "discussion vide", |h| has_text(h, "Bonjour Alex"));
    capture(&mut h, "chat-03-accueil");
    send(&mut h, "Bonjour Hector, réfléchis puis réponds lentement");
    settle(&mut h, "réflexion en direct", |h| h.query_all_by_label_contains("Hector réfléchit").next().is_some());
    capture(&mut h, "chat-04-reflexion-en-direct");
    settle(&mut h, "réponse en cours", |h| label_exists(h, "Stop") && has_text(h, "Bien reçu"));
    capture(&mut h, "chat-05-flux-en-cours");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(40);
    while !(label_exists(&h, "Envoyer") && has_text(&h, "modèle de test.")) {
        assert!(std::time::Instant::now() < deadline, "la réponse ne se termine pas");
        h.step();
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(h.query_all_by_label_contains("A réfléchi pendant").next().is_some(), "durée de réflexion figée");
    assert!(has_text(&h, "Bonjour Hector, réfléchis puis réponds lentement"));
    capture(&mut h, "chat-06-reponse-terminee");
    // Le serveur a tout enregistré, puis donné un titre (affiché dans la barre).
    let provisional = "Bonjour Hector, réfléchis puis réponds lentement";
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    let conv = loop {
        let list = conversations(&server);
        let created = list.iter().find(|c| !c.str_of("id").starts_with("c-")).cloned().expect("discussion créée");
        if created.str_of("title") != provisional && created.str_of("title") != "Nouvelle conversation" {
            break created;
        }
        assert!(std::time::Instant::now() < deadline, "titre jamais généré");
        h.step();
        std::thread::sleep(std::time::Duration::from_millis(50));
    };
    let title = conv.str_of("title").to_owned();
    settle(&mut h, "titre généré affiché", |h| label_exists(h, &title));
    let full = conversation(&server, conv.str_of("id"));
    let msgs = full.arr_of("messages");
    assert_eq!(msgs.len(), 2);
    assert!(msgs[1].str_of("content").contains("Ceci est une réponse du modèle de test."));
    assert!(conv.i64_of("tokenCount").unwrap_or(0) > 0);
    assert_no_panic(&h);
}

#[test]
fn stop_a_slow_stream() {
    let _gpu = gpu();
    let (server, mut h) = open("chat_stop", "demo");
    send(&mut h, "Réponds très lentement s’il te plaît");
    settle(&mut h, "début du flux", |h| label_exists(h, "Stop") && has_text(h, "Bien reçu"));
    h.get_by_label("Stop").click();
    settle(&mut h, "flux arrêté", |h| label_exists(h, "Envoyer"));
    capture(&mut h, "chat-07-flux-arrete");
    assert!(!has_text(&h, "modèle de test."), "réponse coupée");
    // Le serveur garde la réponse partielle.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let full = conversation(&server, "c-court");
        let msgs = full.arr_of("messages");
        let last = msgs.last().cloned().unwrap_or_default();
        if msgs.len() == 4 && last.str_of("role") == "assistant" && last.str_of("content").starts_with("Bien reçu") {
            assert!(!last.str_of("content").contains("modèle de test."));
            break;
        }
        assert!(std::time::Instant::now() < deadline, "réponse partielle non enregistrée : {full}");
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert!(server.api().get("/api/health").is_ok());
    assert_no_panic(&h);
}

#[test]
fn rename_and_pin() {
    let _gpu = gpu();
    let (server, mut h) = open("chat_rename", "demo");
    h.get_by_label("Épingler « Réponse riche en Markdown »").click();
    settle(&mut h, "épinglée", |h| label_exists(h, "Désépingler « Réponse riche en Markdown »"));
    // Renommage : double-clic, tout sélectionner, nouveau titre, Entrée.
    let row = h.get_by_label("Réponse riche en Markdown");
    row.click();
    row.click();
    h.step();
    h.step();
    select_all(&mut h);
    h.root().type_text("Exemple Markdown");
    h.step();
    capture(&mut h, "chat-08-renommage");
    h.key_press(Key::Enter);
    settle(&mut h, "renommée", |h| label_exists(h, "Exemple Markdown"));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let list = conversations(&server);
        if let Some(c) = by_title(&list, "Exemple Markdown") {
            assert!(c.bool_of("pinned"), "épingle enregistrée");
            break;
        }
        assert!(std::time::Instant::now() < deadline, "titre non enregistré");
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    // Échap annule un renommage.
    let row = h.get_by_label("Question rapide");
    row.click();
    row.click();
    h.step();
    h.step();
    h.root().type_text(" brouillon");
    h.step();
    h.key_press(Key::Escape);
    settle(&mut h, "renommage annulé", |h| label_exists(h, "Question rapide"));
    assert!(!h.query_all_by_label_contains("brouillon").any(|_| true));
    capture(&mut h, "chat-09-epinglee-renommee");
    assert_no_panic(&h);
}

#[test]
fn new_project_then_edit_and_delete() {
    let _gpu = gpu();
    let (server, mut h) = open("chat_project", "demo");
    h.get_by_label("Nouveau projet").click();
    settle(&mut h, "fenêtre Projet", |h| label_exists(h, "Nom du projet") && label_exists(h, "Enregistrer"));
    select_all(&mut h);
    h.root().type_text("Roman policier");
    h.step();
    h.get_by_role_and_label(egui::accesskit::Role::MultilineTextInput, "Contexte partagé").focus();
    h.step();
    h.root().type_text("Ton sombre, phrases courtes.");
    h.step();
    capture(&mut h, "chat-10-nouveau-projet");
    h.get_by_label("Enregistrer").click();
    settle(&mut h, "projet créé", |h| label_exists(h, "Roman policier") && !label_exists(h, "Nom du projet"));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let project = loop {
        let list = server.api().get("/api/projects").unwrap();
        if let Some(p) = list.as_array().and_then(|a| a.iter().find(|p| p.str_of("name") == "Roman policier")).cloned() {
            break p;
        }
        assert!(std::time::Instant::now() < deadline, "projet non enregistré");
        std::thread::sleep(std::time::Duration::from_millis(100));
    };
    assert_eq!(project.str_of("context"), "Ton sombre, phrases courtes.");
    // Nouvelle discussion dans le projet.
    h.get_by_label("Roman policier").click();
    settle(&mut h, "projet déplié", |h| label_exists(h, "Nouvelle discussion dans « Roman policier »"));
    h.get_by_label("Nouvelle discussion dans « Roman policier »").click();
    settle(&mut h, "discussion du projet", |h| label_exists(h, "Nouvelle conversation"));
    capture(&mut h, "chat-11-projet-et-discussion");
    // Supprimer le projet : ses discussions disparaissent.
    h.get_by_label("Modifier le projet « Roman policier »").click();
    settle(&mut h, "fenêtre Projet", |h| label_exists(h, "Supprimer"));
    h.get_by_label("Supprimer").click();
    settle(&mut h, "projet supprimé", |h| !label_exists(h, "Roman policier") && !label_exists(h, "Nouvelle conversation"));
    assert_no_panic(&h);
}

#[test]
fn message_actions_regenerate_edit_fork_delete() {
    let _gpu = gpu();
    let (server, mut h) = open("chat_actions", "demo");
    // Régénérer la réponse de « Question rapide » (discussion active).
    h.get_by_label("Régénérer").click();
    settle(&mut h, "réponse régénérée", |h| has_text(h, "Bien reçu : « Quelle heure est-il à Tokyo ? »") && label_exists(h, "Envoyer"));
    // Modifier la question : la suite est remplacée.
    h.get_by_label("Modifier").click();
    settle(&mut h, "édition", |h| label_exists(h, "Annuler") && label_exists(h, "Enregistrer"));
    select_all(&mut h);
    h.root().type_text("Et à Paris ?");
    h.step();
    capture(&mut h, "chat-12-edition-message");
    h.key_press(Key::Enter);
    settle(&mut h, "réponse à la question modifiée", |h| has_text(h, "Bien reçu : « Et à Paris ? »") && label_exists(h, "Envoyer"));
    let full = conversation(&server, "c-court");
    let msgs = full.arr_of("messages");
    assert_eq!(msgs.len(), 2);
    assert_eq!(msgs[0].str_of("content"), "Et à Paris ?");
    // Forker : nouvelle discussion avec l'historique.
    let before = conversations(&server).len();
    h.query_all_by_label("Forker depuis ce message").last().expect("fork").click();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while conversations(&server).len() != before + 1 {
        assert!(std::time::Instant::now() < deadline, "fork non créé");
        h.step();
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    // Supprimer la réponse dans la discussion forkée (ouverte).
    settle(&mut h, "fork ouvert", |h| h.query_all_by_label("Question rapide").count() == 2);
    h.query_all_by_label("Supprimer").last().expect("supprimer").click();
    settle(&mut h, "message supprimé", |h| !has_text(h, "Bien reçu : « Et à Paris ? »"));
    let list = conversations(&server);
    let fork = list.iter().find(|c| !c.str_of("id").starts_with("c-")).expect("fork");
    assert_eq!(conversation(&server, fork.str_of("id")).arr_of("messages").len(), 1);
    capture(&mut h, "chat-13-fork-suppression");
    assert_no_panic(&h);
}

#[test]
fn tool_activity_and_meter() {
    let _gpu = gpu();
    let (_server, mut h) = open("chat_tools", "demo+chat");
    h.get_by_label("Météo et sources").click();
    settle(&mut h, "outils", |h| h.query_all_by_label_contains("Recherche sur le Web").next().is_some() && has_text(h, "12,4 °C"));
    for t in ["Interrompu", "Échec", "Télécharger rapport.md", "Open-Meteo · Heure locale Europe/Paris"] {
        assert!(h.query_all_by_label_contains(t).next().is_some(), "« {t} » absent");
    }
    settle(&mut h, "taille de contexte", |h| h.query_all_by_label_contains("32\u{202F}768 tokens").next().is_some());
    assert!(h.query_all_by_label_contains("9\u{202F}876").next().is_some());
    click(&mut h, "Recherche sur le Web — Terminé");
    settle(&mut h, "sources", |h| has_text(h, "Prévisions pour Lyon"));
    capture(&mut h, "chat-14-activite-outils");
    h.query_all_by_label("Télécharger rapport.md").next().unwrap().scroll_to_me();
    for _ in 0..8 {
        h.step();
    }
    settle(&mut h, "image produite", |_| true);
    capture(&mut h, "chat-14b-fichiers-image");
    assert_no_panic(&h);
}

/// L'utilisateur recharge le modèle dans LM Studio avec une fenêtre de `n` jetons (None : le
/// décharge), puis revient dans Hector.
fn reload_model(h: &mut Harness<'_, HectorApp>, server: &FixtureServer, n: Option<i64>) {
    h.input_mut().focused = false;
    h.step();
    server.api().post("/fixture/context", &serde_json::json!({ "loaded": n })).expect("réglage du serveur de test");
    h.input_mut().focused = true;
    h.step();
}

/// Modèle rechargé dans LM Studio avec une autre fenêtre : le compteur la suit au retour dans
/// Hector et à la fin d'une réponse ; modèle déchargé, aucune limite n'est annoncée.
#[test]
fn the_meter_follows_a_reloaded_model() {
    let _gpu = gpu();
    let (server, mut h) = open("chat_context", "demo+chat");
    let loaded = |n: Option<i64>| {
        server.api().post("/fixture/context", &serde_json::json!({ "loaded": n })).expect("réglage du serveur de test");
    };
    let limit = |h: &Harness<'_, HectorApp>, text: &str| h.query_all_by_label_contains(text).next().is_some();
    settle(&mut h, "fenêtre du modèle chargé", |h| limit(h, "/ 32\u{202F}768 tokens"));

    reload_model(&mut h, &server, Some(131_072));
    settle(&mut h, "nouvelle fenêtre au retour", |h| limit(h, "/ 131\u{202F}072 tokens"));
    reload_model(&mut h, &server, None);
    settle(&mut h, "modèle déchargé : aucune limite", |h| !limit(h, "/ 131\u{202F}072 tokens") && limit(h, "tokens"));

    // Chargé par LM Studio au premier message, avec une fenêtre de 64k.
    loaded(Some(65_536));
    send(&mut h, "Bonjour");
    settle(&mut h, "fenêtre lue avec la réponse", |h| limit(h, "/ 65\u{202F}536 tokens"));
    capture(&mut h, "chat-15-fenetre-relue");
    assert_no_panic(&h);
}

/// Menu « @ » du chat : sa hauteur suit ses résultats dans les deux sens (egui garde celle de
/// l'image précédente : il restait à deux lignes après « Recherche… »).
#[test]
fn the_mention_menu_grows_back() {
    let _gpu = gpu();
    let (_server, mut h) = open("chat_mentions_height", "demo+chat");
    let menu = |h: &Harness<'_, HectorApp>| h.get_by_role_and_label(egui::Role::ListBox, "Mentions").rect();
    let rows = |h: &Harness<'_, HectorApp>| h.query_all_by_label_contains("Conversation : ").count();
    h.get_by_label("Votre message").focus();
    h.step();
    h.get_by_label("Votre message").type_text("@");
    settle(&mut h, "conversations proposées", |h| rows(h) > 3);
    let tall = menu(&h);
    assert!(tall.height() > 150.0, "menu trop petit : {tall:?}");
    h.get_by_label("Votre message").type_text("rapide");
    settle(&mut h, "une seule conversation", |h| rows(h) == 1);
    assert!(menu(&h).height() < 100.0, "le menu suit ses résultats : {:?}", menu(&h));
    for _ in 0.."rapide".len() {
        h.key_press(Key::Backspace);
        h.step();
    }
    settle(&mut h, "liste de nouveau longue", |h| rows(h) > 3);
    assert_eq!(menu(&h), tall, "le menu retrouve sa hauteur");
    assert!(tall.top() >= 0.0 && tall.bottom() <= h.get_by_label("Votre message").rect().top());
    assert_no_panic(&h);
}

#[test]
fn widgets_gallery() {
    let _gpu = gpu();
    let (_server, mut h) = open("chat_widgets", "demo+chat");
    h.get_by_label("Galerie des widgets").click();
    settle(&mut h, "galerie", |h| has_text(h, "Progression du projet"));
    capture(&mut h, "chat-15-widgets-haut");
    for (i, anchor) in ["Quiz de géographie", "Pâtes au citron", "Comparaison illustrative", "Promenade à Paris", "Deux jours à Paris", "Quel format préférez-vous ?", "Compteur interactif isolé"].iter().enumerate() {
        h.query_all_by_label(anchor).next().unwrap_or_else(|| panic!("{anchor}")).scroll_to_me();
        for _ in 0..6 {
            h.step();
        }
        capture(&mut h, &format!("chat-16-widgets-{i}"));
    }
    // Quiz : bonne réponse.
    h.query_all_by_label("Quiz de géographie").next().unwrap().scroll_to_me();
    for _ in 0..8 {
        h.step();
    }
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Paris").click();
    settle(&mut h, "verdict", |h| h.query_all_by_label_contains("Bonne réponse.").next().is_some());
    // Question à choix : la réponse part comme un message.
    h.query_all_by_label("Quel format préférez-vous ?").next().unwrap().scroll_to_me();
    for _ in 0..8 {
        h.step();
    }
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Réponse courte").click();
    settle(&mut h, "réponse envoyée", |h| h.query_all_by_label_contains("Votre réponse : ").next().is_some() || has_text(h, "Réponse courte"));
    settle(&mut h, "réponse du modèle", |h| label_exists(h, "Envoyer") && has_text(h, "Mon choix : Réponse courte"));
    capture(&mut h, "chat-17-question-repondue");
    assert_no_panic(&h);
}

#[test]
fn closed_conversation_banner() {
    let _gpu = gpu();
    let (_server, mut h) = open("chat_closed", "demo+chat");
    h.get_by_label("Discussion clôturée").click();
    settle(&mut h, "bandeau", |h| h.query_all_by_label_contains("Cette conversation est clôturée.").next().is_some());
    assert!(h.query_by_label("Modifier").is_some(), "bouton présent");
    capture(&mut h, "chat-18-discussion-cloturee");
    assert_no_panic(&h);
}

#[test]
fn provider_error_shows_a_banner() {
    let _gpu = gpu();
    let (_server, mut h) = open("chat_error", "demo+chat");
    send(&mut h, "Simule une panne");
    settle(&mut h, "bandeau d'erreur", |h| label_exists(h, "Fermer") && label_exists(h, "Envoyer"));
    capture(&mut h, "chat-19-erreur");
    h.get_by_label("Fermer").click();
    settle(&mut h, "bandeau fermé", |h| !label_exists(h, "Fermer"));
    assert_no_panic(&h);
}

/// Répondre à une partie d'un message : la sélection fait apparaître le bouton sur ce
/// message seulement ; l'extrait se joint à la saisie comme contexte (carte qu'on peut
/// retirer, la zone de texte reste libre), part en citation devant la question et revient
/// en carte dans la bulle.
#[test]
fn replying_to_a_selected_excerpt_quotes_it() {
    let _gpu = gpu();
    let (server, mut h) = open("chat_quote", "demo");
    let action = hector_core::quote::ACTION;
    // Sans sélection, le bouton n'existe pas.
    assert!(!label_exists(&h, action), "bouton de citation montré sans sélection");

    // Sélection dans la réponse du modèle : le bouton apparaît, sur ce message seul.
    select_text(&mut h, "Il est environ 15 h à Tokyo");
    settle(&mut h, "bouton de citation", |h| label_exists(h, action));
    assert_eq!(h.query_all_by_label(action).count(), 1, "le bouton doit être sur le message sélectionné seulement");
    capture(&mut h, "chat-20-extrait-selectionne");

    h.get_by_label(action).click();
    let card = |h: &Harness<'_, HectorApp>| h
        .query_all_by_label_contains("Extrait cité : ")
        .filter(|n| {
            let a = n.accesskit_node();
            a.label().unwrap_or_default().contains("15 h à Tokyo") || a.value().unwrap_or_default().contains("15 h à Tokyo")
        })
        .count();
    settle(&mut h, "extrait joint", |h| !label_exists(h, action) && card(h) == 1);
    assert_eq!(composer_text(&h), "", "l'extrait ne va plus dans le texte de la saisie");
    // Retiré, puis joint de nouveau.
    click(&mut h, "Retirer l’extrait");
    settle(&mut h, "extrait retiré", |h| card(h) == 0);
    select_text(&mut h, "Il est environ 15 h à Tokyo");
    settle(&mut h, "bouton de citation", |h| label_exists(h, action));
    h.get_by_label(action).click();
    settle(&mut h, "extrait joint de nouveau", |h| card(h) == 1);
    capture(&mut h, "chat-21-extrait-joint");

    // La question se tape seule, et le tout part au serveur, l'extrait en tête.
    h.get_by_label("Votre message").type_text("Et à Paris ?");
    h.step();
    h.key_press(Key::Enter);
    settle(&mut h, "question envoyée", |h| has_text(h, "Bien reçu") && label_exists(h, "Envoyer"));
    let full = conversation(&server, "c-court");
    let sent = full.arr_of("messages").iter().map(|m| m.str_of("content").to_owned()).find(|c| c.contains("Et à Paris ?")).expect("message envoyé");
    assert!(sent.starts_with("> ") && sent.contains("15 h à Tokyo"), "extrait perdu à l'envoi : {sent:?}");
    assert!(sent.trim_end().ends_with("\n\nEt à Paris ?"), "question perdue à l'envoi : {sent:?}");
    // La bulle montre l'extrait en carte, au-dessus de la question ; la saisie est vide.
    settle(&mut h, "carte dans la bulle", |h| card(h) == 1 && has_text(h, "Et à Paris ?"));
    // (Le modèle factice, lui, répète le message reçu : « Bien reçu : « > Il est… ».)
    let raw = h.query_all_by_label_contains("> Il est").any(|n| {
        let a = n.accesskit_node();
        a.label().unwrap_or_default().starts_with("> ") || a.value().unwrap_or_default().starts_with("> ")
    });
    assert!(!raw, "la citation Markdown ne doit pas s'afficher brute dans la bulle");
    capture(&mut h, "chat-22-extrait-dans-la-bulle");

    // Un message de l'utilisateur se cite aussi.
    select_text(&mut h, "Quelle heure est-il à Tokyo");
    settle(&mut h, "bouton de citation sur la demande", |h| label_exists(h, action));

    // Clic droit sur la sélection, aussitôt faite et sans bouger la souris : menu
    // « Joindre comme contexte » · « Copier », la sélection restant en surbrillance ;
    // « Joindre comme contexte » joint l'extrait.
    let menu_item = |h: &Harness<'_, HectorApp>, label: &str| h.query_by_role_and_label(egui::accesskit::Role::MenuItem, label).is_some();
    select_then_right_click(&mut h, "Quelle heure est-il à Tokyo");
    settle(&mut h, "menu du clic droit", |h| menu_item(h, action) && menu_item(h, hector_core::quote::COPY));
    capture(&mut h, "chat-23-menu-clic-droit");
    h.get_by_role_and_label(egui::accesskit::Role::MenuItem, action).click();
    let asked = |h: &Harness<'_, HectorApp>| h
        .query_all_by_label_contains("Extrait cité : ")
        .filter(|n| {
            let a = n.accesskit_node();
            a.label().unwrap_or_default().contains("Quelle heure est-il à Tokyo") || a.value().unwrap_or_default().contains("Quelle heure est-il à Tokyo")
        })
        .count();
    settle(&mut h, "extrait joint depuis le menu", |h| asked(h) == 1 && !menu_item(h, action) && !label_exists(h, action));
    assert_eq!(composer_text(&h), "", "l'extrait ne va pas dans le texte de la saisie");
    capture(&mut h, "chat-24-extrait-joint-par-le-menu");
    assert_no_panic(&h);
}

/// File d'attente : pendant une réponse, un nouveau message prend la file au lieu
/// d'être refusé, et « Envoyer maintenant » coupe la réponse pour le faire partir.
#[test]
fn a_message_sent_during_a_reply_waits_in_the_queue() {
    let _gpu = gpu();
    let (server, mut h) = open("chat_queue", "demo");
    // « lent » ralentit le faux fournisseur : la réponse dure le temps du test.
    send(&mut h, "Donne une réponse lente");
    settle(&mut h, "réponse en cours", |h| label_exists(h, "Stop") && label_exists(h, "Mettre en file"));

    // Le second message prend la file : le fil ne bouge pas encore.
    send(&mut h, "Et ensuite ?");
    settle(&mut h, "message en file", |h| has_text(h, "En file :") && label_exists(h, "Et ensuite ?"));
    capture(&mut h, "chat-22-file-attente");

    // « Envoyer maintenant » : la réponse lente s'arrête là, il part tout de suite.
    h.get_by_label("Envoyer maintenant").click();
    settle(&mut h, "message envoyé", |h| !has_text(h, "En file :"));
    settle(&mut h, "réponse au second message", |h| {
        conversation(&server, "c-court").arr_of("messages").len() == 6 && label_exists(h, "Envoyer")
    });
    let full = conversation(&server, "c-court");
    let last = &full.arr_of("messages")[2..];
    assert_eq!(last.iter().map(|m| m.str_of("role")).collect::<Vec<_>>(), ["user", "assistant", "user", "assistant"]);
    assert_eq!(last[2].str_of("content"), "Et ensuite ?");
    let (cut, whole) = (last[1].str_of("content").chars().count(), last[3].str_of("content").chars().count());
    assert!(cut < whole, "réponse coupée ({cut} caractères) plus courte que l'entière ({whole})");
    capture(&mut h, "chat-23-file-vidée");
    assert_no_panic(&h);
}

/// Deux discussions répondent en même temps, chacune pour son compte ; la barre
/// latérale montre celle qui travaille hors écran.
#[test]
fn two_conversations_answer_in_parallel() {
    let _gpu = gpu();
    let (server, mut h) = open("chat_parallel", "demo");
    send(&mut h, "Donne une réponse lente");
    settle(&mut h, "première réponse en cours", |h| label_exists(h, "Stop"));

    // Autre discussion : son message part tout de suite, la première continue.
    click(&mut h, "Réponse riche en Markdown");
    settle(&mut h, "discussion changée", |h| has_text(h, "Montre-moi une réponse riche en markdown."));
    assert!(has_text(&h, "Réponse en cours — Question rapide"), "la première doit se signaler dans la barre latérale");
    send(&mut h, "Une seconde question");
    settle(&mut h, "deux réponses en cours", |h| {
        has_text(h, "Réponse en cours — Question rapide") && has_text(h, "Réponse en cours — Réponse riche en Markdown")
    });
    capture(&mut h, "chat-24-deux-reponses-en-parallele");

    // Les deux aboutissent, chacune dans sa discussion.
    settle(&mut h, "les deux discussions ont répondu", |h| {
        conversation(&server, "c-court").arr_of("messages").len() == 4 && conversation(&server, "c-rich").arr_of("messages").len() == 4 && !has_text(h, "Réponse en cours — ")
    });
    assert_no_panic(&h);
}

/// Libellé du bouton du modèle, sous la saisie.
fn model_button(h: &Harness<'_, HectorApp>) -> String {
    h.query_all_by_label_contains("Modèle : ").next().and_then(|n| n.accesskit_node().label()).unwrap_or_default()
}

fn search_for(h: &mut Harness<'_, HectorApp>, text: &str) {
    h.key_combination_modifiers(Modifiers::COMMAND, &[Key::F]);
    h.step();
    let field = h.get_by_label("Rechercher dans les discussions");
    assert!(field.is_focused(), "Ctrl+F mène à la recherche");
    field.type_text(text);
    h.step();
}

/// Le modèle se change sous la saisie, avec le menu d'Hector Code : il répond au message
/// suivant, dans la discussion ouverte comme dans les autres. Choisi pendant une réponse, il
/// laisse celle-ci finir et prend les messages en file.
#[test]
fn the_model_is_chosen_under_the_composer() {
    let _gpu = gpu();
    let (server, mut h) = open("chat_model", "demo+chat");
    assert_eq!(model_button(&h), "Modèle : LM Studio · modele-test");
    let open_menu = |h: &mut Harness<'_, HectorApp>| {
        h.query_all_by_label_contains("Modèle : ").next().unwrap().click();
        settle(h, "modèles proposés", |h| label_exists(h, "autre-modele"));
    };
    open_menu(&mut h);
    assert!(has_text(&h, "Vaut pour cette discussion et les suivantes."));
    capture(&mut h, "chat-30-menu-modeles");
    // Échap ferme sans rien changer ; Ctrl+F reste au menu tant qu'il est ouvert.
    h.key_press(Key::Escape);
    settle(&mut h, "menu fermé", |h| !label_exists(h, "autre-modele"));
    assert_eq!(model_button(&h), "Modèle : LM Studio · modele-test");

    // Recherche au clavier, Entrée.
    open_menu(&mut h);
    h.get_by_label("Filtrer les modèles").type_text("autre");
    settle(&mut h, "liste filtrée", |h| h.query_all_by_role(egui::Role::ListBoxOption).count() == 1);
    h.key_press(Key::Enter);
    settle(&mut h, "modèle changé", |h| model_button(h) == "Modèle : LM Studio · autre-modele");
    assert!(!label_exists(&h, "Filtrer les modèles"), "menu fermé");
    settle(&mut h, "réglage enregistré", |_| server.api().get("/api/settings").expect("réglages").str_of("activeModel") == "autre-modele");
    send(&mut h, "Bonjour");
    settle(&mut h, "réponse", |h| label_exists(h, "Envoyer") && conversation(&server, "c-court").arr_of("messages").len() == 4);
    assert_eq!(conversation(&server, "c-court").str_of("model"), "autre-modele");

    // Discussion faite avec l'ancien : le bouton montre celui qui répondra.
    h.get_by_label("Réponse riche en Markdown").click();
    settle(&mut h, "autre discussion", |h| has_text(h, "Plan proposé"));
    assert_eq!(model_button(&h), "Modèle : LM Studio · autre-modele");

    // Pendant une réponse : la file part avec le nouveau modèle.
    send(&mut h, "Donne une réponse lente");
    settle(&mut h, "réponse en cours", |h| label_exists(h, "Stop"));
    send(&mut h, "Et ensuite ?");
    settle(&mut h, "message en file", |h| has_text(h, "En file :"));
    open_menu(&mut h);
    assert!(has_text(&h, "Le nouveau modèle répondra à partir du prochain message."));
    h.get_by_role_and_label(egui::Role::ListBoxOption, "modele-test").click();
    settle(&mut h, "modèle changé", |h| model_button(h) == "Modèle : LM Studio · modele-test");
    assert!(label_exists(&h, "Stop"), "la réponse continue");
    assert_eq!(conversation(&server, "c-rich").str_of("model"), "autre-modele");
    settle(&mut h, "file partie", |h| label_exists(h, "Envoyer") && conversation(&server, "c-rich").arr_of("messages").len() == 6);
    assert_eq!(conversation(&server, "c-rich").str_of("model"), "modele-test");
    assert_no_panic(&h);
}

/// Recherche dans les discussions : résultats à la place de la liste, message trouvé amené à
/// l'écran, clavier, états vide et en erreur.
#[test]
fn searching_opens_the_found_message() {
    let _gpu = gpu();
    let (server, mut h) = open("chat_search", "demo+chat");
    search_for(&mut h, "b");
    settle(&mut h, "texte trop court", |h| has_text(h, "Tapez au moins deux caractères."));
    assert!(!label_exists(&h, "Météo et sources"), "les résultats prennent la place de la liste");

    // Sans accent ni majuscule ; le message, loin au-dessus du bas du fil, vient à l'écran.
    h.get_by_label("Rechercher dans les discussions").type_text("OUSSOLE");
    settle(&mut h, "un résultat", |h| has_text(h, "Voyage en Norvège — "));
    capture(&mut h, "chat-31-recherche");
    h.key_press(Key::Enter);
    let on_screen = |h: &Harness<'_, HectorApp>, text: &str| {
        let bottom = h.get_by_label("Votre message").rect().top();
        h.query_all_by_label_contains(text).any(|n| n.rect().left() > 260.0 && n.rect().top() >= 0.0 && n.rect().bottom() <= bottom)
    };
    settle(&mut h, "message trouvé à l'écran", |h| on_screen(h, "Une veste imperméable"));
    capture_now(&mut h, "chat-32-message-trouve");
    assert!(h.get_by_label("Rechercher dans les discussions").is_focused(), "on peut passer au résultat suivant");
    for _ in 0..60 {
        h.step();
    }
    assert!(on_screen(&h, "Une veste imperméable"), "le fil ne repart pas en bas");
    capture(&mut h, "chat-33-message-trouve-apres");

    // Plusieurs résultats : flèches et Entrée.
    search_for(&mut h, "riche");
    settle(&mut h, "résultats", |h| has_text(h, "Réponse riche en Markdown — ") && !has_text(h, "Voyage en Norvège — "));
    let rows = |h: &Harness<'_, HectorApp>| h.query_all_by_label_contains("Réponse riche en Markdown — ").map(|n| n.accesskit_node().toggled() == Some(egui::accesskit::Toggled::True)).collect::<Vec<_>>();
    assert_eq!(rows(&h), [true, false]);
    h.key_press(Key::ArrowDown);
    h.step();
    h.step();
    assert_eq!(rows(&h), [false, true]);
    capture(&mut h, "chat-34-recherche-clavier");
    h.key_press(Key::Enter);
    settle(&mut h, "discussion ouverte", |h| on_screen(h, "Montre-moi une réponse riche en markdown."));

    search_for(&mut h, "introuvable");
    settle(&mut h, "aucun résultat", |h| has_text(h, "Aucun résultat pour « introuvable »."));
    capture(&mut h, "chat-35-recherche-vide");

    // Panne, puis nouvel essai.
    let fail = |fail: bool| {
        server.api().post("/fixture/search", &serde_json::json!({ "fail": fail })).expect("réglage du serveur de test");
    };
    fail(true);
    search_for(&mut h, "norvege");
    settle(&mut h, "erreur", |h| has_text(h, "Recherche impossible : ") && label_exists(h, "Réessayer"));
    capture(&mut h, "chat-36-recherche-erreur");
    fail(false);
    h.get_by_label("Réessayer").click();
    settle(&mut h, "résultat après l'erreur", |h| has_text(h, "Voyage en Norvège"));

    // Échap referme : la liste revient.
    h.get_by_label("Rechercher dans les discussions").focus();
    h.step();
    h.key_press(Key::Escape);
    settle(&mut h, "liste revenue", |h| label_exists(h, "Météo et sources"));
    assert_eq!(h.get_by_label("Rechercher dans les discussions").value().unwrap_or_default(), "");
    assert_no_panic(&h);
}

/// Réglages du faux modèle qui résume le début des longues discussions.
fn summary_fixture(server: &FixtureServer, patch: Value) {
    server.api().post("/fixture/summary", &patch).expect("réglage du serveur de test");
}

/// Longue discussion : le serveur en résume le début avant de répondre. Le fil le dit pendant,
/// puis marque où s'arrête le résumé, qu'on peut lire.
#[test]
fn a_long_conversation_is_summarized() {
    let _gpu = gpu();
    let (server, mut h) = open("chat_summary", "demo+chat");
    reload_model(&mut h, &server, Some(18_000));
    settle(&mut h, "petite fenêtre", |h| has_text(h, "/ 18\u{202F}000 tokens"));
    h.get_by_label("Voyage en Norvège").click();
    settle(&mut h, "longue discussion", |h| has_text(h, "ferry vers Moskenes"));

    // Échec : la réponse se fait sans résumé, rien d'alarmant.
    const BANNER: &str = "Le modèle reçoit un résumé des ";
    summary_fixture(&server, serde_json::json!({ "hold": true, "fail": true }));
    send(&mut h, "Merci !");
    settle(&mut h, "résumé en cours", |h| label_exists(h, "Résumé du début de la discussion…"));
    summary_fixture(&server, serde_json::json!({ "fail": true }));
    settle(&mut h, "réponse sans résumé", |h| label_exists(h, "Envoyer") && has_text(h, "Bien reçu : « Merci ! »"));
    assert!(!has_text(&h, BANNER) && !label_exists(&h, "Fermer"), "ni séparateur ni bandeau d'erreur");

    summary_fixture(&server, serde_json::json!({ "hold": true }));
    send(&mut h, "Et pour le retour ?");
    settle(&mut h, "résumé en cours", |h| label_exists(h, "Résumé du début de la discussion…"));
    capture(&mut h, "chat-37-resume-en-cours");
    summary_fixture(&server, serde_json::json!({}));
    settle(&mut h, "réponse", |h| label_exists(h, "Envoyer") && has_text(h, "Bien reçu : « Et pour le retour ? »"));
    assert!(!label_exists(&h, "Résumé du début de la discussion…"));
    let saved = conversation(&server, "c-long");
    let n = saved["summary"]["messages"].as_i64().expect("résumé enregistré");
    let label = format!("{BANNER}{n} messages au-dessus");
    settle(&mut h, "séparateur", |h| label_exists(h, &label));

    // Le texte, lu au dépliage.
    click(&mut h, &label);
    settle(&mut h, "résumé lu", |h| has_text(h, "Dix jours en Norvège en juin, de Bergen aux Lofoten."));
    capture(&mut h, "chat-38-resume-deplie");
    click(&mut h, &label);
    settle(&mut h, "résumé replié", |h| !has_text(h, "Dix jours en Norvège en juin, de Bergen aux Lofoten."));
    capture(&mut h, "chat-39-resume-replie");

    // Toujours là à la réouverture.
    h.get_by_label("Réponse riche en Markdown").click();
    settle(&mut h, "autre discussion", |h| has_text(h, "Plan proposé"));
    assert!(!has_text(&h, BANNER));
    h.get_by_label("Voyage en Norvège").click();
    settle(&mut h, "séparateur retrouvé", |h| label_exists(h, &label));
    assert_no_panic(&h);
}

/// Les mêmes en sombre, dans la plus petite fenêtre : rien ne déborde.
#[test]
fn model_menu_search_and_summary_dark_and_narrow() {
    let _gpu = gpu();
    let server = FixtureServer::start("chat_narrow", "demo+chat");
    let size = egui::vec2(720.0, 560.0);
    let mut h = harness_in(&server, size, egui::Theme::Dark);
    settle(&mut h, "discussion active chargée", |h| has_text(h, "Question rapide") && has_text(h, "15 h"));
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
    let model = h.query_all_by_label_contains("Modèle : ").next().expect("modèle").rect();
    let effort = h.query_all_by_label_contains("Raisonnement du modèle : ").next().expect("raisonnement").rect();
    let meter = h.query_all_by_label_contains(" tokens").next().expect("jauge").rect();
    assert!(model.right() <= effort.left() && effort.right() <= meter.left() && meter.right() <= size.x, "{model:?} {effort:?} {meter:?}");
    capture(&mut h, "dark-chat-40-etroit");
    h.query_all_by_label_contains("Modèle : ").next().unwrap().click();
    settle(&mut h, "modèles proposés", |h| label_exists(h, "autre-modele"));
    assert!(screen.contains_rect(h.get_by_label("Choisir le modèle de la discussion").rect()));
    capture(&mut h, "dark-chat-41-menu-modeles");
    h.key_press(Key::Escape);
    h.step();

    search_for(&mut h, "boussole");
    settle(&mut h, "un résultat", |h| has_text(h, "Voyage en Norvège — "));
    h.query_all_by_label_contains("Voyage en Norvège — ").next().unwrap().click();
    settle(&mut h, "message trouvé", |h| has_text(h, "Une veste imperméable"));
    capture_now(&mut h, "dark-chat-42-message-trouve");
    h.key_press(Key::Escape);
    settle(&mut h, "recherche fermée", |h| label_exists(h, "Météo et sources"));

    reload_model(&mut h, &server, Some(18_000));
    settle(&mut h, "petite fenêtre", |h| has_text(h, "/ 18\u{202F}000 tokens"));
    send(&mut h, "Et pour le retour ?");
    settle(&mut h, "séparateur", |h| label_exists(h, "Envoyer") && has_text(h, "Le modèle reçoit un résumé des "));
    h.query_all_by_label_contains("Le modèle reçoit un résumé des ").next().unwrap().scroll_to_me();
    for _ in 0..6 {
        h.step();
    }
    h.query_all_by_label_contains("Le modèle reçoit un résumé des ").next().unwrap().click();
    settle(&mut h, "résumé lu", |h| has_text(h, "Dix jours en Norvège en juin, de Bergen aux Lofoten."));
    capture(&mut h, "dark-chat-43-resume");
    assert_no_panic(&h);
}

/// Thème sombre : barre latérale, discussion riche (Markdown, code coloré, tableau,
/// citation), bulle de l'utilisateur, raisonnement déplié, widgets, bandeaux.
#[test]
fn dark_theme_conversation_widgets_and_banners() {
    let _gpu = gpu();
    let server = FixtureServer::start("chat_dark", "demo+chat");
    let mut h = harness_in(&server, SIZE, egui::Theme::Dark);
    settle(&mut h, "discussion active chargée", |h| has_text(h, "Question rapide") && has_text(h, "15 h"));
    assert!(hector_core::theme::is_dark());
    capture(&mut h, "dark-chat-00-accueil");
    send(&mut h, "Simule une panne");
    settle(&mut h, "bandeau d'erreur", |h| label_exists(h, "Fermer") && label_exists(h, "Envoyer"));
    capture(&mut h, "dark-chat-06-erreur");
    h.get_by_label("Fermer").click();
    settle(&mut h, "bandeau fermé", |h| !label_exists(h, "Fermer"));
    click(&mut h, "Réponse riche en Markdown");
    settle(&mut h, "réponse riche", |h| has_text(h, "Plan proposé"));
    h.get_by_label("Raisonnement").click();
    settle(&mut h, "raisonnement déplié", |h| has_text(h, "Je prépare un exemple complet."));
    capture(&mut h, "dark-chat-01-discussion-riche");
    h.query_all_by_label_contains("Une citation pour finir").next().expect("citation").scroll_to_me();
    for _ in 0..6 {
        h.step();
    }
    capture(&mut h, "dark-chat-02-discussion-riche-bas");
    h.get_by_label("Galerie des widgets").click();
    settle(&mut h, "galerie", |h| has_text(h, "Progression du projet"));
    capture(&mut h, "dark-chat-03-widgets-haut");
    for (i, anchor) in ["Quiz de géographie", "Pâtes au citron", "Comparaison illustrative", "Promenade à Paris", "Deux jours à Paris", "Quel format préférez-vous ?", "Compteur interactif isolé"].iter().enumerate() {
        h.query_all_by_label(anchor).next().unwrap_or_else(|| panic!("{anchor}")).scroll_to_me();
        for _ in 0..6 {
            h.step();
        }
        capture(&mut h, &format!("dark-chat-04-widgets-{i}"));
    }
    h.get_by_label("Discussion clôturée").click();
    settle(&mut h, "bandeau", |h| h.query_all_by_label_contains("Cette conversation est clôturée.").next().is_some());
    capture(&mut h, "dark-chat-05-discussion-cloturee");
    assert!(hector_core::theme::is_dark());
    assert_no_panic(&h);
}
