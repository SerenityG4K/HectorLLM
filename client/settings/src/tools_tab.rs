//! Onglet « Outils du chat » (`SettingsModal.jsx` + `ToolSettings.jsx`) : appels
//! d'outils, web et moteur de recherche, mémoire locale, fichiers, widgets, services,
//! renvoi vers les connecteurs. Tout reste dans le brouillon jusqu'à « Enregistrer ».

use egui::{Label, RichText, Ui};
use hector_core::JsonExt;
use hector_core::theme::*;
use hector_core::widgets::{self, Input};
use serde_json::{Value, json};

use crate::draft::{Draft, SearchProvider, flag, search_incomplete, search_provider_id, set};
use crate::ui;

/// Champ texte lié à une clé de l'objet `v`.
fn text_field(ui: &mut Ui, v: &mut Value, key: &str, label: &str, hint: &str, secret: bool, salt: &str) {
    let mut s = v.str_of(key).to_owned();
    ui::field(ui, label, |ui| {
        let r = Input::new(&mut s).hint(hint).password(secret).id_salt(("tools", salt)).show(ui).accessible_name(label);
        if r.changed() {
            set(v, key, json!(s));
        }
    });
}

/// Interrupteur lié à une clé booléenne.
fn switch(ui: &mut Ui, v: &mut Value, key: &str, title: &str, description: &str, default: bool) {
    let mut on = flag(v, key, default);
    if ui::switch_row(ui, &mut on, title, description) {
        set(v, key, json!(on));
    }
}

fn select_field(ui: &mut Ui, v: &mut Value, key: &str, label: &str, default: &str, options: &[(&str, &str)]) {
    let mut cur = v.opt_str(key).unwrap_or(default).to_owned();
    let opts: Vec<(String, String)> = options.iter().map(|(a, b)| ((*a).to_owned(), (*b).to_owned())).collect();
    ui::field(ui, label, |ui| {
        let w = ui.available_width();
        if widgets::select(ui, ("tools-select", key), &mut cur, &opts, w) {
            set(v, key, json!(cur));
        }
    });
}

/// Renvoie vrai quand l'utilisateur demande l'onglet « Connecteurs ».
pub fn show(ui: &mut Ui, draft: &mut Draft, catalogue: &[SearchProvider]) -> bool {
    ui::h3(ui, "Outils du chat", true);
    ui.add(
        Label::new(
            RichText::new("Hector choisit les outils utiles à votre demande. Leurs appels et résultats apparaissent dans la conversation.")
                .size(12.5)
                .color(TEXT_DIM),
        )
        .wrap(),
    );
    ui.add_space(10.0);
    let tools = &mut draft.tools;
    switch(
        ui,
        tools,
        "enabled",
        "Autoriser les appels d’outils",
        "Nécessite un modèle prenant en charge les outils dans Ollama ou LM Studio. La taille du modèle seule ne garantit pas cette capacité.",
        false,
    );

    ui::h3(ui, "Web", false);
    switch(ui, tools, "webFetch", "Lire des pages web", "Consulte les pages publiques et en extrait le texte. L’adresse demandée est envoyée au site concerné.", false);
    switch(
        ui,
        tools,
        "browser",
        "Navigateur intégré",
        "Hector ouvre des pages dans un vrai navigateur, les lit, les capture, et peut y cliquer ou remplir des formulaires. Chaque discussion a son navigateur (onglets, connexions), affiché à droite. Ouvrir un site ou agir sur une page vous est demandé la première fois ; aucun fichier de l’ordinateur n’est ouvert.",
        true,
    );
    switch(
        ui,
        tools,
        "webSearch",
        "Rechercher sur le web",
        "Les mots-clés partent chez le moteur choisi ci-dessous. Par défaut, plusieurs moteurs publics sont interrogés puis recoupés, sans clé ni compte.",
        false,
    );
    if flag(tools, "webSearch", false) {
        let current = search_provider_id(tools);
        let active = catalogue.iter().find(|p| p.id == current).cloned();
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 12.0;
            ui::field(ui, "Moteur de recherche", |ui| {
                let mut cur = current.clone();
                let opts: Vec<(String, String)> = catalogue.iter().map(|p| (p.id.clone(), p.label.clone())).collect();
                let w = ui.available_width();
                if widgets::select(ui, "tools-search-provider", &mut cur, &opts, w) {
                    set(tools, "searchProvider", json!(cur));
                }
                if let Some(a) = &active {
                    ui::desc(ui, &a.hint);
                }
            });
            if let Some(a) = &active {
                if a.needs.iter().any(|n| n == "url") {
                    text_field(ui, tools, "searxngUrl", &a.url_label, &a.url_placeholder, false, "searxng");
                }
                if a.needs.iter().any(|n| n == "key") {
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 5.0;
                        text_field(ui, tools, "searchApiKey", &a.key_label, "", true, "search-key");
                        ui::desc(ui, "Conservée en local, envoyée uniquement à ce fournisseur.");
                    });
                }
                if a.needs.iter().any(|n| n == "engineId") {
                    text_field(ui, tools, "searchEngineId", &a.engine_id_label, "", false, "search-cx");
                }
            }
            if search_incomplete(tools, catalogue) {
                ui::desc(ui, "Renseignez ce champ pour que la recherche soit proposée au modèle ; sinon, revenez aux moteurs intégrés.");
            }
        });
        ui.add_space(14.0);
    }

    ui::h3(ui, "Mémoire locale", false);
    let privacy = &mut draft.privacy;
    switch(
        ui,
        privacy,
        "searchConversations",
        "Lire la mémoire et rechercher les conversations",
        "Partage le réglage « Référencer la mémoire » du panneau Confidentialité · Mémoire.",
        true,
    );
    switch(
        ui,
        privacy,
        "generateMemory",
        "Enregistrer et corriger des souvenirs",
        "Hector peut ajouter, corriger ou oublier un fait pendant le chat lorsque la lecture mémoire est activée. Les changements restent consultables et annulables dans le gestionnaire de mémoire.",
        true,
    );

    let open_connectors = tool_settings(ui, &mut draft.tools);
    if !flag(&draft.tools, "enabled", false) {
        ui::muted_hint(ui, "Les outils restent désactivés tant que « Autoriser les appels d’outils » est éteint.");
    }
    open_connectors
}

/// `ToolSettings.jsx` : fichiers, widgets, services ; renvoie vrai pour ouvrir l’onglet des connecteurs.
fn tool_settings(ui: &mut Ui, tools: &mut Value) -> bool {
    ui::h3(ui, "Fichiers & affichage", false);
    switch(ui, tools, "files", "Fichiers du chat", "Créer, lire et modifier les fichiers de cette conversation, puis les télécharger.", false);
    switch(
        ui,
        tools,
        "codeExecution",
        "Exécution de code",
        "Hector écrit et lance de petits programmes JavaScript pour calculer juste, trier un tableau joint ou convertir des données. Le code tourne à part, sans accès à Internet ni aux fichiers de l’ordinateur : il ne voit que les fichiers de la discussion.",
        true,
    );
    switch(
        ui,
        tools,
        "widgets",
        "Widgets interactifs",
        "Graphiques, quiz, recettes, traductions, cartes, brouillons et questions cliquables. Les cartes et images distantes utilisent Internet. Le HTML du modèle est isolé sans réseau.",
        false,
    );

    ui::h3(ui, "Services & connecteurs", false);
    switch(
        ui,
        tools,
        "weather",
        "Météo · Open-Meteo",
        "Conditions actuelles et prévisions à partir de coordonnées. Service public sans clé, selon ses conditions d’utilisation.",
        false,
    );
    switch(ui, tools, "places", "Recherche de lieux", "Envoie le lieu recherché au fournisseur choisi.", false);
    if flag(tools, "places", false) {
        ui::sub_block(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 10.0;
            select_field(ui, tools, "placesProvider", "Fournisseur de lieux", "osm", &[("osm", "OpenStreetMap / Nominatim · sans clé"), ("google", "Google Places · connecteur")]);
            if tools.str_of("placesProvider") == "google" {
                text_field(ui, tools, "googlePlacesKey", "Clé Google Places", "", true, "places-key");
            } else {
                ui::desc(
                    ui,
                    "Recherche textuelle de lieux et adresses. La couverture des commerces et les photos diffèrent de Google Places. Maximum un appel par seconde.",
                );
            }
            ui.add_space(4.0);
        });
    }
    switch(
        ui,
        tools,
        "sports",
        "Données sportives · connecteur",
        "Aucun fournisseur universel imposé. Connectez votre service multisport ou ajoutez un serveur MCP ci-dessous.",
        false,
    );
    if flag(tools, "sports", false) {
        ui::sub_block(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 10.0;
            select_field(
                ui,
                tools,
                "sportsProvider",
                "Connecteur sportif",
                "connector",
                &[("connector", "Connecteur HTTP multisport"), ("api-football", "API-Football · football uniquement")],
            );
            let football = tools.str_of("sportsProvider") == "api-football";
            if !football {
                text_field(ui, tools, "sportsUrl", "URL du connecteur", "https://votre-service/sports", false, "sports-url");
                ui::desc(
                    ui,
                    "Reçoit une requête JSON avec sport, operation et query ; renvoie ses données JSON. Le connecteur assure la couverture des disciplines et compétitions.",
                );
            }
            let label = if football { "Clé API-Football" } else { "Jeton Bearer (facultatif)" };
            text_field(ui, tools, "sportsApiKey", label, "", true, "sports-key");
            ui.add_space(4.0);
        });
    }
    switch(
        ui,
        tools,
        "research",
        "Recherche approfondie en arrière-plan",
        "Le modèle propose un sujet. Vous lancez la recherche depuis sa carte ; un rapport sourcé rejoint le chat. Nécessite la recherche web et la lecture des pages.",
        false,
    );
    switch(
        ui,
        tools,
        "schedules",
        "Tâches planifiées",
        "Hector crée, liste et supprime des tâches quand vous le lui demandez (« chaque matin à 8 h, résume l’actualité »). Vous les retrouvez dans « Tâches planifiées », dans la barre latérale du chat.",
        true,
    );

    ui::h3(ui, "Connecteurs", false);
    ui::desc(
        ui,
        "Les serveurs MCP (Notion, Linear, GitHub, serveurs de cette machine…) se gèrent dans l’onglet « Connecteurs » : connexion des comptes, disponibilité dans le chat et dans Hector Code, autorisations des outils. Le modèle découvre leurs outils à la demande avec tool_search.",
    );
    ui.add_space(8.0);
    ui::link_row(ui, "Gérer les connecteurs").clicked()
}
