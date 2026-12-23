//! egui input as vett-view key names, the same names the TUI produces: printable characters
//! as themselves (`j`, `G`, `/`), named keys in lowercase (`up`, `pagedown`, `space`, `esc`,
//! `enter`, `tab`), modifiers as a prefix (`ctrl+a`, `alt+x`, `shift+tab`).

use eframe::egui::{Event, Key, Modifiers};
use vett_api::{FrameEvent, Mods};

fn named(key: Key) -> Option<&'static str> {
    Some(match key {
        Key::ArrowUp => "up",
        Key::ArrowDown => "down",
        Key::ArrowLeft => "left",
        Key::ArrowRight => "right",
        Key::Home => "home",
        Key::End => "end",
        Key::PageUp => "pageup",
        Key::PageDown => "pagedown",
        Key::Escape => "esc",
        Key::Enter => "enter",
        Key::Tab => "tab",
        Key::Backspace => "backspace",
        Key::Delete => "delete",
        Key::Insert => "insert",
        Key::F1 => "f1",
        Key::F2 => "f2",
        Key::F3 => "f3",
        Key::F4 => "f4",
        Key::F5 => "f5",
        _ => return None,
    })
}

/// The key names in `events`, in order.
pub fn keys(events: &[Event]) -> Vec<String> {
    let mut out = Vec::new();
    for e in events {
        match e {
            Event::Text(t) => {
                for ch in t.chars() {
                    out.push(if ch == ' ' {
                        "space".to_owned()
                    } else {
                        ch.to_string()
                    });
                }
            }
            Event::Key {
                key,
                pressed: true,
                modifiers,
                ..
            } => {
                if let Some(k) = key_event(*key, *modifiers) {
                    out.push(k);
                }
            }
            _ => {}
        }
    }
    out
}

/// A key press that does not arrive as text: named keys, and anything with ctrl or alt.
fn key_event(key: Key, m: Modifiers) -> Option<String> {
    let chord = m.ctrl || m.command || m.alt;
    let base = match named(key) {
        Some(n) => n.to_owned(),
        // Plain characters come as `Event::Text`.
        None if chord => {
            let n = key.name();
            if n.chars().count() == 1 {
                n.to_lowercase()
            } else {
                return None;
            }
        }
        None => return None,
    };
    let mut prefix = String::new();
    if m.ctrl || m.command {
        prefix.push_str("ctrl+");
    }
    if m.alt {
        prefix.push_str("alt+");
    }
    if m.shift && named(key).is_some() {
        prefix.push_str("shift+");
    }
    Some(prefix + &base)
}

/// The key named `name` as a component takes it: the reverse of [`keys`].
pub fn event(name: &str) -> FrameEvent {
    let (mut rest, mut mods) = (name, Mods::default());
    loop {
        if let Some(r) = rest.strip_prefix("ctrl+") {
            (rest, mods.ctrl, mods.command) = (r, true, true);
        } else if let Some(r) = rest.strip_prefix("alt+") {
            (rest, mods.alt) = (r, true);
        } else if let Some(r) = rest.strip_prefix("shift+") {
            (rest, mods.shift) = (r, true);
        } else {
            break;
        }
    }
    let known = Key::ALL.iter().find(|k| named(**k) == Some(rest));
    let key = match (known, rest) {
        (Some(k), _) => Some(*k),
        (None, "space") => Some(Key::Space),
        (None, _) => {
            mods.shift |= rest.chars().any(char::is_uppercase);
            Key::from_name(&rest.to_uppercase())
        }
    };
    match key {
        Some(key) => FrameEvent::Key {
            key: key.name().to_owned(),
            down: true,
            repeat: false,
            mods,
        },
        None => FrameEvent::Text {
            text: rest.to_owned(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_the_key_a_component_takes() {
        let key = |name: &str| match event(name) {
            FrameEvent::Key { key, mods, .. } => (key, mods.shift, mods.ctrl, mods.alt),
            other => panic!("{name}: {other:?}"),
        };
        assert_eq!(key("j"), ("J".into(), false, false, false));
        assert_eq!(key("G"), ("G".into(), true, false, false));
        assert_eq!(key("ctrl+d"), ("D".into(), false, true, false));
        assert_eq!(key("shift+tab"), ("Tab".into(), true, false, false));
        assert_eq!(key("alt+pagedown"), ("PageDown".into(), false, false, true));
        assert_eq!(key("space").0, "Space");
        for name in ["/", "?", "up", "enter", "esc", "+", "5"] {
            let known = Key::from_name(&key(name).0);
            assert!(known.is_some(), "{name}");
        }
        assert_eq!(event("é"), FrameEvent::Text { text: "é".into() });
    }

    fn press(key: Key, modifiers: Modifiers) -> Event {
        Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    #[test]
    fn text_is_itself_and_space_is_named() {
        let ev = [Event::Text("jG/".into()), Event::Text(" ".into())];
        assert_eq!(keys(&ev), ["j", "G", "/", "space"]);
    }

    #[test]
    fn named_keys_and_chords() {
        let ev = [
            press(Key::ArrowDown, Modifiers::NONE),
            press(Key::PageUp, Modifiers::NONE),
            press(Key::Escape, Modifiers::NONE),
            press(Key::Enter, Modifiers::NONE),
            press(Key::A, Modifiers::CTRL),
            press(Key::D, Modifiers::CTRL),
            press(Key::Tab, Modifiers::SHIFT),
            press(Key::X, Modifiers::ALT),
            // A plain letter key event is ignored: its text event carries it.
            press(Key::J, Modifiers::NONE),
            Event::Key {
                key: Key::K,
                physical_key: None,
                pressed: false,
                repeat: false,
                modifiers: Modifiers::CTRL,
            },
        ];
        assert_eq!(
            keys(&ev),
            [
                "down",
                "pageup",
                "esc",
                "enter",
                "ctrl+a",
                "ctrl+d",
                "shift+tab",
                "alt+x"
            ]
        );
    }

    #[test]
    fn names_match_the_builtin_keymap() {
        let map = vett_view::KeyMap::default();
        for k in keys(&[
            Event::Text("jk gG/".into()),
            press(Key::A, Modifiers::CTRL),
            press(Key::Escape, Modifiers::NONE),
        ]) {
            assert!(map.lookup(&k).is_some(), "{k} is not a built-in key");
        }
    }
}
