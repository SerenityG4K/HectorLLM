//! Mise à jour installée d'un clic, dans l'application complète et contre le vrai serveur
//! (scénario `demo+update` : fausse API GitHub, vraie petite archive) : la carte des barres
//! latérales, le téléchargement, l'attente de ce qui travaille, le compte à rebours, le plan
//! remis à l'installation. L'installation est remplacée par un relevé : aucun fichier n'est
//! touché, aucune application n'est lancée.

mod support;

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use egui::accesskit::Role;
use egui::vec2;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use hector_core::update::{Install, Plan, Stage};
use hector_core::{Mode, Request, SettingsTab};
use hectorllm::HectorApp;
use serde_json::json;
use support::*;

const SIZE: egui::Vec2 = vec2(1280.0, 820.0);

type Plans = Rc<RefCell<Vec<Plan>>>;

fn control(server: &FixtureServer, patch: serde_json::Value) {
    server.api().post("/fixture/update", &patch).expect("réglage du serveur de test");
}

fn has_button(h: &Harness<'_, HectorApp>, label: &str) -> bool {
    h.query_by_role_and_label(Role::Button, label).is_some()
}

fn click(h: &mut Harness<'_, HectorApp>, label: &str) {
    h.get_by_role_and_label(Role::Button, label).click();
    h.step();
    h.step();
}

fn stage(h: &Harness<'_, HectorApp>) -> Stage {
    h.state().shared().expect("état partagé").update.stage()
}

/// Application installée dans `place`, version 9.9.0 trouvée ; les plans sont relevés.
fn found(server: &FixtureServer, place: Install) -> (Harness<'static, HectorApp>, Plans) {
    let mut h = harness(server, SIZE);
    settle(&mut h, "réglages chargés", |h| h.state().shared().is_some_and(|s| s.settings.is_loaded()));
    let plans: Plans = Default::default();
    let seen = plans.clone();
    h.state_mut().set_installer(Box::new(move |p| {
        seen.borrow_mut().push(p.clone());
        Ok(())
    }));
    let s = h.state_mut().shared_mut().unwrap();
    s.update.set_place(place);
    let (api, ctx) = (s.api.clone(), s.ctx.clone());
    s.update.check(&ctx, &api);
    settle(&mut h, "version trouvée", |h| stage(h) != Stage::None);
    (h, plans)
}

fn installed() -> Install {
    Install::Packaged(PathBuf::from("C:\\essai\\HectorLLM"))
}

/// La carte tient dans la barre latérale, sous la liste et au-dessus de la zone utilisateur.
fn assert_card_in_place(h: &Harness<'_, HectorApp>, title: &str) {
    let card = h.get_by_label(title).rect();
    let user = h.get_by_role_and_label(Role::Button, "Réglages").rect();
    assert!(card.right() < 260.0, "{card:?}");
    assert!(card.bottom() < user.top() && user.bottom() <= SIZE.y + 0.5, "carte {card:?}, zone utilisateur {user:?}");
}

#[test]
fn one_click_downloads_waits_and_restarts() {
    let _gpu = gpu();
    let server = FixtureServer::start("update_click", "demo+update");
    control(&server, json!({ "hold": true, "busy": true }));
    let (mut h, plans) = found(&server, installed());
    settle(&mut h, "carte", |h| has_button(h, "Installer"));
    assert_card_in_place(&h, "Version 9.9.0 disponible");
    capture(&mut h, "update-01-disponible");

    // Un clic : le téléchargement avance dans la carte.
    click(&mut h, "Installer");
    assert!(matches!(stage(&h), Stage::Downloading(_)), "dit tout de suite : {:?}", stage(&h));
    settle(&mut h, "moitié reçue", |h| matches!(stage(h), Stage::Downloading(Some(p)) if (0.4..0.6).contains(&p)));
    settle(&mut h, "avancement affiché", |h| has_text(h, "Téléchargement… 50 %"));
    capture(&mut h, "update-02-telechargement");

    // Prête, mais une réponse s'écrit : rien n'est interrompu.
    control(&server, json!({ "hold": false }));
    settle(&mut h, "attente", |h| matches!(stage(h), Stage::Waiting(_)));
    assert!(has_text(&h, "Elle s’installera quand la réponse en cours sera écrite."));
    assert_card_in_place(&h, "Version 9.9.0 prête");
    capture(&mut h, "update-03-attente");
    for _ in 0..200 {
        h.step();
    }
    assert!(plans.borrow().is_empty(), "attend la fin de la réponse");

    // La réponse finie, un serveur lancé par Hector Code tourne encore : il est nommé.
    control(&server, json!({ "busy": false, "server": "ComfyUI" }));
    settle(&mut h, "serveur", |h| has_text(h, "Elle s’installera quand le serveur « ComfyUI », lancé par Hector Code, sera arrêté."));
    assert_card_in_place(&h, "Version 9.9.0 prête");
    capture(&mut h, "update-03-serveur");
    assert!(plans.borrow().is_empty(), "attend l'arrêt du serveur");

    // Plus rien ne travaille : compte à rebours, puis l'installation.
    control(&server, json!({ "server": null }));
    settle(&mut h, "compte à rebours", |h| has_text(h, "Redémarrage dans"));
    assert!(has_button(&h, "Plus tard"));
    capture_now(&mut h, "update-04-compte-a-rebours");
    settle(&mut h, "installation", |_| !plans.borrow().is_empty());
    let plan = plans.borrow()[0].clone();
    assert_eq!(plan.install, Path::new("C:\\essai\\HectorLLM"));
    let staged = plan.staged.expect("version téléchargée");
    assert!(staged.starts_with(server.data.join("updates").join("9.9.0")) && staged.join("HectorLLM.exe").is_file(), "{staged:?}");
    assert_eq!(stage(&h), Stage::Restarting);
    for _ in 0..20 {
        h.step();
    }
    assert_eq!(plans.borrow().len(), 1, "une seule installation");
    assert_no_panic(&h);
}

#[test]
fn an_unsent_message_holds_the_restart() {
    let _gpu = gpu();
    let server = FixtureServer::start("update_unsent", "demo+update");
    let (mut h, plans) = found(&server, installed());
    // Dans Hector Code : la même carte, au même endroit.
    h.state_mut().shared_mut().unwrap().request(Request::SwitchMode(Mode::Code));
    settle(&mut h, "carte dans Hector Code", |h| has_button(h, "Nouvelle session") && has_button(h, "Installer"));
    assert_card_in_place(&h, "Version 9.9.0 disponible");
    capture(&mut h, "update-05-code");

    h.state_mut().shared_mut().unwrap().request(Request::SwitchMode(Mode::Chat));
    settle(&mut h, "saisie du chat", |h| h.query_all_by_role(Role::MultilineTextInput).next().is_some());
    let input = h.query_all_by_role(Role::MultilineTextInput).next().unwrap();
    input.focus();
    h.step();
    h.query_all_by_role(Role::MultilineTextInput).next().unwrap().type_text("Un message commencé");
    h.step();
    click(&mut h, "Installer");
    settle(&mut h, "attente du message", |h| has_text(h, "Elle s’installera quand votre message sera envoyé"));
    capture(&mut h, "update-06-message-non-envoye");
    for _ in 0..200 {
        h.step();
    }
    assert!(plans.borrow().is_empty(), "le message serait perdu");
    click(&mut h, "Installer maintenant");
    settle(&mut h, "installation forcée", |_| !plans.borrow().is_empty());
    assert_no_panic(&h);
}

#[test]
fn a_bad_download_is_said_retried_or_put_off() {
    let _gpu = gpu();
    let server = FixtureServer::start("update_broken", "demo+update");
    control(&server, json!({ "broken": true }));
    let (mut h, plans) = found(&server, installed());
    settle(&mut h, "carte", |h| has_button(h, "Installer"));
    click(&mut h, "Installer");
    settle(&mut h, "échec dit", |h| has_text(h, "Mise à jour impossible") && has_button(h, "Réessayer"));
    assert!(has_text(&h, "Rien n’a été installé"));
    capture(&mut h, "update-07-echec");

    // Réessai réussi ; « Plus tard » pendant le compte à rebours : rien ne s'installe.
    control(&server, json!({ "broken": false }));
    click(&mut h, "Réessayer");
    settle(&mut h, "compte à rebours", |h| has_text(h, "Redémarrage dans"));
    click(&mut h, "Plus tard");
    settle(&mut h, "carte masquée", |h| !has_text(h, "Version 9.9.0"));
    for _ in 0..200 {
        h.step();
    }
    assert!(plans.borrow().is_empty());

    // Les réglages la proposent encore : déjà téléchargée, elle s'installe aussitôt.
    h.state_mut().shared_mut().unwrap().request(Request::OpenSettings(SettingsTab::Updates));
    settle(&mut h, "onglet", |h| has_button(h, "Installer la mise à jour"));
    // Un remplacement qui ne peut pas commencer est dit, l'application reste ouverte.
    h.state_mut().set_installer(Box::new(|_| Err("HectorLLM ne peut pas écrire dans C:\\essai.".into())));
    click(&mut h, "Installer la mise à jour");
    settle(&mut h, "refus dit", |h| has_text(h, "ne peut pas écrire dans C:\\essai."));
    assert!(matches!(stage(&h), Stage::Failed(_)));
    assert_no_panic(&h);
}

/// Copie compilée depuis les sources : la version publiée s'installe à côté ; si elle y est
/// déjà, elle s'ouvre sans rien télécharger.
#[test]
fn a_source_build_installs_beside_then_opens_it() {
    let _gpu = gpu();
    let server = FixtureServer::start("update_source", "demo+update");
    let dir = server.data.join("release").join("HectorLLM");
    let (mut h, _) = found(&server, Install::Source(Some(dir.clone())));
    h.state_mut().shared_mut().unwrap().request(Request::OpenSettings(SettingsTab::Updates));
    settle(&mut h, "onglet", |h| has_button(h, "Installer la mise à jour"));
    assert!(has_text(&h, "s’installe à côté") && has_text(&h, "Nouveautés de la version 9.9.0"));
    capture(&mut h, "update-08-reglages-sources");
    drop(h);

    std::fs::create_dir_all(dir.join("server")).unwrap();
    for f in ["HectorLLM.exe", "node.exe", "server/index.js", "server/app.js"] {
        std::fs::write(dir.join(f), "").unwrap();
    }
    std::fs::write(dir.join("server").join("package.json"), r#"{ "version": "9.9.0" }"#).unwrap();
    let (mut h, plans) = found(&server, Install::Source(Some(dir.clone())));
    settle(&mut h, "copie installée proposée", |h| has_button(h, "Ouvrir la 9.9.0"));
    assert_card_in_place(&h, "Version 9.9.0 installée");
    capture(&mut h, "update-09-ouvrir");
    click(&mut h, "Ouvrir la 9.9.0");
    settle(&mut h, "ouverture", |_| !plans.borrow().is_empty());
    assert_eq!(*plans.borrow(), [Plan { staged: None, install: dir }]);
    assert!(!server.data.join("updates").exists(), "rien de téléchargé");
    assert_no_panic(&h);
}

/// Application rouverte après un remplacement : elle dit le résultat.
#[test]
fn the_reopened_application_says_the_result() {
    let _gpu = gpu();
    let server = FixtureServer::start("update_result", "demo");
    let mut h = harness(&server, SIZE);
    h.state_mut().set_update_result(Some("ok".into()));
    settle(&mut h, "réussite dite", |h| has_text(h, &format!("HectorLLM est à jour : version {}.", hector_core::update::VERSION)));
    h.state_mut().set_update_result(Some("Fichier verrouillé.".into()));
    settle(&mut h, "échec dit", |h| has_text(h, "rien n’a changé. Fichier verrouillé."));
    assert!(!has_text(&h, "Version 9.9.0"), "aucune carte sans version publiée");
    assert_no_panic(&h);
}
