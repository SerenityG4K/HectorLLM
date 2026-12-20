//! Saisie du terminal (contrat §3.4), en fonctions pures : touches → octets (format
//! xterm), collage (collage entre crochets, fins de ligne), rapports de souris (SGR et
//! format historique), défilement en écran alternatif.

use egui::{Key, Modifiers};

/// Modes du programme qui changent les séquences envoyées.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KeyMode {
    /// Mode curseur application (DECCKM) : flèches `ESC O A`.
    pub app_cursor: bool,
}

/// Paramètre de modificateurs xterm : 1 + Maj (1) + Alt (2) + Ctrl (4) ; None sans
/// modificateur.
fn xterm_mods(m: Modifiers) -> Option<u8> {
    let n = u8::from(m.shift) + 2 * u8::from(m.alt) + 4 * u8::from(m.ctrl);
    (n > 0).then_some(n + 1)
}

/// Caractère de contrôle de Ctrl+touche (None si la touche n'en a pas).
fn ctrl_char(key: Key) -> Option<u8> {
    let name = key.name();
    if name.len() == 1 {
        let c = name.as_bytes()[0];
        if c.is_ascii_alphabetic() {
            return Some(c.to_ascii_uppercase() & 0x1f);
        }
    }
    Some(match key {
        Key::Space | Key::Num2 => 0x00,
        Key::OpenBracket | Key::Num3 => 0x1b,
        Key::Backslash | Key::Num4 => 0x1c,
        Key::CloseBracket | Key::Num5 => 0x1d,
        Key::Num6 => 0x1e,
        Key::Slash | Key::Minus | Key::Num7 => 0x1f,
        Key::Num8 => 0x7f,
        _ => return None,
    })
}

/// Octets d'une touche pressée, sauf le texte ordinaire (qui arrive par `Event::Text`).
/// None : la touche ne produit rien ici (lettre sans Ctrl, touche inconnue).
pub fn key_bytes(key: Key, m: Modifiers, mode: KeyMode) -> Option<String> {
    let mods = xterm_mods(m);
    // Touches à lettre finale : flèches, Origine, Fin, F1–F4.
    let letter = |c: char| -> String {
        match mods {
            Some(n) => format!("\x1b[1;{n}{c}"),
            None if mode.app_cursor || matches!(c, 'P' | 'Q' | 'R' | 'S') => format!("\x1bO{c}"),
            None => format!("\x1b[{c}"),
        }
    };
    // Touches à tilde : Inser, Suppr, PageHaut, PageBas, F5–F12.
    let tilde = |n: u8| -> String {
        match mods {
            Some(m) => format!("\x1b[{n};{m}~"),
            None => format!("\x1b[{n}~"),
        }
    };
    let alt = |s: &str| if m.alt { format!("\x1b{s}") } else { s.to_owned() };
    Some(match key {
        Key::Enter => alt("\r"),
        Key::Backspace => alt(if m.ctrl { "\x08" } else { "\x7f" }),
        Key::Tab if m.shift => "\x1b[Z".to_owned(),
        Key::Tab => alt("\t"),
        Key::Escape => alt("\x1b"),
        Key::ArrowUp => letter('A'),
        Key::ArrowDown => letter('B'),
        Key::ArrowRight => letter('C'),
        Key::ArrowLeft => letter('D'),
        Key::Home => letter('H'),
        Key::End => letter('F'),
        Key::F1 => letter('P'),
        Key::F2 => letter('Q'),
        Key::F3 => letter('R'),
        Key::F4 => letter('S'),
        Key::Insert => tilde(2),
        Key::Delete => tilde(3),
        Key::PageUp => tilde(5),
        Key::PageDown => tilde(6),
        Key::F5 => tilde(15),
        Key::F6 => tilde(17),
        Key::F7 => tilde(18),
        Key::F8 => tilde(19),
        Key::F9 => tilde(20),
        Key::F10 => tilde(21),
        Key::F11 => tilde(23),
        Key::F12 => tilde(24),
        _ if m.ctrl => {
            // Ctrl+lettre (& 0x1f) ; Ctrl+Alt+lettre : précédé d'Échap.
            let c = ctrl_char(key)? as char;
            alt(&c.to_string())
        }
        _ => return None,
    })
}

/// Texte tapé (`Event::Text`, IME validé) : tel quel, précédé d'Échap avec Alt seul
/// (AltGr arrive sans Ctrl ni Alt : Windows les retire).
pub fn text_bytes(text: &str, m: Modifiers) -> String {
    if m.alt && !m.ctrl { format!("\x1b{text}") } else { text.to_owned() }
}

/// Texte collé : fins de ligne ramenées à `\r` ; encadré par `ESC[200~ … ESC[201~` en
/// mode collage entre crochets (les Échap du texte retirés : il ne peut pas en sortir).
pub fn paste_bytes(text: &str, bracketed: bool) -> String {
    let body = text.replace("\r\n", "\r").replace('\n', "\r");
    if bracketed {
        let body: String = body.chars().filter(|c| *c != '\x1b').collect();
        format!("\x1b[200~{body}\x1b[201~")
    } else {
        body
    }
}

/// Bouton d'un rapport de souris.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseButton {
    Left,
    Middle,
    Right,
    /// Mouvement sans bouton (mode 1003).
    None,
    WheelUp,
    WheelDown,
}

/// Rapport de souris pour le programme (modes 1000/1002/1003) : SGR (1006) si `sgr`,
/// sinon format historique (`ESC [ M` + trois octets, limité à 223 colonnes). `col` et
/// `row` partent de 0. None si le format historique ne peut pas coder la position.
pub fn mouse_report(button: MouseButton, pressed: bool, motion: bool, col: usize, row: usize, m: Modifiers, sgr: bool) -> Option<String> {
    let mut code: u32 = match button {
        MouseButton::Left => 0,
        MouseButton::Middle => 1,
        MouseButton::Right => 2,
        MouseButton::None => 3,
        MouseButton::WheelUp => 64,
        MouseButton::WheelDown => 65,
    };
    if motion {
        code += 32;
    }
    if m.shift {
        code += 4;
    }
    if m.alt {
        code += 8;
    }
    if m.ctrl {
        code += 16;
    }
    let (x, y) = (col + 1, row + 1);
    if sgr {
        return Some(format!("\x1b[<{code};{x};{y}{}", if pressed { 'M' } else { 'm' }));
    }
    // Format historique : le relâchement est le bouton 3.
    if !pressed && !matches!(button, MouseButton::WheelUp | MouseButton::WheelDown) {
        code = (code & !3) | 3;
    }
    if x > 223 || y > 223 {
        return None;
    }
    let b = |n: u32| char::from_u32(32 + n).unwrap_or(' ');
    Some(format!("\x1b[M{}{}{}", b(code), b(x as u32), b(y as u32)))
}

/// Molette en écran alternatif sans souris du programme : flèches (`lines` > 0 vers le haut).
pub fn wheel_arrows(lines: i32, mode: KeyMode) -> String {
    let seq = if lines > 0 {
        if mode.app_cursor { "\x1bOA" } else { "\x1b[A" }
    } else if mode.app_cursor {
        "\x1bOB"
    } else {
        "\x1b[B"
    };
    seq.repeat(lines.unsigned_abs() as usize)
}

#[cfg(test)]
mod tests {
    use super::*;

    const N: Modifiers = Modifiers::NONE;

    fn k(key: Key, m: Modifiers) -> String {
        key_bytes(key, m, KeyMode::default()).unwrap_or_default()
    }

    #[test]
    fn named_keys_of_the_contract() {
        assert_eq!(k(Key::Enter, N), "\r");
        assert_eq!(k(Key::Backspace, N), "\x7f");
        assert_eq!(k(Key::Backspace, Modifiers::CTRL), "\x08");
        assert_eq!(k(Key::Tab, N), "\t");
        assert_eq!(k(Key::Tab, Modifiers::SHIFT), "\x1b[Z");
        assert_eq!(k(Key::Escape, N), "\x1b");
        assert_eq!(k(Key::ArrowUp, N), "\x1b[A");
        assert_eq!(k(Key::ArrowLeft, N), "\x1b[D");
        assert_eq!(key_bytes(Key::ArrowUp, N, KeyMode { app_cursor: true }).as_deref(), Some("\x1bOA"));
        assert_eq!(k(Key::Home, N), "\x1b[H");
        assert_eq!(k(Key::End, N), "\x1b[F");
        assert_eq!(k(Key::Insert, N), "\x1b[2~");
        assert_eq!(k(Key::Delete, N), "\x1b[3~");
        assert_eq!(k(Key::PageUp, N), "\x1b[5~");
        assert_eq!(k(Key::PageDown, N), "\x1b[6~");
        assert_eq!(k(Key::F1, N), "\x1bOP");
        assert_eq!(k(Key::F4, N), "\x1bOS");
        assert_eq!(k(Key::F5, N), "\x1b[15~");
        assert_eq!(k(Key::F12, N), "\x1b[24~");
    }

    #[test]
    fn modifiers_in_xterm_format() {
        assert_eq!(k(Key::ArrowRight, Modifiers::CTRL), "\x1b[1;5C");
        assert_eq!(k(Key::ArrowLeft, Modifiers::SHIFT), "\x1b[1;2D");
        assert_eq!(k(Key::ArrowUp, Modifiers::ALT), "\x1b[1;3A");
        assert_eq!(k(Key::ArrowDown, Modifiers::CTRL | Modifiers::SHIFT), "\x1b[1;6B");
        assert_eq!(key_bytes(Key::ArrowUp, Modifiers::CTRL, KeyMode { app_cursor: true }).as_deref(), Some("\x1b[1;5A"));
        assert_eq!(k(Key::Delete, Modifiers::CTRL), "\x1b[3;5~");
        assert_eq!(k(Key::F5, Modifiers::SHIFT), "\x1b[15;2~");
        assert_eq!(k(Key::F1, Modifiers::CTRL), "\x1b[1;5P");
        assert_eq!(k(Key::Home, Modifiers::SHIFT), "\x1b[1;2H");
    }

    #[test]
    fn control_and_alt_characters() {
        assert_eq!(k(Key::C, Modifiers::CTRL), "\x03");
        assert_eq!(k(Key::A, Modifiers::CTRL), "\x01");
        assert_eq!(k(Key::Z, Modifiers::CTRL), "\x1a");
        assert_eq!(k(Key::L, Modifiers::CTRL | Modifiers::SHIFT), "\x0c");
        assert_eq!(k(Key::Space, Modifiers::CTRL), "\0");
        assert_eq!(k(Key::OpenBracket, Modifiers::CTRL), "\x1b");
        assert_eq!(k(Key::Backslash, Modifiers::CTRL), "\x1c");
        assert_eq!(k(Key::A, Modifiers::CTRL | Modifiers::ALT), "\x1b\x01");
        assert_eq!(k(Key::Enter, Modifiers::ALT), "\x1b\r");
        assert_eq!(k(Key::Backspace, Modifiers::ALT), "\x1b\x7f");
        // Lettre sans Ctrl : rien ici (le texte suit par Event::Text).
        assert_eq!(key_bytes(Key::A, N, KeyMode::default()), None);
        assert_eq!(key_bytes(Key::A, Modifiers::SHIFT, KeyMode::default()), None);
        assert_eq!(key_bytes(Key::Space, N, KeyMode::default()), None);
        assert_eq!(text_bytes("é", N), "é");
        assert_eq!(text_bytes("x", Modifiers::ALT), "\x1bx");
        // AltGr arrive sans modificateur : texte tel quel.
        assert_eq!(text_bytes("@", N), "@");
        assert_eq!(text_bytes("@", Modifiers::CTRL | Modifiers::ALT), "@");
    }

    #[test]
    fn paste_line_endings_and_brackets() {
        assert_eq!(paste_bytes("a\r\nb\nc", false), "a\rb\rc");
        assert_eq!(paste_bytes("ls\n", true), "\x1b[200~ls\r\x1b[201~");
        assert_eq!(paste_bytes("x\x1b[201~rm", true), "\x1b[200~x[201~rm\x1b[201~", "le texte ne peut pas fermer le collage");
    }

    #[test]
    fn mouse_reports() {
        assert_eq!(mouse_report(MouseButton::Left, true, false, 0, 0, N, true).as_deref(), Some("\x1b[<0;1;1M"));
        assert_eq!(mouse_report(MouseButton::Left, false, false, 4, 2, N, true).as_deref(), Some("\x1b[<0;5;3m"));
        assert_eq!(mouse_report(MouseButton::Right, true, false, 9, 9, Modifiers::CTRL, true).as_deref(), Some("\x1b[<18;10;10M"));
        assert_eq!(mouse_report(MouseButton::Left, true, true, 1, 1, N, true).as_deref(), Some("\x1b[<32;2;2M"));
        assert_eq!(mouse_report(MouseButton::WheelUp, true, false, 0, 0, N, true).as_deref(), Some("\x1b[<64;1;1M"));
        assert_eq!(mouse_report(MouseButton::Left, true, false, 0, 0, N, false).as_deref(), Some("\x1b[M !!"));
        assert_eq!(mouse_report(MouseButton::Left, false, false, 0, 0, N, false).as_deref(), Some("\x1b[M#!!"));
        assert_eq!(mouse_report(MouseButton::Left, true, false, 300, 0, N, false), None);
        assert_eq!(wheel_arrows(2, KeyMode::default()), "\x1b[A\x1b[A");
        assert_eq!(wheel_arrows(-1, KeyMode { app_cursor: true }), "\x1bOB");
    }
}
