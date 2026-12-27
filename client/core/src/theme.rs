//! Thème « Parchment » de HectorLLM, en clair (repris tel quel de l'ancienne
//! interface : frontend/src/styles.css et code-transcript.css) et en sombre.
//! Toutes les couleurs de l'application dérivent des jetons ci-dessous : n'en
//! introduisez pas ailleurs.
//!
//! Palette de marque : Taupe #463F3A · Grey Olive #8A817C · Silver #BCB8B1 ·
//! Parchment #F4F3EE · Powder Blush #E0AFA0. Le thème sombre reprend les gris neutres de
//! l'app Claude (sans teinte) : fond #191919, barre latérale et en-têtes #1f1f1f, cartes
//! #202020, relief et survol #2a2a2a, zone de saisie #303030, élément sélectionné
//! #404040, texte #f0f0f0 ; accent Powder Blush ; les couleurs de sens (diffs, statuts,
//! bandeaux, graphiques) sont éclaircies.
//!
//! ## Jetons commutables
//!
//! Chaque jeton est un [`Tok`] : une valeur claire, une valeur sombre. Il se lit
//! comme un `Color32` (`Deref`, `Into<Color32>`) selon le thème courant, un
//! booléen atomique global : `RichText::color(TEXT)`, `Stroke::new(1.0, BORDER)`
//! ou `TEXT.gamma_multiply(0.5)` s'écrivent tels quels ; là où un `Color32` exact
//! est attendu (`Frame::fill`, `TextFormat::simple`, `Painter::text`…), écrivez
//! `*TEXT`. Le thème courant est fixé par [`sync`] au début de chaque image :
//! une image entière est dessinée avec un seul thème.

use std::ops::Deref;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use egui::epaint::{CornerRadius, Shadow};
use egui::{Color32, FontFamily, FontId, Stroke, TextStyle, Theme, ThemePreference, Visuals};

const fn hex(rgb: u32) -> Color32 {
    Color32::from_rgb((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8)
}

// --- Thème courant ------------------------------------------------------------------

/// Thème courant : vrai en sombre. Lu à chaque usage d'un jeton (lecture atomique
/// relâchée : quelques nanosecondes, sûre depuis n'importe quel fil).
static DARK: AtomicBool = AtomicBool::new(false);
/// Incrémenté à chaque changement de thème (clé des caches qui figent des couleurs).
static GENERATION: AtomicU32 = AtomicU32::new(0);

/// Le thème courant est-il sombre ?
#[inline]
pub fn is_dark() -> bool {
    DARK.load(Ordering::Relaxed)
}

/// Génération du thème : change à chaque bascule clair/sombre.
pub fn generation() -> u32 {
    GENERATION.load(Ordering::Relaxed)
}

/// Fixe le thème courant ; renvoie vrai s'il a changé.
fn set_dark(dark: bool) -> bool {
    let changed = DARK.swap(dark, Ordering::Relaxed) != dark;
    if changed {
        GENERATION.fetch_add(1, Ordering::Relaxed);
    }
    changed
}

/// Jeton de couleur : sa valeur dans le thème clair et dans le thème sombre.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Tok {
    pub light: Color32,
    pub dark: Color32,
}

impl Tok {
    pub const fn new(light: Color32, dark: Color32) -> Self {
        Tok { light, dark }
    }

    /// Valeur pour un thème donné (sans lire le thème courant).
    #[inline]
    pub const fn of(self, dark: bool) -> Color32 {
        if dark { self.dark } else { self.light }
    }
}

impl Deref for Tok {
    type Target = Color32;

    #[inline]
    fn deref(&self) -> &Color32 {
        if is_dark() { &self.dark } else { &self.light }
    }
}

impl From<Tok> for Color32 {
    #[inline]
    fn from(t: Tok) -> Color32 {
        *t
    }
}

impl PartialEq<Color32> for Tok {
    fn eq(&self, other: &Color32) -> bool {
        **self == *other
    }
}

impl PartialEq<Tok> for Color32 {
    fn eq(&self, other: &Tok) -> bool {
        *self == **other
    }
}

/// Jeton : valeur claire, valeur sombre.
const fn tok(light: u32, dark: u32) -> Tok {
    Tok::new(hex(light), hex(dark))
}

// --- Surfaces et texte --------------------------------------------------------------

/// Fond principal : transcription, zone de travail (Parchment ; #191919 en sombre).
pub const BG: Tok = tok(0xf4f3ee, 0x191919);
/// Blanc chaud : barre latérale, en-têtes, fenêtres et menus (#1f1f1f en sombre).
pub const BG_ELEV: Tok = tok(0xfbfaf7, 0x1f1f1f);
/// Parchemin assombri : éléments en relief (boutons neutres, pastilles), survols
/// (#2a2a2a en sombre).
pub const BG_ELEV_2: Tok = tok(0xebe8e1, 0x2a2a2a);
/// Survol d'un bouton neutre (un cran au-dessus du relief).
pub const BG_HOVER: Tok = tok(0xe2ded5, 0x363636);
/// Lignes, bordures et séparateurs. En sombre, #3c3c3c plutôt que le #303030 de l'app
/// Claude : le plus proche qui reste visible (contraste 1,3) sur le relief #2a2a2a.
pub const BORDER: Tok = tok(0xddd9d0, 0x3c3c3c);
/// Texte principal (Taupe ; blanc cassé neutre en sombre).
pub const TEXT: Tok = tok(0x463f3a, 0xf0f0f0);
/// Texte secondaire lisible.
pub const TEXT_DIM: Tok = tok(0x6f665f, 0xb4b4b4);
/// Texte discret (Grey Olive / Silver), lisible jusque sur la zone de saisie.
pub const MUTED: Tok = tok(0x9a9189, 0x9a9a9a);
/// Accent (Powder Blush, identique dans les deux thèmes).
pub const ACCENT: Tok = tok(0xe0afa0, 0xe0afa0);
/// Accent appuyé : survol des boutons principaux, liens, contours de focus. Plus
/// sombre que l'accent en clair, plus clair en sombre.
pub const ACCENT_HOVER: Tok = tok(0xd2937f, 0xecc4b7);
/// Texte sur fond accent plein (`ACCENT`, `ACCENT_HOVER`).
pub const ON_ACCENT: Tok = tok(0x43332c, 0x43332c);
/// Texte sur un voile d'accent translucide (`ACCENT.gamma_multiply(0.14 à 0.4)`).
pub const ON_ACCENT_SOFT: Tok = tok(0x43332c, 0xfae4dc);
pub const DANGER: Tok = tok(0xc25a4e, 0xe8826f);
/// Bulle de l'utilisateur (Powder Blush en clair ; gris anthracite en sombre).
pub const USER_BUBBLE: Tok = tok(0xe0afa0, 0x2a2a2a);
/// Texte de la bulle de l'utilisateur.
pub const ON_USER_BUBBLE: Tok = tok(0x43332c, 0xf4f4f4);
/// Fond des blocs de code Markdown et des panneaux de sortie (carte #202020 en sombre).
pub const CODE_BG: Tok = tok(0xf3f0ea, 0x202020);
/// Cartes posées sur un fond parchemin, cases à cocher (blanc en clair, carte #202020
/// en sombre).
pub const SURFACE: Tok = tok(0xffffff, 0x202020);
/// Pastille choisie d'un contrôle segmenté (la surface la plus en relief).
pub const RAISED: Tok = tok(0xffffff, 0x404040);
/// Zone de saisie d'Hector Code (blanc chaud en clair, comme `BG_ELEV` ; #303030 en sombre).
pub const INPUT_BG: Tok = Tok::new(BG_ELEV.light, hex(0x303030));
/// Champs de saisie : message du chat, champs et listes des réglages (parchemin
/// assombri en clair, comme `BG_ELEV_2` ; #303030 en sombre).
pub const FIELD_BG: Tok = Tok::new(BG_ELEV_2.light, hex(0x303030));
/// Élément choisi d'une liste : session ou discussion active de la barre latérale
/// (comme `BG_ELEV_2` en clair ; #404040 en sombre).
pub const SELECTED: Tok = Tok::new(BG_ELEV_2.light, hex(0x404040));
/// Tranche basse d'une touche neutre ou à contour (`widgets::Key`) : l'ombre nette qui la
/// détache de sa surface. Presque noire en sombre, où une ombre ne se voit qu'ainsi.
pub const KEY_EDGE: Tok = tok(0xc9c2b6, 0x0a0a0a);
/// Tranche basse d'une touche d'accent (bouton principal).
pub const ACCENT_EDGE: Tok = tok(0xc18673, 0xa97766);
/// Arête claire en haut d'une touche pleine (la lumière vient d'en haut).
pub const SHEEN: Tok = Tok::new(Color32::from_rgba_premultiplied(96, 96, 96, 96), Color32::from_rgba_premultiplied(26, 26, 26, 26));
/// Poignée des interrupteurs.
pub const KNOB: Tok = tok(0xffffff, 0xf2f2f2);
/// Coche et point d'une case cochée (sur `ACCENT_HOVER`).
pub const CHECK_FG: Tok = tok(0xffffff, 0x43332c);
/// Texte et icônes sur un fond saturé ou un voile sombre (notification d'erreur,
/// bouton posé sur une image) : blanc dans les deux thèmes.
pub const ON_COLOR: Tok = tok(0xffffff, 0xffffff);
/// Fond plein des notifications d'erreur (texte `ON_COLOR`).
pub const DANGER_FILL: Tok = tok(0xa8453a, 0xa8453a);
/// Voile sombre sous les fenêtres modales et sur les vignettes d'images.
pub const SCRIM: Tok = Tok::new(Color32::from_black_alpha(140), Color32::from_black_alpha(160));
/// Scène de la visionneuse d'images et de vidéos : sombre dans les deux thèmes, pour que
/// l'œil ne voie que le média.
pub const MEDIA_STAGE: Tok = tok(0x1c1b1a, 0x0e0e0e);
/// Damier sous une image transparente (deux tons).
pub const MEDIA_CHECK_A: Tok = tok(0x3a3836, 0x2a2a2a);
pub const MEDIA_CHECK_B: Tok = tok(0x474442, 0x363636);
/// Pastilles posées sur un média (lecture, durée, nom, commandes) : texte `ON_COLOR`.
pub const MEDIA_BADGE: Tok = Tok::new(Color32::from_black_alpha(165), Color32::from_black_alpha(175));
/// Fond par défaut d'une page web qui n'en fixe pas (navigateur intégré) : blanc dans les
/// deux thèmes, comme dans un navigateur. Un onglet vierge garde le fond `BG` du thème.
pub const WEB_PAGE_BG: Tok = tok(0xffffff, 0xffffff);

// --- Hector Code : diffs et statuts -------------------------------------------------

pub const ADD_BG: Tok = tok(0xe5ecdb, 0x14251a);
pub const ADD_GUTTER: Tok = tok(0xd7e3c9, 0x1b3122);
pub const ADD_STRONG: Tok = tok(0xc3d6ad, 0x24442d);
pub const ADD_TEXT: Tok = tok(0x44612f, 0xa7d3a0);
pub const DEL_BG: Tok = tok(0xf7e3dc, 0x2c1414);
pub const DEL_GUTTER: Tok = tok(0xf0d3c8, 0x3a1918);
pub const DEL_STRONG: Tok = tok(0xe9bcad, 0x5a2421);
pub const DEL_TEXT: Tok = tok(0x983c2f, 0xf4a59a);
pub const HUNK_BG: Tok = tok(0xeeebe4, 0x262626);
pub const OK: Tok = tok(0x7c9a63, 0x8fae75);
pub const OK_TEXT: Tok = tok(0x4d6b39, 0xa9c78f);
pub const DANGER_TEXT: Tok = tok(0xa8453a, 0xf09d8f);
pub const WAIT_TEXT: Tok = tok(0x9a5a45, 0xe6a790);
pub const WARN_BG: Tok = tok(0xfbf3e2, 0x261f0f);
pub const WARN_BORDER: Tok = tok(0xe5cc9c, 0x5c4a24);
pub const WARN_TEXT: Tok = tok(0x7f5b1d, 0xecc98b);
pub const ERROR_BG: Tok = tok(0xfbece8, 0x2a1311);
pub const ERROR_BORDER: Tok = tok(0xe8bcb2, 0x6a2e28);

/// Compteur de jetons : contexte presque plein (TokenMeter.jsx).
pub const METER_WARN: Tok = tok(0xe0a44a, 0xe8b35e);
/// Pastilles d'état des sessions d'Hector Code (barre latérale) : la session travaille
/// (gris), elle a fini pendant que l'utilisateur était ailleurs (bleu), une action de
/// l'utilisateur l'attend (orange). Éléments graphiques : contraste d'au moins 3:1 sur
/// les fonds de la barre (ligne, survol, ligne choisie).
pub const STATUS_BUSY: Tok = tok(0x857d75, 0x9a9a9a);
pub const STATUS_DONE: Tok = tok(0x3474c2, 0x6ea8ee);
pub const STATUS_WAIT: Tok = tok(0xc9621a, 0xf0974a);
// --- Tenues de saison d'Hector Buddy ------------------------------------------------
// (La créature elle-même est faite de l'accent : `ACCENT`, `ACCENT_EDGE`, `ON_ACCENT`.)

/// Bonnet, écharpe, moufles et plaid, avec leur tranche.
pub const BUDDY_WOOL: Tok = tok(0x4f7c8f, 0x6497ac);
pub const BUDDY_WOOL_EDGE: Tok = tok(0x3a606f, 0x4a7485);
/// Laine claire, mousse, glace.
pub const BUDDY_CREAM: Tok = tok(0xfdf6e8, 0xf5ebd8);
pub const BUDDY_CREAM_EDGE: Tok = tok(0xd3c2a3, 0xc2b190);
/// Flocons et glace, lisibles sur le fond ; neige posée, avec son ombre.
pub const BUDDY_FLAKE: Tok = tok(0x86afc8, 0xd5e7f2);
pub const BUDDY_SNOW: Tok = tok(0xf7fbfd, 0xe6f0f6);
pub const BUDDY_SNOW_EDGE: Tok = tok(0xa9c5d6, 0x93b1c3);
/// Chapeau de paille, cornet, avec leur tranche.
pub const BUDDY_STRAW: Tok = tok(0xe9c46b, 0xedcd80);
pub const BUDDY_STRAW_EDGE: Tok = tok(0xba8f3b, 0xb58f46);
/// Mer, ruban, rayures.
pub const BUDDY_SEA: Tok = tok(0x3f9aa6, 0x57b3be);
pub const BUDDY_SAND: Tok = tok(0xecd9ab, 0xdcc48d);
pub const BUDDY_SAND_EDGE: Tok = tok(0xc9ad72, 0xa28856);
/// Petit sapin.
pub const BUDDY_FIR: Tok = tok(0x6f9270, 0x7ba07c);
pub const BUDDY_FIR_EDGE: Tok = tok(0x547355, 0x5b7c5d);
/// Séries des graphiques du chat (ChatWidget.jsx), dans l'ordre ; plus claires en
/// sombre pour garder leur contraste.
pub const CHART_SERIES: [Tok; 6] = [
    tok(0x9c5949, 0xde9483),
    tok(0x536f6b, 0x86b3ab),
    tok(0x7c6187, 0xb7a0c8),
    tok(0x84702d, 0xcdb46a),
    tok(0x435f91, 0x91aadb),
    tok(0x96597c, 0xd698bb),
];

// --- Terminal intégré d'Hector Code -------------------------------------------------

/// Fond de la vue du terminal (blanc chaud en clair, un cran sous le fond en sombre).
pub const TERM_BG: Tok = tok(0xfffdf9, 0x141414);
/// Texte par défaut du terminal.
pub const TERM_FG: Tok = tok(0x3b3531, 0xe4e4e4);
/// Curseur (bloc plein, barre ou souligné ; contour creux sans le focus).
pub const TERM_CURSOR: Tok = tok(0x4a423d, 0xdedede);
/// Fond du texte sélectionné (voile d'accent posé, le texte garde sa couleur).
pub const TERM_SELECTION: Tok = tok(0xf0d5cb, 0x4d3a33);
/// 16 couleurs ANSI : noir, rouge, vert, jaune, bleu, magenta, cyan, blanc, puis leurs
/// variantes vives. En clair, « blanc » et « blanc vif » sont des fonds (texte
/// illisible sur le fond clair, rattrapé par [`term_readable`]) ; en sombre, « noir ».
pub const TERM_ANSI: [Tok; 16] = [
    tok(0x2e2a27, 0x2c2c2c),
    tok(0xb4372e, 0xec7b6f),
    tok(0x3f7a2e, 0x8fc27a),
    tok(0x86650a, 0xd9b45a),
    tok(0x2f5fa8, 0x75a0e2),
    tok(0x9a3f8c, 0xcd8fcb),
    tok(0x1f7a80, 0x6cc1c4),
    tok(0xd9d4cc, 0xcfcfcf),
    tok(0x7d746d, 0x858585),
    tok(0xbf4236, 0xf59a8f),
    tok(0x447c30, 0xa9d896),
    tok(0x8d6b00, 0xf0d07a),
    tok(0x3a6dc0, 0x98bcf2),
    tok(0xa8489a, 0xe2aee0),
    tok(0x1d7d83, 0x8ddbdd),
    tok(0xf2efea, 0xf5f5f5),
];
/// Contraste minimal du texte du terminal sur son fond (comme `minimumContrastRatio`
/// de VS Code) : les couleurs choisies par un programme sont rapprochées du noir ou du
/// blanc jusqu'à l'atteindre.
pub const TERM_MIN_CONTRAST: f32 = 4.5;

/// Couleur `index` de la palette 256 du terminal : 16 couleurs ANSI (jetons), cube
/// 6×6×6 puis rampe de gris (valeurs de xterm).
pub fn term_indexed(index: u8) -> Color32 {
    match index {
        0..=15 => *TERM_ANSI[index as usize],
        16..=231 => {
            let i = index - 16;
            let level = |c: u8| if c == 0 { 0 } else { 55 + c * 40 };
            Color32::from_rgb(level(i / 36), level((i / 6) % 6), level(i % 6))
        }
        _ => {
            let g = 8 + (index - 232) * 10;
            Color32::from_rgb(g, g, g)
        }
    }
}

/// Vraie couleur (24 bits) reçue d'un programme.
pub fn term_rgb(r: u8, g: u8, b: u8) -> Color32 {
    Color32::from_rgb(r, g, b)
}

/// Couleur de texte lisible sur `bg` : `fg` si le contraste atteint
/// [`TERM_MIN_CONTRAST`], sinon `fg` rapprochée du noir ou du blanc (le plus contrasté
/// des deux sur `bg`) juste assez pour l'atteindre. Couleurs opaques.
pub fn term_readable(fg: Color32, bg: Color32) -> Color32 {
    let lb = rel_luminance(bg);
    if contrast_of(rel_luminance(fg), lb) >= TERM_MIN_CONTRAST {
        return fg;
    }
    let toward_black = contrast_of(0.0, lb) >= contrast_of(1.0, lb);
    let target = if toward_black { Color32::from_rgb(0, 0, 0) } else { Color32::from_rgb(255, 255, 255) };
    // Recherche par dichotomie du plus petit mélange suffisant.
    let (mut lo, mut hi) = (0.0f32, 1.0f32);
    for _ in 0..10 {
        let mid = (lo + hi) / 2.0;
        if contrast_of(rel_luminance(mix(fg, target, mid)), lb) >= TERM_MIN_CONTRAST {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    mix(fg, target, hi)
}

/// Mélange sRGB de `a` vers `b` (t de 0 à 1), opaque.
fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let m = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round().clamp(0.0, 255.0) as u8;
    Color32::from_rgb(m(a.r(), b.r()), m(a.g(), b.g()), m(a.b(), b.b()))
}

/// Luminance relative WCAG d'une couleur (canaux linéarisés par table).
pub fn rel_luminance(c: Color32) -> f32 {
    static LINEAR: std::sync::OnceLock<[f32; 256]> = std::sync::OnceLock::new();
    let t = LINEAR.get_or_init(|| {
        let mut t = [0.0; 256];
        for (i, v) in t.iter_mut().enumerate() {
            let s = i as f32 / 255.0;
            *v = if s <= 0.03928 { s / 12.92 } else { ((s + 0.055) / 1.055).powf(2.4) };
        }
        t
    });
    0.2126 * t[c.r() as usize] + 0.7152 * t[c.g() as usize] + 0.0722 * t[c.b() as usize]
}

/// Rapport de contraste WCAG entre deux luminances relatives.
fn contrast_of(la: f32, lb: f32) -> f32 {
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

// --- Ombres -------------------------------------------------------------------------

/// Ombre portée noire d'opacité `alpha` (doublée en sombre pour rester perceptible).
pub fn shadow(alpha: u8) -> Color32 {
    shadow_of(is_dark(), alpha)
}

fn shadow_of(dark: bool, alpha: u8) -> Color32 {
    Color32::from_black_alpha(if dark { alpha.saturating_mul(2) } else { alpha })
}

/// Ombre teintée taupe des cartes et menus d'Hector Code (noire en sombre).
pub fn warm_shadow(alpha: u8) -> Color32 {
    if is_dark() { shadow_of(true, alpha) } else { with_alpha(TEXT.light, alpha) }
}

/// Ombre taupe tirée du texte (`TEXT.gamma_multiply(factor)` en clair), noire en sombre.
pub fn text_shadow(factor: f32) -> Color32 {
    if is_dark() { shadow_of(true, (factor * 255.0).round().clamp(0.0, 255.0) as u8) } else { TEXT.light.gamma_multiply(factor) }
}

/// Niveau de relief d'une surface. Il n'y en a que quatre, pour que la profondeur dise
/// quelque chose : plus une surface est passagère, plus elle est haute.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Elevation {
    /// Posée sur l'écran : carte, zone de saisie, segment choisi.
    Resting,
    /// Au-dessus du contenu qui défile : bouton flottant, notification, saisie active.
    Raised,
    /// Surgissante : menu, liste déroulante, suggestions.
    Floating,
    /// Fenêtre modale.
    Modal,
}

impl Elevation {
    /// Ombre portée du niveau dans le thème courant (taupe en clair, noire en sombre).
    pub fn shadow(self) -> Shadow {
        self.shadow_in(is_dark())
    }

    /// Ombre d'une surface posée qui se soulève (`t` : 0 posée, 1 au niveau du dessus), comme
    /// la zone de saisie quand on y écrit.
    pub fn lifted(t: f32) -> Shadow {
        let (a, b) = (Elevation::Resting.shadow(), Elevation::Raised.shadow());
        let mix = |x: f32, y: f32| (x + (y - x) * t.clamp(0.0, 1.0)).round();
        Shadow {
            offset: [0, mix(a.offset[1] as f32, b.offset[1] as f32) as i8],
            blur: mix(a.blur as f32, b.blur as f32) as u8,
            spread: 0,
            color: a.color.lerp_to_gamma(b.color, t.clamp(0.0, 1.0)),
        }
    }

    fn shadow_in(self, dark: bool) -> Shadow {
        let (y, blur, alpha) = match self {
            Elevation::Resting => (1, 3, 26),
            Elevation::Raised => (3, 10, 40),
            Elevation::Floating => (8, 24, 52),
            Elevation::Modal => (18, 48, 72),
        };
        let color = if dark { shadow_of(true, alpha) } else { with_alpha(TEXT.light, alpha) };
        Shadow { offset: [0, y], blur, spread: 0, color }
    }
}

/// `color` avec l'opacité `alpha` (non prémultipliée).
pub fn with_alpha(color: Color32, alpha: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), alpha)
}

// --- Dimensions ---------------------------------------------------------------------

/// Rayons d'angle, du plus petit au plus grand : un élément posé dans un autre prend le
/// cran du dessous (ligne d'un menu dans son menu, bouton dans une carte).
/// Puces, lignes des menus, cases, petits boutons.
pub const RADIUS_XS: u8 = 5;
/// Boutons, champs, lignes des barres latérales.
pub const RADIUS_SM: u8 = 7;
/// Cartes, menus, bulles, zone de saisie, fenêtres.
pub const RADIUS: u8 = 10;
/// Grandes surfaces isolées (assistant de démarrage, emblème de l'accueil).
pub const RADIUS_LG: u8 = 14;

/// Largeur de la barre latérale (CSS : 260px).
pub const SIDEBAR_WIDTH: f32 = 260.0;
/// Largeur maximale du fil de discussion.
pub const READING_WIDTH: f32 = 780.0;

/// Taille du texte courant (CSS : 15px).
pub const BODY_SIZE: f32 = 15.0;

pub fn semibold() -> FontFamily {
    FontFamily::Name("semibold".into())
}

pub fn bold() -> FontFamily {
    FontFamily::Name("bold".into())
}

pub fn body(size: f32) -> FontId {
    FontId::new(size, FontFamily::Proportional)
}

pub fn strong(size: f32) -> FontId {
    FontId::new(size, semibold())
}

pub fn heavy(size: f32) -> FontId {
    FontId::new(size, bold())
}

pub fn mono(size: f32) -> FontId {
    FontId::new(size, FontFamily::Monospace)
}

// --- Apparence (préférence de l'utilisateur) ----------------------------------------

/// Choix « Apparence » des réglages (préférence locale `theme`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Appearance {
    /// Suit le thème de Windows (et ses changements en cours de route).
    #[default]
    System,
    Light,
    Dark,
}

impl Appearance {
    /// Clé de la préférence locale (`hector_core::prefs`).
    pub const PREF_KEY: &'static str = "theme";

    /// Valeur enregistrée : `"system"` (défaut), `"light"` ou `"dark"`.
    pub fn from_pref(value: Option<&str>) -> Self {
        match value {
            Some("light") => Appearance::Light,
            Some("dark") => Appearance::Dark,
            _ => Appearance::System,
        }
    }

    pub fn as_pref(self) -> &'static str {
        match self {
            Appearance::System => "system",
            Appearance::Light => "light",
            Appearance::Dark => "dark",
        }
    }

    fn preference(self) -> ThemePreference {
        match self {
            Appearance::System => ThemePreference::System,
            Appearance::Light => ThemePreference::Light,
            Appearance::Dark => ThemePreference::Dark,
        }
    }
}

/// Applique l'apparence choisie tout de suite (visuels egui et jetons).
pub fn set_appearance(ctx: &egui::Context, appearance: Appearance) {
    ctx.set_theme(appearance.preference());
    sync(ctx);
    ctx.request_repaint();
}

/// Aligne les jetons sur le thème qu'egui utilise (préférence, ou thème de Windows
/// en mode « Système ») ; à appeler au début de chaque image. Renvoie vrai si le
/// thème vient de changer.
pub fn sync(ctx: &egui::Context) -> bool {
    let changed = set_dark(ctx.theme() == Theme::Dark);
    if changed {
        ctx.request_repaint();
    }
    changed
}

// --- Visuels egui -------------------------------------------------------------------

/// Visuels egui d'un thème (widgets natifs : sélection, curseur, défilement…).
pub fn visuals(dark: bool) -> Visuals {
    let c = |t: Tok| t.of(dark);
    let mut v = if dark { Visuals::dark() } else { Visuals::light() };
    v.panel_fill = c(BG);
    v.window_fill = c(BG_ELEV);
    // Fond des champs natifs et des barres de défilement : blanc en clair, creusé en sombre.
    v.extreme_bg_color = if dark { c(CODE_BG) } else { c(SURFACE) };
    v.faint_bg_color = c(BG_ELEV);
    v.code_bg_color = c(BG_ELEV_2);
    v.hyperlink_color = c(ACCENT_HOVER);
    v.warn_fg_color = c(WARN_TEXT);
    v.error_fg_color = c(DANGER);
    v.override_text_color = Some(c(TEXT));
    v.window_stroke = Stroke::new(1.0, c(BORDER));
    v.window_corner_radius = CornerRadius::same(RADIUS);
    v.menu_corner_radius = CornerRadius::same(RADIUS_SM);
    v.window_shadow = Elevation::Modal.shadow_in(dark);
    v.popup_shadow = Elevation::Floating.shadow_in(dark);
    v.selection.bg_fill = c(ACCENT).gamma_multiply(if dark { 0.4 } else { 0.55 });
    v.selection.stroke = Stroke::new(1.0, c(ON_ACCENT_SOFT));
    v.text_cursor.stroke = Stroke::new(2.0, c(TEXT));
    v.striped = false;
    v.slider_trailing_fill = true;
    v.collapsing_header_frame = false;

    let rounding = CornerRadius::same(RADIUS_SM);
    let w = &mut v.widgets;
    for (state, fill, text) in [
        (&mut w.noninteractive, c(BG), c(TEXT)),
        (&mut w.inactive, c(BG_ELEV_2), c(TEXT)),
        (&mut w.hovered, c(BG_HOVER), c(TEXT)),
        (&mut w.active, c(BG_HOVER), c(TEXT)),
        (&mut w.open, c(BG_ELEV_2), c(TEXT)),
    ] {
        state.bg_fill = fill;
        state.weak_bg_fill = fill;
        state.fg_stroke = Stroke::new(1.0, text);
        state.corner_radius = rounding;
        state.expansion = 0.0;
        state.bg_stroke = Stroke::NONE;
    }
    w.noninteractive.bg_stroke = Stroke::new(1.0, c(BORDER));
    w.noninteractive.fg_stroke = Stroke::new(1.0, c(TEXT));
    w.inactive.bg_stroke = Stroke::new(1.0, c(BORDER));
    w.hovered.bg_stroke = Stroke::new(1.0, c(MUTED));
    w.active.bg_stroke = Stroke::new(1.0, c(ACCENT_HOVER));
    v
}

/// Applique le thème à toute l'interface : visuels clairs et sombres, styles
/// communs. Le choix entre les deux suit `ctx.set_theme` (voir [`set_appearance`]) ;
/// les jetons suivent à l'appel de [`sync`] ou de [`set_appearance`] (pas ici : un
/// contexte de test ne doit pas basculer le thème global d'un autre test).
pub fn apply(ctx: &egui::Context) {
    ctx.set_visuals_of(Theme::Light, visuals(false));
    ctx.set_visuals_of(Theme::Dark, visuals(true));
    // Thème de Windows inconnu (tests hors écran…) : le thème clair historique.
    ctx.options_mut(|o| o.fallback_theme = Theme::Light);
    ctx.all_styles_mut(|s| {
        s.text_styles = [
            (TextStyle::Small, body(12.5)),
            (TextStyle::Body, body(BODY_SIZE)),
            (TextStyle::Button, body(14.0)),
            (TextStyle::Heading, strong(20.0)),
            (TextStyle::Monospace, mono(13.0)),
        ]
        .into();
        s.spacing.item_spacing = egui::vec2(8.0, 6.0);
        s.spacing.button_padding = egui::vec2(12.0, 6.0);
        s.spacing.interact_size.y = 30.0;
        s.spacing.text_edit_width = 280.0;
        s.spacing.scroll.bar_width = 8.0;
        s.spacing.scroll.floating = true;
        s.spacing.menu_margin = egui::Margin::same(6);
        s.animation_time = 0.1;
        s.interaction.tooltip_delay = 0.35;
        s.url_in_tooltip = true;
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Luminance relative selon WCAG.
    fn luminance(c: Color32) -> f32 {
        let channel = |v: u8| {
            let s = v as f32 / 255.0;
            if s <= 0.03928 { s / 12.92 } else { ((s + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * channel(c.r()) + 0.7152 * channel(c.g()) + 0.0722 * channel(c.b())
    }

    fn contrast(a: Color32, b: Color32) -> f32 {
        let (la, lb) = (luminance(a), luminance(b));
        (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
    }

    /// Couleur obtenue en posant `fg` d'opacité `a` sur `bg`.
    fn over(fg: Color32, a: f32, bg: Color32) -> Color32 {
        let mix = |f: u8, b: u8| (f as f32 * a + b as f32 * (1.0 - a)).round() as u8;
        Color32::from_rgb(mix(fg.r(), bg.r()), mix(fg.g(), bg.g()), mix(fg.b(), bg.b()))
    }

    #[test]
    fn text_stays_readable_on_every_surface() {
        for dark in [false, true] {
            let c = |t: Tok| t.of(dark);
            for surface in [BG, BG_ELEV, BG_ELEV_2, BG_HOVER, SURFACE, CODE_BG, INPUT_BG, FIELD_BG, SELECTED] {
                assert!(contrast(c(TEXT), c(surface)) >= 7.0, "texte sur {surface:?} (sombre : {dark})");
            }
            for surface in [BG, BG_ELEV, BG_ELEV_2, SURFACE, CODE_BG, INPUT_BG, FIELD_BG, SELECTED] {
                assert!(contrast(c(TEXT_DIM), c(surface)) >= 4.5, "texte secondaire sur {surface:?} (sombre : {dark})");
            }
            // Survol : état passager, seuil des grands textes.
            assert!(contrast(c(TEXT_DIM), c(BG_HOVER)) >= 4.0, "texte secondaire au survol");
            assert!(contrast(c(ON_ACCENT), c(ACCENT)) >= 4.5, "texte sur accent");
            assert!(contrast(c(ADD_TEXT), c(ADD_BG)) >= 4.5 && contrast(c(DEL_TEXT), c(DEL_BG)) >= 4.5, "diffs");
            assert!(contrast(c(WARN_TEXT), c(WARN_BG)) >= 4.5, "avertissement");
            assert!(contrast(c(ON_USER_BUBBLE), c(USER_BUBBLE)) >= 4.5, "bulle de l'utilisateur");
            assert!(contrast(c(ON_COLOR), c(DANGER_FILL)) >= 4.5, "notification d'erreur");
            for (name, dot) in [("travaille", STATUS_BUSY), ("terminée", STATUS_DONE), ("en attente", STATUS_WAIT)] {
                for surface in [BG_ELEV, BG_ELEV_2, SELECTED] {
                    assert!(contrast(c(dot), c(surface)) >= 3.0, "pastille « {name} » sur {surface:?} (sombre : {dark})");
                }
            }
        }
    }

    #[test]
    fn dark_theme_reaches_wcag_aa() {
        let c = |t: Tok| t.dark;
        for surface in [BG, BG_ELEV, BG_ELEV_2, CODE_BG, SURFACE, INPUT_BG, FIELD_BG] {
            for (name, fg) in [("muted", MUTED), ("danger", DANGER), ("lien", ACCENT_HOVER), ("danger_text", DANGER_TEXT), ("ok", OK_TEXT), ("attente", WAIT_TEXT)] {
                assert!(contrast(c(fg), c(surface)) >= 4.0, "{name} sur {surface:?}");
            }
        }
        assert!(contrast(c(DANGER_TEXT), c(ERROR_BG)) >= 4.5, "erreur");
        assert!(contrast(c(OK_TEXT), c(ADD_BG)) >= 4.5, "succès");
        assert!(contrast(c(ADD_TEXT), c(ADD_STRONG)) >= 4.5 && contrast(c(DEL_TEXT), c(DEL_STRONG)) >= 4.5, "mots changés");
        // Texte posé sur un voile d'accent translucide.
        for surface in [BG, BG_ELEV, BG_ELEV_2] {
            for a in [0.14, 0.2, 0.24, 0.38] {
                assert!(contrast(c(ON_ACCENT_SOFT), over(c(ACCENT), a, c(surface))) >= 4.5, "voile {a} sur {surface:?}");
            }
        }
        for (i, s) in CHART_SERIES.iter().enumerate() {
            assert!(contrast(c(*s), c(BG_ELEV)) >= 4.5, "série {i}");
        }
        // Bordures visibles sur chaque surface (sans être criardes).
        for surface in [BG, BG_ELEV, BG_ELEV_2] {
            assert!(contrast(c(BORDER), c(surface)) >= 1.3, "bordure sur {surface:?}");
        }
        // Gris de l'app Claude, du fond à l'élément choisi : chaque niveau se distingue du
        // précédent (fond < barre latérale < cartes < relief < saisie < sélection).
        let levels = [(BG, 0x19), (BG_ELEV, 0x1f), (SURFACE, 0x20), (BG_ELEV_2, 0x2a), (INPUT_BG, 0x30), (SELECTED, 0x40)];
        for (t, gray) in levels {
            assert_eq!(c(t), Color32::from_gray(gray), "{t:?}");
        }
        assert_eq!(c(TEXT), Color32::from_gray(0xf0));
        assert_eq!((c(CODE_BG), c(FIELD_BG), c(RAISED)), (c(SURFACE), c(INPUT_BG), c(SELECTED)));
        // Surfaces et textes en gris neutres (aucune teinte brune).
        for t in [BG_ELEV, BG_ELEV_2, BG_HOVER, BORDER, KEY_EDGE, CODE_BG, SURFACE, RAISED, INPUT_BG, FIELD_BG, SELECTED, HUNK_BG, TEXT, TEXT_DIM, MUTED, USER_BUBBLE] {
            let s = c(t);
            assert!(s.r() == s.g() && s.g() == s.b(), "{t:?} doit être un gris neutre");
        }
    }

    #[test]
    fn light_theme_is_unchanged() {
        // Valeurs historiques du thème Parchment.
        assert_eq!(BG.light, hex(0xf4f3ee));
        assert_eq!(TEXT.light, hex(0x463f3a));
        assert_eq!(ACCENT_HOVER.light, hex(0xd2937f));
        assert_eq!(USER_BUBBLE.light, ACCENT.light);
        assert_eq!(ON_USER_BUBBLE.light, ON_ACCENT.light);
        assert_eq!(ON_ACCENT_SOFT.light, ON_ACCENT.light);
        assert_eq!(SURFACE.light, Color32::WHITE);
        assert_eq!((INPUT_BG.light, FIELD_BG.light, SELECTED.light), (BG_ELEV.light, BG_ELEV_2.light, BG_ELEV_2.light), "nouveaux jetons : clair inchangé");
        assert_eq!(warm_shadow_light(15), Color32::from_rgba_unmultiplied(70, 63, 58, 15));
        let v = visuals(false);
        assert_eq!(v.selection.bg_fill, ACCENT.light.gamma_multiply(0.55));
        assert_eq!(v.extreme_bg_color, Color32::WHITE);
        assert!(!v.dark_mode && visuals(true).dark_mode);
    }

    #[test]
    fn elevation_grows_level_by_level() {
        let levels = [Elevation::Resting, Elevation::Raised, Elevation::Floating, Elevation::Modal];
        for dark in [false, true] {
            for pair in levels.windows(2) {
                let (low, high) = (pair[0].shadow_in(dark), pair[1].shadow_in(dark));
                assert!(high.offset[1] > low.offset[1] && high.blur > low.blur && high.color.a() > low.color.a(), "{pair:?} (sombre : {dark})");
            }
        }
        // Une ombre plus légère qu'en clair disparaîtrait sur un fond sombre.
        for l in levels {
            assert!(l.shadow_in(true).color.a() > l.shadow_in(false).color.a(), "{l:?}");
        }
        assert!(RADIUS_XS < RADIUS_SM && RADIUS_SM < RADIUS && RADIUS < RADIUS_LG);
    }

    #[test]
    fn key_edges_stand_out_from_their_face_and_ground() {
        for dark in [false, true] {
            let c = |t: Tok| t.of(dark);
            // La tranche se lit contre la face de la touche et contre la surface dessous.
            for ground in [BG, BG_ELEV, SURFACE] {
                let min = if dark { 1.1 } else { 1.5 };
                assert!(contrast(c(KEY_EDGE), c(ground)) >= min, "tranche sur {ground:?} (sombre : {dark})");
            }
            assert!(contrast(c(ACCENT_EDGE), c(ACCENT)) >= 1.4, "tranche d'accent (sombre : {dark})");
        }
    }

    fn warm_shadow_light(alpha: u8) -> Color32 {
        with_alpha(TEXT.light, alpha)
    }

    #[test]
    fn terminal_palette_is_readable() {
        for dark in [false, true] {
            let c = |t: Tok| t.of(dark);
            let bg = c(TERM_BG);
            assert!(contrast(c(TERM_FG), bg) >= 7.0, "texte du terminal (sombre : {dark})");
            assert!(contrast(c(TERM_FG), c(TERM_SELECTION)) >= 4.5, "texte sélectionné (sombre : {dark})");
            assert!(contrast(c(TERM_CURSOR), bg) >= 3.0, "curseur (sombre : {dark})");
            // Le texte sous le curseur plein prend la couleur du fond.
            assert!(contrast(bg, c(TERM_CURSOR)) >= 4.5, "texte sous le curseur (sombre : {dark})");
            // Couleurs de texte : rouge à cyan, normales et vives.
            for i in (1..=6).chain(9..=14) {
                assert!(contrast(c(TERM_ANSI[i]), bg) >= 4.5, "couleur ANSI {i} (sombre : {dark})");
            }
            // Gris vif : texte atténué (suggestions de PSReadLine…).
            assert!(contrast(c(TERM_ANSI[8]), bg) >= 3.0, "gris vif (sombre : {dark})");
            // Couleur de texte « naturelle » du thème : noir en clair, blanc en sombre.
            let text = if dark { [7, 15] } else { [0, 0] };
            for i in text {
                assert!(contrast(c(TERM_ANSI[i]), bg) >= 7.0, "couleur ANSI {i} (sombre : {dark})");
            }
        }
        // Le terminal sombre reste dans les gris neutres de l'app Claude.
        for t in [TERM_BG, TERM_FG, TERM_CURSOR] {
            let s = t.dark;
            assert!(s.r() == s.g() && s.g() == s.b(), "{t:?} doit être un gris neutre");
        }
    }

    #[test]
    fn terminal_colors_convert_and_stay_readable() {
        assert_eq!(term_indexed(1), *TERM_ANSI[1]);
        assert_eq!(term_indexed(16), Color32::from_rgb(0, 0, 0));
        assert_eq!(term_indexed(196), Color32::from_rgb(255, 0, 0));
        assert_eq!(term_indexed(21), Color32::from_rgb(0, 0, 255));
        assert_eq!(term_indexed(244), Color32::from_gray(128));
        assert_eq!(term_indexed(255), Color32::from_gray(238));
        assert_eq!(term_rgb(1, 2, 3), Color32::from_rgb(1, 2, 3));
        for dark in [false, true] {
            let bg = TERM_BG.of(dark);
            // Une couleur déjà lisible ne bouge pas.
            assert_eq!(term_readable(TERM_FG.of(dark), bg), TERM_FG.of(dark));
            // Blanc sur fond clair, noir sur fond sombre, jaune vif 256 : rattrapés.
            for fg in [Color32::from_rgb(255, 255, 255), Color32::from_rgb(0, 0, 0), term_indexed(226), term_indexed(250)] {
                let out = term_readable(fg, bg);
                assert!(contrast(out, bg) >= TERM_MIN_CONTRAST - 0.05, "{fg:?} → {out:?} sur {bg:?}");
            }
        }
        // Texte blanc sur fond bleu : déjà lisible, inchangé.
        assert_eq!(term_readable(Color32::from_rgb(255, 255, 255), Color32::from_rgb(0, 0, 160)), Color32::from_rgb(255, 255, 255));
        assert!((rel_luminance(Color32::from_rgb(255, 255, 255)) - 1.0).abs() < 1e-4);
    }

    #[test]
    fn preference_round_trips() {
        for a in [Appearance::System, Appearance::Light, Appearance::Dark] {
            assert_eq!(Appearance::from_pref(Some(a.as_pref())), a);
        }
        assert_eq!(Appearance::from_pref(None), Appearance::System);
        assert_eq!(Appearance::from_pref(Some("violet")), Appearance::System);
    }

    #[test]
    fn tokens_read_as_colors() {
        // Lecture du thème courant (clair par défaut dans les tests unitaires).
        let c: Color32 = TEXT.into();
        assert_eq!(c, TEXT.of(is_dark()));
        assert_eq!(TEXT, c);
        assert_eq!(TEXT.gamma_multiply(1.0), c);
    }
}
