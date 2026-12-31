//! What a terminal sends its program for a key.

use eframe::egui::{Key, Modifiers};

/// The bytes for `key`; `None` for one that means nothing to a terminal, or that comes as
/// text instead.
pub fn bytes(key: Key, m: Modifiers, app_cursor: bool) -> Option<Vec<u8>> {
    // Shift 1, alt 2, ctrl 4, as `CSI 1 ; <1 + sum> A` counts them.
    let mods = 1 + u8::from(m.shift) + 2 * u8::from(m.alt) + 4 * u8::from(m.ctrl);
    let letter = |c: char| {
        Some(match (mods, app_cursor) {
            (1, false) => format!("\x1b[{c}").into_bytes(),
            (1, true) => format!("\x1bO{c}").into_bytes(),
            _ => format!("\x1b[1;{mods}{c}").into_bytes(),
        })
    };
    let number = |n: u8| {
        Some(match mods {
            1 => format!("\x1b[{n}~").into_bytes(),
            _ => format!("\x1b[{n};{mods}~").into_bytes(),
        })
    };
    let function = |c: char| {
        Some(match mods {
            1 => format!("\x1bO{c}").into_bytes(),
            _ => format!("\x1b[1;{mods}{c}").into_bytes(),
        })
    };
    let escaped = |plain: &[u8]| {
        let mut out = if m.alt { vec![0x1b] } else { Vec::new() };
        out.extend_from_slice(plain);
        Some(out)
    };
    match key {
        // Shift+enter is a new line where enter sends: agents read it as escape, enter.
        Key::Enter if m.shift => Some(b"\x1b\r".to_vec()),
        Key::Enter => escaped(b"\r"),
        Key::Escape => escaped(b"\x1b"),
        Key::Tab if m.shift => Some(b"\x1b[Z".to_vec()),
        Key::Tab => escaped(b"\t"),
        Key::Backspace if m.ctrl => escaped(b"\x08"),
        Key::Backspace => escaped(b"\x7f"),
        Key::ArrowUp => letter('A'),
        Key::ArrowDown => letter('B'),
        Key::ArrowRight => letter('C'),
        Key::ArrowLeft => letter('D'),
        Key::Home => letter('H'),
        Key::End => letter('F'),
        Key::Insert => number(2),
        Key::Delete => number(3),
        Key::PageUp => number(5),
        Key::PageDown => number(6),
        Key::F1 => function('P'),
        Key::F2 => function('Q'),
        Key::F3 => function('R'),
        Key::F4 => function('S'),
        Key::F5 => number(15),
        Key::F6 => number(17),
        Key::F7 => number(18),
        Key::F8 => number(19),
        Key::F9 => number(20),
        Key::F10 => number(21),
        Key::F11 => number(23),
        Key::F12 => number(24),
        _ if m.ctrl => escaped(&[control(key)?]),
        _ => None,
    }
}

/// The control character of ctrl with `key`.
fn control(key: Key) -> Option<u8> {
    Some(match key {
        Key::Space => 0,
        Key::OpenBracket => 0x1b,
        Key::Backslash => 0x1c,
        Key::CloseBracket => 0x1d,
        Key::Slash | Key::Minus => 0x1f,
        _ => match key.name().as_bytes() {
            [c] if c.is_ascii_alphabetic() => c & 0x1f,
            _ => return None,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_become_terminal_bytes() {
        let plain = |k| bytes(k, Modifiers::NONE, false);
        assert_eq!(plain(Key::Enter).unwrap(), b"\r");
        assert_eq!(plain(Key::ArrowUp).unwrap(), b"\x1b[A");
        assert_eq!(plain(Key::F5).unwrap(), b"\x1b[15~");
        assert_eq!(plain(Key::A), None, "comes as text");
        let up = bytes(Key::ArrowUp, Modifiers::NONE, true).unwrap();
        assert_eq!(up, b"\x1bOA");
    }

    #[test]
    fn modifiers_are_told() {
        let ctrl = |k| bytes(k, Modifiers::CTRL, false).unwrap();
        assert_eq!(ctrl(Key::C), [3]);
        assert_eq!(ctrl(Key::Space), [0]);
        assert_eq!(ctrl(Key::ArrowLeft), b"\x1b[1;5D");
        assert_eq!(ctrl(Key::Delete), b"\x1b[3;5~");
        let alt = |k| bytes(k, Modifiers::ALT, false).unwrap();
        assert_eq!(alt(Key::Backspace), b"\x1b\x7f");
        let shift = |k| bytes(k, Modifiers::SHIFT, false).unwrap();
        assert_eq!(shift(Key::Tab), b"\x1b[Z");
        assert_eq!(shift(Key::Enter), b"\x1b\r");
    }
}
