//! Réglages et assistant de premier démarrage, contre le vrai serveur (données
//! jetables) et le faux fournisseur compatible OpenAI (`/fake/v1`).

mod support;

use std::time::{Duration, Instant};

use egui::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use hector_core::{Mode, Request, SettingsTab};
use hectorllm::HectorApp;
use support::*;

const SIZE: egui::Vec2 = egui::vec2(1200.0, 820.0);

/// Laisse tourner l'interface (réponses du serveur, animations).
fn pause(h: &mut Harness<'_, HectorApp>, ms: u64) {
    let until = Instant::now() + Duration::from_millis(ms);
    while Instant::now() < until {
        h.step();
        std::thread::sleep(Duration::from_millis(15));
    }
}

/// Clique un champ de saisie (par son nom accessible) puis y tape `text`.
fn type_into(h: &mut Harness<'_, HectorApp>, label: &str, text: &str) {
    type_into_role(h, Role::TextInput, label, text);
}

fn type_into_role(h: &mut Harness<'_, HectorApp>, role: Role, label: &str, text: &str) {
    h.get_by_role_and_label(role, label).scroll_to_me();
    pause(h, 300);
    h.get_by_role_and_label(role, label).click();
    h.step();
    h.step();
    h.get_by_role_and_label(role, label).type_text(text);
    h.step();
    h.step();
}

fn click_button(h: &mut Harness<'_, HectorApp>, label: &str) {
    h.get_by_role_and_label(Role::Button, label).click();
    h.step();
}

/// Fait défiler jusqu'à l'élément, laisse l'animation finir, puis clique.
fn scroll_click(h: &mut Harness<'_, HectorApp>, role: Role, label: &str) {
    h.get_by_role_and_label(role, label).scroll_to_me();
    pause(h, 400);
    h.get_by_role_and_label(role, label).click();
    h.step();
}

fn open_settings(h: &mut Harness<'_, HectorApp>, tab: SettingsTab) {
    h.state_mut().shared_mut().expect("état partagé").request(Request::OpenSettings(tab));
    h.step();
}

fn has_button(h: &Harness<'_, HectorApp>, label: &str) -> bool {
    h.query_all_by_role_and_label(Role::Button, label).next().is_some()
}

fn settings_open(h: &Harness<'_, HectorApp>) -> bool {
    h.query_all_by_role_and_label(Role::Tab, "Fournisseurs & modèle").next().is_some()
}

#[test]
fn onboarding_from_scratch_to_chat() {
    let _gpu = gpu();
    let server = FixtureServer::start("settings_fresh", "fresh");
    let mut h = harness(&server, SIZE);
    settle(&mut h, "assistant de bienvenue", |h| has_text(h, "Bienvenue dans HectorLLM"));
    capture(&mut h, "settings-00-bienvenue");

    click_button(&mut h, "Commencer");
    // LM Studio est choisi d'office ; son instance existe déjà (URL du faux serveur).
    settle(&mut h, "étape fournisseur", |h| has_text(h, "Connectez un fournisseur") && has_button(h, "Tester la connexion"));
    let url = h.get_by_role_and_label(Role::TextInput, "URL de base").value().unwrap_or_default();
    assert!(url.ends_with("/fake/v1"), "URL préremplie : {url}");
    assert!(h.get_by_role_and_label(Role::Button, "Continuer").accesskit_node().is_disabled(), "Continuer exige d'abord un test réussi");
    capture(&mut h, "settings-01-fournisseur");

    click_button(&mut h, "Tester la connexion");
    settle(&mut h, "modèles trouvés", |h| has_text(h, "2 modèles trouvés"));
    capture(&mut h, "settings-02-test-reussi");

    click_button(&mut h, "Continuer");
    settle(&mut h, "étape prénom", |h| has_text(h, "Comment doit-on vous appeler ?"));
    type_into(&mut h, "Prénom", "Alex");
    capture(&mut h, "settings-03-prenom");

    click_button(&mut h, "C’est parti");
    settle(&mut h, "mode Chat", |h| {
        h.state().shared().is_some_and(|s| s.settings.bool_at("onboarded")) && !has_text(h, "Comment doit-on vous appeler")
    });
    let shared = h.state().shared().expect("état partagé");
    assert_eq!(shared.mode, Mode::Chat);
    assert_eq!(shared.user_name(), "Alex");
    let s = server.api().get("/api/settings").expect("réglages du serveur");
    assert_eq!(s["onboarded"], true);
    assert_eq!(s["userName"], "Alex");
    assert_eq!(s["activeProviderId"], "lmstudio");
    assert_eq!(s["activeModel"], "modele-test");
    capture(&mut h, "settings-04-chat");
    assert_no_panic(&h);
}

#[test]
fn onboarding_can_be_skipped_and_reports_connection_errors() {
    let _gpu = gpu();
    let server = FixtureServer::start("settings_skip", "fresh");
    let mut h = harness(&server, SIZE);
    settle(&mut h, "assistant de bienvenue", |h| has_text(h, "Bienvenue dans HectorLLM"));
    click_button(&mut h, "Commencer");
    settle(&mut h, "étape fournisseur", |h| has_button(h, "Tester la connexion"));
    // Claude (cloud) : clé requise, avertissement cloud ; l'URL vide est refusée sans réseau.
    click_button(&mut h, "Claude");
    settle(&mut h, "formulaire Claude", |h| has_text(h, "quittent votre machine vers Anthropic"));
    capture(&mut h, "settings-05-claude");
    scroll_click(&mut h, Role::Button, "Configurer plus tard");
    settle(&mut h, "étape prénom", |h| has_text(h, "Comment doit-on vous appeler ?"));
    type_into(&mut h, "Prénom", "Sam");
    click_button(&mut h, "C’est parti");
    settle(&mut h, "fin de l'assistant", |h| h.state().shared().is_some_and(|s| s.settings.bool_at("onboarded")));
    let s = server.api().get("/api/settings").expect("réglages du serveur");
    assert_eq!(s["userName"], "Sam");
    // Aucun fournisseur créé pour Claude.
    let list = server.api().get("/api/providers").expect("fournisseurs");
    assert!(list.as_array().unwrap().iter().all(|p| p["type"] != "anthropic"));
    assert_no_panic(&h);
}

#[test]
fn every_settings_tab_opens() {
    let _gpu = gpu();
    let server = FixtureServer::start("settings_tabs", "demo+settings");
    let mut h = harness(&server, SIZE);
    settle(&mut h, "réglages chargés", |h| h.state().shared().is_some_and(|s| s.settings.is_loaded()));

    open_settings(&mut h, SettingsTab::Providers);
    settle(&mut h, "fournisseurs", |h| has_text(h, "Modèle actif") && has_text(h, "Serveur maison"));
    pause(&mut h, 600);
    assert!(has_text(&h, "Clé enregistrée …1234"));
    capture(&mut h, "settings-10-fournisseurs");

    // Paramètres d'inférence : imposer ses valeurs fait apparaître les champs.
    scroll_click(&mut h, Role::Switch, "Laisser le serveur du modèle gérer les paramètres");
    settle(&mut h, "paramètres d'inférence", |h| h.query_all_by_role_and_label(Role::TextInput, "Température").next().is_some());
    h.get_by_role_and_label(Role::TextInput, "Température").scroll_to_me();
    pause(&mut h, 200);
    capture(&mut h, "settings-11-inference");

    for (tab, label, marker, name) in [
        (SettingsTab::Privacy, "Confidentialité · Mémoire", "Mettre à jour la mémoire automatiquement", "settings-12-confidentialite"),
        (SettingsTab::Tools, "Outils du chat", "Autoriser les appels d’outils", "settings-13-outils"),
        (SettingsTab::Code, "Hector Code", "Mode par défaut des nouvelles sessions", "settings-14-code"),
    ] {
        h.get_by_role_and_label(Role::Tab, label).click();
        settle(&mut h, label, |h| has_text(h, marker));
        capture(&mut h, name);
        if tab == SettingsTab::Code {
            h.get_by_role_and_label(Role::TextInput, "Chemin de Claude Code").scroll_to_me();
            pause(&mut h, 400);
            capture(&mut h, "settings-14b-code-bas");
        }
        // Même onglet par une demande transverse (fenêtre déjà ouverte).
        open_settings(&mut h, tab);
        assert!(settings_open(&h));
    }

    // Outils : la recherche web montre le moteur décrit par le serveur.
    h.get_by_role_and_label(Role::Tab, "Outils du chat").click();
    settle(&mut h, "outils", |h| has_text(h, "Autoriser les appels d’outils"));
    h.get_by_role_and_label(Role::Switch, "Rechercher sur le web").click();
    settle(&mut h, "moteur de recherche", |h| has_text(h, "Moteur de recherche"));
    capture(&mut h, "settings-15-outils-web");

    // Mémoire : document, journal, agent.
    h.get_by_role_and_label(Role::Tab, "Confidentialité · Mémoire").click();
    settle(&mut h, "confidentialité", |h| has_button(h, "Afficher et gérer la mémoire"));
    click_button(&mut h, "Afficher et gérer la mémoire");
    settle(&mut h, "mémoire", |h| has_text(h, "Prefers concise answers.") && has_text(h, "Retiens que je préfère des réponses concises"));
    pause(&mut h, 300);
    capture(&mut h, "settings-16-memoire");
    // Pied de la fenêtre mémoire (les croix « Fermer » des deux fenêtres viennent avant).
    h.query_all_by_role_and_label(Role::Button, "Fermer").last().expect("Fermer").click();
    settle(&mut h, "mémoire fermée", |h| !has_text(h, "Journal des modifications"));
    assert!(settings_open(&h), "les réglages restent ouverts sous la mémoire");

    // Annuler ne touche pas au serveur (le brouillon d'inférence est abandonné).
    h.get_by_role_and_label(Role::Button, "Annuler").click();
    settle(&mut h, "réglages fermés", |h| !settings_open(h));
    let s = server.api().get("/api/settings").expect("réglages du serveur");
    assert_eq!(s["generation"]["managedBy"], "server");
    assert_no_panic(&h);
}

#[test]
fn memory_import_from_another_assistant() {
    let _gpu = gpu();
    let server = FixtureServer::start("settings_import", "demo+settings");
    let mut h = harness(&server, SIZE);
    settle(&mut h, "application prête", |h| has_text(h, "Nouvelle discussion"));
    open_settings(&mut h, SettingsTab::Privacy);
    settle(&mut h, "confidentialité", |h| has_button(h, "Afficher et gérer la mémoire"));
    click_button(&mut h, "Afficher et gérer la mémoire");
    settle(&mut h, "mémoire", |h| has_text(h, "Prefers concise answers."));

    // L'import remplace l'agent dans la colonne de droite ; le guide vient du serveur.
    click_button(&mut h, "Importer une mémoire…");
    settle(&mut h, "guide de l'import", |h| has_button(h, "Copier le prompt d’export") && has_text(h, "Personnalisation › Mémoire"));
    assert!(!has_text(&h, "Demander à l’agent mémoire"), "l'agent cède la place à l'import");
    assert!(h.query_all_by_role_and_label(Role::Button, "Importer").next().is_some(), "bouton Importer");
    pause(&mut h, 300);
    capture(&mut h, "settings-17-import-memoire");
    click_button(&mut h, "Copier le prompt d’export");
    settle(&mut h, "prompt copié", |h| has_button(h, "Prompt copié"));
    // La source change l'aide affichée.
    h.get_by_role_and_label(Role::Tab, "Gemini").click();
    settle(&mut h, "aide de Gemini", |h| has_text(h, "Infos enregistrées"));

    type_into_role(&mut h, Role::MultilineTextInput, "Mémoire à importer", "- Mon chat s’appelle Miso\n- Préfère des réponses concises");
    click_button(&mut h, "Importer");
    settle(&mut h, "import fini", |h| has_text(h, "Import terminé : 1 souvenir ajouté.") && has_text(h, "Has a cat named Miso."));
    assert!(has_text(&h, "J’ai ajouté le prénom de votre chat"), "bilan de l'agent");
    pause(&mut h, 300);
    capture(&mut h, "settings-18-import-fini");
    settle(&mut h, "journal relu", |h| has_text(h, "[Personal context] Has a cat named Miso."));
    let log = server.api().get("/api/memory/log").expect("journal");
    let last = log["entries"].as_array().and_then(|a| a.last()).cloned().expect("entrée");
    assert_eq!(last["source"], "import");
    assert_eq!(last["ops"][0]["fact"], "Has a cat named Miso.");

    // Retour à l'agent mémoire.
    click_button(&mut h, "Retour à l’agent");
    settle(&mut h, "agent", |h| has_text(h, "Demander à l’agent mémoire"));
    assert_no_panic(&h);
}

#[test]
fn add_then_delete_an_openai_compatible_provider() {
    let _gpu = gpu();
    let server = FixtureServer::start("settings_providers", "demo+settings");
    let fake = format!("http://127.0.0.1:{}/fake/v1", server.port);
    let mut h = harness(&server, SIZE);
    settle(&mut h, "réglages chargés", |h| h.state().shared().is_some_and(|s| s.settings.is_loaded()));
    open_settings(&mut h, SettingsTab::Providers);
    settle(&mut h, "fournisseurs", |h| has_button(h, "Ajouter un fournisseur"));

    scroll_click(&mut h, Role::Button, "Ajouter un fournisseur");
    settle(&mut h, "menu des préréglages", |h| h.query_all_by_role_and_label(Role::MenuItem, "Compatible OpenAI").next().is_some());
    capture(&mut h, "settings-20-menu");
    h.get_by_role_and_label(Role::MenuItem, "Compatible OpenAI").click();
    settle(&mut h, "formulaire", |h| has_text(h, "Ajouter : Compatible OpenAI"));
    type_into(&mut h, "Nom affiché", "Serveur de test");
    type_into(&mut h, "URL de base", &fake);
    scroll_click(&mut h, Role::Button, "Tester la connexion");
    settle(&mut h, "test réussi", |h| has_text(h, "2 modèles trouvés"));
    h.get_by_role_and_label(Role::Button, "Ajouter").scroll_to_me();
    pause(&mut h, 400);
    capture(&mut h, "settings-21-formulaire");

    click_button(&mut h, "Ajouter");
    settle(&mut h, "fournisseur ajouté", |h| has_text(h, "« Serveur de test » a été ajouté"));
    let list = server.api().get("/api/providers").expect("fournisseurs");
    let created = list.as_array().unwrap().iter().find(|p| p["label"] == "Serveur de test").cloned().expect("fournisseur créé côté serveur");
    assert_eq!(created["type"], "openai-compatible");
    assert_eq!(created["baseUrl"], fake.as_str());
    assert_eq!(h.state().shared().unwrap().requests.len(), 0, "les demandes sont traitées par la coquille");
    pause(&mut h, 400);
    capture(&mut h, "settings-22-ajoute");

    // Modification d'une fiche existante : la clé enregistrée n'est jamais renvoyée.
    scroll_click(&mut h, Role::Button, "Modifier Serveur maison");
    settle(&mut h, "fiche en modification", |h| has_text(h, "Modifier « Serveur maison »"));
    assert!(has_text(&h, "Laissez vide pour conserver la clé enregistrée."));
    h.get_by_role_and_label(Role::Button, "Valider").scroll_to_me();
    pause(&mut h, 400);
    capture(&mut h, "settings-24-modification");
    click_button(&mut h, "Valider");
    settle(&mut h, "fiche enregistrée", |h| has_text(h, "« Serveur maison » a été enregistré."));
    let list = server.api().get("/api/providers").expect("fournisseurs");
    let kept = list.as_array().unwrap().iter().find(|p| p["label"] == "Serveur maison").cloned().expect("fournisseur modifié");
    assert_eq!(kept["hasApiKey"], true, "champ vide : clé conservée");

    // Suppression avec confirmation en ligne.
    scroll_click(&mut h, Role::Button, "Supprimer Serveur de test");
    settle(&mut h, "confirmation", |h| has_text(h, "Supprimer « Serveur de test » ?"));
    capture(&mut h, "settings-23-confirmation");
    // Le mode Chat, sous la fenêtre, a aussi des boutons « Supprimer » : celui de la
    // confirmation est dessiné en dernier.
    h.query_all_by_role_and_label(Role::Button, "Supprimer").last().expect("Supprimer").click();
    h.step();
    settle(&mut h, "fournisseur supprimé", |h| has_text(h, "« Serveur de test » a été supprimé."));
    let list = server.api().get("/api/providers").expect("fournisseurs");
    assert!(list.as_array().unwrap().iter().all(|p| p["label"] != "Serveur de test"), "supprimé côté serveur");
    // La liste partagée (en-tête du chat…) est relue.
    settle(&mut h, "liste partagée relue", |h| {
        h.state().shared().is_some_and(|s| s.providers.list().iter().all(|p| p["label"] != "Serveur de test"))
    });
    assert_no_panic(&h);
}

#[test]
fn privacy_toggle_is_saved_on_the_server() {
    let _gpu = gpu();
    let server = FixtureServer::start("settings_privacy", "demo+settings");
    let mut h = harness(&server, SIZE);
    settle(&mut h, "réglages chargés", |h| h.state().shared().is_some_and(|s| s.settings.is_loaded()));
    let before = server.api().get("/api/settings").expect("réglages");
    assert_ne!(before["privacy"]["autoMemory"], true);

    open_settings(&mut h, SettingsTab::Privacy);
    settle(&mut h, "confidentialité", |h| has_text(h, "Mettre à jour la mémoire automatiquement"));
    h.get_by_role_and_label(Role::Switch, "Mettre à jour la mémoire automatiquement").click();
    settle(&mut h, "réglages de la mise à jour automatique", |h| has_text(h, "Quand mettre à jour"));
    capture(&mut h, "settings-30-confidentialite-auto");
    // Rien n'est envoyé avant « Enregistrer ».
    let mid = server.api().get("/api/settings").expect("réglages");
    assert_ne!(mid["privacy"]["autoMemory"], true);

    click_button(&mut h, "Enregistrer");
    settle(&mut h, "réglages fermés", |h| !settings_open(h));
    let after = server.api().get("/api/settings").expect("réglages");
    assert_eq!(after["privacy"]["autoMemory"], true);
    assert_eq!(after["privacy"]["autoMemoryMode"], "idle");
    assert_eq!(after["activeProviderId"], "lmstudio");
    assert_eq!(after["activeModel"], "modele-test");
    assert!(h.state().shared().unwrap().settings.bool_at("privacy.autoMemory"));
    assert_no_panic(&h);
}

/// Choisit une option d'une liste déroulante (désignée par sa valeur affichée).
fn pick(h: &mut Harness<'_, HectorApp>, combo: &str, option: &str) {
    // Plusieurs listes peuvent afficher la même valeur (« Automatique ») : la première.
    h.query_all_by_role_and_label(Role::ComboBox, combo).next().unwrap_or_else(|| panic!("« {combo} » introuvable")).scroll_to_me();
    pause(h, 400);
    h.query_all_by_role_and_label(Role::ComboBox, combo).next().unwrap().click();
    h.step();
    settle(h, "options", |h| h.query_all_by_role_and_label(Role::MenuItemCheckBox, option).next().is_some());
    h.get_by_role_and_label(Role::MenuItemCheckBox, option).click();
    h.step();
    settle(h, "choix fait", |h| h.query_all_by_role_and_label(Role::ComboBox, option).next().is_some());
}

/// Amène un texte à l'écran (titre d'une section… : les étiquettes sont en capitales).
fn show_text(h: &mut Harness<'_, HectorApp>, text: &str) {
    h.query_all_by_label(text).next().unwrap_or_else(|| panic!("« {text} » introuvable")).scroll_to_me();
    pause(h, 400);
}

/// Réglages des outils de l'agent (contrat des outils) : suivi des tâches, chargement des
/// outils, réveil, workflow, serveurs de langage (détectés et ajoutés), serveurs MCP (état,
/// secrets masqués gardés, ajout, projet approuvé, reconnexion) et Code Mode ; puis
/// « Enregistrer » envoie tout au serveur.
#[test]
fn code_agent_tools_are_edited_and_saved() {
    let _gpu = gpu();
    let server = FixtureServer::start("settings_agent", "demo+settings+tools");
    let mut h = harness(&server, SIZE);
    settle(&mut h, "réglages chargés", |h| h.state().shared().is_some_and(|s| s.settings.is_loaded()));
    open_settings(&mut h, SettingsTab::Code);
    settle(&mut h, "onglet Code", |h| has_text(h, "Suivi des tâches") && has_text(h, "rust-analyzer") && has_text(h, "Connecté"));

    // --- Tâches et outils, arrière-plan, workflow ---------------------------------------------
    show_text(&mut h, "Suivi des tâches");
    capture(&mut h, "settings-40-code-taches-outils");
    pick(&mut h, "Liste simple · TodoWrite", "Tâches détaillées · TaskCreate…");
    pick(&mut h, "Automatique", "À la demande");
    assert!(has_text(&h, "ne sont décrits qu’après une recherche du modèle"), "aide du mode choisi");
    scroll_click(&mut h, Role::Switch, "Réveil automatique");
    pick(&mut h, "Automatique", "3");

    // --- Intelligence de code : serveurs détectés, serveur ajouté -------------------------------
    show_text(&mut h, "Serveurs détectés");
    assert!(has_text(&h, "Disponible") && has_text(&h, "Introuvable") && has_text(&h, "Actif"));
    scroll_click(&mut h, Role::Button, "Ajouter un serveur de langage");
    settle(&mut h, "serveur de langage ajouté", |h| has_text(h, "Serveur de langage : indiquez un nom"));
    type_into(&mut h, "Nom du serveur de langage", "vue");
    type_into(&mut h, "Extensions du serveur de langage", ".vue");
    type_into(&mut h, "Commande du serveur de langage", "vue-language-server");
    type_into(&mut h, "Arguments du serveur de langage", "--stdio");
    settle(&mut h, "serveur de langage valide", |h| !has_text(h, "Serveur de langage"));
    show_text(&mut h, "Serveurs détectés");
    capture(&mut h, "settings-41-code-lsp");

    // --- Serveurs MCP : état, avertissement, secret enregistré jamais affiché -------------------
    show_text(&mut h, "Serveurs des projets");
    assert!(has_text(&h, "401 : jeton refusé") && has_text(&h, "schéma d’entrée corrigé") && has_text(&h, "3 outils · 1 ressource"));
    scroll_click(&mut h, Role::Button, "Modifier le serveur MCP fichiers");
    // (champ d'un secret : saisie masquée, rôle « mot de passe » ; requêtes sans rôle)
    settle(&mut h, "formulaire du serveur", |h| h.query_all_by_label("Valeur de la variable d’environnement 1").next().is_some());
    let token_row = (1..=2).find(|n| h.get_by_label(&format!("Nom de la variable d’environnement {n}")).value().as_deref() == Some("GITHUB_TOKEN")).expect("GITHUB_TOKEN");
    assert_eq!(h.get_by_label(&format!("Valeur de la variable d’environnement {token_row}")).value().unwrap_or_default(), "", "masque jamais affiché comme une valeur");
    h.get_by_role_and_label(Role::TextInput, "Arguments du serveur MCP").scroll_to_me();
    pause(&mut h, 400);
    capture(&mut h, "settings-42-code-mcp-formulaire");

    // Nouveau serveur stdio avec une variable d'environnement.
    scroll_click(&mut h, Role::Button, "Ajouter un serveur MCP");
    settle(&mut h, "nouveau serveur", |h| has_text(h, "Serveur MCP : indiquez un nom."));
    type_into(&mut h, "Nom du serveur MCP", "memoire");
    type_into(&mut h, "Commande du serveur MCP", "npx");
    type_into(&mut h, "Arguments du serveur MCP", "-y @modelcontextprotocol/server-memory");
    scroll_click(&mut h, Role::Button, "Ajouter une variable");
    settle(&mut h, "ligne ajoutée", |h| h.query_all_by_label("Nom de la variable d’environnement 1").next().is_some());
    type_into(&mut h, "Nom de la variable d’environnement 1", "MEMORY_FILE");
    type_into(&mut h, "Valeur de la variable d’environnement 1", "C:/memoire.json");
    settle(&mut h, "serveur valide", |h| !has_text(h, "Serveur MCP :") && has_text(h, "Non enregistré"));
    capture(&mut h, "settings-43-code-mcp-ajout");

    // --- Serveur déclaré par le projet : approuvé tout de suite, puis reconnexion --------------
    show_text(&mut h, "Serveurs des projets");
    assert!(has_text(&h, "base-de-donnees") && has_text(&h, "En attente de votre accord"));
    scroll_click(&mut h, Role::Button, "Approuver le serveur MCP base-de-donnees");
    settle(&mut h, "approuvé", |h| has_text(h, "« base-de-donnees » est approuvé pour ce projet.") && has_text(h, "Approuvé"));
    let code = server.api().get("/fake/settings/code").expect("réglages enregistrés");
    let approvals = code["mcpProjectServers"].as_object().expect("décision enregistrée tout de suite");
    assert_eq!(approvals.values().next().map(|m| m["base-de-donnees"].clone()), Some(serde_json::json!("approved")));
    scroll_click(&mut h, Role::Button, "Reconnecter le serveur MCP fichiers");
    settle(&mut h, "reconnexion demandée", |h| has_text(h, "Reconnexion de « fichiers » demandée."));
    assert_eq!(server.api().get("/fake/mcp/reconnects").unwrap(), serde_json::json!(["fichiers"]));
    show_text(&mut h, "Serveurs des projets");
    capture(&mut h, "settings-44-code-mcp-projet");

    // --- Code Mode, puis enregistrement -----------------------------------------------------------
    scroll_click(&mut h, Role::Switch, "Code Mode (REPL)");
    capture(&mut h, "settings-46-code-experimental");
    click_button(&mut h, "Enregistrer");
    settle(&mut h, "réglages fermés", |h| !settings_open(h));
    let code = server.api().get("/fake/settings/code").expect("réglages enregistrés");
    assert_eq!(code["taskTools"], "tasks");
    assert_eq!(code["toolSearch"], "always");
    assert_eq!(code["autoWake"], false);
    assert_eq!(code["workflowConcurrency"], 3);
    assert_eq!(code["codeMode"], true);
    assert_eq!(code["lspServers"], serde_json::json!([{ "name": "vue", "command": "vue-language-server", "args": ["--stdio"], "extensions": [".vue"] }]));
    let mcp = code["mcpServers"].as_array().expect("serveurs MCP");
    assert_eq!(mcp.len(), 3);
    assert_eq!(mcp[0]["env"]["GITHUB_TOKEN"], "ghp_secret_de_test_1234", "masque renvoyé tel quel : secret gardé");
    assert_eq!(mcp[1]["headers"]["Authorization"], "Bearer secret-de-test-9876");
    assert_eq!(mcp[2], serde_json::json!({ "name": "memoire", "enabled": true, "type": "stdio", "command": "npx", "args": ["-y", "@modelcontextprotocol/server-memory"], "env": { "MEMORY_FILE": "C:/memoire.json" } }));
    assert_eq!(code["mcpProjectServers"].as_object().map(|m| m.len()), Some(1), "décision de projet non écrasée par « Enregistrer »");
    assert_no_panic(&h);
}

/// Serveur sans les routes MCP et LSP : le dire simplement, sans erreur.
#[test]
fn code_tools_routes_missing_are_quiet() {
    let _gpu = gpu();
    let server = FixtureServer::start("settings_agent_absent", "demo+settings+tools-absent");
    let mut h = harness(&server, SIZE);
    settle(&mut h, "réglages chargés", |h| h.state().shared().is_some_and(|s| s.settings.is_loaded()));
    open_settings(&mut h, SettingsTab::Code);
    settle(&mut h, "fonctions indisponibles", |h| {
        has_text(h, "La liste des serveurs de langage n’est pas disponible sur ce serveur.") && has_text(h, "L’état des serveurs MCP n’est pas disponible sur ce serveur.")
    });
    assert!(!has_text(&h, "illisible"), "pas d'erreur bruyante");
    show_text(&mut h, "Serveurs détectés");
    capture(&mut h, "settings-45-code-outils-indisponibles");
    assert_no_panic(&h);
}

#[test]
fn invalid_code_settings_are_refused_locally() {
    let _gpu = gpu();
    let server = FixtureServer::start("settings_code", "demo+settings");
    let mut h = harness(&server, SIZE);
    settle(&mut h, "réglages chargés", |h| h.state().shared().is_some_and(|s| s.settings.is_loaded()));
    open_settings(&mut h, SettingsTab::Code);
    settle(&mut h, "onglet Code", |h| has_text(h, "Toujours autoriser"));
    type_into_role(&mut h, Role::MultilineTextInput, "Toujours autoriser", "Bash(npm test:*)\n1Edit");
    settle(&mut h, "règle invalide signalée", |h| has_text(h, "n’est pas une règle valide"));
    // Enregistrer depuis un autre onglet ramène sur Hector Code avec l'erreur.
    h.get_by_role_and_label(Role::Tab, "Outils du chat").click();
    h.step();
    click_button(&mut h, "Enregistrer");
    settle(&mut h, "erreur affichée", |h| {
        h.query_all_by_role_and_label(Role::Tab, "Hector Code").next().is_some_and(|t| t.accesskit_node().toggled() == Some(egui::accesskit::Toggled::True))
            && h.query_all_by_label_contains("Toujours autoriser, ligne 2").count() >= 2
    });
    capture(&mut h, "settings-31-code-invalide");
    assert!(settings_open(&h), "la fenêtre reste ouverte");
    let s = server.api().get("/api/settings").expect("réglages");
    assert_eq!(s["code"]["permissions"]["allow"].as_array().map(Vec::len), Some(0));
    assert_no_panic(&h);
}

/// Mode Auto : le modèle qui vérifie les verdicts du classifieur se choisit dans l'onglet
/// Code (« Aucune vérification » par défaut), part au serveur avec « Enregistrer », et le
/// retour à « Aucune vérification » renvoie null.
#[test]
fn auto_mode_verifier_is_chosen_and_saved() {
    let _gpu = gpu();
    let server = FixtureServer::start("settings_verifier", "demo+settings");
    let mut h = harness(&server, SIZE);
    settle(&mut h, "réglages chargés", |h| h.state().shared().is_some_and(|s| s.settings.is_loaded()));
    let before = server.api().get("/api/settings").expect("réglages");
    assert_eq!(before["code"]["autoModeVerifierModel"], serde_json::Value::Null, "aucune vérification par défaut");

    open_settings(&mut h, SettingsTab::Code);
    settle(&mut h, "onglet Code", |h| has_text(h, "Vérification des verdicts") && h.query_all_by_role_and_label(Role::ComboBox, "Aucune vérification").next().is_some());
    pick(&mut h, "Aucune vérification", "LM Studio · autre-modele");
    show_text(&mut h, "Vérification des verdicts");
    capture(&mut h, "settings-15-code-verification");
    click_button(&mut h, "Enregistrer");
    settle(&mut h, "réglages fermés", |h| !settings_open(h));
    let after = server.api().get("/api/settings").expect("réglages");
    assert_eq!(after["code"]["autoModeVerifierModel"], serde_json::json!({ "providerId": "lmstudio", "model": "autre-modele" }));
    assert_eq!(after["code"]["autoModeModel"], serde_json::Value::Null, "classifieur inchangé : modèle de la session");

    // Retour à « Aucune vérification ».
    open_settings(&mut h, SettingsTab::Code);
    settle(&mut h, "choix relu", |h| h.query_all_by_role_and_label(Role::ComboBox, "LM Studio · autre-modele").next().is_some());
    pick(&mut h, "LM Studio · autre-modele", "Aucune vérification");
    click_button(&mut h, "Enregistrer");
    settle(&mut h, "réglages fermés", |h| !settings_open(h));
    let reset = server.api().get("/api/settings").expect("réglages");
    assert_eq!(reset["code"]["autoModeVerifierModel"], serde_json::Value::Null);
    assert_no_panic(&h);
}

/// Onglet « Apparence » : le thème change aussitôt (jetons, visuels egui), sans
/// redémarrage, et la préférence locale `theme` est enregistrée ; tous les onglets
/// des réglages sont ensuite capturés en sombre.
#[test]
fn appearance_switches_immediately_and_is_remembered() {
    let _gpu = gpu();
    let server = FixtureServer::start("settings_theme", "demo+settings");
    let mut h = harness_in(&server, SIZE, egui::Theme::Light);
    settle(&mut h, "réglages chargés", |h| h.state().shared().is_some_and(|s| s.settings.is_loaded()));
    assert!(!hector_core::theme::is_dark());
    open_settings(&mut h, SettingsTab::Appearance);
    settle(&mut h, "onglet Apparence", |h| has_text(h, "Thème") && h.query_all_by_role_and_label(Role::Tab, "Sombre").next().is_some());
    capture(&mut h, "settings-50-apparence");

    h.get_by_role_and_label(Role::Tab, "Sombre").click();
    h.step();
    h.step();
    assert!(hector_core::theme::is_dark(), "thème sombre appliqué aussitôt");
    assert_eq!(h.ctx.theme(), egui::Theme::Dark, "visuels egui sombres");
    assert_eq!(h.state().shared().unwrap().prefs.str("theme"), Some("dark"));
    pause(&mut h, 200);
    capture(&mut h, "dark-settings-50-apparence");

    // « Système » : Windows inconnu des tests, donc thème de repli (clair). Le premier
    // « Système » est celui du thème (le second, celui des animations).
    h.query_all_by_role_and_label(Role::Tab, "Système").next().expect("segment « Système » du thème").click();
    h.step();
    h.step();
    assert!(!hector_core::theme::is_dark());
    assert_eq!(h.state().shared().unwrap().prefs.str("theme"), Some("system"));

    h.get_by_role_and_label(Role::Tab, "Sombre").click();
    pause(&mut h, 200);
    for (label, marker, name) in [
        ("Fournisseurs & modèle", "Modèle actif", "dark-settings-51-fournisseurs"),
        ("Confidentialité · Mémoire", "Mettre à jour la mémoire automatiquement", "dark-settings-52-confidentialite"),
        ("Outils du chat", "Autoriser les appels d’outils", "dark-settings-53-outils"),
        ("Hector Code", "Mode par défaut des nouvelles sessions", "dark-settings-54-code"),
    ] {
        h.get_by_role_and_label(Role::Tab, label).click();
        settle(&mut h, label, |h| has_text(h, marker));
        pause(&mut h, 300);
        capture(&mut h, name);
    }
    // Menu déroulant et fenêtre de confirmation en sombre.
    h.get_by_role_and_label(Role::Tab, "Confidentialité · Mémoire").click();
    settle(&mut h, "confidentialité", |h| has_button(h, "Afficher et gérer la mémoire"));
    click_button(&mut h, "Afficher et gérer la mémoire");
    settle(&mut h, "mémoire", |h| has_text(h, "Prefers concise answers.") && has_text(h, "Retiens que je préfère des réponses concises"));
    pause(&mut h, 300);
    capture(&mut h, "dark-settings-55-memoire");
    assert!(hector_core::theme::is_dark());
    assert_no_panic(&h);
}

/// Premier démarrage en thème sombre (l'assistant suit le thème).
#[test]
fn dark_onboarding() {
    let _gpu = gpu();
    let server = FixtureServer::start("settings_dark_fresh", "fresh");
    let mut h = harness_in(&server, SIZE, egui::Theme::Dark);
    settle(&mut h, "assistant de bienvenue", |h| has_text(h, "Bienvenue dans HectorLLM"));
    assert!(hector_core::theme::is_dark());
    capture(&mut h, "dark-settings-00-bienvenue");
    click_button(&mut h, "Commencer");
    settle(&mut h, "étape fournisseur", |h| has_text(h, "Connectez un fournisseur") && has_button(h, "Tester la connexion"));
    click_button(&mut h, "Tester la connexion");
    settle(&mut h, "modèles trouvés", |h| has_text(h, "2 modèles trouvés"));
    capture(&mut h, "dark-settings-01-fournisseur");
    click_button(&mut h, "Claude");
    settle(&mut h, "formulaire Claude", |h| has_text(h, "quittent votre machine vers Anthropic"));
    capture(&mut h, "dark-settings-02-claude");
    scroll_click(&mut h, Role::Button, "Configurer plus tard");
    settle(&mut h, "étape prénom", |h| has_text(h, "Comment doit-on vous appeler ?"));
    type_into(&mut h, "Prénom", "Alex");
    capture(&mut h, "dark-settings-03-prenom");
    assert_no_panic(&h);
}

/// Réglages › Mises à jour contre la fausse API GitHub du serveur de test : aucune version
/// publiée d'abord (scénario `demo`), puis une version 9.9.0 (scénario `demo+update`) avec
/// ses notes. Aucune installation n'est donnée au serveur de test : l'application prévient sans proposer
/// d'installer (parcours complet : `ui_update.rs`). La recherche automatique se désactive.
#[test]
fn updates_tab_reads_github_releases() {
    let _gpu = gpu();
    // Aucune version publiée.
    let server = FixtureServer::start("settings_update_none", "demo");
    let mut h = harness(&server, SIZE);
    settle(&mut h, "réglages chargés", |h| h.state().shared().is_some_and(|s| s.settings.is_loaded()));
    open_settings(&mut h, SettingsTab::Updates);
    settle(&mut h, "onglet des mises à jour", |h| has_text(h, "Mises à jour") && has_button(h, "Rechercher des mises à jour"));
    assert!(has_text(&h, &format!("HectorLLM {}", hector_core::update::VERSION)));
    click_button(&mut h, "Rechercher des mises à jour");
    settle(&mut h, "aucune version", |h| has_text(h, "Aucune version n’est encore publiée."));
    drop(h);
    drop(server);

    // Une version plus récente publiée.
    let server = FixtureServer::start("settings_update", "demo+update");
    let mut h = harness(&server, SIZE);
    settle(&mut h, "réglages chargés", |h| h.state().shared().is_some_and(|s| s.settings.is_loaded()));
    open_settings(&mut h, SettingsTab::Updates);
    settle(&mut h, "onglet des mises à jour", |h| has_button(h, "Rechercher des mises à jour"));
    click_button(&mut h, "Rechercher des mises à jour");
    settle(&mut h, "version disponible", |h| has_text(h, "La version 9.9.0 est disponible") && has_text(h, "Nouveautés de la version 9.9.0"));
    assert!(has_text(&h, "Interface plus fluide sur les longues discussions"), "notes de version");
    assert!(has_text(&h, "compilée depuis les sources"), "copie sans dépôt : prévenue");
    assert!(!has_button(&h, "Installer la mise à jour"), "nulle part où l'installer");
    pause(&mut h, 300);
    capture(&mut h, "settings-60-mises-a-jour");

    // Recherche automatique : désactivable (préférence locale).
    let switch = "Rechercher les mises à jour automatiquement";
    assert_eq!(h.state().shared().and_then(|s| s.prefs.bool(hector_core::update::AUTO_PREF)), None, "active par défaut");
    scroll_click(&mut h, Role::Switch, switch);
    settle(&mut h, "recherche automatique coupée", |h| h.state().shared().and_then(|s| s.prefs.bool(hector_core::update::AUTO_PREF)) == Some(false));
    assert_no_panic(&h);
}
