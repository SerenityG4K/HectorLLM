//! Jetons de mise en page de la transcription (`code-transcript.css`,
//! `code-prompts.css`) : tailles de police, colonnes, tons des lignes de résultat.
//! Les couleurs viennent toutes de `hector_core::theme`.

use egui::{Color32, Galley};
use hector_core::theme::*;

/// Texte courant de la transcription (CSS : 14,5 px, interligne 1,6).
pub(crate) const BASE: f32 = 14.5;
/// En-tête d'un bloc d'outil (13,5 px ; 13 px pour un appel imbriqué).
pub(crate) const HEAD: f32 = 13.5;
pub(crate) const HEAD_NESTED: f32 = 13.0;
/// Ligne de résultat « ⎿ » (13 px sur une ligne de 20 px).
pub(crate) const RESULT: f32 = 13.0;
pub(crate) const LINE: f32 = 20.0;
/// Sorties en police mono (12,5 px, interligne 1,5).
pub(crate) const MONO: f32 = 12.5;
pub(crate) const NOTE: f32 = 12.5;
pub(crate) const SMALL: f32 = 12.0;
pub(crate) const TINY: f32 = 11.5;
/// Colonne des pastilles, puces et glyphes (18 px).
pub(crate) const COL: f32 = 18.0;
/// Largeur maximale de la colonne de lecture (`.ct-transcript-inner`).
pub(crate) const MAX_WIDTH: f32 = 900.0;

/// Ton d'une ligne de résultat (`.ct-result.is-*`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(crate) enum Tone {
    #[default]
    Normal,
    Muted,
    Danger,
    Ok,
    Waiting,
    Warn,
}

impl Tone {
    pub(crate) fn color(self) -> Color32 {
        match self {
            Tone::Normal => *TEXT,
            Tone::Muted => *TEXT_DIM,
            Tone::Danger => *DANGER_TEXT,
            Tone::Ok => *OK_TEXT,
            Tone::Waiting => *WAIT_TEXT,
            Tone::Warn => *WARN_TEXT,
        }
    }
}

/// Position de la ligne de base de la première ligne d'un texte mis en page
/// (alignement « baseline » de plusieurs morceaux de tailles différentes).
pub(crate) fn baseline(galley: &Galley) -> f32 {
    galley.rows.first().map_or(galley.size().y * 0.8, |row| row.pos.y + row.glyphs.first().map_or(row.size.y * 0.8, |g| g.pos.y))
}

/// Pulsation d'opacité (`@keyframes ct-pulse` : 0,25 à mi-période).
pub(crate) fn pulse(time: f64, period: f64) -> f32 {
    let phase = (time / period * std::f64::consts::TAU).cos() as f32 * 0.5 + 0.5;
    0.25 + 0.75 * phase
}
