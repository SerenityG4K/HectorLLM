//! Tenues de saison : l'été et l'hiver habillent la créature et lui donnent des gestes à elles.
//! Au printemps et en automne, elle reste comme elle est.

use std::sync::atomic::{AtomicI64, AtomicU8, Ordering};

use egui::Context;

use crate::util;

/// Tenue portée.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Season {
    /// Sans tenue.
    #[default]
    Plain,
    Summer,
    Winter,
}

/// Choix de l'utilisateur.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Wardrobe {
    /// Suit le calendrier.
    #[default]
    Auto,
    Summer,
    Winter,
    /// Jamais de tenue.
    Plain,
}

impl Wardrobe {
    /// Préférence locale (« auto » par défaut).
    pub const PREF_KEY: &'static str = "buddy.season";

    pub fn from_pref(value: Option<&str>) -> Self {
        match value {
            Some("summer") => Wardrobe::Summer,
            Some("winter") => Wardrobe::Winter,
            Some("none") => Wardrobe::Plain,
            _ => Wardrobe::Auto,
        }
    }

    pub fn as_pref(self) -> &'static str {
        match self {
            Wardrobe::Auto => "auto",
            Wardrobe::Summer => "summer",
            Wardrobe::Winter => "winter",
            Wardrobe::Plain => "none",
        }
    }

    /// Tenue de ce choix pendant le mois donné (1 à 12).
    fn worn_in(self, month: u8) -> Season {
        match (self, month) {
            (Wardrobe::Summer, _) | (Wardrobe::Auto, 6..=8) => Season::Summer,
            (Wardrobe::Winter, _) | (Wardrobe::Auto, 12 | 1 | 2) => Season::Winter,
            _ => Season::Plain,
        }
    }
}

static WARDROBE: AtomicU8 = AtomicU8::new(0);

/// Applique le choix (démarrage, réglages).
pub fn set_wardrobe(ctx: &Context, w: Wardrobe) {
    WARDROBE.store(w as u8, Ordering::Relaxed);
    ctx.request_repaint();
}

pub fn wardrobe() -> Wardrobe {
    [Wardrobe::Auto, Wardrobe::Summer, Wardrobe::Winter, Wardrobe::Plain][WARDROBE.load(Ordering::Relaxed) as usize % 4]
}

/// Tenue portée en ce moment.
pub fn season() -> Season {
    wardrobe().worn_in(month())
}

/// Neige-t-il en ce moment ? L'hiver du calendrier, sauf si la tenue de la créature (`dressed` :
/// elle est montrée) dit autre chose.
pub(super) fn snowy(dressed: bool) -> bool {
    snows(if dressed { wardrobe() } else { Wardrobe::Auto }, month())
}

/// Sans tenue, elle garde quand même la neige de la saison.
fn snows(w: Wardrobe, month: u8) -> bool {
    let w = if w == Wardrobe::Plain { Wardrobe::Auto } else { w };
    w.worn_in(month) == Season::Winter
}

/// Mois local, relu au plus une fois par minute.
fn month() -> u8 {
    static MONTH: AtomicU8 = AtomicU8::new(0);
    static READ_AT: AtomicI64 = AtomicI64::new(0);
    let now = util::now_ms();
    if MONTH.load(Ordering::Relaxed) == 0 || (now - READ_AT.load(Ordering::Relaxed)).abs() > 60_000 {
        MONTH.store(util::local_month(now), Ordering::Relaxed);
        READ_AT.store(now, Ordering::Relaxed);
    }
    MONTH.load(Ordering::Relaxed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_snows_from_december_to_february() {
        for m in 1..=12 {
            let winter = matches!(m, 12 | 1 | 2);
            assert_eq!(snows(Wardrobe::Auto, m), winter);
            assert_eq!(snows(Wardrobe::Plain, m), winter);
            assert!(snows(Wardrobe::Winter, m) && !snows(Wardrobe::Summer, m));
        }
    }

    #[test]
    fn the_calendar_dresses_it_and_a_choice_wins() {
        let worn = |m| Wardrobe::Auto.worn_in(m);
        assert_eq!([12, 1, 2].map(worn), [Season::Winter; 3]);
        assert_eq!([6, 7, 8].map(worn), [Season::Summer; 3]);
        assert_eq!([3, 4, 5, 9, 10, 11].map(worn), [Season::Plain; 6]);
        for m in 1..=12 {
            assert_eq!(Wardrobe::Summer.worn_in(m), Season::Summer);
            assert_eq!(Wardrobe::Winter.worn_in(m), Season::Winter);
            assert_eq!(Wardrobe::Plain.worn_in(m), Season::Plain);
        }
    }

    #[test]
    fn the_choice_survives_a_restart() {
        for w in [Wardrobe::Auto, Wardrobe::Summer, Wardrobe::Winter, Wardrobe::Plain] {
            assert_eq!(Wardrobe::from_pref(Some(w.as_pref())), w);
        }
        assert_eq!(Wardrobe::from_pref(None), Wardrobe::Auto);
        assert_eq!(Wardrobe::from_pref(Some("autre")), Wardrobe::Auto);
    }
}
