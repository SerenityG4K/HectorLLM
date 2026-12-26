//! « Répondre à une partie d'un message », comme dans les applis Claude et ChatGPT :
//! l'extrait sélectionné dans un message (fil du chat ou transcription d'Hector Code) se
//! joint à la saisie comme contexte — une carte au-dessus de la zone de texte, qu'on peut
//! retirer — au lieu d'être recopié dans le texte. À l'envoi, les extraits joints partent
//! en citations Markdown en tête du message (`compose`) : le modèle les lit comme le
//! contexte de la question, et l'interface les remontre en cartes dans la bulle de
//! l'utilisateur (`split`, `card`). Le serveur ne voit qu'un message ordinaire.
//!
//! egui gère déjà la sélection de texte des libellés ; il annonce l'extrait une fois
//! la sélection réglée (fin du glissement, double ou triple clic, Maj+clic) par
//! `OutputCommand::TextSelectionSettled`. On le relève dans la sortie de l'image, avec
//! le point où la sélection a commencé (l'appui, toujours sur le texte d'un message ;
//! le relâchement peut tomber à côté) : c'est lui qui dit à quel message l'extrait
//! appartient, donc quel message montre le bouton « Joindre comme contexte ». La zone
//! du message est retenue dès l'image de l'annonce, parmi les zones que les messages
//! demandent à [`in_rect`] : l'application ne redessine qu'à l'événement suivant, et un
//! clic droit fait sans bouger la souris arrive sans image entre les deux.
//!
//! egui n'annonce une sélection que si l'appui qui la commence change la sélection en
//! place ; or il replace l'ancienne là où il pose déjà le curseur : après un simple clic
//! dans un message (qui laisse une sélection vide), plus aucun surlignage du même fil
//! n'était annoncé. Le greffon efface donc la sélection d'egui à chaque appui du bouton
//! principal sans Maj, avant qu'egui ne le voie (ce qu'egui ferait de toute façon).
//!
//! Le relevé est un greffon (`Plugin::output_hook`) et non un rappel de fin d'image :
//! egui enregistre son greffon des rappels AVANT celui de la sélection, si bien qu'un
//! rappel lirait la sortie avant que la commande y soit (`Context::default`). Le crochet
//! de sortie, lui, voit l'image entière.
//!
//! Clic droit sur la sélection (comme dans l'appli Claude) : un menu « Joindre comme
//! contexte » · « Copier » s'ouvre au pointeur (`menu`). egui efface la sélection dès
//! qu'un bouton s'enfonce, clic droit compris ; le greffon retire donc de l'entrée
//! (`Plugin::input_hook`) l'appui et le relâchement du clic droit tombé dans le message
//! qui porte la sélection, avant qu'egui ne les voie : la sélection reste en surbrillance
//! pendant que le menu est ouvert, et le menu garde sa copie de l'extrait.

use egui::plugin::Plugin;
use egui::text::{LayoutJob, TextFormat, TextWrapping};
use egui::text_selection::LabelSelectionState;
use egui::containers::{PopupAnchor, PopupKind};
use egui::{
    Align, Color32, Context, CornerRadius, CursorIcon, Event, FullOutput, Id, Layout, OutputCommand, PointerButton, Popup, Pos2, RawInput, Rect, Role, Sense, Ui,
    WidgetInfo, pos2, vec2,
};

use crate::theme::*;
use crate::{icons, motion, widgets};

/// Libellé du bouton de citation et de l'entrée du menu du clic droit (les mêmes dans
/// les deux modes).
pub const ACTION: &str = "Joindre comme contexte";
/// Entrée « Copier » du menu du clic droit.
pub const COPY: &str = "Copier";
/// Icône du bouton de citation.
pub const ICON: &str = "reply";

/// Au-delà, l'extrait est coupé : une citation n'est pas une copie du message.
const MAX_CHARS: usize = 2000;

/// Extrait sélectionné dans un libellé, et l'endroit où la sélection a commencé.
#[derive(Clone, Debug, PartialEq)]
pub struct Picked {
    /// Texte sélectionné, tel que le rapporte egui (lignes jointes par `\n`).
    pub text: String,
    /// Point de départ de la sélection (l'appui qui l'a commencée, toujours sur le texte
    /// d'un message ; à défaut, la position du pointeur) : sert à retrouver le message.
    /// Le relâchement, lui, peut tomber hors du texte (sous le paragraphe).
    pub pos: Pos2,
    /// Zone du message qui porte la sélection : celle des zones citables de l'image
    /// (celles que demande [`in_rect`]) qui contient `pos`. Un clic droit qui y tombe
    /// ouvre le menu.
    area: Option<Rect>,
}

/// Menu du clic droit ouvert sur une sélection : sa copie de l'extrait (la sélection
/// tombe au clic sur une entrée), la position du clic.
#[derive(Clone, Debug)]
struct Menu {
    text: String,
    pos: Pos2,
    /// Le menu a été demandé à egui (`Popup::open_id`) : s'il n'est plus ouvert, il
    /// s'est fermé (Échap, clic ailleurs, entrée choisie).
    opened: bool,
}

fn menu_key() -> Id {
    Id::unique("hector-quote-menu")
}

fn popup_id() -> Id {
    menu_key().with("popup")
}

fn picked_key() -> Id {
    Id::unique("hector-quote-picked")
}

fn watch_key() -> Id {
    Id::unique("hector-quote-watching")
}

/// Zones des messages citables de l'image en cours (relevées par [`in_rect`]).
fn zones_key() -> Id {
    Id::unique("hector-quote-zones")
}

/// Greffon qui relève l'extrait annoncé par egui à la fin de chaque image.
#[derive(Default)]
struct Watcher {
    /// Un appui a eu lieu : l'extrait part au relâchement, sauf si egui en annonce
    /// un nouveau d'ici là. L'extrait survit donc à l'appui sur le bouton « Répondre
    /// à la sélection » — appui et relâchement tombent sur deux images, et egui
    /// désélectionne dès l'appui : sans cela le bouton disparaîtrait avant le clic.
    clear_on_release: bool,
    /// L'appui du clic droit a ouvert le menu et n'a pas été transmis à egui : son
    /// relâchement ne l'est pas non plus.
    swallow_release: bool,
    /// Position du dernier appui du bouton principal : le début de la sélection qu'egui
    /// annoncera (egui oublie l'origine de l'appui au relâchement).
    origin: Option<Pos2>,
}

impl Plugin for Watcher {
    fn debug_name(&self) -> &'static str {
        "hector-quote"
    }

    fn input_hook(&mut self, ctx: &Context, input: &mut RawInput) {
        // Un appui du bouton principal (sans Maj, qui étend la sélection) commence une
        // nouvelle sélection : on efface l'ancienne AVANT qu'egui ne voie l'appui. egui
        // l'effacerait de lui-même, mais en la replaçant là où il pose déjà le curseur,
        // si bien qu'il ne voit aucun changement et n'annonce jamais la sélection qui
        // suit (`TextSelectionSettled`) : après un simple clic dans un message, aucun
        // surlignage du même fil n'était relevé.
        let new_press = input.events.iter().any(|e| matches!(e, Event::PointerButton { button: PointerButton::Primary, pressed: true, modifiers, .. } if !modifiers.shift));
        if new_press && let Some(sel) = ctx.plugin_opt::<LabelSelectionState>() {
            let mut sel = sel.lock();
            if sel.has_selection() {
                sel.clear_selection();
            }
        }
        // Message qui porte la sélection (zone de l'image précédente) et extrait.
        let target = ctx.data(|d| d.get_temp::<Picked>(picked_key())).and_then(|p| p.area.map(|a| (p.text, a)));
        let mut swallow = self.swallow_release;
        input.events.retain(|e| {
            let Event::PointerButton { pos, button: PointerButton::Secondary, pressed, .. } = e else {
                return true;
            };
            if !*pressed {
                // Relâchement d'un clic droit retenu : retenu lui aussi.
                return !std::mem::take(&mut swallow);
            }
            match &target {
                Some((text, area)) if area.contains(*pos) => {
                    ctx.data_mut(|d| d.insert_temp(menu_key(), Menu { text: text.clone(), pos: *pos, opened: false }));
                    swallow = true;
                    false
                }
                _ => true,
            }
        });
        self.swallow_release = swallow;
    }

    fn output_hook(&mut self, ctx: &Context, output: &mut FullOutput) {
        // Menu fermé (Échap, clic ailleurs, entrée choisie) ou plus dessiné : oublié.
        if ctx.data(|d| d.get_temp::<Menu>(menu_key())).is_some_and(|m| m.opened) && !Popup::is_id_open(ctx, popup_id()) {
            ctx.data_mut(|d| d.remove::<Menu>(menu_key()));
        }
        // Zones citables de cette image : la suivante relèvera les siennes.
        let zones = ctx.data(|d| d.get_temp::<Vec<Rect>>(zones_key())).unwrap_or_default();
        ctx.data_mut(|d| d.remove::<Vec<Rect>>(zones_key()));
        // Début d'une sélection possible : l'appui du bouton principal (avant le relevé
        // ci-dessous, appui et relâchement pouvant tomber dans la même image).
        if let Some(at) = ctx.input(|i| i.pointer.primary_pressed().then(|| i.pointer.press_origin().or(i.pointer.latest_pos())).flatten()) {
            self.origin = Some(at);
        }
        // egui n'annonce l'extrait qu'une fois, la sélection réglée : on le retient.
        let settled = output.platform_output.commands.iter().rev().find_map(|c| match c {
            OutputCommand::TextSelectionSettled(t) => Some(t.clone()),
            _ => None,
        });
        if let Some(text) = settled.filter(|t| !t.trim().is_empty()) {
            let pos = self.origin.or_else(|| ctx.input(|i| i.pointer.latest_pos())).unwrap_or_default();
            // La zone du message est connue dès cette image : un clic droit fait aussitôt,
            // sans bouger la souris (donc sans image entre les deux), ouvre le menu.
            let area = zones.iter().copied().find(|z| z.contains(pos));
            ctx.data_mut(|d| d.insert_temp(picked_key(), Picked { text, pos, area }));
            self.clear_on_release = false;
            // Le bouton « Joindre comme contexte » paraît sans attendre un mouvement.
            ctx.request_repaint();
            return;
        }
        let (pressed, released, down) = ctx.input(|i| (i.pointer.any_pressed(), i.pointer.any_released(), i.pointer.any_down()));
        self.clear_on_release |= pressed;
        // Plus de sélection (Échap, défilement hors champ), ou un clic qui n'a rien
        // sélectionné (simple clic dans un message) : plus de citation.
        let alive = ctx.plugin_opt::<LabelSelectionState>().is_some_and(|p| p.lock().has_selection());
        if (!alive && !down) || (released && self.clear_on_release) {
            ctx.data_mut(|d| d.remove::<Picked>(picked_key()));
            self.clear_on_release = false;
        }
    }
}

/// Installe le relevé de la sélection (une seule fois par contexte).
///
/// Appelé par [`crate::install`] au démarrage ; les lectures l'appellent aussi, pour
/// qu'un contexte monté à part (tests, fenêtre isolée) relève quand même la sélection.
pub fn install(ctx: &Context) {
    if ctx.data(|d| d.get_temp::<bool>(watch_key())).unwrap_or(false) {
        return;
    }
    ctx.data_mut(|d| d.insert_temp(watch_key(), true));
    ctx.add_plugin(Watcher::default());
}

/// Extrait sélectionné dans les libellés, s'il y en a un.
pub fn picked(ctx: &Context) -> Option<Picked> {
    install(ctx);
    ctx.data(|d| d.get_temp::<Picked>(picked_key()))
}

/// Extrait sélectionné à l'intérieur de `rect` (zone d'un message), s'il y en a un.
///
/// `rect` est en coordonnées de l'écran, comme la position relevée du pointeur.
/// Retient aussi `rect` comme la zone du message qui porte la sélection : un clic droit
/// qui y tombe ouvre le menu (« Joindre comme contexte », « Copier »).
pub fn in_rect(ctx: &Context, rect: Rect) -> Option<String> {
    ctx.data_mut(|d| d.get_temp_mut_or_default::<Vec<Rect>>(zones_key()).push(rect));
    let p = picked(ctx).filter(|p| rect.contains(p.pos))?;
    if p.area != Some(rect) {
        ctx.data_mut(|d| d.insert_temp(picked_key(), Picked { area: Some(rect), ..p.clone() }));
    }
    Some(p.text)
}

/// Menu du clic droit sur la sélection, s'il a été ouvert dans `rect` (zone d'un
/// message, en coordonnées de l'écran) : « Joindre comme contexte » (si `can_join`)
/// et « Copier ». Renvoie l'extrait quand on choisit de le joindre.
///
/// À appeler à chaque image pour chaque message qui peut être cité, comme [`in_rect`] :
/// le menu se dessine au-dessus de tout, à la position du clic.
pub fn menu(ui: &Ui, rect: Rect, can_join: bool) -> Option<String> {
    let ctx = ui.ctx().clone();
    let mut m = ctx.data(|d| d.get_temp::<Menu>(menu_key())).filter(|m| rect.contains(m.pos))?;
    if !m.opened {
        // Nouveau clic droit (ou un autre, ailleurs dans le message) : le menu s'ouvre là.
        Popup::open_id(&ctx, popup_id());
        m.opened = true;
        ctx.data_mut(|d| d.insert_temp(menu_key(), m.clone()));
    }
    let mut joined = None;
    let mut chosen = false;
    Popup::new(popup_id(), ctx.clone(), PopupAnchor::Position(m.pos), ui.layer_id())
        .kind(PopupKind::Menu)
        .layout(Layout::top_down_justified(Align::Min))
        .open_memory(None)
        .frame(widgets::popup_frame())
        .width(210.0)
        .show(|ui| {
            ui.set_min_width(210.0);
            if can_join && widgets::menu_item(ui, Some(ICON), ACTION, false).clicked() {
                joined = Some(m.text.clone());
                chosen = true;
                ui.close();
            }
            if widgets::menu_item(ui, Some("copy"), COPY, false).clicked() {
                ui.ctx().copy_text(m.text.clone());
                chosen = true;
                ui.close();
            }
        });
    if chosen || !Popup::is_id_open(&ctx, popup_id()) {
        ctx.data_mut(|d| d.remove::<Menu>(menu_key()));
    }
    if joined.is_some() {
        forget(&ctx);
    }
    joined
}

/// Menu du clic droit ouvert, et la position du clic (tests, lecteurs d'écran).
pub fn menu_open(ctx: &Context) -> Option<Pos2> {
    ctx.data(|d| d.get_temp::<Menu>(menu_key())).map(|m| m.pos)
}

/// Oublie l'extrait relevé (citation insérée : le bouton disparaît tout de suite).
pub fn forget(ctx: &Context) {
    ctx.data_mut(|d| d.remove::<Picked>(picked_key()));
}

/// Extrait prêt à joindre : retours Windows normalisés, bords blancs retirés, fins de
/// ligne nettoyées, coupé au-delà de `MAX_CHARS` (« […] »). Vide si la sélection l'est.
pub fn excerpt(selected: &str) -> String {
    let text = selected.replace("\r\n", "\n").replace('\r', "\n");
    let text = text.trim();
    let cut = text.char_indices().nth(MAX_CHARS).map(|(i, _)| i);
    let (text, ellipsis) = match cut {
        Some(i) => (text[..i].trim_end(), true),
        None => (text, false),
    };
    if text.is_empty() {
        return String::new();
    }
    let mut out: Vec<&str> = text.split('\n').map(str::trim_end).collect();
    if ellipsis {
        out.push("[…]");
    }
    out.join("\n")
}

/// Citation Markdown d'un extrait : chaque ligne préfixée de « > », suivie d'une
/// ligne vide pour que la question commence au paragraphe suivant.
pub fn blockquote(selected: &str) -> String {
    let text = excerpt(selected);
    if text.is_empty() {
        return String::new();
    }
    let mut out = String::with_capacity(text.len() + 16);
    for line in text.split('\n') {
        if line.is_empty() {
            out.push_str(">\n");
        } else {
            out.push_str("> ");
            out.push_str(line);
            out.push('\n');
        }
    }
    out.push('\n');
    out
}

/// Message envoyé : les extraits joints en citations Markdown, puis le texte tapé.
pub fn compose(quotes: &[String], text: &str) -> String {
    let mut out: String = quotes.iter().map(|q| blockquote(q)).collect();
    out.push_str(text);
    out
}

/// Sépare les citations Markdown en tête d'un message (extraits joints) de la suite :
/// chaque bloc de lignes « > » est un extrait ; la suite commence à la première ligne
/// qui n'est ni une citation ni vide. Sans citation en tête, le message est rendu tel quel.
pub fn split(content: &str) -> (Vec<String>, &str) {
    let mut quotes = Vec::new();
    let mut current: Option<Vec<&str>> = None;
    let mut rest = 0;
    for line in content.split_inclusive('\n') {
        let l = line.trim_end_matches(['\n', '\r']);
        if let Some(q) = l.strip_prefix('>') {
            current.get_or_insert_with(Vec::new).push(q.strip_prefix(' ').unwrap_or(q));
        } else if l.trim().is_empty() {
            if let Some(c) = current.take() {
                quotes.push(c.join("\n"));
            }
        } else {
            break;
        }
        rest += line.len();
    }
    if let Some(c) = current.take() {
        quotes.push(c.join("\n"));
    }
    if quotes.is_empty() {
        return (Vec::new(), content);
    }
    (quotes, &content[rest..])
}

/// Couleurs d'une carte d'extrait, selon le fond qui la porte.
#[derive(Clone, Copy, Debug)]
pub struct CardStyle {
    pub fill: Color32,
    pub bar: Color32,
    pub text: Color32,
}

impl CardStyle {
    /// Au-dessus de la zone de saisie (fond des panneaux).
    pub fn composer() -> Self {
        CardStyle { fill: *BG_ELEV_2, bar: *ACCENT, text: *TEXT_DIM }
    }
    /// Dans la bulle de l'utilisateur (chat) : voile de la couleur du texte de la bulle.
    pub fn on_bubble() -> Self {
        CardStyle { fill: ON_USER_BUBBLE.gamma_multiply(0.08), bar: ON_USER_BUBBLE.gamma_multiply(0.45), text: ON_USER_BUBBLE.gamma_multiply(0.85) }
    }
    /// Dans une demande de la transcription d'Hector Code (fond en relief).
    pub fn on_raised() -> Self {
        CardStyle { fill: *BG_ELEV, bar: *ACCENT, text: *TEXT_DIM }
    }
}

/// Lignes montrées d'un extrait (la suite est élidée, le texte entier en infobulle).
const CARD_ROWS: usize = 3;

/// Carte d'un extrait joint, large de `width` : barre d'accent, icône de réponse, trois
/// lignes au plus. `removable` : croix « Retirer l'extrait » (saisie) ; renvoie vrai
/// quand on la clique. La carte éclot à son apparition.
pub fn card(ui: &mut Ui, id: Id, text: &str, width: f32, style: CardStyle, removable: bool) -> bool {
    let font = body(12.5);
    let text_left = 10.0 + 14.0 + 8.0;
    let text_right = if removable { 28.0 } else { 10.0 };
    let text_w = (width - text_left - text_right).max(40.0);
    let mut job = LayoutJob::single_section(text.to_owned(), TextFormat { line_height: Some(18.0), ..TextFormat::simple(font, style.text) });
    job.wrap = TextWrapping { max_width: text_w, max_rows: CARD_ROWS, break_anywhere: false, overflow_character: Some('…') };
    let galley = ui.fonts_mut(|f| f.layout_job(job));
    let elided = galley.elided;
    let size = vec2(width, galley.size().y + 14.0);
    let t = motion::appear(ui.ctx(), id.with("in"), 0.0, 0.4);
    let e = motion::firm(t);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::hover());
    let label = format!("Extrait cité : {text}");
    resp.widget_info(|| WidgetInfo::labeled(Role::Label, true, &label));
    let mut removed = false;
    let ((), painted) = motion::record(ui, (t * 2.5).min(1.0), |ui| {
        let p = ui.painter();
        p.rect_filled(rect, CornerRadius::same(RADIUS_SM), style.fill);
        p.rect_filled(Rect::from_min_size(rect.min, vec2(3.0, rect.height())), CornerRadius { nw: RADIUS_SM, sw: RADIUS_SM, ne: 0, se: 0 }, style.bar);
        icons::paint_centered(ui, pos2(rect.left() + 10.0 + 7.0, rect.top() + 7.0 + 9.0), 14.0, ICON, style.text);
        ui.painter().galley(pos2(rect.left() + text_left, rect.top() + 7.0), galley, style.text);
        if removable {
            let x_rect = Rect::from_center_size(pos2(rect.right() - 14.0, rect.top() + 7.0 + 9.0), vec2(20.0, 20.0));
            let x = ui.interact(x_rect, id.with("remove"), Sense::click());
            x.widget_info(|| WidgetInfo::labeled(Role::Button, true, "Retirer l’extrait"));
            let x = x.on_hover_text("Retirer l’extrait").on_hover_cursor(CursorIcon::PointingHand);
            let h = motion::hover(ui.ctx(), x.id, x.hovered());
            if h > 0.0 {
                ui.painter().rect_filled(x_rect, CornerRadius::same(RADIUS_XS), BG_HOVER.gamma_multiply(h));
            }
            icons::paint_centered(ui, x_rect.center(), 12.0, "x", motion::mix(style.text, TEXT, h));
            crate::widgets::focus_ring(ui, &x, RADIUS_XS);
            removed = x.clicked();
        }
    });
    painted.transform(ui.ctx(), motion::offset(vec2(0.0, 8.0 * (1.0 - e))));
    if elided {
        resp.on_hover_text(text);
    }
    removed
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn une_ligne_devient_une_citation() {
        assert_eq!(blockquote("le serveur fait foi"), "> le serveur fait foi\n\n");
    }

    #[test]
    fn chaque_ligne_est_prefixee_et_les_vides_aussi() {
        assert_eq!(blockquote("un\n\ndeux"), "> un\n>\n> deux\n\n");
    }

    #[test]
    fn les_bords_blancs_et_les_retours_windows_disparaissent() {
        assert_eq!(blockquote("  \r\nun  \r\ndeux\r\n  "), "> un\n> deux\n\n");
    }

    #[test]
    fn une_selection_vide_ne_cite_rien() {
        assert_eq!(blockquote("   \n  \n"), "");
        assert_eq!(compose(&[excerpt("  ")].into_iter().filter(|q| !q.is_empty()).collect::<Vec<_>>(), "ma question"), "ma question");
    }

    #[test]
    fn un_extrait_trop_long_est_coupe() {
        let long = "a".repeat(MAX_CHARS + 50);
        let q = blockquote(&long);
        assert!(q.starts_with("> aaa"), "{q}");
        assert!(q.ends_with("> […]\n\n"), "fin : {:?}", &q[q.len() - 12..]);
        // « > » + MAX_CHARS caractères, puis la ligne de coupe.
        assert_eq!(q.lines().next().unwrap().chars().count(), MAX_CHARS + 2);
    }

    #[test]
    fn les_extraits_joints_partent_en_tete_et_reviennent_en_cartes() {
        let quotes = vec!["ligne un\n\nligne deux".to_owned(), "autre".to_owned()];
        let sent = compose(&quotes, "Et donc ?");
        assert_eq!(sent, "> ligne un\n>\n> ligne deux\n\n> autre\n\nEt donc ?");
        let (back, rest) = split(&sent);
        assert_eq!(back, quotes);
        assert_eq!(rest, "Et donc ?");
        // Sans extrait : message intact (y compris ses lignes vides en tête).
        assert_eq!(split("\nBonjour\n> pas une citation en tête"), (Vec::new(), "\nBonjour\n> pas une citation en tête"));
        assert_eq!(compose(&[], "Bonjour"), "Bonjour");
        // Citation seule.
        assert_eq!(split("> seul"), (vec!["seul".to_owned()], ""));
    }

    #[test]
    fn les_accents_et_les_lignes_vides_survivent_a_l_aller_retour() {
        let sent = compose(&["été\n\nhiver".to_owned()], "et ?");
        assert_eq!(sent, "> été\n>\n> hiver\n\net ?");
        assert_eq!(split(&sent), (vec!["été\n\nhiver".to_owned()], "et ?"));
    }

    #[test]
    fn un_extrait_est_nettoye_et_coupe() {
        assert_eq!(excerpt("  \r\nun  \r\ndeux\r\n  "), "un\ndeux");
        assert_eq!(excerpt("  "), "");
        let long = excerpt(&"b".repeat(MAX_CHARS + 10));
        assert!(long.ends_with("\n[…]") && long.chars().count() == MAX_CHARS + 4, "{}", long.chars().count());
    }
}
