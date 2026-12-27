//! Panneau « Git » du mode Code contre le vrai serveur et de vrais dépôts jetables (scénario
//! `demo+code+git`) : modifications et diffs, message rédigé par le modèle, commit, envoi
//! refusé puis récupération, historique, branches, dossier sans dépôt (création, signature,
//! fichier de secrets), fusion en conflit, et relecture après un tour du modèle.
//!
//! `HECTOR_CAPTURE=<dossier> cargo test -p hectorllm --test ui_git`

mod support;

use std::path::PathBuf;
use std::process::Command;

use egui::{Key, Modifiers, Role};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use hectorllm::HectorApp;
use support::*;

const SIZE: egui::Vec2 = egui::vec2(1440.0, 860.0);
const COMPOSER: &str = "Message pour Hector";
const CLOSE: &str = "Fermer le panneau Git";

type H<'a> = Harness<'a, HectorApp>;

fn label_exists(h: &H<'_>, label: &str) -> bool {
    h.query_all_by_label(label).next().is_some()
}

fn click(h: &mut H<'_>, label: &str) {
    h.query_all_by_label(label).next().unwrap_or_else(|| panic!("« {label} » introuvable")).scroll_to_me();
    for _ in 0..3 {
        h.step();
    }
    h.query_all_by_label(label).next().unwrap().click();
    h.step();
}

fn role(h: &H<'_>, role: Role, label: &str) -> bool {
    h.query_all_by_role_and_label(role, label).next().is_some()
}

fn click_role(h: &mut H<'_>, role: Role, label: &str) {
    h.get_by_role_and_label(role, label).click();
    h.step();
}

fn toast(h: &H<'_>, text: &str) -> bool {
    h.state().shared().is_some_and(|s| s.toasts.iter().any(|t| t.text.contains(text) && !t.error))
}

fn fill(h: &mut H<'_>, label: &str, text: &str) {
    h.get_by_label(label).focus();
    h.step();
    h.step();
    h.get_by_label(label).type_text(text);
    h.step();
}

fn message(h: &H<'_>) -> String {
    h.get_by_label("Message du commit").value().unwrap_or_default()
}

/// git dans un dépôt du scénario (lecture seule).
fn git(server: &FixtureServer, repo: &str, args: &[&str]) -> String {
    let dir: PathBuf = server.data.join("depots").join(repo);
    let out = Command::new("git").args(args).current_dir(dir).output().expect("git");
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

/// Mode Code, sur la session voulue.
fn open(tag: &str, title: &str, theme: egui::Theme, size: egui::Vec2) -> (FixtureServer, H<'static>) {
    let server = FixtureServer::start(tag, "demo+code+git");
    let mut h = harness_in(&server, size, theme);
    settle(&mut h, "mode Chat", |h| label_exists(h, "Nouvelle discussion"));
    h.get_by_label("Code").click();
    settle(&mut h, "session listée", |h| label_exists(h, title));
    click(&mut h, title);
    settle(&mut h, "session ouverte", |h| label_exists(h, COMPOSER));
    (server, h)
}

/// Des modifications au dépôt distant : diff, message rédigé, commit, envoi, historique.
#[test]
fn changes_commit_and_push() {
    let _gpu = gpu();
    let (server, mut h) = open("git_push", "Panneau de commande", test_theme(), SIZE);
    settle(&mut h, "pastille de la branche", |h| label_exists(h, "Panneau Git, branche main · 5"));
    capture(&mut h, "git-01-pastille");
    click(&mut h, "Panneau Git, branche main · 5");
    settle(&mut h, "panneau", |h| label_exists(h, CLOSE) && label_exists(h, "Modifications (5)") && label_exists(h, "Modifié : src/panier.js"));
    for f in ["Nouveau : src/tva.js", "Nouveau : images/logo.bin", "Supprimé : src/obsolete.js", "Renommé : src/format.js"] {
        assert!(label_exists(&h, f), "{f}");
    }
    assert!(label_exists(&h, "Pousser (1)") && label_exists(&h, "Récupérer (1)"), "échanges avec le dépôt distant");
    // Le renommage est déjà dans l'index (`git mv`).
    assert!(label_exists(&h, "Commiter (1)"));
    capture(&mut h, "git-02-modifications");
    // Panneau ouvert et rien à faire : plus aucune image demandée.
    assert!((0..3).any(|_| h.try_run().is_ok()), "le panneau au repos demande encore des images");

    // Un clic déplie le diff ; cocher prépare le commit.
    click(&mut h, "Modifié : src/panier.js");
    settle(&mut h, "diff", |h| label_exists(h, "Modifications : 3 lignes ajoutées, 2 supprimées"));
    click(&mut h, "Inclure src/panier.js dans le commit");
    settle(&mut h, "fichier coché", |h| label_exists(h, "Commiter (2)"));
    capture(&mut h, "git-03-diff");
    h.run_steps(2);
    settle(&mut h, "index à jour", |_| git(&server, "panier", &["diff", "--cached", "--name-only"]).contains("src/panier.js"));

    // Le modèle rédige le message, qui reste modifiable.
    click(&mut h, "Rédiger le message");
    settle(&mut h, "message rédigé", |h| message(h).ends_with("au centime.") && label_exists(h, "Rédiger le message"));
    assert_eq!(message(&h), "Compte les quantités dans le total\n\nArrondit aussi le montant au centime.");
    capture(&mut h, "git-04-message");
    click(&mut h, "Commiter (2)");
    settle(&mut h, "commit créé", |h| label_exists(h, "Commiter tout (3)") && label_exists(h, "Pousser (2)"));
    assert!(toast(&h, "créé"), "le commit est annoncé");
    assert!(message(&h).is_empty(), "le message repart vide");
    assert_eq!(git(&server, "panier", &["log", "-1", "--format=%s"]), "Compte les quantités dans le total");

    // Le dépôt distant a un commit de plus : l'envoi est refusé, le panneau propose la suite.
    click(&mut h, "Pousser (2)");
    settle(&mut h, "envoi refusé", |h| role(h, Role::Button, "Récupérer") || label_exists(h, "Fusionner"));
    capture(&mut h, "git-05-envoi-refuse");
    if role(&h, Role::Button, "Récupérer") {
        click_role(&mut h, Role::Button, "Récupérer");
        settle(&mut h, "branches divergentes", |h| label_exists(h, "Fusionner"));
        capture(&mut h, "git-06-divergence");
    }
    // Des fichiers suivis sont encore modifiés : seule la fusion est possible.
    assert!(h.get_by_label("Rebaser").accesskit_node().is_disabled());
    click(&mut h, "Fusionner");
    settle(&mut h, "commits réunis", |h| !label_exists(h, "Rebaser") && label_exists(h, "Pousser (3)") && label_exists(h, "Récupérer"));
    assert!(toast(&h, "1 commit récupéré"));
    assert!(server.data.join("depots/panier/docs/livraison.md").exists());
    click(&mut h, "Pousser (3)");
    settle(&mut h, "commits envoyés", |h| label_exists(h, "Pousser") && !label_exists(h, "Pousser (3)"));
    assert!(toast(&h, "Commits envoyés vers origin/main"));
    assert!(git(&server, "distant.git", &["log", "--format=%s", "main"]).contains("Compte les quantités dans le total"));

    // Historique : un commit se déplie, ses fichiers aussi.
    click(&mut h, "Historique");
    settle(&mut h, "historique", |h| has_text(h, "Rend le taux de remise réglable") && has_text(h, "Premier jet du calcul"));
    capture(&mut h, "git-07-historique");
    let row = h.get_by_label_contains(": Rend le taux de remise réglable").accesskit_node().label().unwrap_or_default();
    click(&mut h, &row);
    settle(&mut h, "détail du commit", |h| has_text(h, "Le taux était écrit en dur") && label_exists(h, "Modifié : src/remise.js"));
    click(&mut h, "Modifié : src/remise.js");
    settle(&mut h, "diff du commit", |h| has_text(h, "Modifications : 1 ligne ajoutée, 1 supprimée"));
    capture(&mut h, "git-08-commit-deplie");
    click(&mut h, CLOSE);
    settle(&mut h, "panneau fermé", |h| !label_exists(h, CLOSE));
    assert_no_panic(&h);
}

/// Branches : chercher, créer, revenir ; abandonner une modification demande confirmation.
#[test]
fn branches_and_discard() {
    let _gpu = gpu();
    let (server, mut h) = open("git_branches", "Panneau de commande", test_theme(), SIZE);
    // Raccourci clavier.
    h.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::G);
    settle(&mut h, "panneau", |h| label_exists(h, "Branche main") && label_exists(h, "Modifications (5)"));
    click(&mut h, "Branche main");
    settle(&mut h, "menu des branches", |h| label_exists(h, "essai/livraison"));
    capture(&mut h, "git-10-branches");
    fill(&mut h, "Chercher ou créer une branche", "tva réduite");
    settle(&mut h, "création proposée", |h| label_exists(h, "Créer la branche « tva-réduite »"));
    capture(&mut h, "git-11-nouvelle-branche");
    h.key_press(Key::Enter);
    settle(&mut h, "branche créée", |h| label_exists(h, "Branche tva-réduite") && label_exists(h, "Pousser (1)") && has_text(h, "Branche pas encore envoyée"));
    assert_eq!(git(&server, "panier", &["branch", "--show-current"]), "tva-réduite");

    // Abandon d'un fichier : rien sans confirmation.
    let source = server.data.join("depots/panier/src/panier.js");
    click(&mut h, "Abandonner src/panier.js");
    settle(&mut h, "confirmation", |h| label_exists(h, "Abandonner"));
    capture(&mut h, "git-12-abandon");
    click(&mut h, "Annuler");
    settle(&mut h, "annulé", |h| !label_exists(h, "Abandonner"));
    assert!(std::fs::read_to_string(&source).unwrap().contains("quantite"));
    click(&mut h, "Abandonner src/panier.js");
    settle(&mut h, "confirmation", |h| label_exists(h, "Abandonner"));
    click(&mut h, "Abandonner");
    settle(&mut h, "fichier rétabli", |h| label_exists(h, "Modifications (4)"));
    assert!(!std::fs::read_to_string(&source).unwrap().contains("quantite"));
    assert_no_panic(&h);
}

/// Dossier sans dépôt : le créer, signer, puis commiter malgré un fichier de secrets.
#[test]
fn start_a_repository() {
    let _gpu = gpu();
    let (server, mut h) = open("git_init", "Dossier sans dépôt", test_theme(), SIZE);
    click(&mut h, "Git");
    settle(&mut h, "dossier sans dépôt", |h| label_exists(h, "Créer un dépôt Git"));
    capture(&mut h, "git-20-sans-depot");
    click(&mut h, "Créer un dépôt Git");
    settle(&mut h, "signature demandée", |h| label_exists(h, "Modifications (2)") && label_exists(h, "Nom du signataire"));
    capture(&mut h, "git-21-signature");
    fill(&mut h, "Nom du signataire", "Alex Martin");
    fill(&mut h, "Adresse e-mail du signataire", "alex@example.invalid");
    click(&mut h, "Enregistrer");
    settle(&mut h, "message", |h| label_exists(h, "Commiter tout (2)"));
    fill(&mut h, "Message du commit", "Premières notes");
    h.key_press_modifiers(Modifiers::COMMAND, Key::Enter);
    settle(&mut h, "secrets signalés", |h| label_exists(h, "Commiter quand même"));
    capture(&mut h, "git-22-secrets");
    click(&mut h, "Annuler");
    settle(&mut h, "rien de commité", |h| !label_exists(h, "Commiter quand même"));
    click(&mut h, "Inclure idees.md dans le commit");
    settle(&mut h, "un seul fichier", |h| label_exists(h, "Commiter (1)"));
    click(&mut h, "Commiter (1)");
    settle(&mut h, "commit créé", |h| label_exists(h, "Modifications (1)") && has_text(h, "Dépôt local"));
    assert_eq!(git(&server, "notes", &["ls-files"]), "idees.md");
    assert_no_panic(&h);
}

/// Fusion arrêtée : ce qu'il reste à faire, demande au modèle, abandon.
#[test]
fn a_merge_in_conflict() {
    let _gpu = gpu();
    let (server, mut h) = open("git_conflict", "Fusion en conflit", test_theme(), SIZE);
    settle(&mut h, "pastille", |h| label_exists(h, "Panneau Git, branche main · 1"));
    click(&mut h, "Git");
    settle(&mut h, "conflit", |h| label_exists(h, "En conflit : prix.txt") && has_text(h, "1 fichier est en conflit"));
    capture(&mut h, "git-30-conflit");
    click(&mut h, "Demander à Hector de résoudre");
    settle(&mut h, "demande dans la saisie", |h| h.get_by_label(COMPOSER).value().unwrap_or_default().contains("- prix.txt"));
    click(&mut h, "Abandonner la fusion");
    settle(&mut h, "confirmation", |h| label_exists(h, "Abandonner"));
    click(&mut h, "Abandonner");
    settle(&mut h, "fusion abandonnée", |h| has_text(h, "Rien à commiter"));
    capture(&mut h, "git-31-rien");
    assert_eq!(git(&server, "conflit", &["status", "--porcelain"]), "");
    assert_no_panic(&h);
}

/// Un tour du modèle change des fichiers : le panneau suit sans qu'on le demande. Thème
/// sombre, fenêtre étroite.
#[test]
fn a_turn_refreshes_the_panel() {
    let _gpu = gpu();
    let (_server, mut h) = open("git_turn", "Panneau de commande", egui::Theme::Dark, egui::vec2(1100.0, 760.0));
    fill(&mut h, COMPOSER, "/git");
    h.key_press(Key::Enter);
    settle(&mut h, "panneau", |h| label_exists(h, "Modifications (5)"));
    fill(&mut h, COMPOSER, "écris le fichier");
    h.key_press(Key::Enter);
    // (Le mode Auto demande l'accord : le faux modèle ne rend pas de verdict.)
    settle(&mut h, "autorisation", |h| label_exists(h, "Oui"));
    capture(&mut h, "dark-git-39-autorisation");
    click(&mut h, "Oui");
    settle(&mut h, "fichier du modèle", |h| label_exists(h, "Nouveau : bonjour.txt") && label_exists(h, "Modifications (6)"));
    click(&mut h, "Nouveau : bonjour.txt");
    settle(&mut h, "contenu", |h| has_text(h, "Modifications : 1 ligne ajoutée"));
    capture(&mut h, "dark-git-40-apres-un-tour");
    // Les questions à côté prennent la même place.
    click(&mut h, "Questions à côté");
    settle(&mut h, "un seul panneau", |h| label_exists(h, "Fermer les questions à côté") && !label_exists(h, CLOSE));
    assert_no_panic(&h);
}
