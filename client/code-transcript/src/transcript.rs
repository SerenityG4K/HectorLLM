//! Conteneur défilant de la transcription (`Transcript.jsx`) : suit le bas pendant un
//! tour sauf si l'utilisateur remonte (bouton pour revenir), recolle en bas à chaque
//! nouvelle demande ou session, ne rend d'abord que les 120 derniers messages des
//! longues sessions (les précédents à la demande), indicateur de travail en bas.
//!
//! Mouvement : à l'ouverture d'une session, ses derniers messages montent en cascade ;
//! ensuite chaque nouveau message (demande, réponse, notice) arrive en fondu.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};

use egui::{Align, CornerRadius, CursorIcon, FontId, Id, Layout, Rect, Role, ScrollArea, Sense, Ui, UiBuilder, WidgetInfo, pos2, vec2};
use hector_code_model::format::{find_block, last_user_time, plural};
use hector_code_model::{Block, CodeState, Message, MessageKind, Role as MsgRole, ToolStatus};
use hector_core::heights::{Heights, Place, guess_text};
use hector_core::motion::{self, Arrivals};
use hector_core::theme::*;
use hector_core::icons;
use hector_core::util::now_ms;
use hector_core::widgets::{self, Key, focus_ring};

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
    /// Hauteur de chaque message : loin de la zone visible, il n'est pas dessiné, sa place est
    /// réservée.
    heights: Heights,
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
            heights: Heights::default(),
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

/// Hauteur probable d'un message, en attendant de le mesurer (outils repliés).
fn guess(m: &Message, width: f32) -> f32 {
    let blocks: f32 = m.blocks.iter().map(|b| if let Block::Text(t) = b { guess_text(t, width, 24.0) + 12.0 } else { 42.0 }).sum();
    if blocks > 0.0 { blocks } else { 40.0 + guess_text(&m.content, width * 0.8, 23.0) }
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

/// `compact` : petite vue en lecture seule (`transcript_mini`), marges réduites.
pub(crate) fn show(ui: &mut Ui, view: &mut TranscriptView, ctx: &TranscriptCtx<'_>, compact: bool) -> Vec<TranscriptAction> {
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
        // Sans les tâches, pas de bouton « Arrêter » : la petite vue ne fait que montrer.
        shells: if compact { &[] } else { &state.shells },
        tasks: if compact { &[] } else { &state.tasks },
        now_ms: now,
        time,
        actions: Vec::new(),
        animate: false,
        tick: false,
        images: &mut view.images,
        clocks: &mut view.clocks,
        compact,
    };
    let mut show_older = None;
    // Marges : côtés, haut, bas.
    let (side, above, below) = if compact { (12.0, 10.0, 12.0) } else { (28.0, 22.0, 28.0) };

    ui.painter().rect_filled(ui.available_rect_before_wrap(), CornerRadius::ZERO, BG);
    let area = ScrollArea::vertical().id_salt(base).auto_shrink([false, false]).stick_to_bottom(running).animated(false);
    let out = view.heights.area(ui, area).show(ui, |ui| {
            let full = ui.available_width();
            let col_w = (full.min(MAX_WIDTH) - 2.0 * side).max(120.0);
            let left = (full - col_w) / 2.0;
            ui.add_space(above);
            let top = ui.cursor().min;
            let col = Rect::from_min_size(pos2(ui.max_rect().left() + left, top.y), vec2(col_w, f32::INFINITY));
            ui.scope_builder(UiBuilder::new().max_rect(col).layout(Layout::top_down(Align::Min)), |ui| {
                ui.spacing_mut().item_spacing = vec2(8.0, 16.0);
                let log = ui.push_id(base.with("log"), |ui| {
                    if start > 0 && !compact {
                        show_older = older_button(ui, base, start).then(|| start.saturating_sub(WINDOW));
                    }
                    if list.is_empty() && !running && !compact {
                        empty_state(ui, ctx.agent, state.session.as_ref().is_some_and(|s| s.scratch));
                    }
                    // Sans technologie d'assistance (arbre d'accessibilité non construit), les
                    // messages loin de la zone visible ne sont pas redessinés : leur place est
                    // réservée d'après leur dernière hauteur. Le message vivant l'est toujours.
                    let cull = hector_core::widgets::may_cull(ui);
                    let width = ui.available_width();
                    view.heights.begin(ui, cull, force, list[start..].iter().map(|m| m.id.as_str()));
                    let draw = |ui: &mut Ui, env: &mut Env<'_>, i: usize, is_live: bool| {
                        let m = &list[i];
                        ui.spacing_mut().item_spacing = vec2(8.0, 6.0);
                        match m.role {
                            MsgRole::User => user_message(ui, env, m, is_live, running),
                            MsgRole::Assistant => assistant_message(ui, env, m, is_live),
                            MsgRole::System => {
                                let auto = m.kind == MessageKind::Compact && !is_manual_compact(i.checked_sub(1).map(|p| &list[p]));
                                system_message(ui, env, m, auto);
                            }
                            MsgRole::Other(_) => {}
                        }
                    };
                    for (i, m) in list.iter().enumerate().skip(start) {
                        if !renders(m) {
                            continue;
                        }
                        let is_live = live == Some(i);
                        let sig = message_sig(m, width);
                        // Enregistré même sauté : revenu à l'écran, il n'entre pas comme un nouveau.
                        let arrival = view.arrivals.get(&m.id, time, is_live);
                        let top = ui.cursor().min.y;
                        if let Place::Reserve(h) = view.heights.place(i, &m.id, sig, top, is_live, || guess(m, width)) {
                            ui.allocate_space(vec2(width, h));
                            continue;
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
                            let ((), painted) = motion::record(ui, opacity, |ui| draw(ui, &mut env, i, is_live));
                            painted.transform(ui.ctx(), motion::offset(vec2(0.0, rise)));
                        });
                        view.heights.drawn(&m.id, sig, top, r.response.rect.height(), || guess(m, width));
                    }
                    // Messages dont la place n'est que devinée : quelques-uns à chaque image.
                    view.heights.measure(ui, width, |ui, i| {
                        ui.push_id(("ct-msg", &list[i].id, i), |ui| draw(ui, &mut env, i, false));
                        (list[i].id.clone(), message_sig(&list[i], width))
                    });
                });
                let label = "Transcription de la session";
                log.response.widget_info(|| WidgetInfo::labeled(Role::Log, true, label));
                if running {
                    ui.add_space(2.0);
                    running_indicator(ui, &mut env, indicator_start, waiting);
                }
            });
            ui.add_space(below);
            if force {
                ui.scroll_to_cursor(Some(Align::BOTTOM));
            }
        });

    view.heights.end(ui, &out);

    // Distance au bas.
    let max = (out.content_size.y - out.inner_rect.height()).max(0.0);
    let dist = max - out.state.clamped_offset().y;
    view.at_bottom = dist <= BOTTOM_EPS || force;
    view.away = dist > LEAVE_DIST && !force;
    if let Some(next) = show_older {
        view.window = Some((first, if next > 0 { list[next].id.clone() } else { String::new() }));
    }
    let label = if running { "Suivre la progression" } else { "Aller en bas" };
    if widgets::jump_button(ui, base.with("jump"), out.inner_rect, egui::Align2::CENTER_BOTTOM, view.away, label) {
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
