//! Onglet « Hector Code » (`CodeSettings.jsx`) : permissions, modèle, contexte,
//! commandes, web, hooks, règles par projet, dossiers récents, chemin du Claude
//! Code officiel (moteur « Claude Code · abonnement », réglage `code.claudeCodePath`)
//! et mode orchestrateur (agent extérieur qui pilote les sessions par MCP, réglage
//! `code.orchestrator` ; passerelle du client sur la préférence locale de port).
//! Terminal intégré (`code.terminal`, `code.terminalShell`), si le serveur le propose.

use egui::{Align, Frame, Label, Layout, Margin, RichText, ScrollArea, Stroke, Ui, vec2};
use hector_core::gateway::{self, GatewayStatus, PORT_ENV, PORT_PREF};
use hector_core::task::{self, Task};
use hector_core::theme::*;
use hector_core::util::now_ms;
use hector_core::widgets::{self, Btn, IconBtn, Input};
use hector_core::{ApiError, JsonExt, Shared, icons};
use serde_json::Value;

use crate::agent_tab::AgentTab;
use crate::code_logic::*;
use crate::draft::Draft;
use crate::ui;

const INSTALL_URL: &str = "https://code.claude.com/docs/en/setup";

// Textes de la section « Mode orchestrateur » : espaces insécables dans les guillemets et
// avant les deux-points (jamais de guillemet ni de deux-points seul en début de ligne).
const ORCHESTRATOR_HELP: &str = "Claude Code, Codex ou un autre agent MCP de cette machine pourra créer des sessions, envoyer des messages au modèle et lire les transcriptions. Il n’a pas vos pouvoirs\u{a0}: ses tours n’exécutent aucune commande ni le terminal, leur mode de permission reste au plus «\u{a0}Auto\u{a0}», et lui seul ne valide rien — autoriser un appel, répondre à une question ou approuver un plan reste à vous. Ses messages s’affichent dans une bulle à son nom.";
const INSTALL_HELP: &str = "Collez-le dans Claude Code ou Codex\u{a0}: l’agent ajoute lui-même le serveur MCP «\u{a0}hector\u{a0}» et vérifie la connexion.";
const STDIO_HELP: &str = "Déclarez plutôt le pont stdio `HectorLLM.exe --mcp-stdio` comme serveur MCP\u{a0}: il relaie vers la passerelle et ouvre HectorLLM s’il ne l’est pas. Le prompt d’installation le prévoit en repli.";

/// État du binaire Claude Code (`GET /api/code/claude-code/status`), vérifié à la demande.
#[derive(Default)]
pub struct CodeTab {
    status: Option<Result<Value, String>>,
    status_task: Option<Task<Result<Value, ApiError>>>,
    /// Outils de l'agent (tâches, arrière-plan, workflow, LSP, MCP).
    pub(crate) agent: AgentTab,
    /// Saisie du port de la passerelle (None : suit la préférence).
    port_text: Option<String>,
    /// Erreur de la dernière saisie du port validée (Entrée ou sortie du champ).
    port_error: Option<String>,
    /// Aperçu du prompt d'installation déplié.
    prompt_open: bool,
    /// Chemin de l'exécutable (prompt d'installation, pont stdio).
    exe: Option<String>,
    /// Shells proposés par le serveur pour le terminal (identifiant, libellé), lus une fois.
    terminal_shells: Option<Vec<(String, String)>>,
    terminal_task: Option<Task<Result<Value, ApiError>>>,
    /// Modèles proposés au classifieur du mode Auto (fournisseur, libellé, modèle), lus une fois.
    auto_models: Option<Vec<(String, String, String)>>,
    auto_models_task: Option<Task<Result<Vec<(String, String, String)>, ApiError>>>,
}

/// Contexte de l'onglet venant du reste de la fenêtre.
pub struct CodeContext {
    pub global_temperature: Option<f64>,
    pub inference_by_server: bool,
    pub search_incomplete: bool,
}

fn auth_label(m: &str) -> &str {
    match m {
        "claude.ai" => "abonnement Claude",
        "apiKey" | "api_key" => "clé API",
        "oauth_token" => "jeton de connexion",
        "" => "compte Claude",
        other => other,
    }
}

fn short_version(v: &str) -> String {
    let v = v.trim();
    let lower = v.to_lowercase();
    match lower.rfind("(claude code)") {
        Some(i) if lower.ends_with("(claude code)") => v[..i].trim_end().to_owned(),
        _ => v.to_owned(),
    }
}

/// Bloc « titre + description » suivi d'un contenu pleine largeur (`.cs-block`).
fn block(ui: &mut Ui, title: &str, description: &str, add: impl FnOnce(&mut Ui)) {
    let full = ui.available_rect_before_wrap();
    ui.painter().hline(full.x_range(), full.top(), Stroke::new(1.0, BORDER));
    ui.add_space(14.0);
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 6.0;
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 3.0;
            ui.add(Label::new(RichText::new(title).font(strong(14.0)).color(TEXT)).wrap());
            if !description.is_empty() {
                ui.add(Label::new(ui::rich(description, 12.5, TEXT_DIM)).wrap());
            }
        });
        ui.add_space(2.0);
        add(ui);
    });
    ui.add_space(14.0);
}

/// Zone de règles (une par ligne) avec validation immédiate.
fn rules_field(ui: &mut Ui, title: &str, help: &str, text: &mut String, placeholder: &str, salt: &str) -> bool {
    let status = rules_status(text, title);
    let mut changed = false;
    block(ui, title, help, |ui| {
        changed = ui::code_area(ui, text, title, 4, placeholder, status.is_err(), salt).changed();
        ui::field_status(ui, &status);
    });
    changed
}

/// Champ numérique d'un réglage, avec unité éventuelle (`.cs-input-unit`).
fn number_row(ui: &mut Ui, title: &str, description: &str, value: &mut String, label: &str, unit: &str, enabled: bool, hint: &str) -> bool {
    let w = if unit.is_empty() { 90.0 } else { 90.0 + 6.0 + 14.0 };
    ui::setting_row(ui, title, description, vec2(w, 30.0), true, |ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        if !unit.is_empty() {
            ui.label(RichText::new(unit).size(13.0).color(TEXT_DIM));
        }
        ui::number_field(ui, value, label, 90.0, hint, enabled, false).changed()
    })
}

impl CodeTab {
    /// Modèles des fournisseurs actifs (`/api/providers`, puis leurs modèles), sur un fil de
    /// travail ; un fournisseur injoignable est sauté.
    fn load_auto_models(&mut self, shared: &Shared) {
        let api = shared.api.clone();
        self.auto_models_task = Some(Task::spawn(&shared.ctx, move || {
            let providers = crate::provider_logic::provider_list(api.get("/api/providers")?);
            let mut out = Vec::new();
            for p in providers.iter().filter(|p| p.get("enabled") != Some(&Value::Bool(false))) {
                let id = crate::provider_logic::id_of(p).to_owned();
                let label = p.str_of("label").to_owned();
                if let Ok(v) = api.get(&format!("/api/providers/{}/models", hector_core::api::enc(&id))) {
                    for m in crate::provider_logic::normalize_models(&v) {
                        out.push((id.clone(), label.clone(), m.id));
                    }
                }
            }
            Ok(out)
        }));
    }

    fn check_status(&mut self, shared: &Shared) {
        let api = shared.api.clone();
        self.status_task = Some(Task::spawn(&shared.ctx, move || api.get("/api/code/claude-code/status?refresh=1")));
    }

    pub fn show(&mut self, ui: &mut Ui, draft: &mut Draft, cx: &CodeContext, shared: &mut Shared) {
        if let Some(res) = task::poll(&mut self.status_task) {
            self.status = Some(res.map_err(|e| e.message));
        }
        if let Some(res) = task::poll(&mut self.terminal_task) {
            let shells = res.ok().and_then(|v| v.get("shells").and_then(Value::as_array).cloned()).unwrap_or_default();
            self.terminal_shells = Some(
                shells
                    .iter()
                    .filter_map(|s| Some((s.get("id")?.as_str()?.to_owned(), s.get("label").and_then(Value::as_str).unwrap_or_default().to_owned())))
                    .collect(),
            );
        }
        let d = &mut draft.code;
        let mut touched: Vec<&'static str> = Vec::new();

        ui::h3(ui, "Hector Code", true);
        ui::desc(ui, "L’agent de programmation travaille dans un dossier de votre choix : il lit, modifie, lance des commandes et cherche dans le code. Ces réglages s’appliquent à toutes ses sessions.");

        // --- Permissions ---
        ui::h3(ui, "Permissions", false);
        let mode_help = MODES.iter().find(|(id, _, _)| *id == d.default_mode).map(|(_, _, h)| *h).unwrap_or(MODES[0].2);
        let options: Vec<(String, String)> = MODES.iter().map(|(id, l, _)| ((*id).to_owned(), (*l).to_owned())).collect();
        if ui::setting_row(ui, "Mode par défaut des nouvelles sessions", mode_help, vec2(210.0, 34.0), true, |ui| {
            widgets::select(ui, "code-default-mode", &mut d.default_mode, &options, 210.0)
        }) {
            touched.push("defaultMode");
        }
        // Modèles du mode Auto : classifieur et vérification (si le serveur connaît ces réglages).
        if d.auto_mode_model.is_some() || d.auto_mode_verifier.is_some() {
            if self.auto_models.is_none() && self.auto_models_task.is_none() {
                self.load_auto_models(shared);
            }
            if let Some(res) = task::poll(&mut self.auto_models_task) {
                self.auto_models = Some(res.unwrap_or_default());
            }
        }
        if d.auto_mode_model.is_some() {
            let current = d.auto_mode_model.clone().flatten();
            let options = auto_model_options(self.auto_models.as_deref().unwrap_or(&[]), &current);
            let mut key = auto_model_key(&current);
            let help = "En mode Auto, ce modèle juge chaque action qui vous aurait été demandée : il autorise ce qui est sûr et dans la demande ; ce qu’il bloque vous est demandé, comme en mode Normal. « Modèle de la session » : aucun second modèle chargé. Un autre modèle peut être plus fiable, ou plus rapide.";
            if ui::setting_row(ui, "Modèle du mode Auto", help, vec2(260.0, 34.0), true, |ui| widgets::select(ui, "code-auto-model", &mut key, &options, 260.0)) {
                d.auto_mode_model = Some(auto_model_from_key(&key));
                touched.push("autoModeModel");
            }
        }
        if d.auto_mode_verifier.is_some() {
            let current = d.auto_mode_verifier.clone().flatten();
            let options = verifier_model_options(self.auto_models.as_deref().unwrap_or(&[]), &current);
            let mut key = auto_model_key(&current);
            let help = "Un second modèle, de préférence spécialisé dans les décisions, relit chaque verdict du mode Auto et rend le sien. L’action ne s’exécute sans vous que si les deux l’autorisent ; sinon, elle vous est demandée avec leurs raisons. «\u{a0}Aucune vérification\u{a0}» : le verdict du mode Auto s’applique seul.";
            if ui::setting_row(ui, "Vérification des verdicts", help, vec2(260.0, 34.0), true, |ui| widgets::select(ui, "code-auto-verifier", &mut key, &options, 260.0)) {
                d.auto_mode_verifier = Some(auto_model_from_key(&key));
                touched.push("autoModeVerifierModel");
            }
        }
        if d.default_mode == "bypassPermissions" {
            ui::danger_notice(
                ui,
                "Dans ce mode, Hector peut modifier ou supprimer des fichiers et lancer n’importe quelle commande sans vous demander. Réservez-le à un dossier sauvegardé ou jetable (dépôt git propre, copie de travail…).",
            );
            ui.add_space(14.0);
        }
        if rules_field(
            ui,
            "Toujours autoriser",
            "Une règle par ligne, appliquée à tous les projets. `Bash(npm test:*)` autorise les commandes qui commencent par « npm test » ; `Edit(src/**)` les modifications sous src (chemins relatifs à la racine du projet) ; `WebFetch(domain:github.com)` un site ; un nom d’outil seul l’autorise entièrement.",
            &mut d.allow_text,
            "Bash(npm test:*)\nEdit(src/**)\nWebFetch(domain:github.com)",
            "code-rules-allow",
        ) {
            touched.push("permissions");
        }
        if rules_field(
            ui,
            "Toujours refuser",
            "Prioritaires sur tout le reste, y compris en mode Sans permissions. Même syntaxe, une règle par ligne.",
            &mut d.deny_text,
            "Bash(git push:*)\nRead(**/.env)",
            "code-rules-deny",
        ) {
            touched.push("permissions");
        }

        // --- Modèle ---
        ui::h3(ui, "Modèle", false);
        let temp_desc = if cx.inference_by_server {
            "Les paramètres d’inférence sont laissés au serveur du modèle (Réglages › Fournisseurs & modèle) : cette valeur n’est pas envoyée.".to_owned()
        } else {
            let global = cx.global_temperature.map(|t| format!(" ({})", js_number(t))).unwrap_or_default();
            format!("Laissez vide pour reprendre la température globale{global}. Une valeur basse (0,2 à 0,4) rend les modifications de code plus régulières.")
        };
        let temp_hint = if cx.inference_by_server {
            "—".to_owned()
        } else {
            cx.global_temperature.map(js_number).unwrap_or_else(|| "globale".to_owned())
        };
        if number_row(ui, "Température", &temp_desc, &mut d.temperature, "Température", "", !cx.inference_by_server, &temp_hint) {
            touched.push("temperature");
        }
        if number_row(
            ui,
            "Appels d’outils par demande",
            "Garde-fou : au-delà, Hector fait le point sur son avancement et s’arrête (1 à 2000).",
            &mut d.max_turn_tool_calls,
            "Appels d’outils par demande",
            "",
            true,
            "",
        ) {
            touched.push("maxTurnToolCalls");
        }

        // --- Contexte ---
        ui::h3(ui, "Contexte", false);
        if ui::switch_row(
            ui,
            &mut d.auto_compact,
            "Compaction automatique",
            "Quand la conversation approche de la taille de contexte du modèle, Hector la résume pour continuer. La commande /compact la déclenche à la demande.",
        ) {
            touched.push("autoCompact");
        }
        if d.auto_compact {
            let mut changed = false;
            ui::sub_block(ui, |ui| {
                ui.add_space(6.0);
                changed = ui::setting_body(
                    ui,
                    "Seuil de compaction",
                    "Part de la fenêtre de contexte à partir de laquelle la conversation est résumée (30 à 98 %).",
                    vec2(110.0, 30.0),
                    true,
                    |ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        ui.label(RichText::new("%").size(13.0).color(TEXT_DIM));
                        ui::number_field(ui, &mut d.compact_percent, "Seuil de compaction en pourcentage", 90.0, "", true, false).changed()
                    },
                );
                ui.add_space(14.0);
            });
            if changed {
                touched.push("compactThreshold");
            }
        }

        // --- Commandes ---
        ui::h3(ui, "Commandes", false);
        if number_row(
            ui,
            "Délai des commandes",
            "Durée maximale par défaut d’une commande Bash ou PowerShell (1 à 600 s). Hector peut demander davantage, jusqu’à 10 minutes, ou lancer la commande en arrière-plan.",
            &mut d.bash_timeout_sec,
            "Délai des commandes en secondes",
            "s",
            true,
            "",
        ) {
            touched.push("bashTimeoutMs");
        }

        // --- Web ---
        ui::h3(ui, "Web", false);
        let search_desc = if d.web_search && cx.search_incomplete {
            "Utilise le moteur choisi dans « Outils du chat » : les mots-clés partent chez ce moteur. Ce moteur n’est pas entièrement configuré : WebSearch ne sera pas proposé à Hector tant qu’il ne l’est pas."
        } else {
            "Utilise le moteur choisi dans « Outils du chat » : les mots-clés partent chez ce moteur."
        };
        if ui::switch_row(ui, &mut d.web_search, "Recherche web (WebSearch)", search_desc) {
            touched.push("webSearch");
        }
        if ui::switch_row(
            ui,
            &mut d.web_fetch,
            "Lecture de pages web (WebFetch)",
            "Lit une page publique et la convertit en texte. Hector demande votre accord pour chaque site, sauf règle « Toujours autoriser ».",
        ) {
            touched.push("webFetch");
        }

        // --- Outils de l'agent : tâches, arrière-plan, workflow, LSP, MCP ---
        let recent = d.recent_dirs.clone();
        self.agent.show(ui, &mut d.agent, &recent, shared, &mut touched);

        // --- Terminal intégré (si le serveur le propose) ---
        if d.terminal.is_some() {
            if self.terminal_shells.is_none() && self.terminal_task.is_none() {
                let api = shared.api.clone();
                self.terminal_task = Some(Task::spawn(&shared.ctx, move || api.get("/api/code/terminal/state")));
            }
            ui::h3(ui, "Terminal", false);
            let mut on = d.terminal.unwrap_or(true);
            if ui::switch_row(
                ui,
                &mut on,
                "Terminal intégré",
                "Onglets de terminal sous la conversation (Ctrl + la touche sous Échap, «\u{a0}²\u{a0}» en AZERTY). Hector Code peut y lancer une commande que vous voyez et pilotez, et lire ce qui s’y affiche quand vous lui en parlez.",
            ) {
                d.terminal = Some(on);
                touched.push("terminal");
            }
            if on {
                let current = d.terminal_shell.clone().unwrap_or_else(|| TERMINAL_SHELL_AUTO.to_owned());
                let options = terminal_shell_options(self.terminal_shells.as_deref().unwrap_or_default(), &current);
                let mut choice = current.clone();
                let help = "Shell des nouveaux onglets. «\u{a0}Automatique\u{a0}»\u{a0}: PowerShell 7 s’il est installé, sinon Windows PowerShell (ailleurs, le shell de votre session).";
                if ui::setting_row(ui, "Shell par défaut", help, vec2(210.0, 34.0), true, |ui| widgets::select(ui, "code-terminal-shell", &mut choice, &options, 210.0)) && choice != current {
                    d.terminal_shell = Some(choice);
                    touched.push("terminalShell");
                }
            }
        }

        // --- Contrôle de l'ordinateur (si le serveur le propose) ---
        if let Some(current) = d.computer_use {
            ui::h3(ui, "Ordinateur", false);
            let mut on = current;
            if ui::switch_row(
                ui,
                &mut on,
                "Contrôle de l’ordinateur",
                "Hector Code peut voir l’écran et piloter les applis de cette machine (souris, clavier, accessibilité), seulement celles que vous autorisez pour la session\u{a0}: navigateurs en lecture seule, terminaux et éditeurs en clic seulement. Pendant qu’il pilote, la fenêtre se réduit en une pastille\u{a0}; Échap ou «\u{a0}Arrêter\u{a0}» l’interrompt.",
            ) {
                d.computer_use = Some(on);
                touched.push("computerUse");
            }
        }

        // --- Hooks ---
        ui::h3(ui, "Hooks", false);
        let hooks = hooks_status(&d.hooks_text);
        let mut hooks_changed = false;
        block(
            ui,
            "Commandes automatiques",
            "Lancées à certains moments : `PreToolUse` et `PostToolUse` (avant et après un outil ; « matcher » est une expression régulière sur le nom de l’outil), `UserPromptSubmit`, `Stop` et `SessionStart`. Elles reçoivent un JSON sur l’entrée standard et s’exécutent dans le dossier du projet ; un code de sortie 2 bloque l’action et transmet le message d’erreur à Hector. Seuls les hooks définis ici sont exécutés, jamais ceux d’un dépôt.",
            |ui| {
                hooks_changed = ui::code_area(ui, &mut d.hooks_text, "Hooks (JSON)", 8, HOOKS_PLACEHOLDER, hooks.is_err(), "code-hooks").changed();
                ui::field_status(ui, &hooks);
            },
        );
        if hooks_changed {
            touched.push("hooks");
        }

        // --- Règles par projet ---
        ui::h3(ui, "Règles par projet", false);
        ui::desc(
            ui,
            "Ajoutées quand vous répondez « Oui, et ne plus demander… » pour un projet. Elles restent dans vos réglages, jamais dans le dépôt : un projet cloné ne peut pas s’accorder de droits.",
        );
        if d.project_rules.is_empty() {
            ui::muted_hint(ui, "Aucune règle de projet pour le moment.");
        } else {
            let mut remove_project = None;
            let mut remove_rule = None;
            for (root, entry) in d.project_rules.iter() {
                ui.add_space(8.0);
                Frame::new().stroke(Stroke::new(1.0, BORDER)).corner_radius(RADIUS_SM).inner_margin(Margin::symmetric(10, 8)).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        icons::show(ui, "folder", 15.0, TEXT_DIM);
                        let w = ui.available_width() - 120.0;
                        widgets::truncated_label(ui, root, mono(12.5), TEXT, w);
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if Btn::ghost("Tout supprimer").small().show(ui).clicked() {
                                remove_project = Some(root.clone());
                            }
                        });
                    });
                    let rules: Vec<String> = entry.arr_of("allow").iter().filter_map(|r| r.as_str().map(str::to_owned)).collect();
                    if rules.is_empty() {
                        ui::muted_hint(ui, "Aucune règle.");
                    } else {
                        ui.add_space(8.0);
                        for rule in rules {
                            Frame::new().fill(*BG_ELEV_2).corner_radius(6).inner_margin(Margin { left: 9, right: 4, top: 3, bottom: 3 }).show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.horizontal(|ui| {
                                    let w = ui.available_width() - 30.0;
                                    ui.allocate_ui_with_layout(vec2(w, 0.0), Layout::top_down(Align::Min), |ui| {
                                        ui.add(Label::new(RichText::new(&rule).font(mono(12.5)).color(TEXT)).wrap());
                                    });
                                    let tip = format!("Supprimer la règle {rule}");
                                    if IconBtn::new("x", &tip).size(24.0, 14.0).show(ui).clicked() {
                                        remove_rule = Some((root.clone(), rule.clone()));
                                    }
                                });
                            });
                            ui.add_space(4.0);
                        }
                    }
                });
            }
            if let Some(root) = remove_project {
                d.project_rules.remove(&root);
                touched.push("projectRules");
            }
            if let Some((root, rule)) = remove_rule {
                remove_project_rule(&mut d.project_rules, &root, &rule);
                touched.push("projectRules");
            }
        }

        // --- Dossiers récents ---
        ui::h3(ui, "Dossiers récents", false);
        let n = d.recent_dirs.len();
        if ui::setting_row(ui, "Dossiers proposés à l’ouverture d’une session", &recent_dirs_text(n), vec2(130.0, 28.0), true, |ui| {
            Btn::ghost("Effacer la liste").small().enabled(n > 0).show(ui).clicked()
        }) {
            d.recent_dirs.clear();
            touched.push("recentDirs");
        }

        // --- Claude Code (abonnement) ---
        ui::h3(ui, "Claude Code · abonnement", false);
        let mut path_changed = false;
        block(
            ui,
            "Chemin de Claude Code",
            "Binaire officiel lancé par le moteur « Claude Code · abonnement ». Laissez vide pour la détection automatique (PATH, ~/.local/bin, installation npm).",
            |ui| {
                ui.spacing_mut().interact_size.y = 20.0;
                path_changed = Input::new(&mut d.claude_code_path)
                    .mono()
                    .hint("Détection automatique")
                    .id_salt("code-claude-path")
                    .show(ui)
                    .accessible_name("Chemin de Claude Code")
                    .changed();
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 10.0;
                    let checking = self.status_task.is_some();
                    let label = if checking { "Vérification…" } else { "Vérifier" };
                    if Btn::ghost(label).small().icon("refresh").enabled(!checking).show(ui).clicked() {
                        self.check_status(shared);
                    }
                    ui.label(RichText::new("La vérification utilise le chemin enregistré.").size(12.5).color(TEXT_DIM));
                });
                if let Some(st) = &self.status {
                    claude_status(ui, st);
                }
            },
        );
        if path_changed {
            touched.push("claudeCodePath");
        }

        // --- Mode orchestrateur (MCP) ---
        if self.orchestrator(ui, &mut d.orchestrator, shared) {
            touched.push("orchestrator");
        }

        if !touched.is_empty() {
            draft.touch_code(&touched);
        }
    }

    /// Section « Mode orchestrateur (MCP) » : interrupteur (brouillon `code.orchestrator`,
    /// envoyé par « Enregistrer »), puis, s'il est activé, état de la passerelle lu dans
    /// `shared.gateway`, adresse, port (préférence locale appliquée aussitôt : la passerelle
    /// redémarre d'elle-même), prompt d'installation et pont stdio. Renvoie vrai si
    /// l'interrupteur a changé.
    fn orchestrator(&mut self, ui: &mut Ui, on: &mut bool, shared: &mut Shared) -> bool {
        ui::h3(ui, "Mode orchestrateur (MCP)", false);
        let changed = ui::switch_row(
            ui,
            on,
            "Autoriser un agent extérieur à piloter Hector Code",
            ORCHESTRATOR_HELP,
        );
        let saved = shared.settings.bool_at("code.orchestrator");
        let status = shared.gateway.lock().clone();
        if !*on && !saved && status.state == gateway::GatewayState::Off {
            return changed;
        }
        let forced = env_port(std::env::var(PORT_ENV).ok().as_deref());
        let port = gateway::configured_port(&shared.prefs);
        let url = gateway::url(port);
        let exe = self.exe.get_or_insert_with(|| std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_else(|_| "HectorLLM.exe".into())).clone();
        let prompt = gateway::install_prompt(&url, &exe);
        let stdio = stdio_command(&exe);
        let mut copied_prompt = false;
        let mut copied_stdio = false;
        let mut new_port = None;
        ui::sub_block(ui, |ui| {
            ui.add_space(6.0);
            gateway_card(ui, &status, gateway_pending_text(*on, saved));
            ui.add_space(14.0);

            // Adresse et copie (champ compact, en haut à droite de la ligne).
            let url_w = ui.fonts_mut(|f| f.layout_no_wrap(url.clone(), mono(12.5), *TEXT).size().x) + 20.0 + 2.0;
            ui::setting_row(ui, "Adresse", "Transport HTTP streamable, réservé aux programmes de cette machine.", vec2(url_w + 6.0 + 28.0, 30.0), false, |ui| {
                // Rangée de droite à gauche (colonne alignée à droite) : bouton, puis adresse.
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    widgets::copy_button(ui, &url, "Copier l’adresse");
                    Frame::new().fill(*BG_ELEV_2).stroke(Stroke::new(1.0, BORDER)).corner_radius(RADIUS_SM).inner_margin(Margin::symmetric(10, 5)).show(ui, |ui| {
                        ui.add(Label::new(RichText::new(&url).font(mono(12.5)).color(TEXT)).selectable(true));
                    });
                });
            });

            // Port : préférence locale, appliquée dès la sortie du champ.
            let desc = match forced {
                Some(p) => format!("Imposé par la variable d’environnement `{PORT_ENV}` (port {p})\u{a0}: ce champ est sans effet tant qu’elle est définie."),
                None => "De 1024 à 65535. Appliqué dès que vous quittez le champ\u{a0}: la passerelle redémarre aussitôt sur ce port.".to_owned(),
            };
            let text = self.port_text.get_or_insert_with(|| port.to_string());
            let resp = ui::setting_row(ui, "Port", &desc, vec2(90.0, 30.0), true, |ui| {
                ui::number_field(ui, text, "Port de la passerelle MCP", 90.0, "", forced.is_none(), self.port_error.is_some())
            });
            if resp.changed() {
                self.port_error = None;
            }
            if resp.lost_focus() {
                match parse_port(text) {
                    Ok(p) => {
                        *text = p.to_string();
                        if p != port {
                            new_port = Some(p);
                        }
                    }
                    Err(e) => self.port_error = Some(e),
                }
            } else if !resp.has_focus() && self.port_error.is_none() {
                // Hors saisie, le champ suit la préférence (modifiée ailleurs, ou validée ici).
                *text = port.to_string();
            }
            if let Some(e) = &self.port_error {
                ui.add_space(-8.0);
                ui::error_line(ui, e, 12.5);
                ui.add_space(10.0);
            }

            // Prompt d'installation.
            block(ui, "Installation dans un agent", "", |ui| {
                ui.horizontal(|ui| {
                    if Btn::primary("Copier le prompt d’installation").icon("copy").small().show(ui).clicked() {
                        ui.ctx().copy_text(prompt.clone());
                        copied_prompt = true;
                    }
                });
                ui.add(Label::new(ui::rich(INSTALL_HELP, 12.5, TEXT_DIM)).wrap());
                ui::disclosure(ui, &mut self.prompt_open, "Aperçu du prompt");
                if self.prompt_open {
                    let w = ui.available_width();
                    Frame::new().fill(*BG_ELEV_2).stroke(Stroke::new(1.0, BORDER)).corner_radius(RADIUS_SM).inner_margin(Margin::symmetric(10, 8)).show(ui, |ui| {
                        ui.set_width(w - 22.0);
                        // Zone défilante imbriquée : sans hauteur minimale, elle se réduirait à
                        // la place restante dans la vue du panneau (souvent presque rien ici).
                        ScrollArea::vertical().id_salt("code-orchestrator-prompt").min_scrolled_height(260.0).max_height(260.0).auto_shrink([false, true]).show(ui, |ui| {
                            ui.add(Label::new(RichText::new(&prompt).font(mono(12.0)).color(TEXT)).wrap().selectable(true));
                        });
                    });
                }
            });

            // Pont stdio : la commande complète (chemin de l'exécutable) se copie.
            block(ui, "Agents sans transport HTTP", STDIO_HELP, |ui| {
                ui.horizontal(|ui| {
                    if Btn::ghost("Copier la commande du pont").icon("copy").small().tooltip(&stdio).show(ui).clicked() {
                        ui.ctx().copy_text(stdio.clone());
                        copied_stdio = true;
                    }
                });
            });
        });
        if let Some(p) = new_port {
            shared.prefs.set(PORT_PREF, p);
            shared.toast(format!("Port de la passerelle : {p}"));
        }
        if copied_prompt {
            shared.toast("Prompt d’installation copié");
        }
        if copied_stdio {
            shared.toast("Commande du pont stdio copiée");
        }
        // « il y a 12 s » avance tout seul.
        if status.last_activity_ms.is_some() {
            ui.ctx().request_repaint_after(std::time::Duration::from_secs(1));
        }
        changed
    }
}

/// Carte d'état de la passerelle : écoute, désactivée ou erreur, puis dernier agent.
fn gateway_card(ui: &mut Ui, status: &GatewayStatus, pending: Option<&str>) {
    let (tone, text) = gateway_state_text(status);
    let rows = gateway_activity(status, now_ms());
    Frame::new().stroke(Stroke::new(1.0, BORDER)).corner_radius(RADIUS_SM).inner_margin(Margin::symmetric(12, 10)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = 6.0;
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let (icon, icon_color, color) = match tone {
                GatewayTone::Listening => ("circle-dot", OK, TEXT),
                GatewayTone::Off => ("circle", MUTED, TEXT),
                GatewayTone::Error => ("alert", DANGER, DANGER_TEXT),
            };
            icons::show(ui, icon, 15.0, icon_color);
            let w = ui.available_width();
            ui.allocate_ui_with_layout(vec2(w, 0.0), Layout::top_down(Align::Min), |ui| {
                ui.add(Label::new(RichText::new(&text).font(strong(13.5)).color(color)).wrap().selectable(true));
            });
        });
        if let Some(p) = pending {
            ui.add(Label::new(RichText::new(p).size(12.5).color(TEXT_DIM)).wrap());
        }
        if rows.is_empty() {
            if tone == GatewayTone::Listening {
                ui.label(RichText::new("Aucun agent ne s’est encore connecté.").size(12.5).color(TEXT_DIM));
            }
            return;
        }
        ui.add_space(2.0);
        // Lignes à la hauteur du texte (le thème impose 30 px aux éléments interactifs).
        ui.spacing_mut().interact_size.y = 18.0;
        egui::Grid::new("code-orchestrator-activity").num_columns(2).spacing(vec2(18.0, 4.0)).show(ui, |ui| {
            for (label, value) in rows {
                ui.label(RichText::new(label).size(12.5).color(TEXT_DIM));
                let font = if label == "Dernier outil" { mono(12.5) } else { body(13.0) };
                ui.add(Label::new(RichText::new(value).font(font).color(TEXT)).truncate());
                ui.end_row();
            }
        });
    });
}

fn claude_status(ui: &mut Ui, st: &Result<Value, String>) {
    match st {
        Err(e) => ui::error_line(ui, &format!("État de Claude Code illisible : {e}."), 13.0),
        Ok(s) if !s.bool_of("installed") => {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                ui.label(RichText::new("Claude Code est introuvable sur cette machine.").size(13.0).color(TEXT));
                ui::external_link(ui, "Guide d’installation", INSTALL_URL);
            });
        }
        Ok(s) => {
            let version = s.opt_str("version").map(short_version).map(|v| format!(" {v}")).unwrap_or_default();
            if s.bool_of("loggedIn") {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 5.0;
                    icons::show(ui, "check", 14.0, ACCENT_HOVER);
                    ui.label(RichText::new(format!("Connecté · {}", auth_label(s.str_of("authMethod")))).size(13.0).color(TEXT));
                    if !version.is_empty() {
                        ui.label(RichText::new(format!("· Claude Code{version}")).size(13.0).color(MUTED));
                    }
                });
            } else {
                ui.add(
                    Label::new(
                        RichText::new(format!(
                            "Claude Code{version} est installé mais n’est connecté à aucun compte : connectez-vous depuis une nouvelle session Hector Code (moteur « Claude Code · abonnement »)."
                        ))
                        .size(13.0)
                        .color(TEXT),
                    )
                    .wrap(),
                );
            }
            if let Some(path) = s.opt_str("path") {
                ui.label(RichText::new(path).font(mono(12.0)).color(TEXT_DIM));
            }
            if let Some(e) = s.opt_str("error") {
                ui::error_line(ui, e, 12.5);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_labels() {
        assert_eq!(auth_label("claude.ai"), "abonnement Claude");
        assert_eq!(auth_label(""), "compte Claude");
        assert_eq!(short_version("2.1.3 (Claude Code)"), "2.1.3");
        assert_eq!(short_version("2.1.3"), "2.1.3");
    }
}
