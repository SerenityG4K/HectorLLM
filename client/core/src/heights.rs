//! Hauteurs des messages d'un long fil (Chat, Hector Code) : loin de la zone visible, un
//! message n'est pas dessiné, sa place est réservée.
//!
//! À l'ouverture, aucune hauteur n'est connue : tout dessiner figeait l'écran une demi-seconde
//! sur une longue discussion. Seul le bas, qu'on voit, est mesuré tout de suite ; les autres
//! messages le sont ensuite, les plus proches d'abord, quelques millisecondes par image, leur
//! place étant devinée en attendant. Une hauteur qui change au-dessus de la vue est reprise dans
//! le défilement ([`Heights::area`]) : ce qu'on lit ne bouge pas. Même chose quand la largeur
//! change (fenêtre redimensionnée, panneau ouvert).
//!
//! Une image : `area`, `begin`, puis pour chaque message `place` ; dessiné, il se déclare à `drawn`.
//! Après eux, `measure` reçoit de quoi dessiner un message sans le montrer, et `end` le
//! résultat de la zone de défilement.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use egui::containers::scroll_area::ScrollAreaOutput;
use egui::{Id, Rect, ScrollArea, Ui, UiBuilder, pos2, vec2};

/// Temps consacré, à chaque image, à la mesure des messages hors de la vue.
const BUDGET: Duration = Duration::from_millis(4);
/// Hauteur mesurée d'office en bas d'un fil qui s'ouvre, en hauteurs de vue.
const FIRST_VIEWS: f32 = 2.5;

#[derive(Default)]
pub struct Heights {
    known: HashMap<String, Known>,
    clip: Option<Rect>,
    cull: bool,
    /// Messages dont la hauteur est devinée ou périmée : rang, place réservée, distance à la vue
    /// (négative au-dessus).
    guessed: Vec<(usize, f32, f32)>,
    /// Le fil s'ouvre : rien n'est dessiné avant que le bas ne soit mesuré.
    opening: bool,
    /// Hauteur gagnée au-dessus de la vue pendant l'image, à reprendre dans le défilement.
    shift: f32,
    last_offset: f32,
    at_end: bool,
}

struct Known {
    sig: u64,
    height: f32,
}

/// Que faire d'un message.
#[derive(Debug, PartialEq)]
pub enum Place {
    Draw,
    /// Loin de la vue : réserver cette hauteur.
    Reserve(f32),
}

impl Heights {
    /// Zone de défilement du fil, replacée si des hauteurs ont changé au-dessus de la vue pendant
    /// l'image précédente.
    pub fn area(&mut self, ui: &mut Ui, area: ScrollArea) -> ScrollArea {
        let shift = std::mem::take(&mut self.shift);
        if shift == 0.0 {
            return area;
        }
        // egui juge le défilement d'après la hauteur de l'image précédente : plus bas que ce bord,
        // il croirait qu'on tire au-delà et ferait rebondir le fil.
        ui.spacing_mut().scroll.kinetic.rubber_band = false;
        // Collé en bas : un rien de plus, qu'egui ramène au bord, pour y rester collé.
        area.vertical_scroll_offset((self.last_offset + shift).max(0.0) + if self.at_end { 0.02 } else { 0.0 })
    }

    /// Début d'une image, dans la zone qui défile. `cull` : les messages lointains peuvent être
    /// sautés (`widgets::may_cull`). `at_end` : un fil qui s'ouvre montre son bas. `ids` : ses
    /// messages.
    pub fn begin<'a>(&mut self, ui: &Ui, cull: bool, at_end: bool, ids: impl Iterator<Item = &'a str>) {
        self.cull = cull;
        self.clip = Some(ui.clip_rect());
        self.guessed.clear();
        let ids: HashSet<&str> = ids.collect();
        self.known.retain(|id, _| ids.contains(id.as_str()));
        // Aucun message connu : un autre fil s'ouvre.
        self.opening = cull && at_end && self.known.is_empty();
    }

    /// Place du message `index`, dont le haut est à `top`. `sig` : empreinte de ce qui fixe sa
    /// hauteur ; `guess` : hauteur devinée tant qu'elle n'est pas mesurée ; `keep` : toujours
    /// dessiné (réponse en cours, édition).
    pub fn place(&mut self, index: usize, id: &str, sig: u64, top: f32, keep: bool, guess: impl FnOnce() -> f32) -> Place {
        let Some(clip) = self.clip.filter(|_| self.cull && !keep) else { return Place::Draw };
        let known = self.known.get(id);
        let fresh = known.is_some_and(|k| k.sig == sig);
        let height = known.map_or_else(guess, |k| k.height);
        let margin = clip.height().max(200.0);
        let (above, below) = (clip.top() - margin - (top + height), top - (clip.bottom() + margin));
        if !self.opening && above <= 0.0 && below <= 0.0 {
            return Place::Draw;
        }
        if !fresh {
            self.guessed.push((index, height, if above > 0.0 { -above } else { below }));
        }
        Place::Reserve(height)
    }

    /// Le message vient d'être dessiné, son haut à `top`.
    pub fn drawn(&mut self, id: &str, sig: u64, top: f32, height: f32, guess: impl FnOnce() -> f32) {
        let Some(clip) = self.clip.filter(|_| self.cull) else { return };
        let before = match self.known.get_mut(id) {
            Some(k) => {
                k.sig = sig;
                std::mem::replace(&mut k.height, height)
            }
            None => {
                self.known.insert(id.to_owned(), Known { sig, height });
                guess()
            }
        };
        // Entièrement au-dessus de la vue (dans sa marge) : ce qui suit a bougé d'autant.
        if top + before <= clip.top() {
            self.shift += height - before;
        }
    }

    /// Mesure une partie des messages devinés : `draw(ui, index)` dessine un message, invisible, et
    /// rend son identifiant et son empreinte.
    pub fn measure(&mut self, ui: &mut Ui, width: f32, mut draw: impl FnMut(&mut Ui, usize) -> (String, u64)) {
        let Some(clip) = self.clip else { return };
        if self.guessed.is_empty() {
            self.opening = false;
            return;
        }
        let mut guessed = std::mem::take(&mut self.guessed);
        if self.opening {
            guessed.sort_by_key(|&(i, ..)| std::cmp::Reverse(i));
        } else {
            guessed.sort_by(|a, b| a.2.abs().total_cmp(&b.2.abs()));
        }
        let start = Instant::now();
        let mut height = 0.0;
        let mut left = guessed.len();
        for (index, reserved, distance) in guessed {
            let enough = if self.opening { height > clip.height() * FIRST_VIEWS } else { start.elapsed() > BUDGET };
            if enough {
                break;
            }
            // Loin au-dessus de la vue, sans rien réserver ni montrer.
            let at = Rect::from_min_size(pos2(ui.max_rect().left(), clip.top() - 60_000.0), vec2(width, f32::INFINITY));
            let mut hidden = ui.new_child(UiBuilder::new().id_salt(Id::unique(("hauteur", index))).max_rect(at).layout(*ui.layout()).invisible());
            hidden.spacing_mut().item_spacing = ui.spacing().item_spacing;
            let top = hidden.cursor().top();
            let (id, sig) = draw(&mut hidden, index);
            let real = (hidden.min_rect().bottom() - top).max(0.0);
            height += real;
            left -= 1;
            // Un fil qui s'ouvre est collé en bas : tout est au-dessus.
            if self.opening || distance < 0.0 {
                self.shift += real - reserved;
            }
            self.known.insert(id, Known { sig, height: real });
        }
        if self.opening {
            self.opening = false;
            ui.ctx().request_discard("bas du fil mesuré");
        }
        if left > 0 || self.shift != 0.0 {
            ui.ctx().request_repaint();
        }
    }

    /// Fin de l'image : ce que la zone de défilement a rendu.
    pub fn end<R>(&mut self, ui: &Ui, out: &ScrollAreaOutput<R>) {
        self.last_offset = out.state.clamped_offset().y;
        self.at_end = self.last_offset + out.inner_rect.height() >= out.content_size.y - 0.5;
        if self.shift.abs() > 0.5 {
            ui.ctx().request_discard("hauteur changée au-dessus de la vue");
        } else {
            self.shift = 0.0;
        }
    }

    /// Oublie tout (autre fil).
    pub fn clear(&mut self) {
        *self = Self::default();
    }
}

/// Hauteur probable d'un texte : ses lignes, coupées à la largeur.
pub fn guess_text(text: &str, width: f32, line: f32) -> f32 {
    let per_line = (width / 7.4).max(10.0) as usize;
    text.lines().map(|l| (l.len() / per_line + 1) as f32).sum::<f32>().max(1.0) * line
}

/// Empreinte rapide d'un texte affiché à chaque image : sa longueur et quelques passages. Tout
/// relire coûtait, sur une longue discussion, un quart du dessin.
pub fn text_sig(text: &str) -> u64 {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut h = DefaultHasher::new();
    let bytes = text.as_bytes();
    bytes.len().hash(&mut h);
    if bytes.len() <= 256 {
        bytes.hash(&mut h);
    } else {
        for i in 0..8 {
            let at = (bytes.len() - 32) * i / 7;
            bytes[at..at + 32].hash(&mut h);
        }
    }
    h.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Fil de `real.len()` messages, dessinés par des rectangles : rend, image par image, la
    /// position à l'écran du dernier message, et le nombre de messages dessinés.
    fn run(real: &[f32], guess: impl Fn(usize) -> f32, frames: usize, scroll: f32) -> (Vec<f32>, usize, Heights) {
        let ctx = egui::Context::default();
        let mut heights = Heights::default();
        let mut seen = Vec::new();
        let mut most = 0;
        for frame in 0..frames {
            let mut input = egui::RawInput { screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(400.0, 300.0))), ..Default::default() };
            if frame == 2 && scroll != 0.0 {
                input.events.push(egui::Event::PointerMoved(pos2(100.0, 100.0)));
                input.events.push(egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Line, delta: vec2(0.0, scroll), phase: egui::TouchPhase::Move, source: egui::MouseWheelSource::Wheel, modifiers: Default::default() });
            }
            let mut last = f32::NAN;
            let mut count = 0;
            let mut shown = ctx.run_ui(input, |ui| {
                count = 0;
                let area = heights.area(ui, ScrollArea::vertical().stick_to_bottom(true).auto_shrink([false, false]).animated(false));
                let ids: Vec<String> = (0..real.len()).map(|i| i.to_string()).collect();
                let out = area.show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    heights.begin(ui, true, true, ids.iter().map(String::as_str));
                    for (i, &h) in real.iter().enumerate() {
                        let top = ui.cursor().top();
                        match heights.place(i, &ids[i], 1, top, false, || guess(i)) {
                            Place::Reserve(h) => {
                                ui.allocate_space(vec2(100.0, h));
                            }
                            Place::Draw => {
                                count += 1;
                                ui.allocate_space(vec2(100.0, h));
                                heights.drawn(&ids[i], 1, top, h, || guess(i));
                            }
                        }
                        last = top;
                    }
                    heights.measure(ui, 100.0, |ui, i| {
                        ui.allocate_space(vec2(100.0, real[i]));
                        (ids[i].clone(), 1)
                    });
                });
                heights.end(ui, &out);
            });
            shown.textures_delta.clear();
            seen.push(last);
            most = most.max(count);
        }
        (seen, most, heights)
    }

    #[test]
    fn a_long_thread_opens_at_the_bottom_and_stays_still() {
        // Hauteurs très différentes de celles qu'on devine.
        let real: Vec<f32> = (0..200).map(|i| 20.0 + (i * 37 % 260) as f32).collect();
        let (seen, most, heights) = run(&real, |_| 50.0, 30, 0.0);
        let bottom = 300.0 - real[199];
        for (frame, y) in seen.iter().enumerate() {
            assert!((y - bottom).abs() < 1.0, "image {frame} : {y} au lieu de {bottom}");
        }
        assert!(most < 40, "{most} messages dessinés");
        assert_eq!(heights.known.len(), 200, "tous mesurés");
        assert!(real.iter().enumerate().all(|(i, h)| (heights.known[&i.to_string()].height - h).abs() < 0.1));
    }

    #[test]
    fn a_short_thread_is_simply_drawn() {
        let (seen, _, _) = run(&[40.0, 60.0], |_| 50.0, 4, 0.0);
        assert_eq!(seen, vec![40.0; 4]);
    }

    #[test]
    fn reading_higher_up_nothing_moves_while_measuring() {
        let real: Vec<f32> = (0..400).map(|i| 20.0 + (i * 53 % 400) as f32).collect();
        let (seen, _, _) = run(&real, |_| 50.0, 40, 6.0);
        // Exactement ce qu'on verrait si toutes les hauteurs étaient connues d'avance.
        let (known, _, _) = run(&real, |i| real[i], 40, 6.0);
        assert!(known.last().unwrap() - known[0] > 100.0, "on a bien défilé : {known:?}");
        for (frame, (a, b)) in seen.iter().zip(&known).enumerate() {
            assert!((a - b).abs() < 1.0, "image {frame} : {a} au lieu de {b}");
        }
    }

    #[test]
    fn only_messages_far_from_the_view_are_skipped() {
        let mut heights = Heights { clip: Some(Rect::from_min_max(pos2(0.0, 1000.0), pos2(800.0, 1600.0))), cull: true, ..Default::default() };
        for (top, height, far) in [(1200.0, 100.0, false), (500.0, 100.0, false), (100.0, 200.0, true), (2100.0, 50.0, false), (2300.0, 50.0, true)] {
            let place = heights.place(0, "a", 1, top, false, || height);
            assert_eq!(place, if far { Place::Reserve(height) } else { Place::Draw }, "haut à {top}");
        }
        assert_eq!(heights.place(0, "a", 1, 9000.0, true, || 50.0), Place::Draw, "réponse en cours");
        heights.cull = false;
        assert_eq!(heights.place(0, "a", 1, 9000.0, false, || 50.0), Place::Draw, "lecteur d'écran");
    }

    #[test]
    fn a_text_signature_sees_ordinary_changes() {
        let long = "ligne de texte\n".repeat(200);
        assert_eq!(text_sig(&long), text_sig(&long.clone()));
        assert_ne!(text_sig(&long), text_sig(&format!("{long}x")));
        assert_ne!(text_sig("abc"), text_sig("abd"));
        assert_eq!(guess_text("a\nb", 740.0, 20.0), 40.0);
    }
}
