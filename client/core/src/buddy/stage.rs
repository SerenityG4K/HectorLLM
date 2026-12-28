//! Une seule créature à l'écran : chaque place (saisie, fenêtre, accueil…) la demande à chaque
//! image, la plus en vue l'obtient à l'image suivante. Elle passe ainsi d'un endroit à l'autre
//! avec l'utilisateur, sans jamais se dédoubler.

use std::collections::HashMap;
use std::time::Duration;

use egui::epaint::ClippedShape;
use egui::{Context, Id, Plugin, Ui};

use super::{Buddy, End, Mood, Scene};

/// Ce qui passe avant, de la plus discrète à la plus en vue.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    /// Le bord d'une saisie.
    Page,
    /// Un accueil, un écran vide.
    Hero,
    /// Un panneau de côté où l'utilisateur vient d'agir.
    Panel,
    /// Une saisie où Hector attend une réponse.
    Urgent,
    /// Une fenêtre par-dessus le reste ; la dernière ouverte l'emporte.
    Dialog,
    /// L'aperçu des réglages.
    Preview,
    /// Hors concours : toujours montrée (planches des tests).
    Free,
}

/// Greffon : qui a demandé la créature, qui l'a.
#[derive(Default)]
struct Stage {
    /// Demandes de cette image, dans l'ordre du dessin.
    claims: Vec<(Level, Id)>,
    current: Option<Id>,
    cast: HashMap<Id, Buddy>,
    /// Panneau de côté touché en dernier.
    panel: Option<Id>,
    panel_drawn: bool,
    /// Une bonne nouvelle à fêter, et son heure.
    cheer: Option<f64>,
    /// Ce que fait Hector dans la page du dessous.
    page: Page,
    /// Son dessin sur une saisie, à poser par-dessus la page ([`front`]).
    drawing: Vec<ClippedShape>,
}

/// Scène de la saisie principale, gardée pour les fenêtres qui la recouvrent.
#[derive(Clone, Debug, Default)]
pub(super) struct Page {
    pub key: Option<String>,
    pub mood: Mood,
    pub end: End,
}

impl Plugin for Stage {
    fn debug_name(&self) -> &'static str {
        "hector-buddy-stage"
    }

    fn on_end_pass(&mut self, ui: &mut Ui) {
        // Un écran sans la coquille (essai d'un composant seul).
        paint(ui, std::mem::take(&mut self.drawing));
        // À rang égal, la dernière dessinée (`max_by_key` garde la dernière).
        let best = self.claims.iter().filter(|c| c.0 != Level::Free).max_by_key(|c| c.0).map(|c| c.1);
        if best != self.current {
            self.current = best;
            ui.ctx().request_repaint_after(Duration::from_millis(16));
        }
        let claims = std::mem::take(&mut self.claims);
        // Panneau refermé : l'utilisateur est revenu à la page.
        self.panel = self.panel.filter(|p| std::mem::take(&mut self.panel_drawn) && claims.iter().any(|c| c.1 == *p));
        if !claims.iter().any(|c| matches!(c.0, Level::Page | Level::Urgent)) {
            self.page = Page::default();
        }
        for (id, b) in &mut self.cast {
            let free = claims.iter().any(|c| c.1 == *id && c.0 == Level::Free);
            b.here &= free || best == Some(*id);
        }
        // Les saisies gardent la leur (sa place, ce qu'elle a vu) ; ailleurs, elle repart de zéro.
        self.cast.retain(|id, b| b.keeps || claims.iter().any(|c| c.1 == *id));
    }
}

fn with<R>(ctx: &Context, f: impl FnOnce(&mut Stage) -> R) -> R {
    let stage = ctx.plugin_or_default::<Stage>();
    let mut stage = stage.lock();
    f(&mut stage)
}

/// Demande la créature pour la place `id`. La rend si elle y est ; à remettre par [`give_back`].
pub(super) fn claim(ctx: &Context, id: Id, level: Level) -> Option<Buddy> {
    with(ctx, |s| {
        s.claims.push((level, id));
        (level == Level::Free || s.current == Some(id)).then(|| s.cast.remove(&id).unwrap_or_default())
    })
}

pub(super) fn give_back(ctx: &Context, id: Id, b: Buddy) {
    with(ctx, |s| s.cast.insert(id, b));
}

/// Agit sur celle qui se tient à la place `id` (tests).
pub(super) fn cast<R>(ctx: &Context, id: Id, f: impl FnOnce(&mut Buddy) -> R) -> Option<R> {
    with(ctx, |s| s.cast.get_mut(&id).map(f))
}

/// Garde son dessin pour la fin de la page : la liste au-dessus de la saisie se dessine après
/// elle et passerait sur son bonnet. La neige s'y ajoute, par-dessus ses pattes.
pub(super) fn hold(ctx: &Context, shapes: Vec<ClippedShape>) {
    with(ctx, |s| s.drawing.extend(shapes));
}

/// La pose par-dessus la page. À appeler une fois l'écran dessiné, dans la même couche : elle suit
/// ainsi ses transitions, et les fenêtres et les menus passent devant.
pub fn front(ui: &mut Ui) {
    let shapes = with(ui.ctx(), |s| std::mem::take(&mut s.drawing));
    paint(ui, shapes);
}

fn paint(ui: &Ui, shapes: Vec<ClippedShape>) {
    let mut painter = ui.painter().clone();
    for c in shapes {
        painter.set_clip_rect(c.clip_rect);
        painter.add(c.shape);
    }
}

/// Retient ce que fait Hector dans la page.
pub(super) fn set_page(ctx: &Context, scene: &Scene<'_>) {
    with(ctx, |s| {
        if s.page.key.as_deref() != scene.key {
            s.page.key = scene.key.map(str::to_owned);
        }
        (s.page.mood, s.page.end) = (scene.mood, scene.end);
    });
}

pub(super) fn page(ctx: &Context) -> Page {
    with(ctx, |s| s.page.clone())
}

/// Suit le panneau de côté où l'utilisateur agit : `inside` après un appui (dedans ou dehors),
/// `focused` si sa saisie a le focus. Vrai si c'est celui-ci.
pub(super) fn touch_panel(ctx: &Context, id: Id, inside: Option<bool>, focused: bool) -> bool {
    with(ctx, |s| {
        match inside {
            Some(true) => s.panel = Some(id),
            Some(false) if s.panel == Some(id) => s.panel = None,
            None if focused => s.panel = Some(id),
            _ => {}
        }
        s.panel_drawn |= s.panel == Some(id);
        s.panel == Some(id)
    })
}

/// Panneau de côté où l'utilisateur agit, s'il y en a un.
pub(super) fn panel(ctx: &Context) -> Option<Id> {
    with(ctx, |s| s.panel)
}

/// Une bonne nouvelle qui ne vient pas d'un tour (commit réussi, étape franchie) : la créature à
/// l'écran la fête.
pub fn celebrate(ctx: &Context) {
    let now = crate::motion::now(ctx);
    with(ctx, |s| s.cheer = Some(now));
}

/// La bonne nouvelle à fêter, une seule fois, si elle est fraîche.
pub(super) fn take_cheer(ctx: &Context, now: f64) -> bool {
    with(ctx, |s| s.cheer.take()).is_some_and(|at| now - at < 1.5)
}
