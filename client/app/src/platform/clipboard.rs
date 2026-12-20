//! Presse-papiers (contrat §1.3, `clipboard`) : texte Unicode seulement (`CF_UNICODETEXT`).

use std::time::Duration;

use windows_sys::Win32::Foundation::GlobalFree;
use windows_sys::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData};
use windows_sys::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock};
use windows_sys::Win32::System::Ole::CF_UNICODETEXT;

const BUSY: &str = "The clipboard is busy (another app has it open): try again.";

/// Presse-papiers ouvert, refermé à la fin de sa portée.
struct Open;

impl Open {
    /// Une autre appli peut le tenir un instant : quelques essais.
    fn new() -> Result<Open, String> {
        for attempt in 0..10 {
            if attempt > 0 {
                std::thread::sleep(Duration::from_millis(30));
            }
            // SAFETY : sans fenêtre propriétaire ; refermé par `Drop`.
            if unsafe { OpenClipboard(std::ptr::null_mut()) } != 0 {
                return Ok(Open);
            }
        }
        Err(BUSY.into())
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        // SAFETY : ouvert par `Open::new`.
        unsafe { CloseClipboard() };
    }
}

/// Fins de ligne de Windows (« \r\n ») pour le texte écrit.
pub(super) fn crlf(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + text.len() / 16);
    let mut previous = '\0';
    for c in text.chars() {
        if c == '\n' && previous != '\r' {
            out.push('\r');
        }
        out.push(c);
        previous = c;
    }
    out
}

/// Texte du presse-papiers (vide s'il n'y en a pas).
pub(super) fn read() -> Result<String, String> {
    let _open = Open::new()?;
    // SAFETY : presse-papiers ouvert ; le bloc reste au presse-papiers (lu sans être libéré),
    // verrouillé le temps de la copie et lu dans les limites de sa taille.
    unsafe {
        let handle = GetClipboardData(u32::from(CF_UNICODETEXT));
        if handle.is_null() {
            return Ok(String::new());
        }
        let ptr = GlobalLock(handle) as *const u16;
        if ptr.is_null() {
            return Err("The clipboard text cannot be read.".into());
        }
        let units = std::slice::from_raw_parts(ptr, GlobalSize(handle) / 2);
        let end = units.iter().position(|&u| u == 0).unwrap_or(units.len());
        let text = String::from_utf16_lossy(&units[..end]);
        GlobalUnlock(handle);
        // Lu comme il a été écrit : « \n » (le modèle relit ce qu'il a mis, au caractère près).
        Ok(text.replace("\r\n", "\n"))
    }
}

/// Remplace le contenu du presse-papiers par ce texte.
pub(super) fn write(text: &str) -> Result<(), String> {
    let units: Vec<u16> = crlf(text).encode_utf16().chain(std::iter::once(0)).collect();
    let _open = Open::new()?;
    // SAFETY : presse-papiers ouvert ; bloc alloué de la taille copiée ; cédé au presse-papiers
    // si SetClipboardData réussit, libéré ici sinon.
    unsafe {
        EmptyClipboard();
        let block = GlobalAlloc(GMEM_MOVEABLE, units.len() * 2);
        if block.is_null() {
            return Err("Not enough memory for the clipboard.".into());
        }
        let ptr = GlobalLock(block) as *mut u16;
        if ptr.is_null() {
            GlobalFree(block);
            return Err("Not enough memory for the clipboard.".into());
        }
        std::ptr::copy_nonoverlapping(units.as_ptr(), ptr, units.len());
        GlobalUnlock(block);
        if SetClipboardData(u32::from(CF_UNICODETEXT), block).is_null() {
            GlobalFree(block);
            return Err("Windows refused the clipboard text.".into());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn written_text_uses_windows_line_endings() {
        assert_eq!(crlf("a\nb\r\nc\n"), "a\r\nb\r\nc\r\n");
        assert_eq!(crlf("é"), "é");
    }
}
