//! egui input as the crossterm events the TUI app understands.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use eframe::egui::{self, Key, Modifiers};

fn mods(m: Modifiers) -> KeyModifiers {
    let mut out = KeyModifiers::NONE;
    if m.ctrl || m.command {
        out |= KeyModifiers::CONTROL;
    }
    if m.alt {
        out |= KeyModifiers::ALT;
    }
    if m.shift {
        out |= KeyModifiers::SHIFT;
    }
    out
}

/// A key that types no text (those come as [`egui::Event::Text`]), or a letter or digit held
/// with Ctrl or Alt, which types none either.
pub fn key(key: Key, m: Modifiers) -> Option<KeyEvent> {
    let code = match key {
        Key::Enter => KeyCode::Enter,
        Key::Escape => KeyCode::Esc,
        Key::Tab if m.shift => KeyCode::BackTab,
        Key::Tab => KeyCode::Tab,
        Key::Backspace => KeyCode::Backspace,
        Key::Delete => KeyCode::Delete,
        Key::Insert => KeyCode::Insert,
        Key::ArrowUp => KeyCode::Up,
        Key::ArrowDown => KeyCode::Down,
        Key::ArrowLeft => KeyCode::Left,
        Key::ArrowRight => KeyCode::Right,
        Key::Home => KeyCode::Home,
        Key::End => KeyCode::End,
        Key::PageUp => KeyCode::PageUp,
        Key::PageDown => KeyCode::PageDown,
        Key::F1 => KeyCode::F(1),
        Key::F2 => KeyCode::F(2),
        Key::F3 => KeyCode::F(3),
        Key::F4 => KeyCode::F(4),
        Key::F5 => KeyCode::F(5),
        _ if m.ctrl || m.command || m.alt => {
            let name = key.name();
            let mut chars = name.chars();
            match (chars.next(), chars.next()) {
                (Some(c), None) if c.is_ascii_alphanumeric() => {
                    KeyCode::Char(c.to_ascii_lowercase())
                }
                _ => return None,
            }
        }
        _ => return None,
    };
    // BackTab carries Shift in crossterm too; plain text keys never reach here.
    Some(KeyEvent::new(code, mods(m)))
}

/// One typed character, as crossterm reports it (Shift only shows in the character).
pub fn text(c: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE)
}

pub fn mouse(kind: MouseEventKind, column: u16, row: u16, m: Modifiers) -> MouseEvent {
    MouseEvent {
        kind,
        column,
        row,
        modifiers: mods(m),
    }
}

pub fn button(b: egui::PointerButton) -> Option<MouseButton> {
    match b {
        egui::PointerButton::Primary => Some(MouseButton::Left),
        egui::PointerButton::Secondary => Some(MouseButton::Right),
        egui::PointerButton::Middle => Some(MouseButton::Middle),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn named_keys_map_and_text_keys_do_not() {
        assert_eq!(
            key(Key::Enter, Modifiers::NONE).unwrap().code,
            KeyCode::Enter
        );
        assert_eq!(
            key(Key::Tab, Modifiers::SHIFT).unwrap().code,
            KeyCode::BackTab
        );
        assert_eq!(key(Key::A, Modifiers::NONE), None);
        assert_eq!(key(Key::Num1, Modifiers::NONE), None);
    }

    #[test]
    fn ctrl_letters_become_control_chars() {
        let k = key(Key::C, Modifiers::CTRL).unwrap();
        assert_eq!(k.code, KeyCode::Char('c'));
        assert!(k.modifiers.contains(KeyModifiers::CONTROL));
    }

    #[test]
    fn typed_text_has_no_modifiers() {
        assert_eq!(
            text('G'),
            KeyEvent::new(KeyCode::Char('G'), KeyModifiers::NONE)
        );
    }
}
