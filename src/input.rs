//! Navigation key bindings and translation of host key events into the byte
//! sequences an xterm-compatible terminal would send.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyBinding {
    pub code: KeyCode,
    pub modifiers: KeyModifiers,
}

impl KeyBinding {
    /// Parses strings such as `ctrl+space`, `ctrl+g`, `alt+n` or `f12`.
    pub fn parse(text: &str) -> Option<KeyBinding> {
        let lower = text.trim().to_ascii_lowercase();
        let mut parts: Vec<&str> = lower.split('+').map(str::trim).collect();
        let key = parts.pop()?;
        let mut modifiers = KeyModifiers::NONE;
        for part in parts {
            modifiers |= match part {
                "ctrl" | "control" => KeyModifiers::CONTROL,
                "alt" | "meta" | "option" => KeyModifiers::ALT,
                "shift" => KeyModifiers::SHIFT,
                _ => return None,
            };
        }
        let code = match key {
            "space" => KeyCode::Char(' '),
            "esc" | "escape" => KeyCode::Esc,
            "tab" => KeyCode::Tab,
            "enter" => KeyCode::Enter,
            _ if key.chars().count() == 1 => KeyCode::Char(key.chars().next()?),
            _ => KeyCode::F(key.strip_prefix('f')?.parse().ok().filter(|n| (1..=12).contains(n))?),
        };
        // A plain printable key would make normal typing impossible.
        if matches!(code, KeyCode::Char(_)) && (modifiers - KeyModifiers::SHIFT).is_empty() {
            return None;
        }
        Some(KeyBinding { code, modifiers })
    }

    pub fn matches(&self, key: &KeyEvent) -> bool {
        match (self.code, key.code) {
            // Shift state is not reliably reported together with Ctrl/Alt.
            (KeyCode::Char(a), KeyCode::Char(b)) => {
                a.eq_ignore_ascii_case(&b)
                    && (self.modifiers - KeyModifiers::SHIFT) == (key.modifiers - KeyModifiers::SHIFT)
            }
            (a, b) => a == b && self.modifiers == key.modifiers,
        }
    }
}

impl std::fmt::Display for KeyBinding {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        for (m, name) in
            [(KeyModifiers::CONTROL, "Ctrl+"), (KeyModifiers::ALT, "Alt+"), (KeyModifiers::SHIFT, "Shift+")]
        {
            if self.modifiers.contains(m) {
                f.write_str(name)?;
            }
        }
        match self.code {
            KeyCode::Char(' ') => f.write_str("Space"),
            KeyCode::Char(c) => write!(f, "{}", c.to_ascii_uppercase()),
            code => write!(f, "{code}"),
        }
    }
}

/// Encodes a key press for the child. `app_cursor` is DECCKM (application
/// cursor keys) as requested by the child. Returns an empty vec for keys that
/// have no terminal encoding.
pub fn encode_key(key: &KeyEvent, app_cursor: bool) -> Vec<u8> {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    let shift = key.modifiers.contains(KeyModifiers::SHIFT);
    // xterm modifier parameter: 1 + shift + 2*alt + 4*ctrl.
    let m = 1 + shift as u8 + 2 * alt as u8 + 4 * ctrl as u8;

    let mut out = Vec::new();
    let mut esc_prefix = alt;
    match key.code {
        // Like xterm without modifyOtherKeys, Ctrl on keys without a control
        // code is dropped.
        KeyCode::Char(c) => match control_byte(c).filter(|_| ctrl) {
            Some(b) => out.push(b),
            None => out.extend(c.to_string().bytes()),
        },
        KeyCode::Enter => out.push(b'\r'),
        KeyCode::Tab => out.push(b'\t'),
        KeyCode::BackTab => {
            esc_prefix = false;
            out.extend(b"\x1b[Z");
        }
        KeyCode::Backspace => out.push(if ctrl { 0x08 } else { 0x7f }),
        KeyCode::Esc => out.push(0x1b),
        KeyCode::Null => out.push(0),
        KeyCode::Up | KeyCode::Down | KeyCode::Right | KeyCode::Left | KeyCode::Home | KeyCode::End => {
            esc_prefix = false;
            let c = match key.code {
                KeyCode::Up => 'A',
                KeyCode::Down => 'B',
                KeyCode::Right => 'C',
                KeyCode::Left => 'D',
                KeyCode::Home => 'H',
                _ => 'F',
            };
            if m > 1 {
                out.extend(format!("\x1b[1;{m}{c}").bytes());
            } else if app_cursor {
                out.extend(format!("\x1bO{c}").bytes());
            } else {
                out.extend(format!("\x1b[{c}").bytes());
            }
        }
        KeyCode::Insert | KeyCode::Delete | KeyCode::PageUp | KeyCode::PageDown => {
            esc_prefix = false;
            let n = match key.code {
                KeyCode::Insert => 2,
                KeyCode::Delete => 3,
                KeyCode::PageUp => 5,
                _ => 6,
            };
            out.extend(tilde(n, m));
        }
        KeyCode::F(n @ 1..=4) => {
            esc_prefix = false;
            let c = (b'P' + n - 1) as char;
            if m > 1 {
                out.extend(format!("\x1b[1;{m}{c}").bytes());
            } else {
                out.extend(format!("\x1bO{c}").bytes());
            }
        }
        KeyCode::F(n @ 5..=12) => {
            esc_prefix = false;
            let code = [15, 17, 18, 19, 20, 21, 23, 24][(n - 5) as usize];
            out.extend(tilde(code, m));
        }
        _ => {}
    }
    if esc_prefix && !out.is_empty() {
        out.insert(0, 0x1b);
    }
    out
}

fn tilde(n: u8, m: u8) -> Vec<u8> {
    if m > 1 { format!("\x1b[{n};{m}~") } else { format!("\x1b[{n}~") }.into_bytes()
}

fn control_byte(c: char) -> Option<u8> {
    match c.to_ascii_lowercase() {
        c @ 'a'..='z' => Some(c as u8 - b'a' + 1),
        ' ' | '@' | '2' => Some(0),
        '[' | '3' => Some(0x1b),
        '\\' | '4' => Some(0x1c),
        ']' | '5' => Some(0x1d),
        '^' | '6' => Some(0x1e),
        '_' | '-' | '7' => Some(0x1f),
        '?' | '8' => Some(0x7f),
        _ => None,
    }
}

/// Encodes pasted text. Newlines become carriage returns like a real
/// terminal, and an embedded paste terminator cannot end the paste early.
pub fn encode_paste(text: &str, bracketed: bool) -> Vec<u8> {
    let text = text.replace("\r\n", "\r").replace('\n', "\r");
    if bracketed {
        format!("\x1b[200~{}\x1b[201~", text.replace("\x1b[201~", "")).into_bytes()
    } else {
        text.into_bytes()
    }
}

/// Encodes a left click at a 0-based cell for a child that asked for mouse
/// reports: the press, and the release unless it wants presses only.
/// Returns nothing for a cell the encoding cannot express.
pub fn encode_click(
    col: u16,
    row: u16,
    mode: vt100::MouseProtocolMode,
    encoding: vt100::MouseProtocolEncoding,
) -> Vec<u8> {
    use vt100::{MouseProtocolEncoding as E, MouseProtocolMode as M};
    let (x, y) = (u32::from(col) + 1, u32::from(row) + 1);
    let events: &[(u32, bool)] = if mode == M::Press { &[(0, true)] } else { &[(0, true), (3, false)] };
    let mut out = Vec::new();
    for &(button, press) in events {
        match encoding {
            E::Sgr => {
                // SGR reports the button on release too, with a final `m`.
                let final_byte = if press { 'M' } else { 'm' };
                out.extend(format!("\x1b[<0;{x};{y}{final_byte}").bytes());
            }
            // Each value is offset by 32: a byte up to 255, or in UTF-8 a
            // character up to 2047.
            E::Default | E::Utf8 => {
                let max = if encoding == E::Utf8 { 2047 - 32 } else { 255 - 32 };
                if x > max || y > max {
                    return Vec::new();
                }
                out.extend(b"\x1b[M");
                for v in [button, x, y] {
                    let c = char::from_u32(v + 32).unwrap_or(' ');
                    if encoding == E::Utf8 {
                        out.extend(c.to_string().bytes());
                    } else {
                        out.push(v as u8 + 32);
                    }
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, modifiers)
    }
    fn enc(code: KeyCode, modifiers: KeyModifiers) -> Vec<u8> {
        encode_key(&key(code, modifiers), false)
    }
    const N: KeyModifiers = KeyModifiers::NONE;
    const C: KeyModifiers = KeyModifiers::CONTROL;
    const A: KeyModifiers = KeyModifiers::ALT;
    const S: KeyModifiers = KeyModifiers::SHIFT;

    #[test]
    fn printable_and_unicode() {
        assert_eq!(enc(KeyCode::Char('a'), N), b"a");
        assert_eq!(enc(KeyCode::Char('A'), S), b"A");
        assert_eq!(enc(KeyCode::Char('é'), N), "é".as_bytes());
        assert_eq!(enc(KeyCode::Char('界'), N), "界".as_bytes());
    }

    #[test]
    fn control_and_alt() {
        assert_eq!(enc(KeyCode::Char('c'), C), [3]);
        assert_eq!(enc(KeyCode::Char('d'), C), [4]);
        assert_eq!(enc(KeyCode::Char(' '), C), [0]);
        assert_eq!(enc(KeyCode::Char('['), C), [0x1b]);
        assert_eq!(enc(KeyCode::Char('x'), A), b"\x1bx");
        assert_eq!(enc(KeyCode::Char('c'), C | A), b"\x1b\x03");
        assert_eq!(enc(KeyCode::Enter, N), b"\r");
        assert_eq!(enc(KeyCode::Enter, A), b"\x1b\r");
        assert_eq!(enc(KeyCode::Backspace, N), [0x7f]);
        assert_eq!(enc(KeyCode::Backspace, C), [0x08]);
        assert_eq!(enc(KeyCode::Tab, N), b"\t");
        assert_eq!(enc(KeyCode::BackTab, S), b"\x1b[Z");
        assert_eq!(enc(KeyCode::Esc, N), b"\x1b");
    }

    #[test]
    fn cursor_keys_respect_mode() {
        assert_eq!(enc(KeyCode::Up, N), b"\x1b[A");
        assert_eq!(encode_key(&key(KeyCode::Up, N), true), b"\x1bOA");
        assert_eq!(encode_key(&key(KeyCode::Home, N), true), b"\x1bOH");
        assert_eq!(enc(KeyCode::End, N), b"\x1b[F");
        assert_eq!(enc(KeyCode::Right, C), b"\x1b[1;5C");
        assert_eq!(encode_key(&key(KeyCode::Left, S | A), true), b"\x1b[1;4D");
    }

    #[test]
    fn editing_and_function_keys() {
        assert_eq!(enc(KeyCode::Insert, N), b"\x1b[2~");
        assert_eq!(enc(KeyCode::Delete, N), b"\x1b[3~");
        assert_eq!(enc(KeyCode::PageUp, N), b"\x1b[5~");
        assert_eq!(enc(KeyCode::PageDown, C), b"\x1b[6;5~");
        assert_eq!(enc(KeyCode::F(1), N), b"\x1bOP");
        assert_eq!(enc(KeyCode::F(4), S), b"\x1b[1;2S");
        assert_eq!(enc(KeyCode::F(5), N), b"\x1b[15~");
        assert_eq!(enc(KeyCode::F(12), N), b"\x1b[24~");
        assert_eq!(enc(KeyCode::F(10), C), b"\x1b[21;5~");
    }

    #[test]
    fn paste() {
        assert_eq!(encode_paste("a\nb", false), b"a\rb");
        assert_eq!(encode_paste("a\r\nb", true), b"\x1b[200~a\rb\x1b[201~");
        assert_eq!(encode_paste("x\x1b[201~y", true), b"\x1b[200~xy\x1b[201~");
    }

    #[test]
    fn bindings() {
        let b = KeyBinding::parse("ctrl+space").unwrap();
        assert!(b.matches(&key(KeyCode::Char(' '), C)));
        assert!(!b.matches(&key(KeyCode::Char(' '), N)));
        let g = KeyBinding::parse("Ctrl+G").unwrap();
        assert!(g.matches(&key(KeyCode::Char('g'), C)));
        assert!(g.matches(&key(KeyCode::Char('G'), C | S)));
        assert!(!g.matches(&key(KeyCode::Char('g'), N)));
        assert!(!g.matches(&key(KeyCode::Char('g'), C | A)));
        assert_eq!(KeyBinding::parse("f12").unwrap().code, KeyCode::F(12));
        assert!(KeyBinding::parse("alt+n").is_some());
        for bad in ["", "g", "shift+g", "f13", "super+x", "ctrl+", "ctrl+foo"] {
            assert!(KeyBinding::parse(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn mouse_clicks() {
        use vt100::{MouseProtocolEncoding as E, MouseProtocolMode as M};
        assert_eq!(encode_click(4, 2, M::PressRelease, E::Sgr), b"\x1b[<0;5;3M\x1b[<0;5;3m");
        assert_eq!(encode_click(4, 2, M::Press, E::Sgr), b"\x1b[<0;5;3M");
        assert_eq!(encode_click(0, 0, M::ButtonMotion, E::Default), b"\x1b[M !!\x1b[M#!!");
        // The default encoding stops at column 223; UTF-8 goes further.
        assert!(encode_click(300, 0, M::PressRelease, E::Default).is_empty());
        let utf8 = encode_click(300, 0, M::Press, E::Utf8);
        assert_eq!(utf8, [b"\x1b[M ".as_slice(), "\u{14d}".as_bytes(), b"!"].concat());
    }
}
