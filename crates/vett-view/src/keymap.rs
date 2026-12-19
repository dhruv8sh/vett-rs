//! Built-in list keys. Frontends normalise key presses to strings: printable characters as
//! themselves (`"j"`, `"G"`, `"/"`), named keys in lowercase (`"up"`, `"down"`, `"home"`,
//! `"end"`, `"pageup"`, `"pagedown"`, `"space"`, `"esc"`, `"enter"`), modifiers as a prefix
//! (`"ctrl+a"`). A view's own `keys` take precedence over these.

/// A built-in list behaviour.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Builtin {
    Up,
    Down,
    Top,
    Bottom,
    PageUp,
    PageDown,
    ToggleSelect,
    SelectAll,
    SelectNone,
    /// Ask the frontend to focus its query input ([`Effect::FocusQuery`](crate::Effect)).
    FocusQuery,
}

impl Builtin {
    /// Every built-in, in help order.
    pub const ALL: [Builtin; 10] = [
        Builtin::Up,
        Builtin::Down,
        Builtin::Top,
        Builtin::Bottom,
        Builtin::PageUp,
        Builtin::PageDown,
        Builtin::ToggleSelect,
        Builtin::SelectAll,
        Builtin::SelectNone,
        Builtin::FocusQuery,
    ];

    /// One-line help.
    pub const fn help(self) -> &'static str {
        match self {
            Builtin::Up => "up",
            Builtin::Down => "down",
            Builtin::Top => "top",
            Builtin::Bottom => "bottom",
            Builtin::PageUp => "page up",
            Builtin::PageDown => "page down",
            Builtin::ToggleSelect => "toggle selection",
            Builtin::SelectAll => "select all",
            Builtin::SelectNone => "clear selection",
            Builtin::FocusQuery => "filter",
        }
    }
}

impl Builtin {
    /// Its name in a hint bar.
    pub const fn short(self) -> &'static str {
        match self {
            Builtin::Up => "up",
            Builtin::Down => "down",
            Builtin::Top => "top",
            Builtin::Bottom => "bottom",
            Builtin::PageUp => "pg up",
            Builtin::PageDown => "pg down",
            Builtin::ToggleSelect => "select",
            Builtin::SelectAll => "all",
            Builtin::SelectNone => "clear",
            Builtin::FocusQuery => "filter",
        }
    }
}

/// Which keys trigger each built-in. Empty lists disable one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyMap {
    pub up: Vec<String>,
    pub down: Vec<String>,
    pub top: Vec<String>,
    pub bottom: Vec<String>,
    pub page_up: Vec<String>,
    pub page_down: Vec<String>,
    pub toggle_select: Vec<String>,
    pub select_all: Vec<String>,
    pub select_none: Vec<String>,
    pub focus_query: Vec<String>,
}

fn keys(k: &[&str]) -> Vec<String> {
    k.iter().map(|s| (*s).to_owned()).collect()
}

impl Default for KeyMap {
    /// `k`/`up`, `j`/`down`, `g`/`home`, `G`/`end`, `pageup`/`ctrl+u`, `pagedown`/`ctrl+d`,
    /// `space`, `ctrl+a`, `esc`, `/`.
    fn default() -> Self {
        KeyMap {
            up: keys(&["k", "up"]),
            down: keys(&["j", "down"]),
            top: keys(&["g", "home"]),
            bottom: keys(&["G", "end"]),
            page_up: keys(&["pageup", "ctrl+u"]),
            page_down: keys(&["pagedown", "ctrl+d"]),
            toggle_select: keys(&["space"]),
            select_all: keys(&["ctrl+a"]),
            select_none: keys(&["esc"]),
            focus_query: keys(&["/"]),
        }
    }
}

impl KeyMap {
    /// The keys bound to `b`.
    pub fn keys_for(&self, b: Builtin) -> &[String] {
        match b {
            Builtin::Up => &self.up,
            Builtin::Down => &self.down,
            Builtin::Top => &self.top,
            Builtin::Bottom => &self.bottom,
            Builtin::PageUp => &self.page_up,
            Builtin::PageDown => &self.page_down,
            Builtin::ToggleSelect => &self.toggle_select,
            Builtin::SelectAll => &self.select_all,
            Builtin::SelectNone => &self.select_none,
            Builtin::FocusQuery => &self.focus_query,
        }
    }

    /// The built-in `key` triggers, if any.
    pub fn lookup(&self, key: &str) -> Option<Builtin> {
        Builtin::ALL
            .into_iter()
            .find(|b| self.keys_for(*b).iter().any(|k| k == key))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_builtin_has_a_short_name() {
        for b in Builtin::ALL {
            let s = b.short();
            assert!(
                !s.is_empty() && s.split_whitespace().count() <= 2,
                "{b:?}: {s}"
            );
        }
        assert_eq!(Builtin::Down.short(), "down");
        assert_eq!(Builtin::ToggleSelect.short(), "select");
    }

    #[test]
    fn defaults_cover_vim_and_arrows() {
        let m = KeyMap::default();
        assert_eq!(m.lookup("j"), Some(Builtin::Down));
        assert_eq!(m.lookup("down"), Some(Builtin::Down));
        assert_eq!(m.lookup("k"), Some(Builtin::Up));
        assert_eq!(m.lookup("g"), Some(Builtin::Top));
        assert_eq!(m.lookup("G"), Some(Builtin::Bottom));
        assert_eq!(m.lookup("space"), Some(Builtin::ToggleSelect));
        assert_eq!(m.lookup("/"), Some(Builtin::FocusQuery));
        assert_eq!(m.lookup("x"), None);
    }

    #[test]
    fn keys_are_configurable() {
        let m = KeyMap {
            down: keys(&["n"]),
            ..KeyMap::default()
        };
        assert_eq!(m.lookup("n"), Some(Builtin::Down));
        assert_eq!(m.lookup("j"), None);
    }
}
