//! Visionneuse d'images et de vidéos, par-dessus toute l'application : fichiers remis par
//! l'IA, captures, images jointes, liens vers un média.
//!
//! On l'ouvre de n'importe où avec [`open`] (contexte egui seulement) ; la coquille possède
//! la [`Viewer`], appelle [`Viewer::begin`] au début de l'image (elle prend le clavier avant
//! l'écran en dessous : Échap ferme la visionneuse, il n'interrompt pas un tour d'Hector) et
//! [`Viewer::show`] à la fin.
//!
//! - Image : zoom à la molette autour du pointeur, glisser pour se déplacer, double-clic
//!   (ajustée ↔ taille réelle), animations jouées, damier sous la transparence.
//! - Vidéo : lecture par le système (`media::Backend`), barre de lecture, son, vitesse,
//!   boucle, plein écran. Le volume est gardé dans les préférences locales.
//! - Clavier : Échap, ← → (image précédente ou suivante ; ± 5 s dans une vidéo), Page
//!   préc./suiv., Espace, + − 0, M (son), F (plein écran).

use std::time::Duration;

use egui::{
    Align, Align2, Color32, ColorImage, Context, CornerRadius, CursorIcon, Event, Frame, Id, Key, Layout, Margin, Pos2, Rect, Response, RichText, Role, Sense, Stroke, StrokeKind, TextureFilter,
    TextureHandle, TextureOptions, Ui, UiBuilder, Vec2, ViewportCommand, WidgetInfo, pos2, vec2,
};

use crate::media::{self, Command, Decoded, Item, Kind, Player, PlayerStatus, Preview, Source, clock, contain};
use crate::theme::*;
use crate::util::format_bytes;
use crate::widgets::{self, Btn, IconBtn, focus_ring};
use crate::{Shared, Task, icons, motion, native};

/// Préférences locales : volume (0 à 1), son coupé, lecture en boucle.
const VOLUME_PREF: &str = "viewer.volume";
const MUTED_PREF: &str = "viewer.muted";
const LOOP_PREF: &str = "viewer.loop";

const BAR_TOP: f32 = 56.0;
const BAR_BOTTOM: f32 = 58.0;
/// Zoom maximal (pixels de l'écran par pixel de l'image).
const ZOOM_MAX: f32 = 32.0;
/// Pas du clavier dans une vidéo, en secondes.
const SEEK_STEP: f64 = 5.0;
/// Plein écran : les commandes s'effacent après ce temps sans bouger la souris.
const IDLE_HIDE: f64 = 2.5;
const RATES: [f64; 6] = [0.5, 0.75, 1.0, 1.25, 1.5, 2.0];

#[derive(Clone)]
struct OpenRequest {
    items: Vec<Item>,
    index: usize,
}

fn request_key() -> Id {
    Id::unique("hector-viewer-request")
}

/// Ouvre la visionneuse sur `items`, à partir de `index`.
pub fn open(ctx: &Context, items: Vec<Item>, index: usize) {
    if items.is_empty() {
        return;
    }
    let index = index.min(items.len() - 1);
    ctx.data_mut(|d| d.insert_temp(request_key(), OpenRequest { items, index }));
    ctx.request_repaint();
}

/// Ouvre un fichier de cette machine si c'est une image ou une vidéo ; faux sinon.
pub fn open_file(ctx: &Context, path: &str) -> bool {
    match Item::file(path, None) {
        Some(item) => {
            open(ctx, vec![item], 0);
            true
        }
        None => false,
    }
}

/// Ce que demande une touche.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Act {
    Close,
    Prev,
    Next,
    /// ← → : précédent ou suivant pour une image, recul ou avance dans une vidéo.
    Left,
    Right,
    PlayPause,
    ZoomIn,
    ZoomOut,
    ZoomReset,
    Mute,
    Fullscreen,
    Home,
    End,
}

fn act_of(key: Key) -> Option<Act> {
    Some(match key {
        Key::Escape => Act::Close,
        Key::PageUp => Act::Prev,
        Key::PageDown => Act::Next,
        Key::ArrowLeft => Act::Left,
        Key::ArrowRight => Act::Right,
        Key::Space | Key::K => Act::PlayPause,
        Key::Plus | Key::Equals => Act::ZoomIn,
        Key::Minus => Act::ZoomOut,
        Key::Num0 => Act::ZoomReset,
        Key::M => Act::Mute,
        Key::F | Key::F11 => Act::Fullscreen,
        Key::Home => Act::Home,
        Key::End => Act::End,
        _ => return None,
    })
}

// ---------------------------------------------------------------------------
// Image : zoom et déplacement

/// Vue d'une image : échelle (points par pixel de l'image) et pixel au centre de la scène.
#[derive(Clone, Copy, Debug, PartialEq)]
struct View {
    /// Échelle visée ; `None` : ajustée à la scène.
    target: Option<f32>,
    /// Échelle montrée (elle rejoint la cible en douceur).
    scale: f32,
    /// Pixel de l'image au centre de la scène.
    center: Vec2,
    /// Point de l'image tenu sous un point de l'écran pendant un zoom.
    anchor: Option<(Vec2, Pos2)>,
}

impl View {
    fn new(size: Vec2, fit: f32) -> View {
        View { target: None, scale: fit, center: size / 2.0, anchor: None }
    }

    /// Échelle qui montre toute l'image, sans agrandir une petite image (`cap`).
    fn fit(size: Vec2, stage: Rect, cap: f32) -> f32 {
        let room = stage.shrink(16.0);
        (room.width() / size.x.max(1.0)).min(room.height() / size.y.max(1.0)).min(cap).max(1e-4)
    }

    fn image_point(&self, stage: Rect, p: Pos2) -> Vec2 {
        self.center + (p - stage.center()) / self.scale
    }

    /// Zoome vers `target` en gardant sous `at` le même point de l'image.
    fn zoom_to(&mut self, stage: Rect, target: Option<f32>, at: Pos2) {
        self.anchor = Some((self.image_point(stage, at), at));
        self.target = target;
    }

    fn pan(&mut self, delta: Vec2) {
        self.anchor = None;
        self.center -= delta / self.scale;
    }

    /// Avance d'un pas ; vrai si la vue bouge encore.
    fn step(&mut self, size: Vec2, stage: Rect, fit: f32, dt: f32, animate: bool) -> bool {
        let to = self.target.unwrap_or(fit);
        let ratio = to / self.scale;
        let done = !animate || (ratio - 1.0).abs() < 0.002;
        // Progression géométrique : un zoom paraît régulier.
        self.scale = if done { to } else { self.scale * ratio.powf(1.0 - (-dt * 20.0).exp()) };
        if let Some((img, at)) = self.anchor {
            self.center = img - (at - stage.center()) / self.scale;
            if done {
                self.anchor = None;
            }
        }
        // L'image ne quitte pas la scène : centrée si elle y tient, bornée à ses bords sinon.
        let half = stage.size() / 2.0 / self.scale;
        for axis in 0..2 {
            self.center[axis] = if size[axis] <= half[axis] * 2.0 { size[axis] / 2.0 } else { self.center[axis].clamp(half[axis], size[axis] - half[axis]) };
        }
        !done
    }

    fn rect(&self, size: Vec2, stage: Rect) -> Rect {
        Rect::from_center_size(stage.center() + (size / 2.0 - self.center) * self.scale, size * self.scale)
    }
}

struct ImageView {
    frames: Vec<(ColorImage, Duration)>,
    texture: TextureHandle,
    size: Vec2,
    alpha: bool,
    /// Vectorielle : agrandie pour remplir la scène.
    vector: bool,
    view: Option<View>,
    /// Animation : image montrée, et l'instant de la suivante.
    frame: usize,
    next: f64,
}

fn image_options() -> TextureOptions {
    TextureOptions { magnification: TextureFilter::Linear, minification: TextureFilter::Linear, mipmap_mode: Some(TextureFilter::Linear), ..TextureOptions::LINEAR }
}

impl ImageView {
    fn new(ctx: &Context, d: Decoded, vector: bool) -> ImageView {
        let now = motion::now(ctx);
        let next = now + d.frames[0].1.as_secs_f64();
        let texture = ctx.load_texture("visionneuse", d.frames[0].0.clone(), image_options());
        ImageView { texture, size: vec2(d.size.0 as f32, d.size.1 as f32), alpha: d.alpha, vector, view: None, frame: 0, next, frames: d.frames }
    }

    /// Image suivante d'une animation, à l'heure.
    fn advance(&mut self, ctx: &Context) {
        if self.frames.len() < 2 {
            return;
        }
        let now = motion::now(ctx);
        let before = self.frame;
        // Une fenêtre restée sans dessin reprend où elle en est, sans tout rejouer.
        if now - self.next > 1.0 {
            self.next = now;
        }
        while now >= self.next {
            self.frame = (self.frame + 1) % self.frames.len();
            self.next += self.frames[self.frame].1.as_secs_f64();
        }
        if self.frame != before {
            self.texture.set(self.frames[self.frame].0.clone(), image_options());
        }
        ctx.request_repaint_after(Duration::from_secs_f64((self.next - now).clamp(0.01, 1.0)));
    }
}

// ---------------------------------------------------------------------------
// Vidéo

struct VideoView {
    player: Box<dyn Player>,
    texture: Option<TextureHandle>,
    status: PlayerStatus,
    /// Position tenue par la souris sur la barre de lecture.
    scrub: Option<f64>,
    /// La lecture tournait quand la barre a été saisie.
    resume: bool,
    rate: f64,
    fit: (u32, u32),
}

impl VideoView {
    fn seek(&mut self, to: f64) {
        let to = to.clamp(0.0, self.status.duration.max(0.0));
        self.player.command(Command::Seek(to));
        self.status.position = to;
        self.status.ended = false;
    }

    fn toggle(&mut self) {
        if self.status.ended {
            self.seek(0.0);
            self.player.command(Command::Play);
        } else {
            self.player.command(if self.status.playing { Command::Pause } else { Command::Play });
        }
    }
}

enum Stage {
    /// Image en cours de décodage.
    Decoding(Task<Result<Decoded, String>>),
    /// Vidéo en cours de copie depuis le serveur, ou de vérification.
    Fetching(Task<Result<std::path::PathBuf, String>>),
    Image(Box<ImageView>),
    Video(Box<VideoView>),
    Failed(String),
}

struct Session {
    items: Vec<Item>,
    index: usize,
    stage: Stage,
    fullscreen: bool,
    /// Taille du fichier, lue à part quand l'appelant ne la connaît pas.
    size: Option<u64>,
    sizing: Option<Task<Option<u64>>>,
    /// Zone de texte à qui rendre le focus.
    focus: Option<Id>,
    /// Dernier mouvement de la souris ou appui (temps d'egui).
    active: f64,
    /// Enregistrement d'une copie, ouverture ailleurs.
    jobs: Vec<Task<Result<Option<String>, String>>>,
}

/// La visionneuse (possédée par la coquille).
#[derive(Default)]
pub struct Viewer {
    session: Option<Session>,
    acts: Vec<Act>,
    checker: Option<TextureHandle>,
}

impl Viewer {
    pub fn is_open(&self) -> bool {
        self.session.is_some()
    }

    /// Début d'image : ouverture demandée, puis clavier pris avant l'écran en dessous.
    pub fn begin(&mut self, ctx: &Context) {
        let req = ctx.data_mut(|d| {
            let r = d.get_temp::<OpenRequest>(request_key());
            d.remove::<OpenRequest>(request_key());
            r
        });
        if let Some(r) = req {
            let focus = ctx.memory(|m| m.focused());
            if let Some(id) = focus {
                ctx.memory_mut(|m| m.surrender_focus(id));
            }
            let (kept, fullscreen) = self.session.as_ref().map_or((None, false), |s| (s.focus, s.fullscreen));
            let mut s =
                Session { items: r.items, index: r.index, stage: Stage::Failed(String::new()), fullscreen, size: None, sizing: None, focus: kept.or(focus), active: motion::now(ctx), jobs: Vec::new() };
            s.enter(ctx);
            self.session = Some(s);
        }
        self.acts.clear();
        if self.session.is_none() {
            return;
        }
        // Un menu ouvert (vitesse) garde Échap et les flèches.
        let menu = ctx.any_popup_open();
        let acts = &mut self.acts;
        ctx.input_mut(|i| {
            i.events.retain(|e| match e {
                Event::Text(_) | Event::Paste(_) => false,
                Event::Key { key, pressed, modifiers, .. } if !menu && !modifiers.command && !modifiers.alt => match act_of(*key) {
                    Some(a) => {
                        if *pressed {
                            acts.push(a);
                        }
                        false
                    }
                    None => true,
                },
                _ => true,
            });
        });
    }

    /// Dessine la visionneuse, si elle est ouverte.
    pub fn show(&mut self, ctx: &Context, shared: &mut Shared) {
        let Some(s) = self.session.as_mut() else { return };
        let acts = std::mem::take(&mut self.acts);
        let now = motion::now(ctx);
        if !acts.is_empty() || ctx.input(|i| i.pointer.velocity() != Vec2::ZERO || i.pointer.any_down() || i.pointer.any_released()) {
            s.active = now;
        }
        s.poll(ctx, shared);
        let mut close = s.apply(ctx, shared, &acts);

        let screen = ctx.content_rect();
        let margin = if s.fullscreen { 0.0 } else { (screen.width() * 0.03).clamp(10.0, 36.0) };
        let size = screen.size() - Vec2::splat(margin * 2.0 + if s.fullscreen { 0.0 } else { 2.0 });
        let frame = if s.fullscreen {
            Frame::new().fill(*MEDIA_STAGE)
        } else {
            Frame::new().fill(*BG_ELEV).stroke(Stroke::new(1.0, BORDER)).corner_radius(RADIUS).shadow(egui::epaint::Shadow { offset: [0, 16], blur: 44, spread: 0, color: shadow(70) })
        };
        let checker = self.checker.get_or_insert_with(|| checker_texture(ctx)).clone();
        let resp = egui::Modal::new(Id::unique("hector-viewer")).frame(frame).backdrop_color(*SCRIM).show(ctx, |ui| {
            let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
            close |= s.ui(ui, rect, shared, &checker, now);
        });
        // Clic hors de la fenêtre.
        if resp.should_close() && !ctx.any_popup_open() {
            close = true;
        }
        if close {
            self.close(ctx);
        }
    }

    /// Ferme : lecture coupée, plein écran quitté, focus rendu.
    pub fn close(&mut self, ctx: &Context) {
        if let Some(s) = self.session.take() {
            if s.fullscreen {
                ctx.send_viewport_cmd(ViewportCommand::Fullscreen(false));
            }
            if let Some(id) = s.focus {
                ctx.memory_mut(|m| m.request_focus(id));
            }
            ctx.request_repaint();
        }
    }
}

/// Lance la lecture ou le décodage d'un média.
fn load(ctx: &Context, item: &Item) -> Stage {
    let it = item.clone();
    match item.kind {
        Kind::Image => {
            let max = ctx.input(|i| i.max_texture_side).clamp(2048, 8192) as u32;
            Stage::Decoding(Task::spawn(ctx, move || media::decode(&it, max, true)))
        }
        Kind::Video if media::backend().is_none() => Stage::Failed("La lecture des vidéos n’est pas disponible sur ce système.".into()),
        Kind::Video => Stage::Fetching(Task::spawn(ctx, move || it.local_file())),
    }
}

fn checker_texture(ctx: &Context) -> TextureHandle {
    let (a, b) = (*MEDIA_CHECK_A, *MEDIA_CHECK_B);
    ctx.load_texture("visionneuse-damier", ColorImage::new([2, 2], vec![a, b, b, a]), TextureOptions::NEAREST_REPEAT)
}

impl Session {
    fn item(&self) -> &Item {
        &self.items[self.index]
    }

    fn go(&mut self, ctx: &Context, step: isize) {
        let n = self.items.len() as isize;
        if n < 2 {
            return;
        }
        self.index = (self.index as isize + step).rem_euclid(n) as usize;
        self.enter(ctx);
    }

    /// Ouvre le média courant.
    fn enter(&mut self, ctx: &Context) {
        let item = &self.items[self.index];
        self.size = item.size;
        self.sizing = item.path().filter(|_| item.size.is_none()).map(|p| {
            let p = p.to_path_buf();
            Task::spawn(ctx, move || std::fs::metadata(p).ok().filter(|m| m.is_file()).map(|m| m.len()))
        });
        self.stage = load(ctx, item);
        ctx.request_repaint();
    }

    fn set_fullscreen(&mut self, ctx: &Context, on: bool) {
        self.fullscreen = on;
        ctx.send_viewport_cmd(ViewportCommand::Fullscreen(on));
    }

    /// Résultats arrivés : image décodée, vidéo prête, état du lecteur, travaux finis.
    fn poll(&mut self, ctx: &Context, shared: &mut Shared) {
        let next = match &mut self.stage {
            Stage::Decoding(t) => match t.take() {
                Some(Ok(d)) if !d.frames.is_empty() => {
                    let vector = self.items[self.index].name.to_ascii_lowercase().ends_with(".svg");
                    Some(Stage::Image(Box::new(ImageView::new(ctx, d, vector))))
                }
                Some(Ok(_)) => Some(Stage::Failed("Image vide.".into())),
                Some(Err(e)) => Some(Stage::Failed(e)),
                None if !t.is_pending() => Some(Stage::Failed("Image illisible.".into())),
                None => None,
            },
            Stage::Fetching(t) => match t.take() {
                Some(Ok(path)) => {
                    let c = ctx.clone();
                    let opened = media::backend().ok_or_else(|| "Lecture indisponible.".to_owned()).and_then(|b| b.open(&path, std::sync::Arc::new(move || c.request_repaint())));
                    Some(match opened {
                        Ok(player) => {
                            let volume = shared.prefs.get(VOLUME_PREF).and_then(|v| v.as_f64()).unwrap_or(1.0) as f32;
                            player.command(Command::Volume(volume.clamp(0.0, 1.0)));
                            player.command(Command::Muted(shared.prefs.bool(MUTED_PREF) == Some(true)));
                            player.command(Command::Loop(shared.prefs.bool(LOOP_PREF) == Some(true)));
                            player.command(Command::Play);
                            Stage::Video(Box::new(VideoView { player, texture: None, status: PlayerStatus::default(), scrub: None, resume: false, rate: 1.0, fit: (0, 0) }))
                        }
                        Err(e) => Stage::Failed(e),
                    })
                }
                Some(Err(e)) => Some(Stage::Failed(e)),
                None if !t.is_pending() => Some(Stage::Failed("Vidéo illisible.".into())),
                None => None,
            },
            Stage::Image(v) => {
                v.advance(ctx);
                None
            }
            Stage::Video(v) => {
                v.status = v.player.status();
                if let Some(frame) = v.player.take_frame() {
                    match &mut v.texture {
                        Some(t) => t.set(frame, TextureOptions::LINEAR),
                        None => v.texture = Some(ctx.load_texture("visionneuse-video", frame, TextureOptions::LINEAR)),
                    }
                }
                v.status.error.clone().map(Stage::Failed)
            }
            Stage::Failed(_) => None,
        };
        if let Some(n) = next {
            self.stage = n;
        }
        if let Some(n) = self.sizing.as_mut().and_then(Task::take) {
            self.size = n;
            self.sizing = None;
        }
        self.jobs.retain_mut(|t| match t.take() {
            Some(Ok(Some(msg))) => {
                shared.toast(msg);
                false
            }
            Some(Ok(None)) => false,
            Some(Err(e)) => {
                shared.toast_error(e);
                false
            }
            None => t.is_pending(),
        });
    }

    /// Touches ; vrai s'il faut fermer.
    fn apply(&mut self, ctx: &Context, shared: &mut Shared, acts: &[Act]) -> bool {
        for a in acts {
            match a {
                Act::Close if self.fullscreen => self.set_fullscreen(ctx, false),
                Act::Close => return true,
                Act::Prev => self.go(ctx, -1),
                Act::Next => self.go(ctx, 1),
                Act::Fullscreen => self.set_fullscreen(ctx, !self.fullscreen),
                _ => match &mut self.stage {
                    Stage::Video(v) => match a {
                        Act::Left => v.seek(v.status.position - SEEK_STEP),
                        Act::Right => v.seek(v.status.position + SEEK_STEP),
                        Act::PlayPause => v.toggle(),
                        Act::Home | Act::ZoomReset => v.seek(0.0),
                        Act::End => v.seek(v.status.duration),
                        Act::Mute => set_muted(v, shared, shared.prefs.bool(MUTED_PREF) != Some(true)),
                        _ => {}
                    },
                    Stage::Image(v) => {
                        let zoom = v.view.map(|w| w.target.unwrap_or(w.scale));
                        match (a, v.view.as_mut(), zoom) {
                            (Act::ZoomIn, Some(w), Some(z)) => key_zoom(ctx, w, Some(z * 1.25)),
                            (Act::ZoomOut, Some(w), Some(z)) => key_zoom(ctx, w, Some(z / 1.25)),
                            (Act::ZoomReset, Some(w), _) => key_zoom(ctx, w, None),
                            (Act::Left, ..) => self.go(ctx, -1),
                            (Act::Right, ..) => self.go(ctx, 1),
                            _ => {}
                        }
                    }
                    _ => match a {
                        Act::Left => self.go(ctx, -1),
                        Act::Right => self.go(ctx, 1),
                        _ => {}
                    },
                },
            }
        }
        false
    }

    fn ui(&mut self, ui: &mut Ui, rect: Rect, shared: &mut Shared, checker: &TextureHandle, now: f64) -> bool {
        // Vidéo en plein écran : la scène prend tout, les commandes passent par-dessus et
        // s'effacent quand la souris ne bouge plus.
        let overlay = self.fullscreen && matches!(self.stage, Stage::Video(_));
        let playing = matches!(&self.stage, Stage::Video(v) if v.status.playing && v.scrub.is_none());
        let awake = !overlay || !playing || now - self.active < IDLE_HIDE;
        let vis = motion::toward(ui.ctx(), Id::unique("hector-viewer-bars"), awake, 0.25);
        if overlay && awake && playing {
            ui.ctx().request_repaint_after(Duration::from_secs_f64((IDLE_HIDE - (now - self.active)).max(0.05)));
        }
        let top = Rect::from_min_size(rect.min, vec2(rect.width(), BAR_TOP));
        let has_bottom = matches!(self.stage, Stage::Image(_) | Stage::Video(_));
        let bottom_h = if has_bottom || !overlay { BAR_BOTTOM } else { 0.0 };
        let bottom = Rect::from_min_max(pos2(rect.left(), rect.bottom() - bottom_h), rect.max);
        let stage = if overlay { rect } else { Rect::from_min_max(top.left_bottom(), bottom.right_top()) };

        self.stage_ui(ui, stage, checker);
        self.arrows(ui, stage, vis);
        let mut close = false;
        if vis > 0.0 {
            // Identifiants fixes : ceux qu'egui donne dépendent de ce qui est dessiné avant (bouton de
            // lecture, animation…), et un bouton qui en change entre l'appui et le relâchement
            // perdrait le clic.
            let mut bars = ui.new_child(UiBuilder::new().scope_id(Id::unique("hector-viewer-bars-ui")).max_rect(rect));
            bars.set_opacity(vis);
            if !awake {
                bars.disable();
            }
            close = self.top_bar(&mut bars, top, shared, overlay);
            self.bottom_bar(&mut bars, bottom, shared, overlay);
        } else {
            ui.ctx().set_cursor_icon(CursorIcon::None);
        }
        close
    }

    // --- Scène ------------------------------------------------------------------------------

    fn stage_ui(&mut self, ui: &mut Ui, stage: Rect, checker: &TextureHandle) {
        let item = self.items[self.index].clone();
        let id = Id::unique("hector-viewer-stage");
        let resp = ui.interact(stage, id, Sense::click_and_drag());
        ui.painter().rect_filled(stage, CornerRadius::ZERO, MEDIA_STAGE);
        let painter = ui.painter().with_clip_rect(stage);
        let t = motion::ease::out_cubic(motion::appear(ui.ctx(), id.with(("média", self.index, matches!(self.stage, Stage::Image(_) | Stage::Video(_)))), 0.0, 0.25));
        let ppp = ui.ctx().pixels_per_point();
        match &mut self.stage {
            Stage::Decoding(_) | Stage::Fetching(_) => {
                // La vignette tient lieu d'image le temps du chargement.
                if let Preview::Ready { texture, size, .. } = media::preview(ui.ctx(), &item) {
                    let natural = vec2(size.0 as f32, size.1 as f32);
                    let k = View::fit(natural, stage, if item.kind == Kind::Video { f32::INFINITY } else { 1.0 / ppp });
                    painter.image(texture.id(), Rect::from_center_size(stage.center(), natural * k), UNIT, ON_COLOR.gamma_multiply(0.55));
                }
                let time = ui.input(|i| i.time);
                motion::paint_spinner(&painter, stage.center(), 14.0, *ON_COLOR, time);
                motion::ambient(ui.ctx());
                let label = if item.kind == Kind::Video { "Ouverture de la vidéo…" } else { "Ouverture de l’image…" };
                resp.widget_info(|| WidgetInfo::labeled(Role::Image, true, label));
            }
            Stage::Failed(e) => {
                let e = e.clone();
                resp.widget_info(|| WidgetInfo::labeled(Role::Image, false, &e));
                failure(ui, stage, &item, &e, &mut self.jobs);
            }
            Stage::Image(v) => {
                let cap = if v.vector { f32::INFINITY } else { 1.0 / ppp };
                let fit = View::fit(v.size, stage, cap);
                let mut view = v.view.unwrap_or_else(|| View::new(v.size, fit));
                let at = resp.hover_pos().unwrap_or(stage.center());
                if resp.hovered() {
                    let (scroll, pinch) = ui.input(|i| (i.smooth_scroll_delta().y, i.zoom_delta()));
                    let factor = (scroll / 260.0).exp() * pinch;
                    if (factor - 1.0).abs() > 1e-3 {
                        let z = view.target.unwrap_or(view.scale) * factor;
                        view.zoom_to(stage, zoom_target(z, fit, ppp), at);
                    }
                }
                if resp.double_clicked() {
                    // Ajustée ↔ taille réelle (ou deux fois plus grand si elle l'est déjà).
                    let real = if fit >= 0.99 / ppp { fit * 2.0 } else { 1.0 / ppp };
                    let to = if view.target.is_none() { Some(real) } else { None };
                    view.zoom_to(stage, to, at);
                }
                if resp.dragged() {
                    view.pan(resp.drag_delta());
                }
                let dt = ui.input(|i| i.stable_dt).min(0.1);
                if view.step(v.size, stage, fit, dt, motion::enabled()) {
                    ui.ctx().request_repaint();
                }
                v.view = Some(view);
                let at = view.rect(v.size, stage);
                let movable = at.width() > stage.width() + 0.5 || at.height() > stage.height() + 0.5;
                if resp.dragged() && movable {
                    ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
                } else if resp.hovered() && movable {
                    ui.ctx().set_cursor_icon(CursorIcon::Grab);
                }
                let tint = ON_COLOR.gamma_multiply(t);
                if v.alpha {
                    // Cases de 10 points, posées à l'écran : elles ne grossissent pas avec le zoom.
                    let seen = at.intersect(stage);
                    let uv = Rect::from_min_max((seen.min.to_vec2() / 20.0).to_pos2(), (seen.max.to_vec2() / 20.0).to_pos2());
                    painter.image(checker.id(), seen, uv, tint);
                }
                painter.image(v.texture.id(), at, UNIT, tint);
                let label = format!("{} ({} × {})", item.name, v.size.x as u32, v.size.y as u32);
                resp.widget_info(|| WidgetInfo::labeled(Role::Image, true, &label));
            }
            Stage::Video(v) => {
                let label = format!("Vidéo {}", item.name);
                let on = v.status.playing;
                resp.widget_info(|| WidgetInfo::selected(Role::Image, true, on, &label));
                let size = v.status.size.or(v.texture.as_ref().map(|t| (t.size()[0] as u32, t.size()[1] as u32)));
                if let Some((w, h)) = size {
                    let at = contain(stage, vec2(w as f32, h as f32));
                    let fit = ((at.width() * ppp).round() as u32, (at.height() * ppp).round() as u32);
                    if fit != v.fit && fit.0 > 0 && fit.1 > 0 {
                        v.fit = fit;
                        v.player.command(Command::Fit(fit.0, fit.1));
                    }
                    if let Some(tex) = &v.texture {
                        painter.image(tex.id(), at, UNIT, ON_COLOR.gamma_multiply(t));
                    }
                }
                if v.texture.is_none() || v.status.seeking && !v.status.playing && v.scrub.is_none() {
                    let time = ui.input(|i| i.time);
                    motion::paint_spinner(&painter, stage.center(), 14.0, *ON_COLOR, time);
                    motion::ambient(ui.ctx());
                } else {
                    let idle = !v.status.playing && v.scrub.is_none();
                    let p = motion::toward(ui.ctx(), id.with("pause"), idle, 0.18);
                    if p > 0.0 {
                        let mut over = ui.new_child(UiBuilder::new().max_rect(stage));
                        over.set_opacity(p);
                        media::play_badge(&over, stage.center(), 34.0 * motion::lerp(0.8, 1.0, p), 0.0);
                    }
                }
                if resp.clicked() {
                    v.toggle();
                }
                let twice = resp.double_clicked();
                if resp.hovered() {
                    ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                }
                if twice {
                    let on = !self.fullscreen;
                    self.set_fullscreen(ui.ctx(), on);
                }
            }
        }
    }

    /// Média précédent et suivant, aux bords de la scène.
    fn arrows(&mut self, ui: &mut Ui, stage: Rect, vis: f32) {
        if self.items.len() < 2 || vis <= 0.0 {
            return;
        }
        let mut step = 0;
        for (dir, icon, label, x) in [(-1, "chevron-left", "Précédent", stage.left() + 36.0), (1, "chevron-right", "Suivant", stage.right() - 36.0)] {
            let rect = Rect::from_center_size(pos2(x, stage.center().y), Vec2::splat(44.0));
            let r = ui.interact(rect, Id::unique(("hector-viewer-arrow", dir)), Sense::click());
            r.widget_info(|| WidgetInfo::labeled(Role::Button, true, label));
            let r = r.on_hover_cursor(CursorIcon::PointingHand).on_hover_text(label);
            let h = motion::hover(ui.ctx(), r.id, r.hovered());
            ui.painter().circle_filled(rect.center(), 22.0 + h, motion::mix(MEDIA_BADGE, ACCENT, h).gamma_multiply(vis));
            icons::paint_centered(ui, rect.center(), 20.0, icon, motion::mix(ON_COLOR, ON_ACCENT, h).gamma_multiply(vis));
            focus_ring(ui, &r, 22);
            if r.clicked() {
                step = dir;
            }
        }
        if step != 0 {
            self.go(ui.ctx(), step);
        }
    }

    // --- Barres -----------------------------------------------------------------------------

    /// Détail sous le nom : dimensions, taille du fichier, rang dans le groupe.
    fn detail(&self) -> String {
        let mut parts = Vec::new();
        let size = match &self.stage {
            Stage::Image(v) => Some((v.size.x as u32, v.size.y as u32)),
            Stage::Video(v) => v.status.size,
            _ => None,
        };
        if let Some((w, h)) = size {
            parts.push(format!("{w} × {h}"));
        }
        if let Some(n) = self.size {
            parts.push(format_bytes(n));
        }
        if self.items.len() > 1 {
            parts.push(format!("{} sur {}", self.index + 1, self.items.len()));
        }
        parts.join(" · ")
    }

    fn top_bar(&mut self, ui: &mut Ui, rect: Rect, shared: &mut Shared, overlay: bool) -> bool {
        bar(ui, rect, overlay, true);
        let mut close = false;
        let mut ui = ui.new_child(UiBuilder::new().scope_id(Id::unique("hector-viewer-top")).max_rect(rect.shrink2(vec2(14.0, 0.0))).layout(Layout::right_to_left(Align::Center)));
        let ui = &mut ui;
        ui.spacing_mut().item_spacing.x = 2.0;
        let tone = |b: IconBtn<'static>| if overlay { b.color(ON_COLOR) } else { b };
        if tone(IconBtn::new("x", "Fermer (Échap)")).size(34.0, 18.0).show(ui).clicked() {
            close = true;
        }
        let (icon, tip) = if self.fullscreen { ("minimize", "Quitter le plein écran (F)") } else { ("maximize", "Plein écran (F)") };
        if tone(IconBtn::new(icon, tip)).size(34.0, 16.0).show(ui).clicked() {
            let on = !self.fullscreen;
            self.set_fullscreen(ui.ctx(), on);
        }
        let item = self.item().clone();
        if let Some(path) = item.path().map(std::path::Path::to_path_buf) {
            if tone(IconBtn::new("folder-open", "Afficher dans l’explorateur")).size(34.0, 16.0).show(ui).clicked() {
                let p = path.clone();
                self.jobs.push(Task::spawn(ui.ctx(), move || native::reveal(&p).map(|_| None)));
            }
            if tone(IconBtn::new("external-link", "Ouvrir avec l’application par défaut")).size(34.0, 16.0).show(ui).clicked() {
                self.jobs.push(Task::spawn(ui.ctx(), move || native::open_path(&path).map(|_| None)));
            }
        } else if tone(IconBtn::new("download", "Enregistrer une copie…")).size(34.0, 16.0).show(ui).clicked() {
            self.jobs.push(save_copy(ui.ctx(), &item));
        }
        if let Stage::Image(v) = &self.stage {
            if tone(IconBtn::new("copy", "Copier l’image")).size(34.0, 16.0).show(ui).clicked() {
                ui.ctx().copy_image(v.frames[v.frame].0.clone());
                shared.toast("Image copiée.");
            }
        }
        ui.add_space(12.0);
        let (name_c, detail_c): (Color32, Color32) = if overlay { (*ON_COLOR, ON_COLOR.gamma_multiply(0.75)) } else { (*TEXT, *TEXT_DIM) };
        let detail = self.detail();
        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            icons::show(ui, if item.kind == Kind::Video { "film" } else { "image" }, 17.0, detail_c);
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 1.0;
                ui.add_space(if detail.is_empty() { 18.0 } else { 9.0 });
                ui.add(egui::Label::new(RichText::new(&item.name).font(strong(14.0)).color(name_c)).truncate());
                if !detail.is_empty() {
                    ui.add(egui::Label::new(RichText::new(&detail).size(12.0).color(detail_c)).truncate());
                }
            });
        });
        close
    }

    fn bottom_bar(&mut self, ui: &mut Ui, rect: Rect, shared: &mut Shared, overlay: bool) {
        if rect.height() <= 0.0 {
            return;
        }
        bar(ui, rect, overlay, false);
        let tone = |b: IconBtn<'static>| if overlay { b.color(ON_COLOR) } else { b };
        match &mut self.stage {
            Stage::Image(v) => {
                let Some(view) = v.view.as_mut() else { return };
                let ppp = ui.ctx().pixels_per_point();
                let zoom = view.target.unwrap_or(view.scale) * ppp;
                let mut row = ui.new_child(UiBuilder::new().scope_id(Id::unique("hector-viewer-zoom")).max_rect(Rect::from_center_size(rect.center(), vec2(232.0, 34.0))).layout(Layout::left_to_right(Align::Center)));
                let ui = &mut row;
                ui.spacing_mut().item_spacing.x = 4.0;
                if IconBtn::new("minus", "Réduire (−)").size(34.0, 16.0).show(ui).clicked() {
                    key_zoom(ui.ctx(), view, Some(zoom / ppp / 1.25));
                }
                let pct = format!("{} %", (zoom * 100.0).round().max(1.0) as i64);
                if text_button(ui, &pct, "Taille réelle", 72.0, None).clicked() {
                    key_zoom(ui.ctx(), view, Some(1.0 / ppp));
                }
                if IconBtn::new("plus", "Agrandir (+)").size(34.0, 16.0).show(ui).clicked() {
                    key_zoom(ui.ctx(), view, Some(zoom / ppp * 1.25));
                }
                ui.add_space(6.0);
                if IconBtn::new("scan", "Ajuster à la fenêtre (0)").size(34.0, 17.0).active(view.target.is_none()).show(ui).clicked() {
                    key_zoom(ui.ctx(), view, None);
                }
            }
            Stage::Video(v) => {
                let mut row = ui.new_child(UiBuilder::new().scope_id(Id::unique("hector-viewer-play")).max_rect(rect.shrink2(vec2(14.0, 0.0))).layout(Layout::left_to_right(Align::Center)));
                let ui = &mut row;
                ui.spacing_mut().item_spacing.x = 4.0;
                let st = v.status.clone();
                let (icon, tip) = if st.ended {
                    ("rotate-ccw", "Relire (Espace)")
                } else if st.playing {
                    ("pause", "Pause (Espace)")
                } else {
                    ("play", "Lire (Espace)")
                };
                if tone(IconBtn::new(icon, tip)).size(36.0, 18.0).show(ui).clicked() {
                    v.toggle();
                }
                ui.add_space(4.0);
                let color: Color32 = if overlay { *ON_COLOR } else { *TEXT_DIM };
                let shown = v.scrub.unwrap_or(st.position);
                let time = format!("{} / {}", clock(shown), clock(st.duration));
                let g = ui.fonts_mut(|f| f.layout_no_wrap(time.clone(), mono(12.0), color));
                let (tr, r) = ui.allocate_exact_size(vec2(g.size().x + 6.0, 34.0), Sense::hover());
                r.widget_info(|| WidgetInfo::labeled(Role::Label, true, &time));
                ui.painter().galley(pos2(tr.left(), tr.center().y - g.size().y / 2.0), g, color);

                // Barre de lecture : tout ce que laissent les boutons de droite.
                let right = 56.0 + 38.0 + if st.has_audio { 38.0 + 92.0 } else { 0.0 } + 20.0;
                let w = (ui.available_width() - right).max(60.0);
                let track = slider(ui, "Position dans la vidéo", shown, st.duration.max(0.001), w, overlay, st.ready, |x| clock(x));
                if let Some((to, resp)) = track {
                    if resp.drag_started() || resp.is_pointer_button_down_on() && v.scrub.is_none() {
                        v.resume = st.playing;
                        v.player.command(Command::Pause);
                    }
                    if resp.dragged() || resp.is_pointer_button_down_on() {
                        // L'image suit la main, une recherche à la fois.
                        if v.scrub != Some(to) && !st.seeking {
                            v.player.command(Command::Seek(to));
                        }
                        v.scrub = Some(to);
                    }
                } else if let Some(to) = v.scrub.take() {
                    v.seek(to);
                    if v.resume {
                        v.player.command(Command::Play);
                    }
                }
                ui.add_space(8.0);

                if st.has_audio {
                    let muted = shared.prefs.bool(MUTED_PREF) == Some(true);
                    let volume = shared.prefs.get(VOLUME_PREF).and_then(|x| x.as_f64()).unwrap_or(1.0).clamp(0.0, 1.0);
                    let silent = muted || volume <= 0.0;
                    if tone(IconBtn::new(if silent { "volume-off" } else { "volume" }, if silent { "Remettre le son (M)" } else { "Couper le son (M)" })).size(34.0, 17.0).show(ui).clicked() {
                        if silent && volume <= 0.0 {
                            shared.prefs.set(VOLUME_PREF, 0.5);
                            v.player.command(Command::Volume(0.5));
                        }
                        set_muted(v, shared, !silent);
                    }
                    if let Some((to, _)) = slider(ui, "Volume", if muted { 0.0 } else { volume }, 1.0, 84.0, overlay, true, |x| format!("{} %", (x * 100.0).round() as i64)) {
                        shared.prefs.set(VOLUME_PREF, (to * 100.0).round() / 100.0);
                        v.player.command(Command::Volume(to as f32));
                        if muted && to > 0.0 {
                            set_muted(v, shared, false);
                        }
                    }
                    ui.add_space(4.0);
                }

                let label = rate_label(v.rate);
                let r = text_button(ui, &label, "Vitesse de lecture", 50.0, overlay.then_some(*ON_COLOR));
                egui::Popup::menu(&r).frame(widgets::popup_frame()).show(|ui| {
                    ui.set_width(130.0);
                    for x in RATES {
                        if widgets::menu_item_checked(ui, &rate_label(x), x == v.rate).clicked() {
                            v.rate = x;
                            v.player.command(Command::Rate(x));
                            ui.close();
                        }
                    }
                });
                let looping = shared.prefs.bool(LOOP_PREF) == Some(true);
                let b = IconBtn::new("repeat", if looping { "Ne plus lire en boucle" } else { "Lire en boucle" }).size(34.0, 16.0).active(looping);
                let b = if overlay { b.color(if looping { *ACCENT } else { *ON_COLOR }) } else { b };
                if b.show(ui).clicked() {
                    shared.prefs.set(LOOP_PREF, !looping);
                    v.player.command(Command::Loop(!looping));
                }
            }
            _ => {}
        }
    }
}

const UNIT: Rect = Rect { min: Pos2::ZERO, max: Pos2 { x: 1.0, y: 1.0 } };

fn set_muted(v: &VideoView, shared: &mut Shared, muted: bool) {
    shared.prefs.set(MUTED_PREF, muted);
    v.player.command(Command::Muted(muted));
}

/// « 1× », « 1,25× ».
fn rate_label(r: f64) -> String {
    format!("{}×", format!("{r}").replace('.', ","))
}

/// Zoom demandé, borné ; tout près de l'ajustement, il y revient.
fn zoom_target(z: f32, fit: f32, ppp: f32) -> Option<f32> {
    let z = z.clamp(fit.min(0.05 / ppp), ZOOM_MAX / ppp);
    if (z / fit - 1.0).abs() < 0.02 { None } else { Some(z) }
}

/// Zoom d'un bouton ou d'une touche : autour du centre de la vue.
fn key_zoom(ctx: &Context, view: &mut View, target: Option<f32>) {
    let ppp = ctx.pixels_per_point();
    view.anchor = None;
    view.target = target.map(|z| z.clamp(0.02 / ppp, ZOOM_MAX / ppp));
    ctx.request_repaint();
}

/// Fond d'une barre : celui de la fenêtre et un filet, ou un voile sur la vidéo.
fn bar(ui: &Ui, rect: Rect, overlay: bool, top: bool) {
    if overlay {
        ui.painter().rect_filled(rect, CornerRadius::ZERO, MEDIA_BADGE);
    } else {
        let r = RADIUS;
        let corners = if top { CornerRadius { nw: r, ne: r, sw: 0, se: 0 } } else { CornerRadius { nw: 0, ne: 0, sw: r, se: r } };
        ui.painter().rect_filled(rect, corners, BG_ELEV);
        let y = if top { rect.bottom() } else { rect.top() };
        ui.painter().hline(rect.x_range(), y, Stroke::new(1.0, BORDER));
    }
}

/// Bouton de texte discret (zoom, vitesse).
fn text_button(ui: &mut Ui, text: &str, tip: &str, width: f32, color: Option<Color32>) -> Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(width, 32.0), Sense::click());
    let a11y = format!("{tip} : {text}");
    resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, &a11y));
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand).on_hover_text(tip);
    let h = motion::hover(ui.ctx(), resp.id, resp.hovered());
    let base = color.unwrap_or(*TEXT_DIM);
    if h > 0.0 {
        ui.painter().rect_filled(rect, CornerRadius::same(RADIUS_SM), BG_ELEV_2.gamma_multiply(h));
    }
    ui.painter().text(rect.center(), Align2::CENTER_CENTER, text, strong(12.5), motion::mix(base, TEXT, h));
    focus_ring(ui, &resp, RADIUS_SM);
    resp
}

/// Curseur horizontal (position, volume). Renvoie la valeur sous la souris tant qu'il est tenu.
#[allow(clippy::too_many_arguments)]
fn slider(ui: &mut Ui, label: &str, value: f64, max: f64, width: f32, overlay: bool, enabled: bool, show: impl Fn(f64) -> String) -> Option<(f64, Response)> {
    let (rect, resp) = ui.allocate_exact_size(vec2(width, 30.0), if enabled { Sense::click_and_drag() } else { Sense::hover() });
    resp.widget_info(|| WidgetInfo::slider(enabled, value, label));
    let line = Rect::from_center_size(rect.center(), vec2(rect.width() - 12.0, 4.0));
    let at = |x: f32| ((x - line.left()) / line.width().max(1.0)).clamp(0.0, 1.0) as f64 * max;
    let held = resp.dragged() || resp.is_pointer_button_down_on();
    let to = held.then(|| resp.interact_pointer_pos()).flatten().map(|p| at(p.x));
    let lit = motion::toward(ui.ctx(), resp.id.with("curseur"), held || resp.hovered(), 0.14);
    let line = Rect::from_center_size(line.center(), vec2(line.width(), 4.0 + 2.0 * lit));
    let k = (to.unwrap_or(value) / max).clamp(0.0, 1.0) as f32;
    let x = line.left() + line.width() * k;
    let back: Color32 = if overlay { ON_COLOR.gamma_multiply(0.3) } else { *BG_ELEV_2 };
    ui.painter().rect(line, CornerRadius::same(3), back, if overlay { Stroke::NONE } else { Stroke::new(1.0, BORDER) }, StrokeKind::Inside);
    ui.painter().rect_filled(Rect::from_min_max(line.min, pos2(x, line.bottom())), CornerRadius::same(3), ACCENT_HOVER);
    ui.painter().circle_filled(pos2(x, line.center().y), 5.0 + 2.0 * lit, ACCENT_HOVER);
    focus_ring(ui, &resp, RADIUS_SM);
    let tip = to.or_else(|| resp.hover_pos().map(|p| at(p.x)));
    let resp = match tip {
        Some(v) if enabled => resp.on_hover_text_at_pointer(show(v)),
        _ => resp,
    };
    to.map(|t| (t, resp))
}

/// Copie du média choisie par l'utilisateur (« Enregistrer sous »).
fn save_copy(ctx: &Context, item: &Item) -> Task<Result<Option<String>, String>> {
    let item = item.clone();
    Task::spawn(ctx, move || {
        let bytes = item.bytes()?;
        let ext = item.name.rsplit_once('.').map(|(_, e)| e.to_owned()).unwrap_or_default();
        let what = if item.kind == Kind::Video { "Vidéo" } else { "Image" };
        let saved = native::save_dialog("Enregistrer une copie", &item.name, (what, &[ext]), &bytes)?;
        Ok(saved.map(|p| format!("Enregistré : {}", p.file_name().unwrap_or_default().to_string_lossy())))
    })
}

/// Média illisible ici : la raison, et de quoi l'ouvrir ailleurs.
fn failure(ui: &mut Ui, stage: Rect, item: &Item, message: &str, jobs: &mut Vec<Task<Result<Option<String>, String>>>) {
    let area = Rect::from_center_size(stage.center(), vec2(stage.width().min(460.0), 190.0));
    let mut ui = ui.new_child(UiBuilder::new().scope_id(Id::unique("hector-viewer-failure")).max_rect(area).layout(Layout::top_down(Align::Center)));
    Frame::new().fill(*BG_ELEV).stroke(Stroke::new(1.0, BORDER)).corner_radius(RADIUS).inner_margin(Margin::same(20)).show(&mut ui, |ui| {
        ui.set_width(area.width() - 42.0);
        ui.spacing_mut().item_spacing.y = 10.0;
        icons::show(ui, if item.kind == Kind::Video { "film" } else { "image" }, 26.0, MUTED);
        ui.add(egui::Label::new(RichText::new(message).size(14.0).color(TEXT)).wrap());
        if let Some(p) = item.path().map(std::path::Path::to_path_buf) {
            if Btn::primary("Ouvrir avec l’application par défaut").icon("external-link").show(ui).clicked() {
                jobs.push(Task::spawn(ui.ctx(), move || native::open_path(&p).map(|_| None)));
            }
        } else if !matches!(item.source, Source::File(_)) && Btn::primary("Enregistrer une copie…").icon("download").show(ui).clicked() {
            jobs.push(save_copy(ui.ctx(), item));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stage() -> Rect {
        Rect::from_min_size(pos2(100.0, 50.0), vec2(800.0, 600.0))
    }

    #[test]
    fn an_image_fits_without_being_enlarged() {
        assert_eq!(View::fit(vec2(100.0, 50.0), stage(), 1.0), 1.0, "petite image : taille réelle");
        let k = View::fit(vec2(4000.0, 1000.0), stage(), 1.0);
        assert!((k - 768.0 / 4000.0).abs() < 1e-5);
        assert!(View::fit(vec2(24.0, 24.0), stage(), f32::INFINITY) > 20.0, "vectorielle : remplit la scène");
    }

    #[test]
    fn zoom_keeps_the_point_under_the_pointer() {
        let size = vec2(4000.0, 3000.0);
        let fit = View::fit(size, stage(), 1.0);
        let mut v = View::new(size, fit);
        let p = pos2(300.0, 250.0);
        let before = v.image_point(stage(), p);
        v.zoom_to(stage(), Some(1.0), p);
        let mut steps = 0;
        while v.step(size, stage(), fit, 1.0 / 60.0, true) {
            let now = v.image_point(stage(), p);
            assert!((now - before).length() < 1.0, "{now:?} ≠ {before:?}");
            steps += 1;
            assert!(steps < 200, "le zoom doit se poser");
        }
        assert_eq!(v.scale, 1.0);
        assert!(steps > 5, "zoom adouci");
        // « Réduites » : tout de suite.
        v.zoom_to(stage(), None, p);
        assert!(!v.step(size, stage(), fit, 1.0 / 60.0, false));
        assert_eq!((v.scale, v.center), (fit, size / 2.0));
    }

    #[test]
    fn panning_stops_at_the_edges() {
        let size = vec2(2000.0, 300.0);
        let mut v = View::new(size, 1.0);
        v.target = Some(1.0);
        v.pan(vec2(10_000.0, 10_000.0));
        v.step(size, stage(), 0.4, 0.016, false);
        let r = v.rect(size, stage());
        assert_eq!(r.left(), stage().left(), "bord gauche collé");
        assert_eq!(r.center().y, stage().center().y, "plus petite que la scène en hauteur : centrée");
    }

    #[test]
    fn zoom_is_bounded_and_snaps_to_fit() {
        assert_eq!(zoom_target(0.505, 0.5, 1.0), None);
        assert_eq!(zoom_target(1000.0, 0.5, 1.0), Some(ZOOM_MAX));
        assert_eq!(zoom_target(0.0001, 0.5, 1.0), Some(0.05));
        assert_eq!((rate_label(1.0), rate_label(1.25)), ("1×".into(), "1,25×".into()));
    }

    #[test]
    fn keys_map_to_actions() {
        assert_eq!(act_of(Key::Escape), Some(Act::Close));
        assert_eq!(act_of(Key::Space), Some(Act::PlayPause));
        assert_eq!(act_of(Key::Tab), None, "Tab reste au focus");
        assert_eq!(act_of(Key::Enter), None);
    }
}
