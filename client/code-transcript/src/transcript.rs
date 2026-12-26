//! Conteneur défilant de la transcription (`Transcript.jsx`) : suit le bas pendant un
//! tour sauf si l'utilisateur remonte (bouton pour revenir), recolle en bas à chaque
//! nouvelle demande ou session, ne rend d'abord que les 120 derniers messages des
//! longues sessions (les précédents à la demande), indicateur de travail en bas.
//!
//! Mouvement : à l'ouverture d'une session, ses derniers messages montent en cascade ;
//! ensuite chaque nouveau message (demande, réponse, notice) arrive en fondu.

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};

use egui::{Align, CornerRadius, CursorIcon, FontId, Id, Layout, Rect, Response, Role, ScrollArea, Sense, Ui, UiBuilder, WidgetInfo, pos2, vec2};
use hector_code_model::format::{find_block, last_user_time, plural};
use hector_code_model::{Block, CodeState, Message, MessageKind, Role as MsgRole, ToolStatus};
use hector_core::motion::{self, Arrivals};
use hector_core::theme::*;
use hector_core::icons;
use hector_core::util::now_ms;
use hector_core::widgets::{Key, focus_ring};

use crate::env::{Clocks, Env, ImageCache};
use crate::message::*;
use crate::style::*;
use crate::{TranscriptAction, TranscriptCtx};

/// Messages rendus d'emblée, puis par tranches.
pub(crate) const WINDOW: usize = 120;
/// Distance au bas au-delà de laquelle l'utilisateur a quitté le bas (bouton de retour).
const LEAVE_DIST: f32 = 64.0;
/// « Tout en bas ».
const BOTTOM_EPS: f32 = 8.0;

static SALT: AtomicU64 = AtomicU64::new(1);

/// État d'affichage conservé d'une image à l'autre (blocs dépliés, suivi du bas…).
pub struct TranscriptView {
    /// Sel des identifiants d'interface : une nouvelle vue (ou `reset`) oublie
    /// dépliages et défilement.
    pub(crate) salt: u64,
    /// Premier message affiché, épinglé par id : (premier message de la liste, ancre ;
    /// ancre vide = depuis le début).
    window: Option<(Option<String>, String)>,
    prev_first: Option<Option<String>>,
    prev_last_user: Option<String>,
    prev_sig: u64,
    force_bottom: bool,
    at_bottom: bool,
    away: bool,
    /// Apparition de l'indicateur de travail (ms).
    running_since: Option<i64>,
    pub(crate) images: ImageCache,
    pub(crate) clocks: Clocks,
    /// Hauteur rendue de chaque message (empreinte du contenu et de la largeur, hauteur) :
    /// un message loin de la zone visible n'est pas redessiné, sa place est réservée.
    heights: HashMap<String, (u64, f32)>,
    /// Arrivées des messages (cascade à l'ouverture, entrée des nouveaux).
    arrivals: Arrivals,
}

impl Default for TranscriptView {
    fn default() -> Self {
        TranscriptView {
            salt: SALT.fetch_add(1, Ordering::Relaxed),
            window: None,
            prev_first: None,
            prev_last_user: None,
            prev_sig: 0,
            force_bottom: true,
            at_bottom: true,
            away: false,
            running_since: None,
            images: ImageCache::default(),
            clocks: Clocks::default(),
            heights: HashMap::new(),
            arrivals: Arrivals::default(),
        }
    }
}

impl TranscriptView {
    /// À appeler quand la session active change (oublie dépliages et défilement).
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Ramène la vue en bas à la prochaine image (et reprend le suivi).
    pub fn scroll_to_bottom(&mut self) {
        self.force_bottom = true;
    }

    /// L'utilisateur a quitté le bas (le bouton « Aller en bas » est affiché).
    pub fn is_away(&self) -> bool {
        self.away
    }
}

/// Index du message « vivant » : dernier assistant après la dernière demande (ou
/// cette demande si c'est une commande « ! » en cours) ; les messages système qui
/// suivent sont ignorés.
pub(crate) fn live_index(list: &[Message], running: bool) -> Option<usize> {
    if !running {
        return None;
    }
    for (i, m) in list.iter().enumerate().rev() {
        if m.role == MsgRole::System {
            continue;
        }
        return (m.role == MsgRole::Assistant || (m.role == MsgRole::User && m.kind == MessageKind::Bash)).then_some(i);
    }
    None
}

/// Demande en attente d'après le bloc « waiting » du message vivant.
pub(crate) fn waiting_kind(live: Option<&Message>) -> Option<Waiting> {
    let m = live?;
    let b = find_block(&m.blocks, &|b| b.status == ToolStatus::Waiting)?;
    Some(match b.name.as_str() {
        "AskUserQuestion" => Waiting::Question,
        "ExitPlanMode" => Waiting::Plan,
        _ => Waiting::Permission,
    })
}

/// Premier message rendu (fenêtre des longues sessions) et nouvelle ancre à épingler.
pub(crate) fn window_start(list: &[Message], pinned: Option<&(Option<String>, String)>, live: Option<usize>) -> (usize, Option<(Option<String>, String)>) {
    let first = list.first().map(|m| m.id.clone());
    let pinned = pinned.filter(|(f, _)| *f == first);
    let pinned_index = pinned.and_then(|(_, a)| (!a.is_empty()).then(|| list.iter().position(|m| m.id == *a)).flatten());
    let valid = pinned.is_some_and(|(_, a)| a.is_empty() || pinned_index.is_some());
    let mut start = if valid {
        pinned_index.unwrap_or(0)
    } else if list.len() > WINDOW {
        list.len() - WINDOW
    } else {
        0
    };
    if let Some(l) = live {
        start = start.min(l);
    }
    let repin = (!valid && !list.is_empty()).then(|| (first, if start > 0 { list[start].id.clone() } else { String::new() }));
    (start, repin)
}

/// Le message dessine-t-il quelque chose ? (évite des espacements vides)
fn renders(m: &Message) -> bool {
    match m.role {
        MsgRole::User => true,
        MsgRole::Assistant => !m.blocks.is_empty() || !m.content.is_empty() || m.error.as_deref().is_some_and(|e| !e.trim().is_empty()),
        MsgRole::System => m.kind == MessageKind::Compact || !m.content.trim().is_empty() || m.error.is_some() || m.extra.contains_key("text"),
        MsgRole::Other(_) => false,
    }
}

/// Empreinte de ce qui fait varier la hauteur d'un message.
fn message_sig(m: &Message, width: f32) -> u64 {
    fn tool(t: &hector_code_model::ToolBlock, h: &mut DefaultHasher) {
        (t.status.id(), t.output.as_ref().map(String::len), t.error.as_ref().map(String::len), t.live_output.as_ref().map(String::len)).hash(h);
        (t.display.is_some(), t.preview.is_some(), t.input.as_object().map_or(0, |o| o.len()), t.children.len()).hash(h);
        for c in &t.children {
            tool(c, h);
        }
    }
    let mut h = DefaultHasher::new();
    (width.round() as i64, &m.id, m.kind.id(), m.content.len(), m.display.as_ref().map(String::len), m.error.as_ref().map(String::len)).hash(&mut h);
    (m.attachments.len(), m.optimistic, m.level.id(), m.markdown, m.blocks.len(), m.author.as_ref().map(String::len)).hash(&mut h);
    for b in &m.blocks {
        match b {
            Block::Text(t) => t.len().hash(&mut h),
            Block::Tool(t) => tool(t, &mut h),
            Block::Other(_) => 0u8.hash(&mut h),
        }
    }
    h.finish()
}

/// Un message de hauteur connue est-il assez loin de la zone visible pour être sauté ?
pub(crate) fn far_from_view(top: f32, height: f32, clip: Rect) -> bool {
    let margin = clip.height().max(200.0);
    top + height < clip.top() - margin || top > clip.bottom() + margin
}

/// Empreinte légère de la liste (changement de contenu hors tour).
fn list_sig(list: &[Message]) -> u64 {
    let mut h = DefaultHasher::new();
    list.len().hash(&mut h);
    if let Some(m) = list.last() {
        m.id.hash(&mut h);
        m.blocks.len().hash(&mut h);
        m.content.len().hash(&mut h);
        for b in &m.blocks {
            match b {
                Block::Text(t) => t.len().hash(&mut h),
                Block::Tool(t) => (t.status.id(), t.output.as_ref().map(String::len), t.children.len()).hash(&mut h),
                Block::Other(_) => {}
            }
        }
    }
    h.finish()
}

pub(crate) fn show(ui: &mut Ui, view: &mut TranscriptView, ctx: &TranscriptCtx<'_>) -> Vec<TranscriptAction> {
    let state: &CodeState = ctx.state;
    let list = &state.messages;
    let running = state.running;
    let now = now_ms();
    let time = ui.input(|i| i.time);

    let live = live_index(list, running);
    let waiting = waiting_kind(live.map(|i| &list[i]));
    if running {
        view.running_since.get_or_insert(now);
    } else {
        view.running_since = None;
    }
    let indicator_start = {
        let mounted = view.running_since.unwrap_or(now);
        last_user_time(list, now).map_or(mounted, |s| s.min(mounted))
    };

    // Fenêtre de rendu.
    let (start, repin) = window_start(list, view.window.as_ref(), live);
    if let Some(r) = repin {
        view.window = Some(r);
    }

    // Recoller en bas : nouvelle session, nouvelle demande, contenu changé alors
    // qu'on était en bas (relecture après un tour), ou bouton « Aller en bas ».
    let first = list.first().map(|m| m.id.clone());
    let last_user = list.iter().rev().find(|m| m.role == MsgRole::User).map(|m| m.id.clone());
    let sig = list_sig(list);
    let mut force = std::mem::take(&mut view.force_bottom);
    if view.prev_first.as_ref() != Some(&first) || view.prev_last_user != last_user {
        force = true;
    }
    if sig != view.prev_sig && view.at_bottom && !running {
        force = true;
    }
    view.prev_first = Some(first.clone());
    view.prev_last_user = last_user;
    view.prev_sig = sig;

    let base = Id::unique(("ct-transcript", view.salt));
    view.arrivals.begin(view.salt);
    let total = list.len();
    let mut env = Env {
        root: ctx.root,
        agent: ctx.agent,
        shells: &state.shells,
        tasks: &state.tasks,
        now_ms: now,
        time,
        actions: Vec::new(),
        animate: false,
        tick: false,
        images: &mut view.images,
        clocks: &mut view.clocks,
    };
    let mut show_older = None;

    ui.painter().rect_filled(ui.available_rect_before_wrap(), CornerRadius::ZERO, BG);
    let out = ScrollArea::vertical()
        .id_salt(base)
        .auto_shrink([false, false])
        .stick_to_bottom(running)
        .animated(false)
        .show(ui, |ui| {
            let full = ui.available_width();
            let col_w = (full.min(MAX_WIDTH) - 56.0).max(120.0);
            let left = (full - col_w) / 2.0;
            ui.add_space(22.0);
            let top = ui.cursor().min;
            let col = Rect::from_min_size(pos2(ui.max_rect().left() + left, top.y), vec2(col_w, f32::INFINITY));
            ui.scope_builder(UiBuilder::new().max_rect(col).layout(Layout::top_down(Align::Min)), |ui| {
                ui.spacing_mut().item_spacing = vec2(8.0, 16.0);
                let log = ui.push_id(base.with("log"), |ui| {
                    if start > 0 {
                        show_older = older_button(ui, base, start).then(|| start.saturating_sub(WINDOW));
                    }
                    if list.is_empty() && !running {
                        empty_state(ui, ctx.agent, state.session.as_ref().is_some_and(|s| s.scratch));
                    }
                    // Sans technologie d'assistance (arbre d'accessibilité non construit), les
                    // messages loin de la zone visible ne sont pas redessinés : leur place est
                    // réservée d'après leur dernière hauteur. Le message vivant l'est toujours.
                    let cull = hector_core::widgets::may_cull(ui);
                    let clip = ui.clip_rect();
                    let width = ui.available_width();
                    for (i, m) in list.iter().enumerate().skip(start) {
                        if !renders(m) {
                            continue;
                        }
                        let is_live = live == Some(i);
                        let sig = message_sig(m, width);
                        // Enregistré même sauté : revenu à l'écran, il n'entre pas comme un nouveau.
                        let arrival = view.arrivals.get(&m.id, time, is_live);
                        if cull && !is_live {
                            if let Some(&(s, h)) = view.heights.get(&m.id) {
                                if s == sig && far_from_view(ui.cursor().min.y, h, clip) {
                                    ui.allocate_space(vec2(width, h));
                                    continue;
                                }
                            }
                        }
                        // Entrée : cascade au premier affichage, fondu pour un nouveau message.
                        let (opacity, rise) = if arrival.initial && total - 1 - i >= 6 {
                            // Plus haut (hors de la vue, qui part du bas) : déjà en place.
                            (1.0, 0.0)
                        } else if arrival.initial {
                            let delay = (4 - (total - 1 - i).min(4)) as f32 * 0.03;
                            let t = motion::progress(ui.ctx(), arrival.start, delay, motion::ENTER);
                            ((t * 1.8).min(1.0), 10.0 * (1.0 - motion::ease::emphasized(t)))
                        } else {
                            let delay = if m.role == MsgRole::User { 0.0 } else { 0.05 };
                            let t = motion::progress(ui.ctx(), arrival.start, delay, motion::ENTER);
                            let dy = if m.role == MsgRole::User { 14.0 } else { 8.0 };
                            ((t * 1.8).min(1.0), dy * (1.0 - motion::ease::emphasized(t)))
                        };
                        let r = ui.push_id(("ct-msg", &m.id, i), |ui| {
                            ui.spacing_mut().item_spacing = vec2(8.0, 6.0);
                            let ((), painted) = motion::record(ui, opacity, |ui| match m.role {
                                MsgRole::User => user_message(ui, &mut env, m, is_live, running),
                                MsgRole::Assistant => assistant_message(ui, &mut env, m, is_live),
                                MsgRole::System => {
                                    let auto = m.kind == MessageKind::Compact && !is_manual_compact(i.checked_sub(1).map(|p| &list[p]));
                                    system_message(ui, &mut env, m, auto);
                                }
                                MsgRole::Other(_) => {}
                            });
                            painted.transform(ui.ctx(), motion::offset(vec2(0.0, rise)));
                        });
                        view.heights.insert(m.id.clone(), (sig, r.response.rect.height()));
                    }
                });
                let label = "Transcription de la session";
                log.response.widget_info(|| WidgetInfo::labeled(Role::Log, true, label));
                if running {
                    ui.add_space(2.0);
                    running_indicator(ui, &mut env, indicator_start, waiting);
                }
            });
            ui.add_space(28.0);
            if force {
                ui.scroll_to_cursor(Some(Align::BOTTOM));
            }
        });

    // Distance au bas.
    let max = (out.content_size.y - out.inner_rect.height()).max(0.0);
    let dist = max - out.state.clamped_offset().y;
    view.at_bottom = dist <= BOTTOM_EPS || force;
    view.away = dist > LEAVE_DIST && !force;
    if let Some(next) = show_older {
        view.window = Some((first, if next > 0 { list[next].id.clone() } else { String::new() }));
    }
    if jump_button(ui, base, out.inner_rect, view.away, running) {
        view.force_bottom = true;
        ui.ctx().request_repaint();
    }

    let env_animate = env.animate;
    let env_tick = env.tick;
    let actions = std::mem::take(&mut env.actions);
    drop(env);
    if env_animate {
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(50));
    } else if env_tick || running {
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(500));
    }
    actions
}

/// « Afficher N messages précédents » (`.ct-older`). Renvoie vrai au clic.
fn older_button(ui: &mut Ui, base: Id, start: usize) -> bool {
    let label = format!("Afficher {}", plural(start.min(WINDOW) as i64, "message précédent", "messages précédents"));
    let note = plural(start as i64, "message masqué", "messages masqués");
    let lg = ui.fonts_mut(|f| f.layout_no_wrap(label.clone(), FontId::proportional(NOTE), *TEXT));
    let ng = ui.fonts_mut(|f| f.layout_no_wrap(note.clone(), FontId::proportional(NOTE), *TEXT_DIM));
    let btn_w = 12.0 + 14.0 + 6.0 + lg.size().x + 12.0;
    let total = btn_w + 10.0 + ng.size().x;
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 28.0), Sense::hover());
    let x0 = rect.center().x - total / 2.0;
    let btn = Rect::from_min_size(pos2(x0, rect.top() + 1.0), vec2(btn_w, 26.0));
    let resp = ui.interact(btn, base.with("older"), Sense::click());
    resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, &label));
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    let h = motion::hover(ui.ctx(), resp.id, resp.hovered());
    let face = Key::outlined(h).paint(ui.painter(), btn, Key::press(ui, &resp, true), true);
    icons::paint_centered(ui, pos2(btn.left() + 12.0 + 7.0, face.center().y), 14.0, "chevron-up", TEXT);
    ui.painter().galley(pos2(btn.left() + 32.0, face.center().y - lg.size().y / 2.0), lg, *TEXT);
    let note_rect = Rect::from_min_size(pos2(btn.right() + 10.0, btn.center().y - ng.size().y / 2.0), ng.size());
    ui.painter().galley(note_rect.min, ng, *TEXT_DIM);
    let nr = ui.interact(note_rect, base.with("older-note"), Sense::hover());
    nr.widget_info(|| WidgetInfo::labeled(Role::Label, true, &note));
    focus_ring(ui, &resp, RADIUS_SM);
    resp.clicked()
}

/// Bouton flottant « Suivre la progression » / « Aller en bas » (`.ct-jump`).
/// Il monte en fondu quand l'utilisateur quitte le bas (`away`) et repart de même ; il ne
/// se clique que présent.
fn jump_button(ui: &mut Ui, base: Id, area: Rect, away: bool, running: bool) -> bool {
    let id = base.with("jump");
    let shown = motion::toward(ui.ctx(), id.with("shown"), away, motion::BASE);
    if shown <= 0.0 {
        return false;
    }
    let label = if running { "Suivre la progression" } else { "Aller en bas" };
    let g = ui.fonts_mut(|f| f.layout_no_wrap(label.to_owned(), FontId::proportional(NOTE), *TEXT));
    let w = 12.0 + 14.0 + 6.0 + g.size().x + 12.0;
    let rect = Rect::from_min_size(pos2(area.center().x - w / 2.0, area.bottom() - 14.0 - 30.0), vec2(w, 30.0));
    let resp = away.then(|| {
        let resp = ui.interact(rect, id, Sense::click());
        resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, label));
        resp.on_hover_cursor(CursorIcon::PointingHand)
    });
    let h = motion::hover(ui.ctx(), id, resp.as_ref().is_some_and(Response::hovered));
    let press = motion::press(ui.ctx(), id, resp.as_ref().is_some_and(Response::is_pointer_button_down_on));
    let ((), painted) = motion::record(ui, shown, |ui| {
        ui.painter().add(Elevation::Raised.shadow().as_shape(rect, CornerRadius::same(RADIUS_SM)));
        let face = Key::outlined(h).paint(ui.painter(), rect, press, true);
        icons::paint_centered(ui, pos2(rect.left() + 12.0 + 7.0, face.center().y), 14.0, "chevron-down", TEXT);
        ui.painter().galley(pos2(rect.left() + 32.0, face.center().y - g.size().y / 2.0), g, *TEXT);
    });
    painted.transform(ui.ctx(), motion::offset(vec2(0.0, 8.0 * (1.0 - shown))));
    let Some(resp) = resp else { return false };
    focus_ring(ui, &resp, RADIUS_SM);
    resp.clicked()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn m(v: serde_json::Value) -> Message {
        Message::from_value(&v).unwrap()
    }

    #[test]
    fn live_message_is_the_last_assistant_or_bang() {
        let list = vec![
            m(json!({"id":"u1","role":"user","kind":"prompt","content":"a"})),
            m(json!({"id":"a1","role":"assistant","blocks":[]})),
            m(json!({"id":"n","role":"system","kind":"notice","content":"x"})),
        ];
        assert_eq!(live_index(&list, true), Some(1));
        assert_eq!(live_index(&list, false), None);
        let list = vec![m(json!({"id":"u1","role":"user","kind":"bash","content":"!ls"}))];
        assert_eq!(live_index(&list, true), Some(0));
        let list = vec![m(json!({"id":"u1","role":"user","kind":"prompt","content":"a"}))];
        assert_eq!(live_index(&list, true), None, "demande pas encore suivie d'une réponse");
    }

    #[test]
    fn waiting_kind_from_the_waiting_block() {
        let a = m(json!({"id":"a","role":"assistant","blocks":[{"type":"tool","id":"t","name":"ExitPlanMode","status":"waiting"}]}));
        assert_eq!(waiting_kind(Some(&a)), Some(Waiting::Plan));
        let a = m(json!({"id":"a","role":"assistant","blocks":[{"type":"tool","id":"t","name":"Write","status":"waiting"}]}));
        assert_eq!(waiting_kind(Some(&a)), Some(Waiting::Permission));
        let a = m(json!({"id":"a","role":"assistant","blocks":[{"type":"tool","id":"t","name":"Write","status":"running"}]}));
        assert_eq!(waiting_kind(Some(&a)), None);
    }

    #[test]
    fn culling_keeps_a_margin_around_the_view() {
        let clip = Rect::from_min_max(pos2(0.0, 1000.0), pos2(800.0, 1600.0));
        assert!(!far_from_view(1200.0, 100.0, clip), "visible");
        assert!(!far_from_view(500.0, 100.0, clip), "dans la marge au-dessus");
        assert!(far_from_view(100.0, 200.0, clip), "loin au-dessus");
        assert!(!far_from_view(2100.0, 50.0, clip), "dans la marge au-dessous");
        assert!(far_from_view(2300.0, 50.0, clip), "loin au-dessous");
    }

    #[test]
    fn message_signature_follows_the_content() {
        let a = m(json!({"id":"a","role":"assistant","blocks":[{"type":"tool","id":"t","name":"Bash","status":"running"}]}));
        let mut b = a.clone();
        assert_eq!(message_sig(&a, 800.0), message_sig(&b, 800.0));
        assert_ne!(message_sig(&a, 800.0), message_sig(&a, 700.0), "largeur");
        if let Block::Tool(t) = &mut b.blocks[0] {
            t.status = ToolStatus::Success;
            t.output = Some("ok".into());
        }
        assert_ne!(message_sig(&a, 800.0), message_sig(&b, 800.0), "fin d'appel");
    }

    #[test]
    fn long_sessions_render_a_window() {
        let list: Vec<Message> = (0..300).map(|i| m(json!({"id": format!("m{i}"), "role":"user","content":"x"}))).collect();
        let (start, repin) = window_start(&list, None, None);
        assert_eq!(start, 180);
        let pin = repin.unwrap();
        assert_eq!(pin, (Some("m0".into()), "m180".into()));
        // Nouveaux messages : la fenêtre épinglée ne bouge pas.
        let mut more = list.clone();
        more.push(m(json!({"id":"m300","role":"user","content":"x"})));
        let (start, repin) = window_start(&more, Some(&pin), None);
        assert_eq!((start, repin), (180, None));
        // Ancre disparue (retour en arrière) : nouvel épinglage.
        let short: Vec<Message> = list[..150].to_vec();
        let (start, repin) = window_start(&short, Some(&pin), None);
        assert_eq!(start, 30);
        assert!(repin.is_some());
        // Le message vivant reste visible.
        assert_eq!(window_start(&list, Some(&pin), Some(100)).0, 100);
        // « Depuis le début ».
        assert_eq!(window_start(&list, Some(&(Some("m0".into()), String::new())), None).0, 0);
    }
}
