//! Polices. L'ancienne interface utilisait la police du système (Segoe UI sous
//! Windows) et Cascadia/Consolas pour le code : on charge les mêmes fichiers depuis
//! `%WINDIR%\Fonts`, sans les embarquer. Les écritures non latines (CJK, thaï…)
//! sont chargées à la demande, la première fois qu'un texte en contient. L'application projette
//! ces fichiers en mémoire ([`install_reader`]) au lieu de les copier : Windows les partage entre
//! les programmes, et les emojis à eux seuls pèsent 13 Mo.

use std::path::Path;
use std::sync::{Arc, OnceLock};

use egui::epaint::text::{FontData, FontInsert, FontPriority, FontTweak, InsertFontFamily};
use egui::{FontDefinitions, FontFamily};

use crate::theme::{bold, semibold};

type Reader = fn(&Path) -> Option<&'static [u8]>;
static READER: OnceLock<Reader> = OnceLock::new();

/// Façon de lire un fichier de police sans le copier.
pub fn install_reader(reader: Reader) {
    let _ = READER.set(reader);
}

fn windows_font(file: &str) -> Option<FontData> {
    let root = std::env::var_os("WINDIR").unwrap_or_else(|| "C:\\Windows".into());
    let path = Path::new(&root).join("Fonts").join(file);
    match READER.get().and_then(|read| read(&path)) {
        Some(bytes) => Some(FontData::from_static(bytes)),
        None => std::fs::read(path).ok().map(FontData::from_owned),
    }
}

/// Remontée des polices d'interface, en fraction du corps. Segoe UI place ses capitales
/// 6 % (et ses minuscules 16 %) sous le milieu de sa ligne : centré, un libellé paraissait
/// un point plus bas que son icône. Ainsi remontée, elle s'aligne comme Cascadia, la police
/// du code, qui n'en a pas besoin. Seul le dessin bouge, pas la mise en page.
const UI_LIFT: f32 = -0.075;

/// Définitions de polices de l'application.
pub fn definitions() -> FontDefinitions {
    let mut defs = FontDefinitions::default();
    let mut load = |key: &str, files: &[&str], lift: f32| -> bool {
        for f in files {
            if let Some(data) = windows_font(f) {
                let data = data.tweak(FontTweak { y_offset_factor: lift, ..Default::default() });
                defs.font_data.insert(key.to_owned(), Arc::new(data));
                return true;
            }
        }
        false
    };
    let regular = load("ui", &["segoeui.ttf"], UI_LIFT);
    let semi = load("ui-semibold", &["seguisb.ttf", "segoeuib.ttf"], UI_LIFT);
    let heavy = load("ui-bold", &["segoeuib.ttf"], UI_LIFT);
    let code = load("code", &["CascadiaMono.ttf", "consola.ttf"], 0.0);
    let symbols = load("symbols", &["seguisym.ttf"], UI_LIFT);

    let base_prop = defs.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    let base_mono = defs.families.get(&FontFamily::Monospace).cloned().unwrap_or_default();
    let fallbacks = |lead: Option<&str>, base: &[String]| -> Vec<String> {
        let mut list: Vec<String> = Vec::new();
        if let Some(l) = lead {
            list.push(l.to_owned());
        }
        if regular && lead != Some("ui") {
            list.push("ui".to_owned());
        }
        if symbols {
            list.push("symbols".to_owned());
        }
        list.extend(base.iter().cloned());
        list
    };
    defs.families.insert(FontFamily::Proportional, fallbacks(regular.then_some("ui"), &base_prop));
    defs.families.insert(semibold(), fallbacks(semi.then_some("ui-semibold").or(regular.then_some("ui")), &base_prop));
    defs.families.insert(bold(), fallbacks(heavy.then_some("ui-bold").or(regular.then_some("ui")), &base_prop));
    defs.families.insert(FontFamily::Monospace, fallbacks(code.then_some("code"), &base_mono));
    defs
}

/// Polices chargées à la demande, par écriture.
type Covers = fn(char) -> bool;
const SCRIPTS: &[(u32, &str, &str, Covers)] = &[
    (1, "yahei", "msyh.ttc", |c| matches!(c, '\u{4E00}'..='\u{9FFF}' | '\u{3400}'..='\u{4DBF}' | '\u{F900}'..='\u{FAFF}' | '\u{3000}'..='\u{303F}' | '\u{FF00}'..='\u{FFEF}')),
    (2, "yugothic", "YuGothM.ttc", |c| matches!(c, '\u{3040}'..='\u{30FF}' | '\u{31F0}'..='\u{31FF}')),
    (4, "malgun", "malgun.ttf", |c| matches!(c, '\u{AC00}'..='\u{D7AF}' | '\u{1100}'..='\u{11FF}' | '\u{3130}'..='\u{318F}')),
    (8, "leelawadee", "LeelawUI.ttf", |c| matches!(c, '\u{0E00}'..='\u{0EFF}')),
    (16, "nirmala", "Nirmala.ttc", |c| matches!(c, '\u{0900}'..='\u{0DFF}')),
    (32, "emoji", "seguiemj.ttf", |c| matches!(c, '\u{1F000}'..='\u{1FAFF}' | '\u{2600}'..='\u{27BF}')),
];

/// Charge les polices des écritures rencontrées, une seule fois chacune.
#[derive(Default)]
pub struct LazyFonts {
    loaded: u32,
}

impl LazyFonts {
    /// Renvoie vrai si une police s'est ajoutée (le texte sera remis en page).
    pub fn ensure(&mut self, ctx: &egui::Context, text: &str) -> bool {
        if text.is_ascii() || self.loaded == (1 << SCRIPTS.len()) - 1 {
            return false;
        }
        let mut added = false;
        for c in text.chars().filter(|c| !c.is_ascii()) {
            for (bit, name, file, covers) in SCRIPTS {
                if self.loaded & bit == 0 && covers(c) {
                    self.loaded |= bit;
                    if let Some(data) = windows_font(file) {
                        let families = [FontFamily::Proportional, semibold(), bold(), FontFamily::Monospace]
                            .into_iter()
                            .map(|family| InsertFontFamily { family, priority: FontPriority::Lowest })
                            .collect();
                        ctx.add_font(FontInsert::new(name, data, families));
                        added = true;
                    }
                }
            }
        }
        if added {
            ctx.request_repaint();
        }
        added
    }
}
