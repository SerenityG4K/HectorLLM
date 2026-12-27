//! Hector Buddy : une petite créature qui vit dans l'application. Une touche de clavier vivante
//! (la forme des boutons), avec des oreilles, une queue et des pattes. Elle se tient sur le bord
//! de la saisie, sur les fenêtres, sur son îlot dans les accueils : là où est l'utilisateur, et
//! à un seul endroit à la fois ([`stage`]).
//!
//! Elle ne parle pas et n'appelle aucun modèle : elle montre ce que fait Hector ([`Mood`]) par
//! ses gestes. Elle lève les yeux quand il réfléchit, tapote quand il travaille, sautille quand
//! il attend un accord, fête un tour réussi, baisse les oreilles après une erreur. Au repos,
//! elle suit le pointeur et le curseur du regard, cligne des yeux, fait quelques pas, puis
//! s'endort. Un clic la caresse, un glissement la déplace, un clic droit propose de la masquer.
//! L'été et l'hiver, elle s'habille et joue d'autres gestes ([`season`]).
//!
//! - **Aucune animation continue au repos** : ses gestes sont finis, séparés par des attentes
//!   (`request_repaint_after`), et cessent quand elle dort. Seul un tour en cours l'anime sans
//!   arrêt, au rythme de [`motion::ambient`]. Elle ne demande jamais l'image suivante sans
//!   délai : `Harness::run` des tests s'arrête.
//! - **« Réduire les animations »** : elle garde ses expressions, sans bouger.
//! - Tout est tracé par le code, avec les jetons du thème ; ses formes sont calculées à leur
//!   place (pas de transformation après tessellation).
//! - C'est un décor : elle ne prend pas le focus du clavier. Le réglage (Réglages › Apparence)
//!   se fait, lui, au clavier.
//!
//! | Fichier | Rôle |
//! |---|---|
//! | `buddy.rs` | ce qu'elle doit savoir, où elle se tient, comment elle se conduit |
//! | `buddy/stage.rs` | une seule à l'écran : qui l'obtient |
//! | `buddy/season.rs` | tenue du moment et choix de l'utilisateur |
//! | `buddy/pose.rs` | attitudes et gestes (nombres seulement) |
//! | `buddy/draw.rs` | dessin de la créature, des tenues et des îlots |

mod draw;
mod pose;
mod season;
mod stage;

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use egui::{Context, CursorIcon, Event, Id, Painter, Pos2, Rect, Role, Sense, Ui, Vec2, WidgetInfo, pos2, vec2};

use crate::motion;
use crate::widgets;

use draw::{HALF, ISLAND, Ink};
use pose::{Act, Eyes, Mouth, Pose, ZZZ, gesture, posture};
pub use season::{Season, Wardrobe, season, set_wardrobe, wardrobe};
pub use stage::{Level, celebrate, front};

// ---------------------------------------------------------------------------
// Préférence

/// Préférence locale « Hector Buddy » (vrai par défaut).
pub const PREF_KEY: &str = "buddy";

static SHOWN: AtomicBool = AtomicBool::new(true);

/// Applique la préférence (réglages, démarrage, menu de la créature).
pub fn set_shown(ctx: &Context, shown: bool) {
    SHOWN.store(shown, Ordering::Relaxed);
    ctx.request_repaint();
}

/// La créature est-elle demandée ?
pub fn shown() -> bool {
    SHOWN.load(Ordering::Relaxed)
}

/// Message affiché quand on la masque par son menu.
pub const HIDDEN_NOTE: &str = "Hector Buddy est masqué. Pour le revoir : Réglages › Apparence.";

/// Libellé de la créature (lecteurs d'écran, tests).
pub const LABEL: &str = "Hector Buddy";

fn hidden_key() -> Id {
    Id::unique("hector-buddy-hidden")
}

/// L'utilisateur vient-il de la masquer par son menu ? Vrai une seule fois : à la coquille
/// d'enregistrer [`PREF_KEY`] et de dire où la retrouver ([`HIDDEN_NOTE`]).
pub fn take_hidden(ctx: &Context) -> bool {
    ctx.data_mut(|d| d.remove_temp::<bool>(hidden_key())).unwrap_or(false)
}

// ---------------------------------------------------------------------------
// Ce qu'elle doit savoir

/// Ce que fait Hector.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mood {
    #[default]
    Idle,
    /// Rien à qui parler (aucun modèle, discussion close) : elle dort.
    Off,
    /// Le modèle réfléchit, ou n'a encore rien écrit.
    Thinking,
    /// Le modèle écrit, ou un outil tourne.
    Working,
    /// Hector attend une réponse de l'utilisateur.
    Waiting,
    /// L'utilisateur dicte.
    Listening,
    /// Quelque chose ne marche pas (écran d'échec).
    Sorry,
}

impl Mood {
    /// Un tour est en cours.
    fn busy(self) -> bool {
        matches!(self, Mood::Thinking | Mood::Working | Mood::Waiting)
    }

    /// Elle garde la même attitude tout du long : ses rappels cessent après un moment.
    fn holds(self) -> bool {
        matches!(self, Mood::Waiting | Mood::Sorry)
    }
}

/// Comment le dernier tour s'est terminé.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum End {
    Done,
    Failed,
    /// Interrompu par l'utilisateur, ou inconnu : ni fête ni peine.
    #[default]
    Stopped,
}

/// Ce qui se passe à cette image.
#[derive(Clone, Copy, Debug, Default)]
pub struct Scene<'a> {
    /// Discussion ou session ouverte : en changer ne fête rien.
    pub key: Option<&'a str>,
    pub mood: Mood,
    pub end: End,
}

impl Scene<'_> {
    /// Une humeur seule, sans discussion.
    pub fn of(mood: Mood) -> Self {
        Scene { mood, ..Scene::default() }
    }
}

/// Le modèle réfléchit-il encore ? Vrai si le texte est vide ou si son dernier bloc de
/// raisonnement (`<think>`) n'est pas refermé.
pub fn thinks(text: &str) -> bool {
    match (text.rfind("<think"), text.rfind("</think")) {
        (Some(open), Some(close)) => open > close,
        (Some(_), None) => true,
        _ => text.trim().is_empty(),
    }
}

// ---------------------------------------------------------------------------
// Où elle se tient

/// Hauteur réservée au-dessus d'une saisie. Le bout des oreilles, les bonnets et les sauts
/// débordent sur la marge du dessus.
const BAND: f32 = 23.0;
/// Hauteur qu'il lui faut au-dessus d'un bord (bonnet compris).
const TALL: f32 = 33.0;
/// Place de départ : distance entre son milieu et le bout droit du bord.
const HOME: f32 = 40.0;
/// Distance minimale aux deux bouts du bord (la queue comprise).
const MARGIN: f32 = 24.0;
/// Fenêtre trop basse pour lui laisser une place au-dessus d'une saisie.
const MIN_HEIGHT: f32 = 520.0;

/// Sa place : le bord haut d'une carte, ou un îlot à elle.
#[derive(Clone, Copy, Debug)]
pub struct Seat {
    edge: Rect,
    size: f32,
    /// Distance de départ au bout droit, à sa taille.
    home: f32,
    level: Level,
    /// Un îlot sous ses pieds : elle peut aller d'un bout à l'autre.
    island: bool,
    /// Simple image : ni clic ni glissement (l'endroit sert à autre chose).
    fixed: bool,
}

impl Seat {
    fn edge(edge: Rect, level: Level) -> Self {
        Seat { edge, size: 1.0, home: HOME, level, island: false, fixed: false }
    }

    /// Sur la carte de la saisie principale ; elle y revient toujours.
    pub fn composer(card: Rect) -> Self {
        Self::edge(card, Level::Page)
    }

    /// Sur le bord haut d'une carte d'accueil.
    pub fn card(card: Rect) -> Self {
        Self::edge(card, Level::Hero)
    }

    /// Hors concours : montrée même s'il y en a une autre (planches des tests).
    pub fn free(card: Rect) -> Self {
        Self::edge(card, Level::Free)
    }

    /// Petite image posée sur le bas de `rect`, à la place d'un témoin d'activité.
    pub fn badge(rect: Rect, size: f32) -> Self {
        let edge = Rect::from_min_max(rect.left_bottom(), rect.right_bottom());
        Seat { size, home: rect.width() / size / 2.0, fixed: true, ..Self::edge(edge, Level::Hero) }
    }

    /// Longueur du bord, à sa taille.
    fn width(&self) -> f32 {
        self.edge.width() / self.size
    }

    /// Point du bord à la distance `x` de son bout droit.
    fn at(&self, x: f32) -> Pos2 {
        pos2(self.edge.right() - x * self.size, self.edge.top())
    }

    /// Distances permises.
    fn reach(&self) -> (f32, f32) {
        if self.fixed { (self.home, self.home) } else { (MARGIN, (self.width() - MARGIN).max(MARGIN)) }
    }

    /// Bout gauche de ses promenades : la moitié droite d'une carte, tout son îlot.
    fn far(&self) -> f32 {
        if self.island { self.reach().1 } else { (self.width() * 0.5).max(MARGIN) }
    }

    /// Y a-t-il la place de la dessiner ?
    fn fits(&self, ctx: &Context) -> bool {
        let screen = ctx.content_rect();
        match self.level {
            Level::Page | Level::Urgent => screen.height() >= MIN_HEIGHT,
            Level::Dialog => self.edge.top() - screen.top() >= TALL * self.size,
            _ => true,
        }
    }
}

/// Réserve sa place : à appeler juste avant de dessiner la carte d'une saisie.
pub fn reserve(ui: &mut Ui) {
    if shown() && ui.ctx().content_rect().height() >= MIN_HEIGHT {
        ui.add_space(BAND);
    }
}

/// La montre à cette place si elle y est (à appeler après avoir dessiné la carte).
pub fn show(ui: &mut Ui, id: Id, seat: Seat, scene: &Scene<'_>) {
    let ctx = ui.ctx().clone();
    if !shown() || !seat.fits(&ctx) {
        return;
    }
    let mut level = seat.level;
    if level == Level::Page {
        stage::set_page(&ctx, scene);
        if scene.mood == Mood::Waiting {
            level = Level::Urgent;
        }
    }
    if let Some(mut b) = stage::claim(&ctx, id, level) {
        b.show(ui, &seat, id, scene);
        stage::give_back(&ctx, id, b);
    }
}

/// Sur le bord haut d'une fenêtre ; elle y suit ce que fait Hector en dessous.
pub fn on_window(ui: &mut Ui, id: Id, frame: Rect) {
    let page = stage::page(ui.ctx());
    let mood = if page.mood.busy() { page.mood } else { Mood::Idle };
    show(ui, id, Seat::edge(frame, Level::Dialog), &Scene { key: page.key.as_deref(), mood, end: page.end });
}

/// Sur la saisie d'un panneau de côté, quand l'utilisateur y agit : `area` est le panneau,
/// `card` la saisie, `focused` vrai si elle a le focus.
pub fn on_panel(ui: &mut Ui, id: Id, area: Rect, card: Rect, focused: bool, scene: &Scene<'_>) {
    let inside = ui.input(|i| i.pointer.any_pressed().then(|| i.pointer.interact_pos()).flatten()).map(|p| area.contains(p));
    if stage::touch_panel(ui.ctx(), id, inside, focused) {
        show(ui, id, Seat::edge(card, Level::Panel), scene);
    }
}

/// Lui fait de la place au-dessus de la saisie du panneau `id` tant qu'elle y est. La saisie est
/// en bas du panneau : elle ne bouge pas, c'est la liste du dessus qui s'écarte.
pub fn reserve_panel(ui: &mut Ui, id: Id) {
    let here = shown() && stage::panel(ui.ctx()) == Some(id);
    let t = motion::toward(ui.ctx(), id.with("room"), here, motion::ENTER);
    if t > 0.0 {
        ui.add_space(BAND * t);
    }
}

/// Taille de la créature dans les accueils.
pub const HERO: f32 = 2.2;

/// Son îlot, `size` fois plus grand que sur une saisie, avec elle dessus. Rend faux sans rien
/// dessiner si elle est masquée : à l'appelant de mettre autre chose.
pub fn hero(ui: &mut Ui, id: Id, size: f32, scene: &Scene<'_>) -> bool {
    hero_at(ui, id, size, Level::Hero, scene)
}

/// L'aperçu des réglages.
pub fn preview(ui: &mut Ui, id: Id, size: f32) -> bool {
    hero_at(ui, id, size, Level::Preview, &Scene::default())
}

fn hero_at(ui: &mut Ui, id: Id, size: f32, level: Level, scene: &Scene<'_>) -> bool {
    if !shown() {
        return false;
    }
    // De la pointe du parasol au bas de l'îlot.
    let (above, below) = (43.0, 8.0);
    let (rect, _) = ui.allocate_exact_size(vec2(2.0 * ISLAND + 8.0, above + below) * size, Sense::hover());
    let ground = rect.center_top() + vec2(0.0, above * size);
    draw::island(&Ink::new(ui.painter(), ground, size), season());
    let half = vec2(ISLAND * size, 0.0);
    let edge = Rect::from_min_max(ground - half, ground + half);
    show(ui, id, Seat { size, home: ISLAND, island: true, ..Seat::edge(edge, level) }, scene);
    true
}

/// Portrait immobile, sans tenue, pieds en `at` : l'icône de l'application. `tail` : avec la
/// queue (elle disparaît aux petites tailles).
pub fn portrait(p: &Painter, at: Pos2, size: f32, tail: bool) {
    draw::creature(&Ink::new(p, at, size), &Pose::default(), if tail { 1.0 } else { 0.0 }, Season::Plain);
}

/// Gestes de saison, dans l'ordre de [`plate`] (planches des tests).
pub const PLATES: [(&str, Season); 9] = [
    ("frisson", Season::Winter),
    ("neige", Season::Winter),
    ("glissade", Season::Winter),
    ("chocolat", Season::Winter),
    ("lunettes", Season::Summer),
    ("ballon", Season::Summer),
    ("surf", Season::Summer),
    ("glace", Season::Summer),
    ("fête", Season::Summer),
];

/// Un geste de [`PLATES`] à l'avancement `t` (planches des tests).
pub fn plate(p: &Painter, at: Pos2, size: f32, index: usize, t: f32) {
    let act = [Act::Shiver, Act::Snowfall, Act::Skate { from: 40.0, to: 120.0 }, Act::Cocoa, Act::Shades, Act::Ball, Act::Surf { from: 40.0, to: 120.0 }, Act::Cone, Act::Cheer][index];
    draw::creature(&Ink::new(p, at, size), &gesture(Pose::default(), act, t), 1.0, PLATES[index].1);
}

// ---------------------------------------------------------------------------
// Conduite

/// Sans rien faire pendant ce temps, elle s'endort (secondes).
const REST: f64 = 45.0;
/// Elle regarde le pointeur ou le curseur pendant ce temps après leur dernier mouvement.
const NOTICE: f64 = 2.5;
/// Le pointeur la réveille à cette distance.
const NEAR: f32 = 90.0;
/// Délai entre deux images d'un geste.
const FRAME: Duration = Duration::from_millis(16);
/// Part des gestes de saison parmi les gestes spontanés.
const SEASONAL: f32 = 0.24;
/// Trajet minimal d'une glissade ou d'une vague.
const RIDE: f32 = 60.0;

/// Valeurs qui rejoignent leur cible en douceur.
#[derive(Clone, Copy, Debug, Default)]
struct Eased {
    look: Vec2,
    ears: f32,
    lean: f32,
    squash: f32,
    /// Côté de la queue : -1 à gauche, 1 à droite.
    side: f32,
}

/// Elle, à une place.
struct Buddy {
    /// A-t-elle déjà été montrée ici ?
    born: bool,
    /// Y était-elle à l'image précédente ? Sinon, elle arrive.
    here: bool,
    /// Garde sa place et son état quand elle est ailleurs (saisies principales).
    keeps: bool,
    key: Option<String>,
    mood: Mood,
    /// Début de l'humeur.
    since: f64,
    act: Option<(Act, f64)>,
    /// Prochain geste spontané.
    next: f64,
    /// Dernier signe de l'utilisateur.
    active_at: f64,
    pointer_at: f64,
    typed_at: f64,
    asleep: Option<f64>,
    /// Distance entre son milieu et le bout droit du bord, à sa taille.
    x: f32,
    /// Côté de la queue, à l'opposé de sa marche.
    side: f32,
    held: bool,
    eased: Eased,
    drawn_at: f64,
    seed: u32,
}

impl Default for Buddy {
    fn default() -> Self {
        Buddy {
            born: false,
            here: false,
            keeps: false,
            key: None,
            mood: Mood::Idle,
            since: 0.0,
            act: None,
            next: 0.0,
            active_at: 0.0,
            pointer_at: f64::NEG_INFINITY,
            typed_at: f64::NEG_INFINITY,
            asleep: None,
            x: HOME,
            side: 1.0,
            held: false,
            eased: Eased { side: 1.0, ..Eased::default() },
            drawn_at: 0.0,
            seed: 0x9e37_79b9,
        }
    }
}

impl Buddy {
    /// Hasard reproductible, entre 0 et 1.
    fn chance(&mut self) -> f32 {
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 17;
        self.seed ^= self.seed << 5;
        (self.seed >> 8) as f32 / (1u32 << 24) as f32
    }

    fn play(&mut self, act: Act, now: f64) {
        self.act = Some((act, now));
    }

    /// Arrive à une place : l'humeur du moment, sans fêter ce qui s'est passé sans elle.
    fn arrive(&mut self, seat: &Seat, scene: &Scene<'_>, now: f64) {
        if !self.born {
            self.born = true;
            self.x = seat.home;
        }
        // Pas toujours la même suite de gestes d'une fenêtre à l'autre.
        self.seed = (self.seed ^ (now * 977.0) as u32).max(1);
        self.here = true;
        self.keeps = matches!(seat.level, Level::Page);
        self.key = scene.key.map(str::to_owned);
        self.mood = scene.mood;
        (self.since, self.active_at, self.held) = (now, now, false);
        self.next = now + 2.6;
        self.asleep = (scene.mood == Mood::Off).then_some(now);
        self.act = match (seat.level, scene.mood) {
            (Level::Free, _) => None,
            (_, Mood::Waiting) => Some((Act::Alert, now)),
            _ => Some((Act::Arrive, now)),
        };
    }

    /// Prend l'humeur de la scène ; la fin d'un tour se fête, un échec se voit.
    fn feel(&mut self, scene: &Scene<'_>, now: f64) {
        let same = self.key.as_deref() == scene.key;
        if same && self.mood == scene.mood {
            return;
        }
        let was = self.mood;
        self.mood = scene.mood;
        self.since = now;
        self.next = now + 2.0;
        self.act = None;
        self.asleep = (scene.mood == Mood::Off).then_some(now);
        if !same {
            self.key = scene.key.map(str::to_owned);
        }
        if scene.mood == Mood::Waiting {
            self.play(Act::Alert, now);
        } else if same && was.busy() && scene.mood == Mood::Idle {
            // Elle reste éveillée un moment : l'utilisateur revient peut-être.
            self.active_at = now;
            match scene.end {
                End::Done => self.play(Act::Cheer, now),
                End::Failed => self.play(Act::Droop, now),
                End::Stopped => self.play(Act::Flutter, now),
            }
        }
    }

    /// Geste spontané suivant. `span` : distances de ses promenades.
    fn fidget(&mut self, now: f64, span: (f32, f32), season: Season) {
        let typing = now - self.typed_at < NOTICE;
        let act = match self.mood {
            m if m.holds() && now - self.since >= REST => return,
            Mood::Waiting => Act::Alert,
            Mood::Idle if !typing => {
                let dressed = season != Season::Plain && self.chance() < SEASONAL;
                if dressed { self.seasonal(span, season) } else { self.casual(span) }
            }
            _ => Act::Blink,
        };
        if let Some((from, to)) = act.travel() {
            self.side = if to < from { -1.0 } else { 1.0 };
        }
        self.play(act, now);
        let pause = if self.mood == Mood::Waiting { 5.0 } else { 1.8 + 3.0 * self.chance() };
        self.next = now + (act.duration() + pause) as f64;
    }

    /// Un geste de toute l'année.
    fn casual(&mut self, span: (f32, f32)) -> Act {
        match self.chance() {
            p if p < 0.42 => Act::Blink,
            p if p < 0.52 => Act::Flutter,
            p if p < 0.64 => Act::Glance(if self.chance() < 0.5 { -1.0 } else { 1.0 }),
            p if p < 0.74 => Act::Twitch,
            p if p < 0.84 => Act::Wag,
            p if p < 0.90 => Act::Hop,
            _ if span.0 < span.1 => self.stroll(span),
            _ => Act::Blink,
        }
    }

    /// Un geste d'été ou d'hiver.
    fn seasonal(&mut self, span: (f32, f32), season: Season) -> Act {
        let pick = self.chance();
        let ride = self.ride(span);
        match (season, ride) {
            (Season::Winter, Some((from, to))) if pick < 0.28 => Act::Skate { from, to },
            (Season::Summer, Some((from, to))) if pick < 0.28 => Act::Surf { from, to },
            (Season::Winter, _) if pick < 0.5 => Act::Snowfall,
            (Season::Winter, _) if pick < 0.74 => Act::Shiver,
            (Season::Winter, _) => Act::Cocoa,
            (_, _) if pick < 0.5 => Act::Ball,
            (_, _) if pick < 0.76 => Act::Shades,
            _ => Act::Cone,
        }
    }

    /// Une courte promenade.
    fn stroll(&mut self, (near, far): (f32, f32)) -> Act {
        let step = 24.0 + 60.0 * self.chance();
        let left = self.x + step <= far && (self.x - step < near || self.chance() < 0.5);
        let to = if left { self.x + step } else { self.x - step };
        Act::Stroll { from: self.x, to: to.clamp(near, far) }
    }

    /// Une longue traversée, du côté où il y a de la place.
    fn ride(&mut self, (near, far): (f32, f32)) -> Option<(f32, f32)> {
        let left = far - self.x >= self.x - near;
        let room = if left { far - self.x } else { self.x - near };
        let far_enough = room >= RIDE;
        let run = (RIDE + 80.0 * self.chance()).min(room);
        far_enough.then_some((self.x, if left { self.x + run } else { self.x - run }))
    }

    /// Relève ce que fait l'utilisateur ; renvoie le point qu'elle regarde.
    fn watch(&mut self, ctx: &Context, head: Pos2, now: f64) -> Option<Pos2> {
        let (moved, typed, any, pointer) = ctx.input(|i| {
            let moved = i.pointer.delta() != Vec2::ZERO || i.pointer.any_pressed();
            let typed = i.events.iter().any(|e| matches!(e, Event::Text(_) | Event::Paste(_) | Event::Key { pressed: true, .. }));
            (moved, typed, !i.events.is_empty(), i.pointer.latest_pos())
        });
        if any {
            self.active_at = now;
        }
        if moved {
            self.pointer_at = now;
        }
        if typed {
            self.typed_at = now;
        }
        let near = moved && pointer.is_some_and(|p| p.distance(head) < NEAR);
        if self.asleep.is_some() && self.mood != Mood::Off && (typed || near) {
            self.asleep = None;
            self.play(Act::Flutter, now);
            self.next = now + 2.5;
        }
        // Le curseur de la saisie d'abord : on écrit, elle lit.
        if now - self.typed_at < NOTICE && self.typed_at >= self.pointer_at {
            return ctx.output(|o| o.ime.as_ref().map(|i| i.cursor_rect.center()));
        }
        pointer.filter(|_| now - self.pointer_at < NOTICE)
    }

    /// La dessine à sa place (à appeler après ce qui la porte).
    fn show(&mut self, ui: &mut Ui, seat: &Seat, id: Id, scene: &Scene<'_>) {
        let ctx = ui.ctx().clone();
        let now = motion::now(&ctx);
        if !self.here {
            self.arrive(seat, scene, now);
        }
        self.feel(scene, now);
        if self.mood != Mood::Waiting && stage::take_cheer(&ctx, now) {
            self.play(Act::Cheer, now);
        }
        let still = !motion::enabled();
        let season = season();
        let size = seat.size;
        let (near, far) = seat.reach();
        self.x = self.x.clamp(near, far);

        let head = |x: f32| seat.at(x) - vec2(0.0, 13.0 * size);
        let zone = Rect::from_min_max(seat.at(self.x) + vec2(-HALF - 3.0, -26.0) * size, seat.at(self.x) + vec2((HALF + 3.0) * size, 1.0));
        // Sans focus : la touche Tab passe de la saisie aux boutons, pas par le décor.
        let resp = ui.interact(zone, id, if seat.fixed { Sense::hover() } else { Sense::CLICK | Sense::DRAG });
        resp.widget_info(|| WidgetInfo::labeled(Role::Image, true, LABEL));
        let resp = if seat.fixed { resp } else { resp.on_hover_cursor(CursorIcon::PointingHand) };

        let target = self.watch(&ctx, head(self.x), now);
        if resp.dragged() {
            ctx.set_cursor_icon(CursorIcon::Grabbing);
            self.x = (self.x - resp.drag_delta().x / size).clamp(near, far);
            if resp.drag_delta().x.abs() > 0.5 {
                self.side = -resp.drag_delta().x.signum();
            }
            self.act = None;
            self.asleep = None;
        } else if self.held {
            self.play(Act::Land, now);
            self.next = now + 2.0;
        }
        self.held = resp.dragged();
        if resp.clicked() {
            self.play(Act::Pat, now);
            self.next = now + 3.0;
        }

        // --- Geste en cours, geste suivant, sommeil ---
        if let Some((act, start)) = self.act
            && (still && !matches!(act, Act::Cheer | Act::Droop | Act::Pat) || (now - start) as f32 >= act.duration())
        {
            if let Some((_, to)) = act.travel() {
                self.x = to.clamp(near, far);
            }
            self.act = None;
            if act == Act::Yawn {
                self.asleep = Some(now);
            }
        }
        if self.act.is_none() && self.asleep.is_none() && !self.held {
            if self.mood == Mood::Idle && now - self.active_at >= REST {
                if still {
                    self.asleep = Some(now);
                } else {
                    self.play(Act::Yawn, now);
                }
            } else if !still && now >= self.next {
                self.fidget(now, (near, seat.far().max(near)), season);
            }
        }

        // --- Pose ---
        let asleep = self.asleep.filter(|_| self.act.is_none()).map(|t| (now - t) as f32);
        let mut pose = posture(self.mood, asleep, now, (now - self.since) as f32, still);
        if asleep.is_none()
            && !self.mood.busy()
            && let Some(p) = target
        {
            let d = p - head(self.x);
            pose.look = d / d.length().max(70.0 * size);
        }
        if let Some((act, start)) = self.act {
            let t = ((now - start) as f32 / act.duration()).clamp(0.0, 1.0);
            // Sans animations, un geste devient une expression tenue le même temps.
            pose = gesture(pose, act, if still { 0.5 } else { t });
            if still {
                (pose.lift, pose.shake) = (0.0, 0.0);
            }
            if let Some(x) = act.place(t) {
                self.x = x;
            }
        }
        if self.held {
            pose = Pose { eyes: Eyes::Open(1.2), mouth: Mouth::Round(1.1), lift: 5.0, squash: -0.08, feet: [-2.0, -2.0], ears: -0.5, ..Pose::default() };
        }
        let moving = self.settle(&mut pose, now, still);
        self.drawn_at = now;

        let feet = seat.at(self.x);
        let mut clip = ui.clip_rect();
        if !seat.island && !seat.fixed {
            // Au-dessus de la carte, même quand son panneau s'arrête à elle.
            clip = clip.union(Rect::from_min_max(seat.edge.left_top() - vec2(0.0, 60.0), seat.edge.right_top()));
        }
        if pose.lift < 0.0 {
            // Encore derrière le bord.
            clip.max.y = clip.max.y.min(feet.y);
        }
        // `with_clip_rect` ne sait que rétrécir.
        let mut painter = ui.painter().clone();
        painter.set_clip_rect(clip);
        let ((), painted) = motion::record(ui, 1.0, |_| draw::creature(&Ink::new(&painter, feet, size), &pose, self.eased.side, season));
        if matches!(seat.level, Level::Page | Level::Panel) {
            stage::hold(&ctx, painted.take(&ctx));
        }
        self.wake_up_later(&ctx, now, moving, still);

        if seat.fixed {
            return;
        }
        egui::Popup::context_menu(&resp).width(210.0).frame(widgets::popup_frame()).show(|ui| {
            if widgets::menu_item(ui, Some("eye-off"), "Masquer Hector Buddy", false).clicked() {
                ctx.data_mut(|d| d.insert_temp(hidden_key(), true));
                set_shown(&ctx, false);
                ui.close();
            }
        });
    }

    /// Rapproche regard, oreilles et inclinaison de leur cible ; vrai s'il en reste à faire.
    fn settle(&mut self, pose: &mut Pose, now: f64, still: bool) -> bool {
        let dt = ((now - self.drawn_at) as f32).clamp(0.0, 0.1);
        let k = if still { 1.0 } else { 1.0 - (-dt * 16.0).exp() };
        let mut left = 0.0f32;
        let mut go = |v: &mut f32, to: f32| {
            *v += (to - *v) * k;
            if (to - *v).abs() < 0.01 {
                *v = to;
            }
            left = left.max((to - *v).abs());
        };
        let e = &mut self.eased;
        go(&mut e.look.x, pose.look.x);
        go(&mut e.look.y, pose.look.y);
        go(&mut e.ears, pose.ears);
        go(&mut e.lean, pose.lean);
        go(&mut e.side, self.side);
        // Un saut s'écrase et s'étire franchement : pas d'adoucissement.
        if self.act.is_some() {
            e.squash = pose.squash;
        } else {
            go(&mut e.squash, pose.squash);
        }
        (pose.look, pose.ears, pose.lean, pose.squash) = (e.look, e.ears, e.lean, e.squash);
        left > 0.0
    }

    /// Demande la prochaine image utile, jamais sans délai.
    fn wake_up_later(&self, ctx: &Context, now: f64, moving: bool, still: bool) {
        if still {
            // Fin d'une expression tenue, endormissement.
            let end = self.act.map(|(a, s)| s + a.duration() as f64);
            let rest = (self.mood == Mood::Idle && self.asleep.is_none()).then_some(self.active_at + REST);
            if let Some(at) = end.or(rest).filter(|at| *at > now) {
                ctx.request_repaint_after(Duration::from_secs_f64(at - now + 0.01));
            }
            return;
        }
        let entering = self.mood == Mood::Waiting && now - self.since < motion::ENTER as f64;
        if self.act.is_some() || moving || self.held || entering {
            ctx.request_repaint_after(FRAME);
        } else if let Some(t) = self.asleep {
            if now - t < ZZZ as f64 {
                motion::ambient(ctx);
            }
        } else if matches!(self.mood, Mood::Thinking | Mood::Working | Mood::Listening) {
            motion::ambient(ctx);
        } else {
            let quiet = self.mood.holds() && now - self.since >= REST;
            let moments = [(!quiet).then_some(self.next), Some(self.pointer_at + NOTICE), Some(self.typed_at + NOTICE), (self.mood == Mood::Idle).then_some(self.active_at + REST)];
            if let Some(at) = moments.into_iter().flatten().filter(|at| *at > now).min_by(f64::total_cmp) {
                ctx.request_repaint_after(Duration::from_secs_f64((at - now).max(FRAME.as_secs_f64())));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ACTS: [Act; 22] = [
        Act::Blink,
        Act::Flutter,
        Act::Glance(1.0),
        Act::Stroll { from: 40.0, to: 100.0 },
        Act::Hop,
        Act::Twitch,
        Act::Wag,
        Act::Yawn,
        Act::Alert,
        Act::Cheer,
        Act::Droop,
        Act::Pat,
        Act::Land,
        Act::Arrive,
        Act::Shiver,
        Act::Snowfall,
        Act::Skate { from: 40.0, to: 140.0 },
        Act::Cocoa,
        Act::Shades,
        Act::Ball,
        Act::Surf { from: 140.0, to: 40.0 },
        Act::Cone,
    ];

    fn scene(key: &str, mood: Mood, end: End) -> Scene<'_> {
        Scene { key: Some(key), mood, end }
    }

    fn awake(key: &str, mood: Mood) -> Buddy {
        Buddy { born: true, here: true, key: Some(key.into()), mood, ..Buddy::default() }
    }

    fn act(b: &Buddy) -> Option<Act> {
        b.act.map(|(a, _)| a)
    }

    #[test]
    fn a_finished_turn_is_celebrated_and_a_failed_one_is_not() {
        for (end, want) in [(End::Done, Act::Cheer), (End::Failed, Act::Droop), (End::Stopped, Act::Flutter)] {
            let mut b = awake("a", Mood::Working);
            b.feel(&scene("a", Mood::Idle, end), 10.0);
            assert_eq!(act(&b), Some(want), "{end:?}");
        }
    }

    #[test]
    fn opening_another_conversation_celebrates_nothing() {
        let mut b = awake("a", Mood::Working);
        b.feel(&scene("b", Mood::Idle, End::Done), 10.0);
        assert_eq!(act(&b), None);
        assert_eq!(b.key.as_deref(), Some("b"));
        // Le tour de la discussion ouverte, lui, se fête.
        b.feel(&scene("b", Mood::Thinking, End::Done), 11.0);
        b.feel(&scene("b", Mood::Idle, End::Done), 12.0);
        assert_eq!(act(&b), Some(Act::Cheer));
    }

    #[test]
    fn a_new_turn_wakes_it_and_a_missing_model_puts_it_to_sleep() {
        let mut b = Buddy { asleep: Some(5.0), ..awake("a", Mood::Idle) };
        b.feel(&scene("a", Mood::Thinking, End::Stopped), 9.0);
        assert!(b.asleep.is_none());
        b.feel(&scene("a", Mood::Waiting, End::Stopped), 10.0);
        assert_eq!(act(&b), Some(Act::Alert), "elle signale la demande");
        b.feel(&scene("a", Mood::Off, End::Stopped), 11.0);
        assert!(b.asleep.is_some());
    }

    #[test]
    fn it_never_leaves_its_edge() {
        for width in [60.0f32, 200.0, 420.0, 760.0] {
            let seat = Seat::composer(Rect::from_min_size(Pos2::ZERO, vec2(width, 50.0)));
            let (near, far) = (seat.reach().0, seat.far());
            for season in [Season::Plain, Season::Summer, Season::Winter] {
                let mut b = awake("a", Mood::Idle);
                b.x = b.x.min(far);
                let mut rides = 0;
                for i in 0..600 {
                    b.fidget(i as f64 * 10.0, (near, far), season);
                    let a = act(&b).expect("un geste");
                    rides += matches!(a, Act::Skate { .. } | Act::Surf { .. }) as usize;
                    if let Some((from, to)) = a.travel() {
                        assert_eq!(from, b.x);
                        assert!((near..=far).contains(&to), "{to} sur {width}");
                        for k in 0..=20 {
                            let x = a.place(k as f32 / 20.0).unwrap();
                            assert!(x >= from.min(to) - 0.01 && x <= from.max(to) + 0.01, "{a:?} : {x}");
                        }
                        b.x = to;
                    }
                }
                assert_eq!(rides > 0, season != Season::Plain && far - near >= RIDE, "{season:?} sur {width} : {rides}");
            }
        }
    }

    #[test]
    fn seasonal_gestures_stay_a_minority() {
        for (season, most) in [(Season::Plain, 0.0), (Season::Summer, 0.32), (Season::Winter, 0.32)] {
            let mut b = awake("a", Mood::Idle);
            let mut n = 0;
            for i in 0..2000 {
                b.fidget(i as f64 * 10.0, (24.0, 300.0), season);
                n += matches!(act(&b), Some(Act::Shiver | Act::Snowfall | Act::Skate { .. } | Act::Cocoa | Act::Shades | Act::Ball | Act::Surf { .. } | Act::Cone)) as usize;
            }
            let share = n as f32 / 2000.0;
            assert!(share <= most && (most == 0.0 || share > 0.16), "{season:?} : {share}");
        }
    }

    #[test]
    fn coming_back_celebrates_nothing() {
        let seat = Seat::composer(Rect::from_min_size(Pos2::ZERO, vec2(600.0, 50.0)));
        let mut b = Buddy { here: false, x: 90.0, ..awake("a", Mood::Working) };
        b.arrive(&seat, &scene("a", Mood::Idle, End::Done), 10.0);
        b.feel(&scene("a", Mood::Idle, End::Done), 10.0);
        assert_eq!(act(&b), Some(Act::Arrive));
        assert_eq!(b.x, 90.0, "elle retrouve sa place");
        // Une demande en attente se voit tout de suite.
        b.arrive(&seat, &scene("a", Mood::Waiting, End::Done), 12.0);
        assert_eq!(act(&b), Some(Act::Alert));
    }

    #[test]
    fn gestures_start_and_end_on_the_ground() {
        for a in ACTS {
            for t in [0.0, 1.0] {
                let p = gesture(Pose::default(), a, t);
                // À l'arrivée, elle part de derrière le bord.
                let down = p.lift.abs() < 0.01 || a == Act::Arrive && t == 0.0 && p.lift <= -30.0;
                assert!(down && p.squash.abs() < 0.01 && p.shake.abs() < 0.01 && p.shades.abs() < 0.01, "{a:?} à {t} : {p:?}");
            }
            let mut last = gesture(Pose::default(), a, 0.0).lift;
            for i in 0..=100 {
                let p = gesture(Pose::default(), a, i as f32 / 100.0);
                let low = if a == Act::Arrive { -32.0 } else { 0.0 };
                assert!((low..=8.5).contains(&p.lift) && p.squash.abs() < 0.25, "{a:?} : {p:?}");
                assert!((p.lift - last).abs() < 5.0, "{a:?} : un saut trop brusque à {i} ({last} puis {})", p.lift);
                last = p.lift;
            }
        }
    }

    #[test]
    fn without_animations_a_posture_does_not_depend_on_time() {
        for mood in [Mood::Idle, Mood::Off, Mood::Thinking, Mood::Working, Mood::Waiting, Mood::Listening, Mood::Sorry] {
            for asleep in [None, Some(1.0)] {
                assert_eq!(posture(mood, asleep, 1.23, 0.1, true), posture(mood, asleep.map(|t| t + 2.0), 77.7, 9.0, true), "{mood:?}");
            }
        }
    }

    #[test]
    fn open_reasoning_is_thinking() {
        assert!(thinks(""));
        assert!(thinks("  \n"));
        assert!(thinks("<think>je cherche"));
        assert!(thinks("<think>a</think>b<think>encore"));
        assert!(!thinks("<think>a</think>La réponse"));
        assert!(!thinks("La réponse"));
    }
}
