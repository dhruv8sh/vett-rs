//! Key presses as the strings vett-view binds: printable characters as themselves, named
//! keys in lowercase, modifiers as a prefix (`ctrl+a`, `alt+x`).

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

/// The vett-view name of `key`, or `None` for keys with no name (media keys and the like).
pub fn key_name(key: KeyEvent) -> Option<String> {
    let base = match key.code {
        KeyCode::Char(' ') => "space".to_owned(),
        KeyCode::Char(c) => c.to_string(),
        KeyCode::Enter => "enter".into(),
        KeyCode::Esc => "esc".into(),
        KeyCode::Backspace => "backspace".into(),
        KeyCode::Delete => "delete".into(),
        KeyCode::Tab => "tab".into(),
        KeyCode::BackTab => return Some("shift+tab".into()),
        KeyCode::Up => "up".into(),
        KeyCode::Down => "down".into(),
        KeyCode::Left => "left".into(),
        KeyCode::Right => "right".into(),
        KeyCode::Home => "home".into(),
        KeyCode::End => "end".into(),
        KeyCode::PageUp => "pageup".into(),
        KeyCode::PageDown => "pagedown".into(),
        KeyCode::Insert => "insert".into(),
        KeyCode::F(n) => format!("f{n}"),
        _ => return None,
    };
    let mut out = String::new();
    if key.modifiers.contains(KeyModifiers::CONTROL) {
        out.push_str("ctrl+");
    }
    if key.modifiers.contains(KeyModifiers::ALT) {
        out.push_str("alt+");
    }
    // Shift is already in the character (`G`); named keys keep it.
    if key.modifiers.contains(KeyModifiers::SHIFT) && !matches!(key.code, KeyCode::Char(_)) {
        out.push_str("shift+");
    }
    out.push_str(&base);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn k(code: KeyCode, m: KeyModifiers) -> Option<String> {
        key_name(KeyEvent::new(code, m))
    }

    #[test]
    fn names_follow_vett_view() {
        assert_eq!(k(KeyCode::Char('j'), KeyModifiers::NONE).unwrap(), "j");
        assert_eq!(k(KeyCode::Char('G'), KeyModifiers::SHIFT).unwrap(), "G");
        assert_eq!(k(KeyCode::Char(' '), KeyModifiers::NONE).unwrap(), "space");
        assert_eq!(
            k(KeyCode::Char('a'), KeyModifiers::CONTROL).unwrap(),
            "ctrl+a"
        );
        assert_eq!(
            k(KeyCode::PageDown, KeyModifiers::NONE).unwrap(),
            "pagedown"
        );
        assert_eq!(
            k(KeyCode::BackTab, KeyModifiers::SHIFT).unwrap(),
            "shift+tab"
        );
        assert_eq!(k(KeyCode::Up, KeyModifiers::SHIFT).unwrap(), "shift+up");
        assert_eq!(k(KeyCode::Null, KeyModifiers::NONE), None);
    }
}
