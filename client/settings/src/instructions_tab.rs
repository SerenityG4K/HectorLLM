//! Onglet « Instructions » : instructions personnalisées (réglage global
//! `customInstructions`), ajoutées au prompt système du chat et d'Hector Code
//! dans l'ordre choisi ici. Chacune a un titre, un texte, un interrupteur et une
//! portée (partout, chat ou Hector Code). La liste fait partie du brouillon de la
//! fenêtre : « Enregistrer » l'envoie complète, le serveur la valide et complète
//! les identifiants (`server/utils/customInstructions.js`).

use egui::{Align, Frame, Label, Layout, Margin, RichText, Stroke, Ui, vec2};
use hector_core::JsonExt;
use hector_core::theme::*;
use hector_core::util::format_int;
use hector_core::widgets::{self, Btn, Input};
use serde_json::{Value, json};

use crate::draft::Draft;
use crate::ui;

/// Limites du serveur.
pub const MAX_ITEMS: usize = 30;
pub const MAX_TITLE: usize = 80;
pub const MAX_TEXT: usize = 10_000;

/// Portée d'une instruction.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Scope {
    All,
    Chat,
    Code,
}

impl Scope {
    pub fn key(self) -> &'static str {
        match self {
            Scope::All => "all",
            Scope::Chat => "chat",
            Scope::Code => "code",
        }
    }

    pub fn from_key(s: &str) -> Scope {
        match s {
            "chat" => Scope::Chat,
            "code" => Scope::Code,
            _ => Scope::All,
        }
    }
}

const SCOPES: [(Scope, &str, Option<&str>); 3] =
    [(Scope::All, "Partout", None), (Scope::Chat, "Chat", Some("message-square")), (Scope::Code, "Hector Code", Some("code"))];

/// Instruction du brouillon.
#[derive(Clone, Debug, PartialEq)]
pub struct Instruction {
    /// Clé locale et stable (identifiants d'interface) ; jamais envoyée.
    pub key: u64,
    /// Identifiant du serveur ; `None` pour une instruction ajoutée ici.
    pub id: Option<String>,
    pub title: String,
    pub text: String,
    pub enabled: bool,
    pub scope: Scope,
}

/// Liste lue dans les réglages (forme tolérante : le serveur l'a déjà normalisée).
pub fn from_settings(v: Option<&Value>) -> Vec<Instruction> {
    let Some(list) = v.and_then(Value::as_array) else { return Vec::new() };
    list.iter()
        .filter(|i| i.is_object())
        .enumerate()
        .map(|(n, i)| Instruction {
            key: n as u64 + 1,
            id: i.opt_str("id").map(str::to_owned),
            title: i.str_of("title").to_owned(),
            text: i.str_of("text").to_owned(),
            enabled: i.get("enabled").and_then(Value::as_bool).unwrap_or(true),
            scope: Scope::from_key(i.str_of("scope")),
        })
        .collect()
}

/// Liste complète envoyée au serveur.
pub fn to_value(list: &[Instruction]) -> Value {
    Value::Array(
        list.iter()
            .map(|i| {
                let mut o = json!({ "title": i.title.trim(), "text": i.text, "enabled": i.enabled, "scope": i.scope.key() });
                if let Some(id) = &i.id {
                    o["id"] = json!(id);
                }
                o
            })
            .collect(),
    )
}

/// Nouvelle instruction vide (active, partout).
pub fn blank(list: &[Instruction]) -> Instruction {
    let key = list.iter().map(|i| i.key).max().unwrap_or(0) + 1;
    Instruction { key, id: None, title: String::new(), text: String::new(), enabled: true, scope: Scope::All }
}

/// Échange l'instruction `i` avec sa voisine (vers le haut ou le bas).
pub fn move_item(list: &mut [Instruction], i: usize, up: bool) {
    let j = if up { i.checked_sub(1) } else { Some(i + 1) };
    if let Some(j) = j.filter(|j| *j < list.len()) {
        if i < list.len() {
            list.swap(i, j);
        }
    }
}

/// Longueur comptée comme le serveur (JavaScript : unités UTF-16).
pub fn js_len(s: &str) -> usize {
    s.encode_utf16().count()
}

/// Coupe `s` pour qu'il tienne dans `max` unités UTF-16 (un emoji en compte deux).
pub fn clamp_js(s: &mut String, max: usize) -> bool {
    if js_len(s) <= max {
        return false;
    }
    let mut used = 0;
    let cut = s
        .char_indices()
        .find(|(_, c)| {
            used += c.len_utf16();
            used > max
        })
        .map(|(i, _)| i)
        .unwrap_or(s.len());
    s.truncate(cut);
    true
}

const INTRO: &str = "Des consignes permanentes, ajoutées au prompt système dans cet ordre : votre métier, le ton souhaité, un format de réponse… Chacune s’applique partout, seulement au chat ou seulement à Hector Code, et se désactive sans être supprimée.";

/// Demande faite sur une fiche.
enum Op {
    Up(usize),
    Down(usize),
    Remove(usize),
}

pub fn show(ui: &mut Ui, draft: &mut Draft) {
    ui::h3(ui, "Instructions personnalisées", true);
    ui.add(Label::new(RichText::new(INTRO).size(12.5).color(TEXT_DIM)).wrap());
    ui.add_space(14.0);
    let mut changed = false;
    let mut op = None;
    let n = draft.instructions.len();
    if n == 0 {
        ui::notice(ui, "scroll-text", "Aucune instruction pour l’instant. Ajoutez-en une : elle s’appliquera à toutes les nouvelles réponses.", true);
        ui.add_space(14.0);
    }
    for (i, item) in draft.instructions.iter_mut().enumerate() {
        ui.push_id(("instruction", item.key), |ui| card(ui, i, n, item, &mut changed, &mut op));
        ui.add_space(12.0);
    }
    match op {
        Some(Op::Up(i)) => move_item(&mut draft.instructions, i, true),
        Some(Op::Down(i)) => move_item(&mut draft.instructions, i, false),
        Some(Op::Remove(i)) if i < draft.instructions.len() => {
            draft.instructions.remove(i);
        }
        _ => {}
    }
    changed |= op.is_some();
    let full = n >= MAX_ITEMS;
    if Btn::ghost("Ajouter une instruction").icon("plus").enabled(!full).show(ui).clicked() {
        let item = blank(&draft.instructions);
        draft.instructions.push(item);
        changed = true;
    }
    if full {
        ui::muted_hint(ui, "30 instructions au plus : supprimez-en une pour en ajouter une autre.");
    }
    if changed {
        draft.instructions_dirty = true;
    }
    ui::muted_hint(ui, "Les modifications s’appliquent aux prochaines réponses, après « Enregistrer ». Les sessions d’Hector Code en cours reprennent leurs instructions au message suivant.");
}

/// Fiche d'une instruction.
fn card(ui: &mut Ui, i: usize, n: usize, item: &mut Instruction, changed: &mut bool, op: &mut Option<Op>) {
    let number = i + 1;
    Frame::new().stroke(Stroke::new(1.0, BORDER)).corner_radius(RADIUS_SM).inner_margin(Margin::same(14)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = 12.0;
        // En-tête : numéro et interrupteur.
        ui.horizontal(|ui| {
            let head = if item.title.trim().is_empty() { format!("Instruction {number}") } else { format!("Instruction {number} · {}", item.title.trim()) };
            let w = ui.available_width() - 130.0;
            widgets::truncated_label(ui, &head, strong(13.5), if item.enabled { TEXT } else { TEXT_DIM }, w.max(60.0));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                if widgets::toggle(ui, &mut item.enabled, &format!("Instruction {number} active")).changed() {
                    *changed = true;
                }
                ui.label(RichText::new(if item.enabled { "Active" } else { "Désactivée" }).size(12.5).color(TEXT_DIM));
            });
        });
        // Désactivée : le corps s'estompe (un fond `BG_ELEV_2` effacerait le rail de la
        // portée et les champs, de la même couleur). 0,7 garde le texte au-dessus de AA.
        if !item.enabled {
            ui.multiply_opacity(0.7);
        }
        // Titre et portée.
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 14.0;
            let scope_w = 300.0;
            let title_w = (ui.available_width() - scope_w - 14.0).max(140.0);
            ui.allocate_ui_with_layout(vec2(title_w, 0.0), Layout::top_down(Align::Min), |ui| {
                ui::field(ui, "Titre", |ui| {
                    let r = Input::new(&mut item.title)
                        .hint("Ex. : Mon métier")
                        .char_limit(MAX_TITLE)
                        .id_salt(("instruction-title", item.key))
                        .show(ui)
                        .accessible_name(format!("Titre de l’instruction {number}"));
                    if r.changed() {
                        clamp_js(&mut item.title, MAX_TITLE);
                        *changed = true;
                    }
                });
            });
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 5.0;
                widgets::field_label(ui, "Portée");
                if widgets::segmented(ui, &mut item.scope, &SCOPES) {
                    *changed = true;
                }
            });
        });
        // Texte.
        ui::field(ui, "Texte", |ui| {
            let r = Input::new(&mut item.text)
                .hint("Ex. : Je suis développeuse Rust. Réponds en français, de façon concise, avec des exemples de code.")
                .multiline(5)
                .char_limit(MAX_TEXT)
                .id_salt(("instruction-text", item.key))
                .show(ui)
                .accessible_name(format!("Texte de l’instruction {number}"));
            if r.changed() {
                clamp_js(&mut item.text, MAX_TEXT);
                *changed = true;
            }
        });
        // Ordre, suppression, longueur.
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let up = Btn::subtle("Monter").icon("chevron-up").small().enabled(i > 0).show(ui).accessible_name(format!("Monter l’instruction {number}"));
            if up.clicked() {
                *op = Some(Op::Up(i));
            }
            let down = Btn::subtle("Descendre").icon("chevron-down").small().enabled(i + 1 < n).show(ui).accessible_name(format!("Descendre l’instruction {number}"));
            if down.clicked() {
                *op = Some(Op::Down(i));
            }
            let del = Btn::subtle("Supprimer").icon("trash").small().show(ui).accessible_name(format!("Supprimer l’instruction {number}"));
            if del.clicked() {
                *op = Some(Op::Remove(i));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let len = js_len(&item.text);
                let color = if len + 500 > MAX_TEXT { WARN_TEXT } else { MUTED };
                ui.label(RichText::new(format!("{} / {} caractères", format_int(len as i64), format_int(MAX_TEXT as i64))).size(12.0).color(color));
            });
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_and_writes_the_setting() {
        let v = json!([
            {"id": "a1", "title": "Métier", "text": "Je suis infirmière.", "enabled": true, "scope": "chat"},
            {"id": "b2", "title": "", "text": "Code en Rust.", "enabled": false, "scope": "code"},
            {"text": "Sans portée"},
            "invalide"
        ]);
        let list = from_settings(Some(&v));
        assert_eq!(list.len(), 3);
        assert_eq!(list[0].scope, Scope::Chat);
        assert!(!list[1].enabled);
        assert_eq!((list[2].scope, list[2].enabled, list[2].id.as_deref()), (Scope::All, true, None));
        let keys: Vec<u64> = list.iter().map(|i| i.key).collect();
        assert_eq!(keys, [1, 2, 3]);
        let out = to_value(&list);
        assert_eq!(out[0], json!({"id": "a1", "title": "Métier", "text": "Je suis infirmière.", "enabled": true, "scope": "chat"}));
        assert_eq!(out[2], json!({"title": "", "text": "Sans portée", "enabled": true, "scope": "all"}), "le serveur complète l'identifiant");
        assert!(from_settings(None).is_empty());
        assert!(from_settings(Some(&json!({"pas": "une liste"}))).is_empty());
    }

    #[test]
    fn title_is_trimmed_but_text_is_kept() {
        let mut i = blank(&[]);
        i.title = "  Ton  ".into();
        i.text = "  Réponds brièvement.\n".into();
        let out = to_value(&[i]);
        assert_eq!(out[0]["title"], json!("Ton"));
        assert_eq!(out[0]["text"], json!("  Réponds brièvement.\n"));
    }

    #[test]
    fn add_and_move() {
        let mut list = vec![blank(&[])];
        list.push(blank(&list));
        list.push(blank(&list));
        assert_eq!(list.iter().map(|i| i.key).collect::<Vec<_>>(), [1, 2, 3]);
        move_item(&mut list, 2, true);
        assert_eq!(list.iter().map(|i| i.key).collect::<Vec<_>>(), [1, 3, 2]);
        move_item(&mut list, 0, true);
        move_item(&mut list, 2, false);
        move_item(&mut list, 9, false);
        assert_eq!(list.iter().map(|i| i.key).collect::<Vec<_>>(), [1, 3, 2], "bords sans effet");
        move_item(&mut list, 0, false);
        assert_eq!(list.iter().map(|i| i.key).collect::<Vec<_>>(), [3, 1, 2]);
        // Clé d'une nouvelle instruction : jamais réutilisée.
        list.remove(0);
        assert_eq!(blank(&list).key, 3);
    }

    #[test]
    fn lengths_are_counted_like_javascript() {
        assert_eq!(js_len("été"), 3);
        assert_eq!(js_len("😀"), 2);
        let mut s = "é".repeat(80);
        assert!(!clamp_js(&mut s, MAX_TITLE));
        let mut s = "😀".repeat(41);
        assert!(clamp_js(&mut s, MAX_TITLE));
        assert_eq!(js_len(&s), 80);
        let mut s = format!("{}😀", "a".repeat(79));
        assert!(clamp_js(&mut s, MAX_TITLE));
        assert_eq!(s, "a".repeat(79), "un emoji coupé en deux n'est pas gardé");
    }
}
