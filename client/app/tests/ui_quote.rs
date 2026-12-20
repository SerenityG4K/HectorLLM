//! Relevé de l'extrait sélectionné (`hector_core::quote`), hors application : deux
//! libellés sélectionnables, un glissement du pointeur, et la citation qui en sort.
//! C'est le socle du bouton « Joindre comme contexte » des deux modes.

use egui::{Label, Pos2, Rect, Sense};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use hector_core::quote;

const HAUT: &str = "Le serveur fait foi, le client affiche ses réponses.";
const BAS: &str = "Les couleurs viennent toutes des jetons du thème.";

/// Deux paragraphes sélectionnables, chacun branché comme un message des deux modes :
/// sa zone dit si la sélection est chez lui (`in_rect`) et porte le menu du clic droit
/// (`menu`), dont l'extrait joint est rangé sous `joined_key`.
fn app(ui: &mut egui::Ui) {
    for (i, text) in [HAUT, BAS].into_iter().enumerate() {
        if i > 0 {
            ui.add_space(12.0);
        }
        let rect = ui.add(Label::new(text).selectable(true).sense(Sense::click())).rect;
        let _ = quote::in_rect(ui.ctx(), rect);
        if let Some(joined) = quote::menu(ui, rect, true) {
            ui.ctx().data_mut(|d| d.insert_temp(joined_key(), joined));
        }
    }
}

fn joined_key() -> egui::Id {
    egui::Id::unique("ui-quote-joint")
}

fn joined(h: &Harness<'_>) -> Option<String> {
    h.ctx.data(|d| d.get_temp::<String>(joined_key()))
}

/// La sélection d'egui tient toujours (surbrillance visible).
fn selection_alive(h: &Harness<'_>) -> bool {
    h.ctx.plugin_opt::<egui::text_selection::LabelSelectionState>().is_some_and(|p| p.lock().has_selection())
}

/// Clic droit au centre d'un libellé (appui et relâchement dans la même image).
fn right_click(h: &mut Harness<'_>, text: &str) {
    h.get_by_label_contains(text).click_secondary();
    h.step();
    h.step();
}

fn menu_item<'a>(h: &'a Harness<'_>, label: &'a str) -> egui_kittest::Node<'a> {
    h.get_by_role_and_label(egui::accesskit::Role::MenuItem, label)
}

fn harness() -> Harness<'static> {
    let mut h = Harness::builder().with_size(egui::vec2(600.0, 200.0)).build_ui(app);
    // Comme l'application au démarrage (`hector_core::install`) : polices et icônes du
    // menu du clic droit comprises.
    h.ctx.set_fonts(hector_core::fonts::definitions());
    quote::install(&h.ctx);
    h.run();
    h
}

fn pointer(pos: Pos2, pressed: bool) -> egui::Event {
    egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE }
}

/// Zone d'un libellé, telle que l'arbre d'accessibilité la donne.
fn rect_of(h: &Harness<'_>, text: &str) -> Rect {
    h.get_by_label_contains(text).rect()
}

/// Sélectionne tout le texte d'un libellé par glissement, une image par événement
/// (egui ne sélectionne dans un libellé qu'au pointeur, et n'annonce l'extrait
/// qu'une fois le bouton relâché).
fn select(h: &mut Harness<'_>, text: &str) {
    let r = rect_of(h, text);
    drag(h, egui::pos2(r.left() + 0.5, r.center().y), egui::pos2(r.right() - 0.5, r.center().y));
    h.step();
}

/// Glissement de `from` à `to`, une image par événement, et rien après le relâchement :
/// comme dans l'application, qui ne redessine qu'à l'événement suivant.
fn drag(h: &mut Harness<'_>, from: Pos2, to: Pos2) {
    let mid = from.lerp(to, 0.5);
    for ev in [egui::Event::PointerMoved(from), pointer(from, true), egui::Event::PointerMoved(mid), egui::Event::PointerMoved(to), pointer(to, false)] {
        h.input_mut().events.push(ev);
        h.step();
    }
}

#[test]
fn un_glissement_releve_l_extrait() {
    let mut h = harness();
    assert!(quote::picked(&h.ctx).is_none(), "aucune sélection au départ");

    select(&mut h, HAUT);

    let picked = quote::picked(&h.ctx).expect("extrait relevé");
    assert!(picked.text.contains("serveur fait foi"), "extrait : {:?}", picked.text);
    assert!(rect_of(&h, HAUT).contains(picked.pos), "la position relevée doit être dans le libellé : {:?}", picked.pos);
}

#[test]
fn l_extrait_n_appartient_qu_a_la_zone_selectionnee() {
    let mut h = harness();
    let haut = rect_of(&h, HAUT);
    let bas = rect_of(&h, BAS);
    select(&mut h, HAUT);

    assert!(quote::in_rect(&h.ctx, haut).is_some(), "citable depuis le paragraphe sélectionné");
    assert!(quote::in_rect(&h.ctx, bas).is_none(), "pas citable depuis l'autre paragraphe");
}

#[test]
fn oublier_efface_l_extrait() {
    let mut h = harness();
    select(&mut h, BAS);
    assert!(quote::picked(&h.ctx).is_some());

    // Citation insérée dans la saisie : le bouton doit disparaître sans attendre.
    quote::forget(&h.ctx);
    assert!(quote::picked(&h.ctx).is_none());
}

#[test]
fn abandonner_la_selection_efface_l_extrait() {
    let mut h = harness();
    select(&mut h, BAS);
    assert!(quote::picked(&h.ctx).is_some());

    // Échap : egui désélectionne, le relevé suit.
    h.key_press(egui::Key::Escape);
    h.step();
    h.step();
    assert!(quote::picked(&h.ctx).is_none(), "sélection abandonnée : plus de citation");
}

#[test]
fn un_clic_droit_sur_la_selection_ouvre_le_menu_sans_la_perdre() {
    let mut h = harness();
    select(&mut h, HAUT);
    let haut = rect_of(&h, HAUT);

    right_click(&mut h, HAUT);

    let at = quote::menu_open(&h.ctx).expect("menu du clic droit ouvert");
    assert!(haut.contains(at), "le menu s'ouvre au clic, dans le paragraphe : {at:?}");
    // egui n'a pas vu le clic droit : la sélection reste en surbrillance, l'extrait aussi.
    assert!(selection_alive(&h), "le clic droit ne doit pas désélectionner");
    assert!(quote::picked(&h.ctx).is_some(), "extrait perdu au clic droit");
    // Les deux entrées.
    let _ = menu_item(&h, quote::COPY);
    menu_item(&h, quote::ACTION).click();
    h.step();
    h.step();

    let joint = joined(&h).expect("extrait joint depuis le menu");
    assert!(joint.contains("serveur fait foi"), "extrait : {joint:?}");
    assert!(quote::menu_open(&h.ctx).is_none(), "le menu se ferme après le choix");
    assert!(h.query_by_role_and_label(egui::accesskit::Role::MenuItem, quote::ACTION).is_none(), "menu encore dessiné");
    assert!(quote::picked(&h.ctx).is_none(), "extrait joint : la sélection est oubliée");
}

#[test]
fn copier_depuis_le_menu_copie_la_selection() {
    let mut h = harness();
    select(&mut h, BAS);
    right_click(&mut h, BAS);
    menu_item(&h, quote::COPY).click();
    h.step();
    let copied = h.output().platform_output.commands.iter().find_map(|c| match c {
        egui::OutputCommand::CopyText(t) => Some(t.clone()),
        _ => None,
    });
    assert!(copied.as_deref().is_some_and(|t| t.contains("jetons du thème")), "copié : {copied:?}");
    h.step();
    assert!(quote::menu_open(&h.ctx).is_none(), "le menu se ferme après la copie");
    assert!(joined(&h).is_none(), "« Copier » ne joint rien");
}

#[test]
fn echap_ferme_le_menu() {
    let mut h = harness();
    select(&mut h, HAUT);
    right_click(&mut h, HAUT);
    assert!(quote::menu_open(&h.ctx).is_some());

    h.key_press(egui::Key::Escape);
    h.step();
    h.step();
    assert!(quote::menu_open(&h.ctx).is_none(), "Échap ferme le menu");
    assert!(h.query_by_role_and_label(egui::accesskit::Role::MenuItem, quote::ACTION).is_none());
    assert!(joined(&h).is_none());
}

#[test]
fn un_clic_droit_hors_de_la_selection_n_ouvre_rien() {
    let mut h = harness();
    select(&mut h, HAUT);

    // Clic droit sur l'autre paragraphe : egui le reçoit (et désélectionne), pas de menu.
    right_click(&mut h, BAS);
    assert!(quote::menu_open(&h.ctx).is_none(), "menu ouvert hors du message sélectionné");
    assert!(h.query_by_role_and_label(egui::accesskit::Role::MenuItem, quote::ACTION).is_none());
    assert!(quote::picked(&h.ctx).is_none(), "clic ailleurs : plus de citation");

    // Sans sélection du tout, un clic droit n'ouvre rien non plus.
    right_click(&mut h, HAUT);
    assert!(quote::menu_open(&h.ctx).is_none());
}

/// Dans l'application, aucune image ne passe entre le relâchement de la sélection et un
/// clic droit fait sans bouger la souris : le menu doit s'ouvrir quand même.
#[test]
fn un_clic_droit_aussitot_la_selection_faite_ouvre_le_menu() {
    let mut h = harness();
    let r = rect_of(&h, HAUT);
    let to = egui::pos2(r.right() - 0.5, r.center().y);
    drag(&mut h, egui::pos2(r.left() + 0.5, r.center().y), to);

    // Appui et relâchement du bouton droit là où le gauche a été relâché.
    for pressed in [true, false] {
        h.input_mut().events.push(egui::Event::PointerButton { pos: to, button: egui::PointerButton::Secondary, pressed, modifiers: egui::Modifiers::NONE });
    }
    h.step();
    assert!(quote::menu_open(&h.ctx).is_some(), "le clic droit juste après la sélection doit ouvrir le menu");
    assert!(selection_alive(&h), "le clic droit ne doit pas désélectionner");
    h.step();
    h.step();
    menu_item(&h, quote::ACTION).click();
    h.step();
    h.step();
    assert!(joined(&h).is_some_and(|t| t.contains("serveur fait foi")), "extrait non joint : {:?}", joined(&h));
}

/// Une sélection relâchée hors du texte (sous le paragraphe) appartient au message où
/// elle a commencé.
#[test]
fn une_selection_relachee_hors_du_texte_reste_au_message_ou_elle_commence() {
    let mut h = harness();
    let haut = rect_of(&h, HAUT);
    let bas = rect_of(&h, BAS);
    // Du milieu du paragraphe jusque dans l'espace qui le sépare du suivant.
    let gap = egui::pos2(haut.right() - 0.5, (haut.bottom() + bas.top()) / 2.0);
    drag(&mut h, egui::pos2(haut.center().x, haut.center().y), gap);
    h.step();
    let picked = quote::picked(&h.ctx).expect("extrait relevé");
    assert!(picked.text.contains("affiche ses réponses"), "extrait : {:?}", picked.text);
    assert!(quote::in_rect(&h.ctx, haut).is_some(), "la sélection appartient au paragraphe où elle commence");
    assert!(quote::in_rect(&h.ctx, bas).is_none());

    h.get_by_label_contains(HAUT).click_secondary();
    h.step();
    h.step();
    assert!(quote::menu_open(&h.ctx).is_some(), "menu du clic droit");
}

/// Un clic dans le texte d'un message laisse à egui une sélection : un glissement fait
/// ensuite dans le même texte ne « change » rien à ses yeux (l'appui qui le commence
/// remet la sélection là où egui la place lui-même) et n'était jamais annoncé — dans
/// l'application, on a presque toujours cliqué dans le fil avant de surligner.
#[test]
fn une_selection_faite_apres_un_clic_dans_le_texte_est_relevee() {
    let mut h = harness();
    let r = rect_of(&h, HAUT);
    // Clic simple dans le paragraphe (appui et relâchement sur deux images).
    for ev in [egui::Event::PointerMoved(r.center()), pointer(r.center(), true), pointer(r.center(), false)] {
        h.input_mut().events.push(ev);
        h.step();
    }
    h.step();
    h.step();

    // Puis une sélection du début du paragraphe jusqu'au milieu.
    drag(&mut h, egui::pos2(r.left() + 0.5, r.center().y), egui::pos2(r.center().x, r.center().y));
    h.step();
    let picked = quote::picked(&h.ctx).expect("sélection faite après un clic : relevée");
    assert!(picked.text.starts_with("Le serveur") && !picked.text.contains("réponses"), "extrait : {:?}", picked.text);
    right_click(&mut h, HAUT);
    assert!(quote::menu_open(&h.ctx).is_some(), "menu du clic droit");
}

/// Une seconde sélection dans le même texte remplace la première.
#[test]
fn une_seconde_selection_remplace_la_premiere() {
    let mut h = harness();
    select(&mut h, HAUT);
    assert!(quote::picked(&h.ctx).is_some_and(|p| p.text.contains("réponses")));
    // De nouveau depuis le début du paragraphe, mais seulement jusqu'au milieu.
    let r = rect_of(&h, HAUT);
    drag(&mut h, egui::pos2(r.left() + 0.5, r.center().y), egui::pos2(r.center().x, r.center().y));
    h.step();
    let picked = quote::picked(&h.ctx).expect("seconde sélection relevée");
    assert!(picked.text.starts_with("Le serveur") && !picked.text.contains("réponses"), "extrait : {:?}", picked.text);
}
