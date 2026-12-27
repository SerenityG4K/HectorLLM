//! Émulateur d'un onglet : `alacritty_terminal::Term` nourri par le flux du serveur
//! (instantané puis sorties). Le client ne répond jamais aux requêtes du terminal
//! (DA, DSR…) : c'est l'émulateur sans fenêtre du serveur qui le fait (contrat §0).
//!
//! Partagé entre le fil d'écoute (qui l'alimente) et le fil d'interface (qui le dessine)
//! derrière un `parking_lot::Mutex` ; `generation` change à chaque modification visible,
//! ce qui permet à la vue de réutiliser son dessin tant que rien n'a bougé.

use std::sync::Arc;
use std::time::Instant;

use alacritty_terminal::event::{Event as TermEvent, EventListener};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::{Config, Osc52, TermMode};
use alacritty_terminal::vte::ansi::{ClearMode, Handler, Processor};
use alacritty_terminal::Term;
use parking_lot::Mutex;

use crate::proto::{MAX_COLS, MAX_ROWS, MIN_COLS, MIN_ROWS};

/// Lignes d'historique gardées par onglet (le serveur en garde 5 000 par défaut ;
/// la mémoire ne se remplit qu'au fil de l'historique).
pub const SCROLLBACK: usize = 10_000;

/// Émulateur partagé entre les fils.
pub type SharedEmu = Arc<Mutex<Emu>>;

/// Événements de l'émulateur : tous ignorés (titre, presse-papiers OSC 52, cloche,
/// réponses aux requêtes, que le serveur fait déjà).
#[derive(Clone, Copy, Debug, Default)]
pub struct Silent;

impl EventListener for Silent {
    fn send_event(&self, _event: TermEvent) {}
}

/// Taille d'une grille.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Size {
    pub cols: u16,
    pub rows: u16,
}

impl Size {
    /// Taille ramenée aux bornes du serveur.
    pub fn clamped(cols: u16, rows: u16) -> Self {
        Size { cols: cols.clamp(MIN_COLS, MAX_COLS), rows: rows.clamp(MIN_ROWS, MAX_ROWS) }
    }
}

impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.rows as usize
    }
    fn screen_lines(&self) -> usize {
        self.rows as usize
    }
    fn columns(&self) -> usize {
        self.cols as usize
    }
}

/// Émulateur d'un onglet.
pub struct Emu {
    pub term: Term<Silent>,
    parser: Processor,
    generation: u64,
}

fn config() -> Config {
    Config { scrolling_history: SCROLLBACK, osc52: Osc52::Disabled, kitty_keyboard: false, ..Config::default() }
}

impl Emu {
    pub fn new(cols: u16, rows: u16) -> Self {
        let size = Size::clamped(cols.max(1), rows.max(1));
        Emu { term: Term::new(config(), &size, Silent), parser: Processor::new(), generation: 0 }
    }

    /// Émulateur partagé.
    pub fn shared(cols: u16, rows: u16) -> SharedEmu {
        Arc::new(Mutex::new(Emu::new(cols, rows)))
    }

    /// Numéro de version du contenu visible (change à chaque modification).
    pub fn generation(&self) -> u64 {
        self.generation
    }

    fn touch(&mut self) {
        self.generation = self.generation.wrapping_add(1);
    }

    /// Analyse des octets écrits par le shell.
    pub fn feed(&mut self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        self.parser.advance(&mut self.term, bytes);
        self.touch();
    }

    /// Fin d'une mise à jour synchronisée (mode 2026) restée ouverte trop longtemps :
    /// renvoie l'échéance encore à venir, s'il y en a une.
    pub fn flush_sync(&mut self) -> Option<Instant> {
        let due = self.parser.sync_timeout().sync_timeout()?;
        if Instant::now() >= due {
            self.parser.stop_sync(&mut self.term);
            self.touch();
            None
        } else {
            Some(due)
        }
    }

    pub fn size(&self) -> Size {
        Size { cols: self.term.columns() as u16, rows: self.term.screen_lines() as u16 }
    }

    /// Redimensionne l'émulateur (bornes du serveur).
    pub fn resize(&mut self, cols: u16, rows: u16) {
        let size = Size::clamped(cols, rows);
        if size != self.size() {
            self.term.resize(size);
            self.touch();
        }
    }

    /// Efface l'historique (l'écran reste).
    pub fn clear_history(&mut self) {
        self.term.clear_screen(ClearMode::Saved);
        self.touch();
    }

    pub fn mode(&self) -> TermMode {
        *self.term.mode()
    }

    // --- Défilement -----------------------------------------------------------------------

    pub fn display_offset(&self) -> usize {
        self.term.grid().display_offset()
    }

    /// Lignes d'historique au-dessus de l'écran (aucune en écran alternatif).
    pub fn history(&self) -> usize {
        self.term.grid().history_size()
    }

    pub fn scroll(&mut self, scroll: Scroll) {
        let before = self.display_offset();
        self.term.scroll_display(scroll);
        if self.display_offset() != before {
            self.touch();
        }
    }

    /// Remonte l'affichage de `offset` lignes depuis le bas (barre de défilement).
    pub fn scroll_to(&mut self, offset: usize) {
        self.scroll(Scroll::Delta(offset.min(self.history()) as i32 - self.display_offset() as i32));
    }

    /// Ramène l'affichage en bas (toute saisie).
    pub fn scroll_to_bottom(&mut self) {
        self.scroll(Scroll::Bottom);
    }

    // --- Sélection -------------------------------------------------------------------------

    /// Point de la grille sous une cellule de l'écran (ligne et colonne depuis le haut).
    pub fn point_at(&self, row: usize, col: usize) -> Point {
        let rows = self.term.screen_lines().max(1);
        let cols = self.term.columns().max(1);
        let line = Line(row.min(rows - 1) as i32 - self.display_offset() as i32);
        Point::new(line, Column(col.min(cols - 1)))
    }

    pub fn start_selection(&mut self, ty: SelectionType, point: Point, side: Side) {
        self.term.selection = Some(Selection::new(ty, point, side));
        self.touch();
    }

    pub fn update_selection(&mut self, point: Point, side: Side) {
        if let Some(sel) = self.term.selection.as_mut() {
            sel.update(point, side);
            self.touch();
        }
    }

    pub fn clear_selection(&mut self) {
        if self.term.selection.take().is_some() {
            self.touch();
        }
    }

    /// Tout l'écran et l'historique.
    pub fn select_all(&mut self) {
        let top = Point::new(self.term.topmost_line(), Column(0));
        let bottom = Point::new(self.term.bottommost_line(), self.term.last_column());
        let mut sel = Selection::new(SelectionType::Simple, top, Side::Left);
        sel.update(bottom, Side::Right);
        self.term.selection = Some(sel);
        self.touch();
    }

    /// Texte sélectionné (non vide).
    pub fn selection_text(&self) -> Option<String> {
        self.term.selection.as_ref().filter(|s| !s.is_empty())?;
        self.term.selection_to_string().filter(|t| !t.is_empty())
    }

    pub fn has_selection(&self) -> bool {
        self.term.selection.as_ref().is_some_and(|s| !s.is_empty())
    }

    // --- Texte ---------------------------------------------------------------------------

    /// Texte d'une ligne de la grille (cellules d'espacement des caractères larges
    /// ignorées, espaces de fin retirés).
    pub fn line_text(&self, line: Line) -> String {
        let row = &self.term.grid()[line];
        let mut out = String::new();
        for col in 0..self.term.columns() {
            let cell = &row[Column(col)];
            if cell.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
                continue;
            }
            out.push(cell.c);
            if let Some(z) = cell.zerowidth() {
                out.extend(z.iter());
            }
        }
        out.truncate(out.trim_end().len());
        out
    }

    /// Texte de l'écran affiché (lignes de fin vides retirées).
    pub fn screen_text(&self) -> String {
        let rows = self.term.screen_lines();
        let offset = self.display_offset() as i32;
        let lines: Vec<String> = (0..rows).map(|r| self.line_text(Line(r as i32 - offset))).collect();
        join_trimmed(lines)
    }

    /// Texte de l'historique puis de l'écran (lignes de fin vides retirées).
    pub fn all_text(&self) -> String {
        let top = self.term.topmost_line().0;
        let bottom = self.term.bottommost_line().0;
        join_trimmed((top..=bottom).map(|l| self.line_text(Line(l))).collect())
    }
}

fn join_trimmed(mut lines: Vec<String>) -> String {
    while lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grid_to_text() {
        let mut e = Emu::new(20, 4);
        e.feed(b"PS C:\\> echo bonjour\r\nbonjour\r\nPS C:\\> ");
        assert_eq!(e.screen_text(), "PS C:\\> echo bonjour\nbonjour\nPS C:\\>");
        // Couleurs et attributs ne changent pas le texte.
        e.feed(b"\x1b[1;31merreur\x1b[0m");
        assert!(e.screen_text().ends_with("PS C:\\> erreur"));
        // Caractère large : deux cellules, un seul caractère dans le texte.
        let mut w = Emu::new(10, 2);
        w.feed("日本a".as_bytes());
        assert_eq!(w.screen_text(), "日本a");
        let row = &w.term.grid()[Line(0)];
        assert!(row[Column(0)].flags.contains(Flags::WIDE_CHAR));
        assert!(row[Column(1)].flags.contains(Flags::WIDE_CHAR_SPACER));
        assert_eq!(row[Column(4)].c, 'a');
    }

    #[test]
    fn history_resize_and_clear() {
        let mut e = Emu::new(10, 4);
        for i in 0..10 {
            e.feed(format!("ligne {i}\r\n").as_bytes());
        }
        assert!(e.all_text().starts_with("ligne 0\nligne 1"));
        assert_eq!(e.screen_text(), "ligne 7\nligne 8\nligne 9");
        // Défilement dans l'historique, puis retour en bas.
        let g = e.generation();
        e.scroll(Scroll::Delta(2));
        assert_eq!(e.display_offset(), 2);
        assert!(e.generation() != g);
        assert!(e.screen_text().starts_with("ligne 5"));
        e.scroll_to(1);
        assert_eq!(e.display_offset(), 1);
        e.scroll_to(1000);
        assert_eq!(e.display_offset(), e.history(), "borné au début de l'historique");
        assert!(e.screen_text().starts_with("ligne 0"));
        // Une sortie qui arrive ne fait pas perdre la place de la lecture.
        e.feed(b"suite\r\n");
        assert!(e.screen_text().starts_with("ligne 0"));
        e.scroll_to_bottom();
        assert_eq!(e.display_offset(), 0);
        // Taille bornée comme le serveur.
        e.resize(3, 2);
        assert_eq!(e.size(), Size { cols: MIN_COLS, rows: MIN_ROWS });
        e.resize(30, 8);
        assert_eq!(e.size(), Size { cols: 30, rows: 8 });
        e.clear_history();
        assert!(!e.all_text().contains("ligne 0"));
    }

    #[test]
    fn selection_copies_text() {
        let mut e = Emu::new(20, 3);
        e.feed(b"alpha beta gamma\r\ndelta");
        e.start_selection(SelectionType::Semantic, e.point_at(0, 7), Side::Left);
        assert_eq!(e.selection_text().as_deref(), Some("beta"));
        e.start_selection(SelectionType::Lines, e.point_at(1, 2), Side::Left);
        assert_eq!(e.selection_text().as_deref(), Some("delta\n"));
        e.start_selection(SelectionType::Simple, e.point_at(0, 0), Side::Left);
        e.update_selection(e.point_at(0, 4), Side::Right);
        assert_eq!(e.selection_text().as_deref(), Some("alpha"));
        e.clear_selection();
        assert!(!e.has_selection());
        e.select_all();
        assert!(e.selection_text().unwrap().contains("gamma\ndelta"));
    }

    #[test]
    fn requests_are_never_answered_and_modes_follow_the_program() {
        let mut e = Emu::new(20, 3);
        // DA, DSR : rien n'est renvoyé (Silent ignore PtyWrite).
        e.feed(b"\x1b[c\x1b[6n");
        e.feed(b"\x1b[?1h\x1b[?2004h\x1b[?1000h\x1b[?1006h");
        let m = e.mode();
        assert!(m.contains(TermMode::APP_CURSOR) && m.contains(TermMode::BRACKETED_PASTE));
        assert!(m.contains(TermMode::MOUSE_REPORT_CLICK) && m.contains(TermMode::SGR_MOUSE));
        e.feed(b"\x1b[?25l");
        assert!(!e.mode().contains(TermMode::SHOW_CURSOR));
    }

    #[test]
    fn synchronized_updates_are_flushed() {
        let mut e = Emu::new(20, 3);
        e.feed(b"\x1b[?2026hcache");
        // Mise à jour synchronisée ouverte : rien d'affiché, échéance à venir.
        assert_eq!(e.screen_text(), "");
        assert!(e.flush_sync().is_some());
        e.feed(b"\x1b[?2026l");
        assert_eq!(e.screen_text(), "cache");
        assert!(e.flush_sync().is_none());
    }
}
