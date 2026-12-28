//! Hector Buddy : une petite créature qui vit dans l'application. Une touche de clavier vivante
//! (la forme des boutons), avec des oreilles, une queue et des pattes. Elle se tient sur le bord
//! de la saisie, sur les fenêtres, sur son îlot dans les accueils : là où est l'utilisateur, et
//! à un seul endroit à la fois ([`stage`]).
//!
//! Elle ne parle pas et n'appelle aucun modèle : elle montre ce que fait Hector ([`Mood`]) par
//! ses gestes. Elle lève les yeux quand il réfléchit, tapote quand il travaille, sautille quand
//! il attend un accord, fête un tour réussi, baisse les oreilles après une erreur. Au repos,
//! elle suit le pointeur et le curseur du regard, cligne des yeux, fait quelques pas, puis
//! s'endort. L'été et l'hiver, elle s'habille et joue d'autres gestes ([`season`]). De décembre à
//! février, il neige un peu dans l'application, et elle joue dans ce qui se pose sur la saisie
//! ([`snow`]).
//!
//! Avec l'utilisateur : un clic la caresse, deux la font tournoyer, le pointeur qui la frotte la
//! fait ronronner. Un glissement la porte ; lâchée, elle retombe, lancée, elle glisse, trop
//! secouée, la tête lui tourne. Elle guette un fichier qui survole la fenêtre et l'attrape, et
//! lance chaque message en avion de papier. Un clic droit propose de la masquer.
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
//! | `buddy/play.rs` | gestes de jeu : dans la neige, avec l'utilisateur |
//! | `buddy/snow.rs` | chutes de neige, dépôt sur la saisie, boules et bonhomme |
//! | `buddy/draw.rs` | dessin de la créature, des tenues et des îlots |

mod draw;
mod play;
mod pose;
mod season;
pub mod snow;
mod stage;

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use egui::{Context, CursorIcon, Event, Id, Painter, Pos2, Rect, Role, Sense, Ui, Vec2, WidgetInfo, pos2, vec2};

use crate::motion;
use crate::widgets;

use draw::{HALF, ISLAND, Ink};
use pose::{Act, DIVE_IN, DIVE_OUT, FREE, PEEK, PUT_AWAY, Pose, RELEASE, SHRUG, TOSSED, TUNNEL, ZZZ, between, gesture, posture};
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

/// Sa taille sur une saisie, une fenêtre, un panneau. Les autres mesures sont données à sa
/// taille : 1 vaut un dessin de 25 points de large.
const SIZE: f32 = 1.2;
/// Hauteur réservée au-dessus d'une saisie. Le bout des oreilles, les bonnets et les sauts
/// débordent sur la marge du dessus.
const BAND: f32 = 23.0 * SIZE;
/// Hauteur qu'il lui faut au-dessus d'un bord (bonnet compris), à sa taille.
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
        Seat { edge, size: SIZE, home: HOME, level, island: false, fixed: false }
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

/// La montre à cette place si elle y est (à appeler après avoir dessiné la carte). Sur une saisie
/// principale, la neige se pose, avec ou sans elle.
pub fn show(ui: &mut Ui, id: Id, seat: Seat, scene: &Scene<'_>) {
    if seat.level != Level::Page {
        return stand(ui, id, seat, scene);
    }
    let roomy = shown() && seat.fits(ui.ctx());
    snow::ground(ui, id, seat.edge, roomy, seat.size);
    stand(ui, id, seat, scene);
    let shapes = snow::cover(ui, seat.edge, roomy);
    stage::hold(ui.ctx(), shapes);
}

fn stand(ui: &mut Ui, id: Id, seat: Seat, scene: &Scene<'_>) {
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
    // Un peu plus petite sous le haut de l'écran, plutôt qu'absente.
    let room = frame.top() - ui.ctx().content_rect().top();
    let seat = Seat { size: (room / TALL).clamp(1.0, SIZE), ..Seat::edge(frame, Level::Dialog) };
    show(ui, id, seat, &Scene { key: page.key.as_deref(), mood, end: page.end });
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
    draw::creature(&Ink::new(p, at, size), &Pose::default(), if tail { 1.0 } else { 0.0 }, Season::Plain, 0.0);
}

/// Gestes de saison et de jeu, dans l'ordre de [`plate`] (planches des tests).
pub const PLATES: [(&str, Season); 32] = [
    ("frisson", Season::Winter),
    ("neige", Season::Winter),
    ("glissade", Season::Winter),
    ("chocolat", Season::Winter),
    ("lunettes", Season::Summer),
    ("ballon", Season::Summer),
    ("surf", Season::Summer),
    ("glace", Season::Summer),
    ("fête", Season::Summer),
    ("s'ébroue", Season::Winter),
    ("coup de patte", Season::Winter),
    ("lance une boule", Season::Winter),
    ("touchée", Season::Winter),
    ("ensevelie", Season::Winter),
    ("plongeon", Season::Winter),
    ("tunnel", Season::Winter),
    ("bonhomme", Season::Winter),
    ("luge", Season::Winter),
    ("pelle", Season::Winter),
    ("flocon", Season::Winter),
    ("bonjour", Season::Plain),
    ("pirouette", Season::Plain),
    ("ronron", Season::Plain),
    ("étourdie", Season::Plain),
    ("lancée", Season::Plain),
    ("lâchée", Season::Plain),
    ("attrape", Season::Plain),
    ("envoi", Season::Plain),
    ("surprise", Season::Plain),
    ("lit", Season::Plain),
    ("gagne", Season::Plain),
    ("perd", Season::Plain),
];

/// Le geste `index` de [`PLATES`], joué depuis `from`.
fn rehearsal(index: usize, from: f32) -> Act {
    let to = from + 80.0;
    [
        Act::Shiver,
        Act::Snowfall,
        Act::Skate { from, to },
        Act::Cocoa,
        Act::Shades,
        Act::Ball,
        Act::Surf { from, to },
        Act::Cone,
        Act::Cheer,
        Act::Shake,
        Act::Kick(-1.0),
        Act::Throw(-1.0),
        Act::Struck(1.0),
        Act::Buried,
        Act::Dive,
        Act::Tunnel { from, to },
        Act::Build { from: 0.0, side: -1.0 },
        Act::Sled { from, to },
        Act::Shovel(-1.0),
        Act::Taste,
        Act::Hello(-1.0),
        Act::Flip,
        Act::Purr,
        Act::Dizzy,
        Act::Slide { from, to },
        Act::Drop(24.0),
        Act::Catch,
        Act::Send(-1.0),
        Act::Gasp,
        Act::Read,
        Act::Game(true),
        Act::Game(false),
    ][index]
}

/// Lui fait jouer un geste de [`PLATES`] à la place `id` ; rend sa durée (tests).
pub fn rehearse(ctx: &Context, id: Id, index: usize) -> Option<f32> {
    let now = motion::now(ctx);
    stage::cast(ctx, id, |b| {
        let act = rehearsal(index, b.x);
        b.start(act, now);
        act.duration()
    })
}

/// Un geste de [`PLATES`] à l'avancement `t` (planches des tests).
pub fn plate(p: &Painter, at: Pos2, size: f32, index: usize, t: f32) {
    let act = rehearsal(index, HOME);
    let pose = gesture(Pose::default(), act, t);
    let mut p = p.clone();
    if pose.lift < 0.0 {
        // Dans la neige, ou derrière le bord.
        p.shrink_clip_rect(Rect::everything_above(at.y));
    }
    let ink = Ink::new(&p, at, size);
    if let Act::Build { from, side } = act {
        draw::snowman(&ink, pos2(side * MATE, 1.0), 1.0, built(from, t));
    }
    draw::creature(&ink, &pose, 1.0, PLATES[index].1, 0.0);
    if act == Act::Buried {
        draw::heap(&ink, play::heap(t), play::HEAP);
    }
}

/// Le bonhomme se dresse à cette distance d'elle.
const MATE: f32 = 25.0;

/// Avancement du bonhomme repris à `from`, au moment `t` du geste.
fn built(from: f32, t: f32) -> f32 {
    motion::lerp(from, 1.0, between(t, 0.03, 0.9))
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
/// Part des jeux dans la neige parmi les gestes spontanés, quand il y en a sur la saisie.
const FROLIC: f32 = 0.42;
/// Il lui faut cette épaisseur pour y plonger, la rouler, la pelleter.
const PLENTY: f32 = 1.9;
/// Elle se laisse soulever jusque-là.
const HIGH: f32 = 34.0;
/// Lâchée plus vite que cela (points par seconde), elle glisse.
const FAST: f32 = 520.0;
/// Demi-tours en l'air qui l'étourdissent, clics de suite aussi.
const SWINGS: f32 = 5.0;
const CLICKS: u32 = 5;
/// Chemin du pointeur sur elle avant qu'elle ronronne.
const STROKE: f32 = 130.0;
/// Sieste après laquelle elle redit bonjour (secondes).
const NAP: f64 = 240.0;
/// Boules reçues de suite (secondes entre deux) avant qu'elle réplique.
const PATIENCE: u32 = 2;
const GRUDGE: f64 = 9.0;
/// Un texte collé plus long que cela l'étonne (caractères).
const LONG: usize = 1200;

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

/// Ce que la souris lui fait.
#[derive(Clone, Copy, Debug, Default)]
struct Touch {
    /// Hauteur où elle est tenue.
    up: f32,
    /// Vitesse horizontale (points par seconde), sens et nombre des derniers demi-tours.
    speed: f32,
    turn: f32,
    swings: f32,
    /// Clics de suite, heure du dernier.
    clicks: u32,
    clicked_at: f64,
    /// Chemin du pointeur sur elle, heure du dernier mouvement.
    stroke: f32,
    stroked_at: f64,
}

impl Touch {
    /// Ce qu'elle fait une fois lâchée en `x`, entre `near` et `far`.
    fn release(&self, x: f32, near: f32, far: f32) -> Act {
        let to = (x - self.speed * 0.3).clamp(near, far);
        if self.swings >= SWINGS {
            Act::Dizzy
        } else if self.speed.abs() > FAST && self.up < 14.0 && (to - x).abs() > 24.0 {
            Act::Slide { from: x, to }
        } else if self.up > 6.0 {
            Act::Drop(self.up)
        } else {
            Act::Land
        }
    }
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
    /// Avancement du geste à l'image précédente ([`Buddy::cue`]).
    beat: f32,
    /// Plus haut point du saut en cours.
    peak: f32,
    /// Boules reçues de suite, heure de la dernière ; elle vise alors le pointeur.
    hits: u32,
    hit_at: f64,
    revenge: bool,
    /// Un tas de neige la recouvre.
    buried: bool,
    /// Elle n'a pas encore dit bonjour.
    greets: bool,
    /// Prochain geste spontané.
    next: f64,
    /// Dernier signe de l'utilisateur.
    active_at: f64,
    pointer_at: f64,
    typed_at: f64,
    asleep: Option<f64>,
    /// Livre ou console : lequel la prochaine fois, et déjà sorti depuis le dernier signe de
    /// l'utilisateur.
    reads: bool,
    unwound: bool,
    /// Distance entre son milieu et le bout droit du bord, à sa taille.
    x: f32,
    /// Côté de la queue, à l'opposé de sa marche.
    side: f32,
    held: bool,
    touch: Touch,
    /// Un fichier survole la fenêtre : elle le guette.
    eager: bool,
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
            beat: -1.0,
            peak: 0.0,
            hits: 0,
            hit_at: 0.0,
            revenge: false,
            buried: false,
            greets: true,
            next: 0.0,
            active_at: 0.0,
            pointer_at: f64::NEG_INFINITY,
            typed_at: f64::NEG_INFINITY,
            asleep: None,
            reads: true,
            unwound: false,
            x: HOME,
            side: 1.0,
            held: false,
            touch: Touch::default(),
            eager: false,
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
        self.beat = -1.0;
        // La queue à l'opposé de ce qu'elle fait.
        if let Some(dir) = act.facing() {
            self.side = -dir;
        }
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
        // Le premier message crée la discussion.
        let first = self.key.is_none();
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
        } else if (same || first) && was == Mood::Idle && scene.mood.busy() {
            // L'utilisateur vient d'écrire : elle porte le message.
            self.play(Act::Send(-self.side.signum()), now);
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

    /// Geste spontané suivant. `span` : distances de ses promenades ; `snow` : la neige autour
    /// d'elle, sur une saisie.
    fn fidget(&mut self, now: f64, span: (f32, f32), season: Season, snow: Option<snow::Field>) {
        let typing = now - self.typed_at < NOTICE;
        let act = match self.mood {
            m if m.holds() && now - self.since >= REST => return,
            Mood::Waiting => Act::Alert,
            Mood::Idle if !typing && self.greets => {
                self.greets = false;
                Act::Hello(-self.side.signum())
            }
            Mood::Idle if !typing => {
                if let Some(field) = snow.filter(|s| s.falling || s.around > 0.8 || s.man.is_some_and(|m| m.1 < 1.0))
                    && (field.man.is_some_and(|m| m.1 < 1.0) || self.chance() < FROLIC)
                {
                    let act = self.frolic(span, &field);
                    return self.start(act, now);
                }
                let dressed = season != Season::Plain && self.chance() < SEASONAL;
                if dressed { self.seasonal(span, season) } else { self.casual(span) }
            }
            _ => Act::Blink,
        };
        self.start(act, now);
    }

    /// Joue un geste spontané, et prévoit le suivant.
    fn start(&mut self, act: Act, now: f64) {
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
            p if p < 0.92 => self.pastime(),
            _ if span.0 < span.1 => self.stroll(span),
            _ => Act::Blink,
        }
    }

    /// Un livre ou une partie de console, à tour de rôle.
    fn pastime(&mut self) -> Act {
        self.reads = !self.reads;
        if self.reads { Act::Game(self.chance() < 0.65) } else { Act::Read }
    }

    /// Un jeu dans la neige de la saisie.
    fn frolic(&mut self, span: (f32, f32), field: &snow::Field) -> Act {
        let dir = if self.chance() < 0.5 { -1.0 } else { 1.0 };
        // Un bonhomme commencé, par elle ou par l'utilisateur : elle va le finir.
        if let Some(act) = self.finish(field) {
            return act;
        }
        if field.cap > 0.45 && self.chance() < 0.6 {
            return Act::Shake;
        }
        if field.falling && self.chance() < 0.3 {
            return Act::Taste;
        }
        if field.around < PLENTY {
            return if self.chance() < 0.5 { Act::Kick(dir) } else { Act::Throw(dir) };
        }
        let ride = self.ride(span);
        let pick = self.chance();
        match (ride, self.mate(field, dir)) {
            (_, Some(side)) if pick < 0.2 => Act::Build { from: 0.0, side },
            (Some((from, to)), _) if pick < 0.36 => Act::Tunnel { from, to },
            (Some((from, to)), _) if pick < 0.5 => Act::Sled { from, to },
            _ if pick < 0.64 => Act::Dive,
            _ if pick < 0.78 => Act::Throw(dir),
            _ if pick < 0.9 => Act::Kick(dir),
            _ => Act::Shovel(dir),
        }
    }

    /// Côté où faire un bonhomme de neige, s'il n'y en a pas : pas trop près du bout.
    fn mate(&self, field: &snow::Field, dir: f32) -> Option<f32> {
        field.man.is_none().then_some(if self.x - dir * MATE < 14.0 { -dir } else { dir })
    }

    /// Le bonhomme commencé : elle s'en approche, puis le finit.
    fn finish(&self, field: &snow::Field) -> Option<Act> {
        let (x, built) = field.man.filter(|m| m.1 < 1.0)?;
        let away = self.x - x;
        if (away.abs() - MATE).abs() < 2.0 {
            return Some(Act::Build { from: built, side: away.signum() });
        }
        // De son côté si elle y tient, sinon de l'autre.
        let reach = MARGIN..=(field.width - MARGIN).max(MARGIN);
        let near = if away < 0.0 { -MATE } else { MATE };
        let to = [x + near, x - near].into_iter().find(|to| reach.contains(to))?;
        let from = self.x;
        Some(if (to - from).abs() > 110.0 { Act::Sled { from, to } } else { Act::Stroll { from, to } })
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
        let (moved, typed, any, pointer, long) = ctx.input(|i| {
            let moved = i.pointer.delta() != Vec2::ZERO || i.pointer.any_pressed();
            let typed = i.events.iter().any(|e| matches!(e, Event::Text(_) | Event::Paste(_) | Event::Key { pressed: true, .. }));
            let long = i.events.iter().any(|e| matches!(e, Event::Paste(t) if t.len() > LONG));
            (moved, typed, !i.events.is_empty(), i.pointer.latest_pos(), long)
        });
        if any {
            (self.active_at, self.unwound) = (now, false);
        }
        if moved {
            self.pointer_at = now;
        }
        if typed {
            self.typed_at = now;
            // Elle range son livre : l'utilisateur écrit.
            if let Some((act, start)) = self.act.as_mut().filter(|a| a.0.quiet()) {
                *start = start.min(now - (act.duration() * PUT_AWAY) as f64);
            }
        }
        let near = moved && pointer.is_some_and(|p| p.distance(head) < NEAR);
        if self.asleep.is_some() && self.mood != Mood::Off && (typed || near) {
            // Après une longue sieste, elle redit bonjour.
            let slept = self.asleep.take().map_or(0.0, |t| now - t);
            self.play(if slept > NAP { Act::Hello(-self.side.signum()) } else { Act::Flutter }, now);
            self.next = now + 2.5;
        }
        if long && self.mood == Mood::Idle {
            self.play(Act::Gasp, now);
            self.next = now + 3.0;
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
        self.touched(&ctx, &resp, size, (near, far), now, still);
        // La neige de la saisie, sous ses pattes.
        let under = matches!(self.act, Some((Act::Dive | Act::Tunnel { .. } | Act::Arrive | Act::Buried, _)));
        let top = (!under).then_some(seat.edge.top() - (30.0 + if self.held { self.touch.up } else { self.peak }) * size);
        let field = (seat.level == Level::Page).then(|| snow::field(&ctx, self.x, top));
        if let Some(field) = &field {
            self.surprised(&ctx, now);
            // Un bonhomme à finir ne l'attend pas longtemps.
            if field.man.is_some_and(|m| m.1 < 1.0) && now - self.typed_at > NOTICE {
                self.next = self.next.min(now + 1.0);
            }
        }

        // --- Geste en cours, geste suivant, sommeil ---
        if let Some((act, start)) = self.act
            && (still && !matches!(act, Act::Cheer | Act::Droop | Act::Pat | Act::Purr) || (now - start) as f32 >= act.duration())
        {
            if let Some((_, to)) = act.travel() {
                self.x = to.clamp(near, far);
            }
            if field.is_some() && !still {
                self.cue(&ctx, seat, act, 1.0, target);
            }
            self.act = None;
            if act == Act::Yawn {
                self.asleep = Some(now);
            }
            // Une boule de trop : elle réplique, vers le pointeur.
            if matches!(act, Act::Struck(_) | Act::Buried)
                && self.hits >= PATIENCE
                && let Some(p) = ctx.pointer_latest_pos()
            {
                (self.hits, self.revenge) = (0, true);
                self.start(Act::Throw((p.x - seat.at(self.x).x).signum()), now);
            }
        }
        if self.act.is_none() && self.asleep.is_none() && !self.held {
            if self.mood == Mood::Idle && now - self.active_at >= REST {
                if still {
                    self.asleep = Some(now);
                } else if !self.unwound && ctx.input(|i| i.focused) {
                    // Un moment de détente, puis le sommeil.
                    self.unwound = true;
                    let act = self.pastime();
                    self.play(act, now);
                } else {
                    self.play(Act::Yawn, now);
                }
            } else if !still && now >= self.next {
                self.fidget(now, (near, seat.far().max(near)), season, field);
            }
        }

        // Quoi qui l'en ait sortie, le tas s'éparpille.
        if self.buried && !matches!(self.act, Some((Act::Buried, _))) {
            self.buried = false;
            snow::scatter(&ctx, self.x);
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
            if field.is_some() && !still {
                self.cue(&ctx, seat, act, t, target);
            }
        } else if self.eager {
            play::ready_to_catch(&mut pose, now, still);
        }
        if self.held {
            pose = play::dangling(self.touch.up.max(5.0), (self.touch.speed / 700.0).clamp(-1.0, 1.0), if still { 0.0 } else { now });
        }
        if field.is_some() && !still {
            self.land(&ctx, &pose);
        }
        let moving = self.settle(&mut pose, now, still);
        self.drawn_at = now;

        let feet = seat.at(self.x);
        let mut clip = ui.clip_rect();
        if !seat.island && !seat.fixed {
            // Au-dessus de la carte, même quand son panneau s'arrête à elle.
            clip = clip.union(Rect::from_min_max(seat.edge.left_top() - vec2(0.0, (60.0 + self.touch.up) * size), seat.edge.right_top()));
        }
        if pose.lift < 0.0 || field.is_some_and(|f| f.around > 0.8) {
            // Encore derrière le bord, ou les pattes dans la neige.
            clip.max.y = clip.max.y.min(feet.y);
        }
        // `with_clip_rect` ne sait que rétrécir.
        let mut painter = ui.painter().clone();
        painter.set_clip_rect(clip);
        let ((), painted) = motion::record(ui, 1.0, |_| draw::creature(&Ink::new(&painter, feet, size), &pose, self.eased.side, season, field.map_or(0.0, |f| f.cap)));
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

    /// Clics, caresses, transport, fichiers au-dessus de la fenêtre.
    fn touched(&mut self, ctx: &Context, resp: &egui::Response, size: f32, (near, far): (f32, f32), now: f64, still: bool) {
        if resp.dragged() {
            ctx.set_cursor_icon(CursorIcon::Grabbing);
            let (grip, at, speed, dt) = ctx.input(|i| (i.pointer.press_origin(), i.pointer.interact_pos(), i.pointer.velocity().x, i.stable_dt.min(0.1)));
            let dx = resp.drag_delta().x;
            self.x = (self.x - dx / size).clamp(near, far);
            if dx.abs() > 0.5 {
                self.side = -dx.signum();
            }
            let t = &mut self.touch;
            t.up = grip.zip(at).map_or(0.0, |(g, p)| ((g.y - p.y) / size).clamp(0.0, HIGH));
            t.speed = speed / size;
            t.swings = (t.swings - 1.6 * dt).max(0.0);
            if speed.abs() > 250.0 && speed.signum() != t.turn {
                t.turn = speed.signum();
                t.swings += 1.0;
            }
            (self.act, self.asleep) = (None, None);
            if !still && t.up < 4.0 && dx.abs() > 0.5 {
                snow::plow(ctx, self.x, -dx.signum(), 9.0);
            }
        } else if self.held {
            let act = if still { Act::Land } else { self.touch.release(self.x, near, far) };
            self.play(act, now);
            self.next = now + act.duration() as f64 + 1.6;
            self.touch = Touch::default();
        }
        self.held = resp.dragged();

        if resp.clicked() {
            let t = &mut self.touch;
            t.clicks = if now - t.clicked_at < 0.7 { t.clicks + 1 } else { 1 };
            t.clicked_at = now;
            match t.clicks {
                // Un coup de main pour sortir du tas.
                _ if self.buried => self.play(Act::Shake, now),
                n if still || n == 1 => self.play(Act::Pat, now),
                2 => self.play(Act::Flip, now),
                CLICKS => self.play(Act::Dizzy, now),
                _ => {}
            }
            self.asleep = None;
            self.next = now + 3.0;
        }
        // Le pointeur va et vient sur elle : une caresse.
        let moved = ctx.input(|i| if i.pointer.any_down() { 0.0 } else { i.pointer.delta().length() });
        if resp.hovered() && moved > 0.0 {
            let t = &mut self.touch;
            t.stroke = if now - t.stroked_at < 0.6 { t.stroke + moved / size } else { 0.0 };
            t.stroked_at = now;
            if t.stroke > STROKE && matches!(self.act, None | Some((Act::Flutter | Act::Blink | Act::Glance(_) | Act::Twitch, _))) {
                t.stroke = 0.0;
                self.asleep = None;
                self.play(Act::Purr, now);
                self.next = now + 4.0;
            }
        }

        let (over, dropped) = ctx.input(|i| (!i.raw.hovered_files.is_empty(), !i.raw.dropped_files.is_empty()));
        self.eager = over && self.mood != Mood::Waiting;
        if self.eager {
            (self.act, self.asleep, self.active_at) = (None, None, now);
        }
        if dropped && self.mood != Mood::Waiting {
            self.play(Act::Catch, now);
            self.next = now + 4.0;
        }
    }

    /// Une boule la touche, un bonhomme tombe.
    fn surprised(&mut self, ctx: &Context, now: f64) {
        let felled = snow::take_felled(ctx);
        let act = match snow::take_hit(ctx) {
            // Il ne se passe plus rien pour elle là-dessous.
            _ if self.buried => return,
            // Après cela, elle réplique à coup sûr.
            Some(snow::Hit { big: true, .. }) => {
                (self.hits, self.hit_at) = (PATIENCE, now);
                Act::Buried
            }
            Some(snow::Hit { dir, hard: true, .. }) => {
                self.hits = if now - self.hit_at < GRUDGE { self.hits + 1 } else { 1 };
                self.hit_at = now;
                Act::Struck(dir)
            }
            // Posée doucement sur sa tête : elle s'ébroue.
            Some(_) => Act::Shake,
            None if felled => Act::Gasp,
            None => return,
        };
        if !self.held {
            (self.asleep, self.active_at) = (None, now);
            self.play(act, now);
            self.next = now + act.duration() as f64 + 1.5;
        }
    }

    /// Ce qu'un geste déclenche dans la neige, quand il avance jusqu'à `t`.
    fn cue(&mut self, ctx: &Context, seat: &Seat, act: Act, t: f32, target: Option<Pos2>) {
        let was = std::mem::replace(&mut self.beat, t);
        let hits = |k: f32| was < k && k <= t;
        let x = self.x;
        match act {
            Act::Shake if hits(0.12) => snow::shed(ctx, seat.at(x) - vec2(0.0, 27.0) * seat.size),
            Act::Kick(dir) if hits(0.42) => snow::puff(ctx, x, 1.15, dir),
            Act::Throw(dir) if hits(RELEASE) => {
                let from = seat.at(x) + vec2(dir * 16.0, -20.0) * seat.size;
                // Vers le pointeur s'il est du bon côté, pas trop loin.
                let revenge = std::mem::take(&mut self.revenge);
                let aim = if revenge { ctx.pointer_latest_pos() } else { target.filter(|p| (p.x - from.x) * dir > 20.0 && p.distance(from) < 320.0) };
                snow::toss(ctx, from, aim, x - dir * (80.0 + 90.0 * self.chance()));
            }
            Act::Buried => {
                if t < FREE {
                    self.buried = true;
                } else if std::mem::take(&mut self.buried) {
                    snow::scatter(ctx, x);
                }
                if hits(PEEK) {
                    snow::shed(ctx, seat.at(x) - vec2(0.0, 27.0) * seat.size);
                    snow::powder(ctx);
                }
                if hits(SHRUG + 0.03) {
                    snow::shed(ctx, seat.at(x) - vec2(0.0, 40.0) * seat.size);
                }
                snow::bulge(ctx, x, play::heap(t), play::HEAP);
            }
            Act::Dive => {
                if hits(DIVE_IN) || hits(DIVE_OUT) {
                    snow::puff(ctx, x, 1.25, 0.0);
                }
                if hits(DIVE_OUT) {
                    snow::powder(ctx);
                }
            }
            Act::Tunnel { .. } => {
                if hits(TUNNEL.0) || hits(TUNNEL.1 + 0.03) {
                    snow::puff(ctx, x, 1.2, 0.0);
                }
                if t > TUNNEL.0 && t < TUNNEL.1 + 0.03 {
                    snow::bulge(ctx, x, 6.0, 9.0);
                }
                if hits(TUNNEL.1) {
                    snow::powder(ctx);
                }
            }
            Act::Build { from, side } => snow::build(ctx, x - side * MATE, built(from, t)),
            Act::Sled { from, to } => snow::plow(ctx, x, (to - from).signum(), 15.0),
            Act::Skate { from, to } | Act::Slide { from, to } => snow::plow(ctx, x, (to - from).signum(), 9.0),
            Act::Shovel(side) => {
                if (0..3).any(|i| hits((i as f32 + 0.6) / 3.0)) {
                    snow::dig(ctx, x, -side);
                }
            }
            Act::Send(_) if hits(TOSSED) => snow::jolt(ctx),
            _ => {}
        }
    }

    /// Ses pattes dans la neige : elle la tasse, et en soulève en retombant.
    fn land(&mut self, ctx: &Context, pose: &Pose) {
        if pose.lift > 0.4 {
            self.peak = self.peak.max(pose.lift);
        } else if pose.lift > -0.5 {
            let peak = std::mem::take(&mut self.peak);
            if peak > 2.5 {
                snow::puff(ctx, self.x, 0.35 + peak / 32.0, 0.0);
            }
            snow::tread(ctx, self.x);
        }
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
        if self.act.is_some_and(|a| a.0.quiet()) && !self.held {
            motion::ambient(ctx);
        } else if self.act.is_some() || moving || self.held || self.eager || entering {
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

    /// Gestes qui se passent en partie dans la neige, ou qui commencent en l'air.
    const DEEP: [Act; 3] = [Act::Dive, Act::Tunnel { from: 40.0, to: 140.0 }, Act::Drop(24.0)];

    const GAMES: [Act; 23] = [
        Act::Read,
        Act::Game(true),
        Act::Game(false),
        Act::Shake,
        Act::Kick(1.0),
        Act::Throw(-1.0),
        Act::Struck(1.0),
        Act::Buried,
        Act::Build { from: 0.0, side: 1.0 },
        Act::Build { from: 0.6, side: -1.0 },
        Act::Sled { from: 140.0, to: 40.0 },
        Act::Shovel(1.0),
        Act::Taste,
        Act::Hello(-1.0),
        Act::Flip,
        Act::Purr,
        Act::Dizzy,
        Act::Slide { from: 40.0, to: 200.0 },
        Act::Catch,
        Act::Send(-1.0),
        Act::Gasp,
        Act::Sled { from: 40.0, to: 100.0 },
        Act::Shovel(-1.0),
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
                    b.fidget(i as f64 * 10.0, (near, far), season, None);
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
                b.fidget(i as f64 * 10.0, (24.0, 300.0), season, None);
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
    fn games_start_and_end_on_the_ground() {
        for a in GAMES.into_iter().chain(DEEP) {
            for t in [0.0, 1.0] {
                let p = gesture(Pose::default(), a, t);
                let down = p.lift.abs() < 0.01 || a == Act::Drop(24.0) && t == 0.0 && p.lift == 24.0;
                // Une boule la surprend : elle se secoue dès le choc.
                let calm = p.squash.abs() < 0.01 && p.shake.abs() < 0.01 && p.lean.abs() < 0.01;
                let upright = p.spin.rem_euclid(std::f32::consts::TAU) < 0.01;
                assert!(down && calm && upright && p.hands.iter().all(|h| h.abs() < 0.01), "{a:?} à {t} : {p:?}");
            }
            let mut last = gesture(Pose::default(), a, 0.0);
            // Une image toutes les 16 ms : rien ne saute d'une image à l'autre.
            let frames = (a.duration() / 0.016) as usize;
            for i in 0..=frames {
                let p = gesture(Pose::default(), a, i as f32 / frames as f32);
                assert!((play::UNDER..=24.0).contains(&p.lift) && p.squash.abs() < 0.25, "{a:?} : {p:?}");
                let hidden = p.lift <= play::UNDER + 6.0 && last.lift <= play::UNDER + 6.0;
                assert!((p.lift - last.lift).abs() < 6.0, "{a:?} : saut brusque à {i}/{frames} ({} puis {})", last.lift, p.lift);
                // Un tour complet la remet droite.
                let turn = (p.spin - last.spin + 1.0).rem_euclid(std::f32::consts::TAU) - 1.0;
                assert!(hidden || turn.abs() < 0.45, "{a:?} : tour brusque à {i}/{frames} ({} puis {})", last.spin, p.spin);
                let hand = |k: usize| (p.hands[k] - last.hands[k]).abs() < 0.25;
                assert!(hand(0) && hand(1), "{a:?} : patte brusque à {i}/{frames}");
                last = p;
            }
        }
    }

    #[test]
    fn it_plays_in_the_snow_only_when_there_is_some() {
        let seat = Seat::composer(Rect::from_min_size(Pos2::ZERO, vec2(760.0, 50.0)));
        let (near, far) = (seat.reach().0, seat.far());
        let deep = snow::Field { around: 4.0, falling: false, cap: 0.2, man: None, width: 760.0 };
        let thin = snow::Field { around: 1.2, ..deep };
        let bare = snow::Field::default();
        let games = |field: snow::Field| {
            let mut b = Buddy { greets: false, ..awake("a", Mood::Idle) };
            let mut seen = Vec::new();
            for i in 0..1500 {
                b.fidget(i as f64 * 10.0, (near, far), Season::Winter, Some(field));
                let a = act(&b).expect("un geste");
                if let Some((from, to)) = a.travel() {
                    assert!((near..=far).contains(&to) && from == b.x);
                    b.x = to;
                }
                if let Act::Build { side, .. } = a {
                    assert!(b.x - side * MATE >= 14.0, "le bonhomme tient sur la carte");
                }
                seen.push(std::mem::discriminant(&a));
            }
            [Act::Kick(1.0), Act::Throw(1.0), Act::Dive, Act::Tunnel { from: 0.0, to: 0.0 }, Act::Build { from: 0.0, side: 1.0 }, Act::Sled { from: 0.0, to: 0.0 }, Act::Shovel(1.0)].map(|a| seen.iter().filter(|s| **s == std::mem::discriminant(&a)).count())
        };
        assert!(games(deep).iter().all(|n| *n > 5), "tous les jeux viennent : {:?}", games(deep));
        assert!(games(deep).iter().sum::<usize>() < 800, "elle ne fait pas que jouer");
        let little = games(thin);
        assert!(little[0] > 0 && little[1] > 0 && little[2..].iter().all(|n| *n == 0), "{little:?}");
        assert_eq!(games(bare), [0; 7]);
        // Avec un bonhomme fini, elle n'en refait pas.
        assert_eq!(games(snow::Field { man: Some((70.0, 1.0)), ..deep })[4], 0);
    }

    #[test]
    fn it_goes_and_finishes_a_snowman() {
        let field = |x: f32, built: f32| snow::Field { around: 4.0, falling: false, cap: 0.0, man: Some((x, built)), width: 760.0 };
        // Commencé n'importe où : elle s'en approche sans le renverser, puis le finit.
        for man in [8.0, 40.0, 200.0, 420.0, 752.0] {
            for start in [30.0, 300.0, 736.0] {
                let mut b = Buddy { x: start, greets: false, ..awake("a", Mood::Idle) };
                let mut acts = 0;
                loop {
                    b.fidget(100.0 + acts as f64 * 10.0, (24.0, 380.0), Season::Winter, Some(field(man, 0.7)));
                    acts += 1;
                    match act(&b) {
                        Some(Act::Build { from, side }) => {
                            assert!(from == 0.7 && (b.x - side * MATE - man).abs() < 2.1, "bonhomme en {man}, elle en {}", b.x);
                            break;
                        }
                        Some(Act::Stroll { from, to } | Act::Sled { from, to }) => {
                            assert!((24.0..=736.0).contains(&to) && acts < 3, "{from} vers {to}");
                            b.x = to;
                        }
                        other => panic!("{other:?}"),
                    }
                }
            }
        }
        assert_eq!(Buddy::default().finish(&field(200.0, 1.0)), None);
    }

    #[test]
    fn it_puts_its_book_away_when_the_user_writes() {
        let ctx = Context::default();
        let mut b = Buddy { act: Some((Act::Read, 100.0)), ..awake("a", Mood::Idle) };
        let mut write = |now: f64| {
            let input = egui::RawInput { events: vec![Event::Text("a".into())], ..Default::default() };
            let mut out = ctx.run_ui(input, |ui| {
                b.watch(ui.ctx(), Pos2::ZERO, now);
            });
            out.textures_delta.clear();
            let (act, start) = b.act.expect("elle le range, il ne disparaît pas d'un coup");
            start + act.duration() as f64
        };
        let end = write(103.0);
        assert!((103.3..104.0).contains(&end), "{end}");
        // Écrire encore ne rallonge rien.
        assert_eq!(write(103.4), end);
    }

    #[test]
    fn letting_go_depends_on_how_it_was_held() {
        let near_far = (24.0, 700.0);
        let let_go = |t: Touch| t.release(300.0, near_far.0, near_far.1);
        assert_eq!(let_go(Touch::default()), Act::Land);
        assert_eq!(let_go(Touch { up: 20.0, ..Touch::default() }), Act::Drop(20.0));
        assert_eq!(let_go(Touch { swings: 6.0, up: 20.0, ..Touch::default() }), Act::Dizzy);
        // Vers la droite de l'écran : la distance au bout droit diminue, sans dépasser le bord.
        assert_eq!(let_go(Touch { speed: 600.0, ..Touch::default() }), Act::Slide { from: 300.0, to: 120.0 });
        assert_eq!(let_go(Touch { speed: 3000.0, ..Touch::default() }), Act::Slide { from: 300.0, to: 24.0 });
        assert_eq!(let_go(Touch { speed: -3000.0, ..Touch::default() }), Act::Slide { from: 300.0, to: 700.0 });
    }

    #[test]
    fn it_carries_the_message_and_says_hello_once() {
        let mut b = awake("a", Mood::Idle);
        b.feel(&scene("a", Mood::Thinking, End::Stopped), 5.0);
        assert_eq!(act(&b), Some(Act::Send(-1.0)));
        // Le premier message crée la discussion ; en ouvrir une autre n'envoie rien.
        let mut b = Buddy { key: None, ..awake("a", Mood::Idle) };
        b.feel(&scene("neuve", Mood::Thinking, End::Stopped), 5.0);
        assert_eq!(act(&b), Some(Act::Send(-1.0)));
        let mut b = awake("a", Mood::Idle);
        b.feel(&scene("b", Mood::Thinking, End::Stopped), 5.0);
        assert_eq!(act(&b), None);
        let mut b = awake("a", Mood::Idle);
        let hellos = (0..300)
            .filter(|i| {
                b.fidget(*i as f64 * 10.0, (24.0, 300.0), Season::Plain, None);
                matches!(act(&b), Some(Act::Hello(_)))
            })
            .count();
        assert_eq!(hellos, 1);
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
