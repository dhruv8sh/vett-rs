//! A list's `/` filter: a case-insensitive substring typed into the pane's title.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

/// What a filtered list that matches nothing says.
pub const NO_MATCH: &str = "nothing matches the filter (/ edits it, then esc clears it)";

/// The filter of one list pane. Empty text shows every row. While `editing`, keys type into
/// it (see [`Filter::key`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Filter {
    text: String,
    editing: bool,
}

/// What a key did to a filter being edited.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilterKey {
    /// The text changed (rows to show may differ).
    Changed,
    /// Closed, keeping the text (`enter`).
    Closed,
    /// Ignored (e.g. a cursor key); the input stays open.
    Ignored,
}

impl Filter {
    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn is_editing(&self) -> bool {
        self.editing
    }

    /// Narrows the rows (non-empty text).
    pub fn is_active(&self) -> bool {
        !self.text.is_empty()
    }

    /// Replaces the text (a host's own search box, such as `vett-gui`'s), input closed.
    pub fn set_text(&mut self, text: &str) {
        text.clone_into(&mut self.text);
        self.editing = false;
    }

    /// `/`: opens the input on the current text.
    pub fn open(&mut self) {
        self.editing = true;
    }

    /// Closes the input, keeping the text.
    pub fn close(&mut self) {
        self.editing = false;
    }

    /// `esc`: no filter, input closed.
    pub fn clear(&mut self) {
        self.text.clear();
        self.editing = false;
    }

    /// A key while the input is open: printable characters type (q, j and digits too),
    /// backspace deletes, `esc` clears and closes, `enter` closes.
    pub fn key(&mut self, key: KeyEvent) -> FilterKey {
        match key.code {
            KeyCode::Esc => {
                self.clear();
                FilterKey::Changed
            }
            KeyCode::Enter => {
                self.close();
                FilterKey::Closed
            }
            KeyCode::Backspace => {
                self.text.pop();
                FilterKey::Changed
            }
            KeyCode::Char(c)
                if !key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                self.text.push(c);
                FilterKey::Changed
            }
            _ => FilterKey::Ignored,
        }
    }

    /// Whether a row with these texts (its visible columns, labels, milestone) is shown: some
    /// field contains the text, ignoring case.
    pub fn matches<'a>(&self, fields: impl IntoIterator<Item = &'a str>) -> bool {
        if self.text.is_empty() {
            return true;
        }
        let needle = self.text.to_lowercase();
        fields
            .into_iter()
            .any(|f| f.to_lowercase().contains(&needle))
    }

    /// The row count for a pane title: `17`, or `3/17` when filtered.
    pub fn count(&self, shown: usize, total: usize) -> String {
        if self.is_active() {
            format!("{shown}/{total}")
        } else {
            total.to_string()
        }
    }

    /// What follows the count in a pane title: ` /text` (with a cursor while editing), or
    /// nothing.
    pub fn suffix(&self) -> String {
        match (self.is_active(), self.editing) {
            (_, true) => format!(" /{}▏", self.text),
            (true, false) => format!(" /{}", self.text),
            (false, false) => String::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn k(c: KeyCode) -> KeyEvent {
        KeyEvent::new(c, KeyModifiers::NONE)
    }

    #[test]
    fn typing_matching_and_closing() {
        let mut f = Filter::default();
        assert!(f.matches(["anything"]));
        f.open();
        for c in "Tr".chars() {
            assert_eq!(f.key(k(KeyCode::Char(c))), FilterKey::Changed);
        }
        assert!(f.matches(["x", "trusted"]));
        assert!(!f.matches(["x", "y"]));
        assert_eq!(f.count(3, 17), "3/17");
        assert_eq!(f.suffix(), " /Tr▏");
        assert_eq!(f.key(k(KeyCode::Enter)), FilterKey::Closed);
        assert!(!f.is_editing());
        assert_eq!(f.suffix(), " /Tr");
        f.open();
        f.key(k(KeyCode::Backspace));
        assert_eq!(f.text(), "T");
        f.key(k(KeyCode::Esc));
        assert!(!f.is_active() && !f.is_editing());
        assert_eq!(f.count(3, 17), "17");
        assert_eq!(f.suffix(), "");
    }
}
