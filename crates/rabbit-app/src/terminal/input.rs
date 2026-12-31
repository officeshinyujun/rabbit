//! What the shell reads for a key or a paste (xterm sequences). Printable
//! characters are not here: they arrive as text or as an IME commit.

use egui::{Key, Modifiers};

/// `None`: nothing to send (the key types text, or is a Cmd shortcut).
pub fn key(key: Key, mods: Modifiers, app_cursor: bool) -> Option<Vec<u8>> {
    if mods.mac_cmd {
        return None;
    }
    // xterm's modifier parameter; 1 = none.
    let m = 1 + u8::from(mods.shift) + 2 * u8::from(mods.alt) + 4 * u8::from(mods.ctrl);
    let cursor = |letter: char| match (m, app_cursor) {
        (1, false) => format!("\x1b[{letter}"),
        (1, true) => format!("\x1bO{letter}"),
        _ => format!("\x1b[1;{m}{letter}"),
    };
    let tilde = |n: u8| match m {
        1 => format!("\x1b[{n}~"),
        _ => format!("\x1b[{n};{m}~"),
    };
    let function = |letter: char| match m {
        1 => format!("\x1bO{letter}"),
        _ => format!("\x1b[1;{m}{letter}"),
    };
    let meta = |byte: u8| {
        if mods.alt {
            vec![0x1b, byte]
        } else {
            vec![byte]
        }
    };
    let sequence = match key {
        Key::Enter => return Some(meta(b'\r')),
        Key::Tab if mods.shift => "\x1b[Z".into(),
        Key::Tab => "\t".into(),
        Key::Backspace => return Some(meta(if mods.ctrl { 0x08 } else { 0x7f })),
        Key::Escape => "\x1b".into(),
        // Option+← / → move by word, as macOS terminals do.
        Key::ArrowLeft if m == 3 => "\x1bb".into(),
        Key::ArrowRight if m == 3 => "\x1bf".into(),
        Key::ArrowUp => cursor('A'),
        Key::ArrowDown => cursor('B'),
        Key::ArrowRight => cursor('C'),
        Key::ArrowLeft => cursor('D'),
        Key::Home => cursor('H'),
        Key::End => cursor('F'),
        Key::Insert => tilde(2),
        Key::Delete => tilde(3),
        Key::PageUp => tilde(5),
        Key::PageDown => tilde(6),
        Key::F1 => function('P'),
        Key::F2 => function('Q'),
        Key::F3 => function('R'),
        Key::F4 => function('S'),
        Key::F5 => tilde(15),
        Key::F6 => tilde(17),
        Key::F7 => tilde(18),
        Key::F8 => tilde(19),
        Key::F9 => tilde(20),
        Key::F10 => tilde(21),
        Key::F11 => tilde(23),
        Key::F12 => tilde(24),
        _ if mods.ctrl => return control(key).map(meta),
        // Option+letter types its macOS character, which arrives as text.
        _ => return None,
    };
    Some(sequence.into_bytes())
}

/// The C0 code Ctrl makes of a key.
fn control(key: Key) -> Option<u8> {
    Some(match key {
        Key::Space | Key::Num2 => 0x00,
        Key::OpenBracket => 0x1b,
        Key::Backslash => 0x1c,
        Key::CloseBracket => 0x1d,
        Key::Num6 => 0x1e,
        Key::Minus | Key::Slash => 0x1f,
        _ => {
            let name = key.name().as_bytes();
            match name {
                [letter @ b'A'..=b'Z'] => letter - b'A' + 1,
                _ => return None,
            }
        }
    })
}

/// Pasted text. Bracketed when the program asked for it, without the bytes
/// that would end the bracket early; else line breaks typed as Enter.
pub fn paste(text: &str, bracketed: bool) -> Vec<u8> {
    if bracketed {
        let safe = text.replace(['\x1b', '\x03'], "");
        format!("\x1b[200~{safe}\x1b[201~").into_bytes()
    } else {
        text.replace("\r\n", "\r").replace('\n', "\r").into_bytes()
    }
}

/// A wheel step for a program that tracks the mouse. Cells count from 0.
pub fn wheel(up: bool, col: u16, row: u16, sgr: bool) -> Vec<u8> {
    let button = if up { 64 } else { 65 };
    if sgr {
        return format!("\x1b[<{button};{};{}M", col + 1, row + 1).into_bytes();
    }
    // The old encoding stops at column / row 223.
    let byte = |n: u16| 32 + (n.min(222) + 1) as u8;
    vec![0x1b, b'[', b'M', 32 + button, byte(col), byte(row)]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sent(k: Key, mods: Modifiers) -> Vec<u8> {
        key(k, mods, false).unwrap()
    }

    #[test]
    fn editing_and_cursor_keys() {
        let none = Modifiers::NONE;
        assert_eq!(sent(Key::Enter, none), b"\r");
        assert_eq!(sent(Key::Tab, none), b"\t");
        assert_eq!(sent(Key::Tab, Modifiers::SHIFT), b"\x1b[Z");
        assert_eq!(sent(Key::Escape, none), b"\x1b");
        assert_eq!(sent(Key::Backspace, none), b"\x7f");
        assert_eq!(sent(Key::Backspace, Modifiers::ALT), b"\x1b\x7f");
        assert_eq!(sent(Key::ArrowUp, none), b"\x1b[A");
        assert_eq!(key(Key::ArrowUp, none, true).unwrap(), b"\x1bOA");
        assert_eq!(key(Key::Home, none, true).unwrap(), b"\x1bOH");
        assert_eq!(sent(Key::End, none), b"\x1b[F");
        // Modifiers override application mode.
        assert_eq!(
            key(Key::ArrowRight, Modifiers::CTRL, true).unwrap(),
            b"\x1b[1;5C"
        );
        assert_eq!(sent(Key::ArrowLeft, Modifiers::ALT), b"\x1bb");
        assert_eq!(sent(Key::PageUp, none), b"\x1b[5~");
        assert_eq!(sent(Key::PageDown, Modifiers::CTRL), b"\x1b[6;5~");
        assert_eq!(sent(Key::Delete, none), b"\x1b[3~");
        assert_eq!(sent(Key::F1, none), b"\x1bOP");
        assert_eq!(sent(Key::F5, none), b"\x1b[15~");
        assert_eq!(sent(Key::F12, Modifiers::SHIFT), b"\x1b[24;2~");
    }

    #[test]
    fn control_combos_and_what_is_left_to_text() {
        let ctrl = Modifiers::CTRL;
        assert_eq!(sent(Key::C, ctrl), [3]);
        assert_eq!(sent(Key::D, ctrl), [4]);
        assert_eq!(sent(Key::Z, ctrl), [26]);
        assert_eq!(sent(Key::Space, ctrl), [0]);
        assert_eq!(sent(Key::OpenBracket, ctrl), [27]);
        for typed in [Key::A, Key::Space, Key::Num1] {
            assert_eq!(key(typed, Modifiers::NONE, false), None);
            assert_eq!(key(typed, Modifiers::ALT, false), None);
        }
        assert_eq!(key(Key::K, Modifiers::MAC_CMD, false), None);
    }

    #[test]
    fn pastes() {
        assert_eq!(paste("a\nb\r\nc", false), b"a\rb\rc");
        assert_eq!(
            paste("ls\n\x1b[201~rm", true),
            b"\x1b[200~ls\n[201~rm\x1b[201~"
        );
        assert_eq!(wheel(true, 0, 0, true), b"\x1b[<64;1;1M");
        assert_eq!(wheel(false, 2, 1, false), b"\x1b[Ma#\"");
    }
}
