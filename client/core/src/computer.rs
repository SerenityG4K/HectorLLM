//! Contrôle de l'ordinateur d'Hector Code (contrat `../docs/contrat-ordinateur.md`) : écrans,
//! fenêtres, captures, souris, clavier, arbre d'accessibilité et presse-papiers de la machine
//! du client. L'implémentation (API Windows, donc `unsafe`) vit dans la coquille
//! (`app/src/platform/`), qui l'installe au démarrage ; sans elle (tests, autres systèmes), le
//! contrôle de l'ordinateur est indisponible. Coordonnées en pixels PHYSIQUES du bureau virtuel.

use std::io::Cursor;
use std::sync::OnceLock;

use base64::Engine;

/// Rectangle du bureau virtuel (pixels physiques).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl Rect {
    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.x && y >= self.y && x < self.x + self.width && y < self.y + self.height
    }
}

/// Un écran.
#[derive(Clone, Debug, PartialEq)]
pub struct Display {
    pub id: u32,
    pub primary: bool,
    pub rect: Rect,
    /// Facteur DPI (1.0 = 96 ppp).
    pub scale: f32,
}

/// Fenêtre de premier niveau.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Window {
    /// HWND : valable tant que la fenêtre existe.
    pub id: u64,
    pub title: String,
    /// Nom de fichier de l'exécutable, en minuscules (« notepad.exe »).
    pub exe: String,
    /// Chemin complet de l'exécutable, s'il est lisible.
    pub path: Option<String>,
    pub pid: u32,
    pub rect: Rect,
    pub minimized: bool,
}

/// Appli installée (menu Démarrer, Store).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct App {
    pub name: String,
    /// Exécutable en minuscules, vide s'il est inconnu (applis du Store).
    pub exe: String,
    /// Ce qu'on lance : chemin d'un raccourci `.lnk`, d'un exécutable, ou
    /// `shell:AppsFolder\<AUMID>`.
    pub target: String,
}

/// Élément de l'arbre d'accessibilité (UI Automation).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Node {
    /// « ref_N », valable jusqu'à la lecture suivante de la même fenêtre.
    pub reference: String,
    /// Type de contrôle en anglais (button, edit, menuitem…).
    pub role: String,
    pub name: String,
    pub value: Option<String>,
    /// focused, disabled, checked, expanded, collapsed, selected, offscreen.
    pub states: Vec<String>,
    pub rect: Option<Rect>,
    pub depth: u32,
}

/// Action sur un élément désigné par sa ref.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ElementAction {
    /// Centre visible de l'élément (pour un clic).
    Point,
    Invoke,
    Focus,
    SetValue,
    Toggle,
    Expand,
    Select,
}

impl ElementAction {
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "point" => Self::Point,
            "invoke" => Self::Invoke,
            "focus" => Self::Focus,
            "set_value" => Self::SetValue,
            "toggle" => Self::Toggle,
            "expand" => Self::Expand,
            "select" => Self::Select,
            _ => return None,
        })
    }
}

/// Résultat d'une action sur un élément.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Element {
    pub point: Option<(i32, i32)>,
    pub window: Option<Window>,
    pub name: String,
}

/// Bouton de la souris.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Left,
    Right,
    Middle,
}

/// Étape d'entrée (contrat §1.3) : composée par le serveur, injectée telle quelle.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    Move(i32, i32),
    Down(Button),
    Up(Button),
    /// Crans de molette : `dy > 0` vers le bas, `dx > 0` vers la droite.
    Wheel { dx: i32, dy: i32 },
    /// Combinaison : touches appuyées dans l'ordre, relâchées dans l'ordre inverse.
    Keys(Vec<String>),
    KeyDown(String),
    KeyUp(String),
    /// Texte Unicode (« \n » = Entrée, « \t » = Tab).
    Text(String),
    Sleep(u64),
}

/// La fenêtre d'Hector pendant que le modèle pilote (contrat §4) : posée par-dessus tout, sans
/// jamais prendre le premier plan à l'appli pilotée.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Overlay {
    /// Fenêtre ordinaire.
    #[default]
    Off,
    /// La souris de l'utilisateur est dessus : elle reçoit clics et molette.
    Solid,
    /// La souris la traverse : un clic du modèle va à l'appli en dessous.
    Through,
    /// Comme `Through`, à demi transparente : le modèle vient d'agir dessous.
    Faded,
}

/// Accès natif à l'ordinateur.
pub trait Computer: Send + Sync {
    /// Écrans, le principal d'abord.
    fn displays(&self) -> Vec<Display>;
    /// Pixels RGBA d'un rectangle du bureau virtuel ; la fenêtre d'Hector exclue des captures
    /// n'y apparaît pas.
    fn capture(&self, rect: Rect) -> Result<(u32, u32, Vec<u8>), String>;
    /// Fenêtre au premier plan.
    fn foreground(&self) -> Option<Window>;
    /// Fenêtre de premier niveau sous le point, sans celles de HectorLLM.
    fn window_at(&self, x: i32, y: i32) -> Option<Window>;
    /// Fenêtres visibles, de haut en bas (ordre Z), sans celles de HectorLLM.
    fn windows(&self) -> Vec<Window>;
    /// Injecte les étapes ; rend la position du curseur après. `expect` : fenêtre qui doit être
    /// au premier plan pour que les touches partent (celle que le serveur a vérifiée).
    fn input(&self, steps: &[Step], expect: Option<u64>) -> Result<(i32, i32), String>;
    /// Coupe la saisie en cours (« Arrêter », Échap, requête annulée par le serveur) : `input`
    /// rend une erreur sans envoyer la suite. Appelé depuis un autre fil.
    fn abort_input(&self) {}
    /// Restaure la fenêtre si elle est réduite et la met au premier plan.
    fn focus(&self, id: u64) -> Result<Window, String>;
    /// Applis installées.
    fn apps(&self) -> Vec<App>;
    /// Lance une appli (sans attendre sa fenêtre).
    fn launch(&self, app: &App) -> Result<(), String>;
    /// Arbre d'accessibilité d'une fenêtre : (nœuds en ordre de document, tronqué ?).
    fn tree(&self, window: u64, interactive: bool, max_nodes: usize) -> Result<(Vec<Node>, bool), String>;
    /// Action sur un élément d'une lecture précédente.
    fn element(&self, reference: &str, action: ElementAction, value: Option<&str>) -> Result<Element, String>;
    /// Lit le texte du presse-papiers, ou l'écrit (`write`).
    fn clipboard(&self, write: Option<&str>) -> Result<String, String>;
    /// Rend la fenêtre principale d'Hector invisible aux captures (pastille) ou visible.
    fn set_capture_excluded(&self, excluded: bool);
    /// La fenêtre d'Hector est-elle vraiment invisible aux captures ? (Windows avant la version
    /// 2004 ne sait pas le faire.)
    fn capture_excluded(&self) -> bool {
        true
    }
    /// Comportement de la fenêtre d'Hector pendant le pilotage. Appelé à chaque image et avant
    /// chaque entrée injectée : ne change que ce qui diffère.
    fn set_overlay(&self, _overlay: Overlay) {}
    /// `set_overlay` sait-il laisser passer la souris ? Sinon le serveur fait écarter la fenêtre
    /// avant un clic qui tomberait dessus.
    fn click_through(&self) -> bool {
        false
    }
    /// Position du curseur.
    fn pointer(&self) -> Option<(i32, i32)> {
        None
    }
    /// Si une fenêtre d'Hector est au premier plan, le rend à la fenêtre juste en dessous.
    fn yield_foreground(&self) {}
    /// Appelle `on_escape` à chaque appui PHYSIQUE sur Échap (les touches injectées sont
    /// ignorées) tant que `watching` est vrai. Installé une fois.
    fn watch_escape(&self, on_escape: Box<dyn Fn() + Send + Sync>);
    /// Active ou coupe la surveillance d'Échap (pendant le mode pastille seulement).
    fn set_escape_watch(&self, watching: bool);
}

static COMPUTER: OnceLock<Box<dyn Computer>> = OnceLock::new();

/// Installe l'implémentation (une fois, au démarrage de l'application).
pub fn install(computer: Box<dyn Computer>) {
    let _ = COMPUTER.set(computer);
}

/// L'implémentation installée, s'il y en a une.
pub fn get() -> Option<&'static dyn Computer> {
    COMPUTER.get().map(|b| b.as_ref())
}

/// Le contrôle de l'ordinateur est-il possible sur ce système ?
pub fn available() -> bool {
    COMPUTER.get().is_some()
}

/// Image encodée pour le modèle : JPEG en base64 et sa miniature.
#[derive(Clone, Debug)]
pub struct Encoded {
    pub jpeg: String,
    pub thumb: Option<String>,
    pub width: u32,
    pub height: u32,
}

fn resize_to(rgb: &image::RgbImage, max_side: u32) -> image::RgbImage {
    let (w, h) = rgb.dimensions();
    let longest = w.max(h);
    if longest <= max_side || max_side == 0 {
        return rgb.clone();
    }
    let scale = max_side as f32 / longest as f32;
    let (nw, nh) = (((w as f32 * scale).round() as u32).max(1), ((h as f32 * scale).round() as u32).max(1));
    image::imageops::resize(rgb, nw, nh, image::imageops::FilterType::Triangle)
}

fn jpeg(rgb: &image::RgbImage, quality: u8) -> Result<String, String> {
    let mut out = Cursor::new(Vec::new());
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality.clamp(30, 95))
        .encode_image(rgb)
        .map_err(|e| format!("JPEG encoding failed: {e}"))?;
    Ok(base64::engine::general_purpose::STANDARD.encode(out.into_inner()))
}

/// RGBA → JPEG réduit à `max_side` (+ miniature de côté long `thumb`, 0 = aucune).
pub fn encode(w: u32, h: u32, rgba: Vec<u8>, max_side: u32, quality: u8, thumb: u32) -> Result<Encoded, String> {
    let img = image::RgbaImage::from_raw(w, h, rgba).ok_or("Invalid capture.")?;
    let rgb = image::DynamicImage::ImageRgba8(img).to_rgb8();
    let full = resize_to(&rgb, max_side);
    let (width, height) = full.dimensions();
    let thumb = if thumb > 0 { Some(jpeg(&resize_to(&full, thumb), 60)?) } else { None };
    Ok(Encoded { jpeg: jpeg(&full, quality)?, thumb, width, height })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encode_scales_to_max_side_and_makes_a_thumb() {
        let e = encode(400, 200, vec![128; 400 * 200 * 4], 100, 80, 40).unwrap();
        assert_eq!((e.width, e.height), (100, 50));
        assert!(!e.jpeg.is_empty());
        assert!(e.thumb.is_some());
        let small = encode(40, 20, vec![0; 40 * 20 * 4], 100, 80, 0).unwrap();
        assert_eq!((small.width, small.height), (40, 20));
        assert!(small.thumb.is_none());
    }

    #[test]
    fn rect_contains_its_inside_only() {
        let r = Rect { x: 10, y: 10, width: 5, height: 5 };
        assert!(r.contains(10, 10) && r.contains(14, 14));
        assert!(!r.contains(15, 10) && !r.contains(9, 12));
    }

    #[test]
    fn element_actions_of_the_contract() {
        for (s, a) in [("point", ElementAction::Point), ("set_value", ElementAction::SetValue), ("expand", ElementAction::Expand)] {
            assert_eq!(ElementAction::parse(s), Some(a));
        }
        assert_eq!(ElementAction::parse("x"), None);
    }
}
