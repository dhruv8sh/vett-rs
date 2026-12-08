//! Cursor and checkbox state for a list, independent of how it is drawn.

use std::collections::BTreeSet;

/// A cursor movement (vim keys and arrows map to these).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Nav {
    Up,
    Down,
    Top,
    Bottom,
    PageUp,
    PageDown,
}

const PAGE: usize = 10;

/// The cursor of a list plus the keys of its checked rows. Rows are identified by a stable
/// key (an id) so checks survive refetches. The cursor is an index, but it also remembers the
/// key of its row ([`remember`](Self::remember)), so after a refetch [`follow`](Self::follow)
/// puts it back on the same row wherever that row moved; only a vanished row falls back to
/// clamping.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ListSelection {
    cursor: usize,
    checked: BTreeSet<String>,
    anchor: Option<String>,
}

impl ListSelection {
    pub fn cursor(&self) -> usize {
        self.cursor
    }

    /// The cursor if the list has rows.
    pub fn selected(&self, len: usize) -> Option<usize> {
        (self.cursor < len).then_some(self.cursor)
    }

    pub fn set_cursor(&mut self, index: usize, len: usize) {
        self.cursor = index;
        self.clamp(len);
    }

    pub fn nav(&mut self, nav: Nav, len: usize) {
        let last = len.saturating_sub(1);
        self.cursor = match nav {
            Nav::Up => self.cursor.saturating_sub(1),
            Nav::Down => (self.cursor + 1).min(last),
            Nav::Top => 0,
            Nav::Bottom => last,
            Nav::PageUp => self.cursor.saturating_sub(PAGE),
            Nav::PageDown => (self.cursor + PAGE).min(last),
        };
    }

    /// Keeps the cursor inside a list of `len` rows (call after the rows change).
    pub fn clamp(&mut self, len: usize) {
        self.cursor = self.cursor.min(len.saturating_sub(1));
    }

    /// Records the key of the row under the cursor (`None`: no row).
    pub fn remember(&mut self, key: Option<&str>) {
        if self.anchor.as_deref() != key {
            self.anchor = key.map(str::to_string);
        }
    }

    /// The rows changed to `keys`: moves the cursor to the remembered row, or clamps it if
    /// that row is gone, and remembers the row it lands on.
    pub fn follow(&mut self, keys: &[&str]) {
        match self
            .anchor
            .as_deref()
            .and_then(|a| keys.iter().position(|k| *k == a))
        {
            Some(i) => self.cursor = i,
            None => self.clamp(keys.len()),
        }
        let key = keys.get(self.cursor).copied();
        self.remember(key);
    }

    pub fn is_checked(&self, key: &str) -> bool {
        self.checked.contains(key)
    }

    pub fn toggle(&mut self, key: &str) {
        if !self.checked.remove(key) {
            self.checked.insert(key.to_string());
        }
    }

    /// Checks every key, or unchecks all if every key is already checked.
    pub fn toggle_all<I, S>(&mut self, keys: I)
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let keys: BTreeSet<String> = keys.into_iter().map(Into::into).collect();
        if !keys.is_empty() && keys.is_subset(&self.checked) {
            self.checked.retain(|k| !keys.contains(k));
        } else {
            self.checked.extend(keys);
        }
    }

    /// Forgets checked keys that are no longer listed.
    pub fn retain<'a, I>(&mut self, keys: I)
    where
        I: IntoIterator<Item = &'a str>,
    {
        let present: BTreeSet<&str> = keys.into_iter().collect();
        self.checked.retain(|k| present.contains(k.as_str()));
    }

    pub fn clear_checked(&mut self) {
        self.checked.clear();
    }

    pub fn set_checked<I, S>(&mut self, keys: I)
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.checked = keys.into_iter().map(Into::into).collect();
    }

    pub fn checked(&self) -> impl Iterator<Item = &str> {
        self.checked.iter().map(String::as_str)
    }

    pub fn checked_count(&self) -> usize {
        self.checked.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_stays_in_bounds() {
        let mut s = ListSelection::default();
        s.nav(Nav::Up, 3);
        assert_eq!(s.cursor(), 0);
        s.nav(Nav::Down, 3);
        s.nav(Nav::Down, 3);
        s.nav(Nav::Down, 3);
        assert_eq!(s.cursor(), 2);
        s.nav(Nav::Top, 3);
        assert_eq!(s.cursor(), 0);
        s.nav(Nav::Bottom, 3);
        assert_eq!(s.cursor(), 2);
        s.clamp(1);
        assert_eq!(s.cursor(), 0);
        s.nav(Nav::Down, 0);
        assert_eq!(s.cursor(), 0);
        assert_eq!(s.selected(0), None);
        s.nav(Nav::PageDown, 25);
        assert_eq!(s.cursor(), 10);
    }

    #[test]
    fn cursor_follows_its_row_and_clamps_when_it_is_gone() {
        let mut s = ListSelection::default();
        s.follow(&["a", "b", "c"]);
        s.set_cursor(1, 3);
        s.remember(Some("b"));
        s.follow(&["new", "a", "b", "c"]);
        assert_eq!(s.cursor(), 2);
        s.follow(&["new", "a", "c"]);
        assert_eq!(s.cursor(), 2, "gone: clamped, now on c");
        s.follow(&["x", "c"]);
        assert_eq!(s.cursor(), 1);
        s.follow(&[]);
        assert_eq!(s.selected(0), None);
    }

    #[test]
    fn checks_toggle_and_survive_by_key() {
        let mut s = ListSelection::default();
        s.toggle("a");
        assert!(s.is_checked("a"));
        s.toggle_all(["a", "b"]);
        assert_eq!(s.checked_count(), 2);
        s.toggle_all(["a", "b"]);
        assert_eq!(s.checked_count(), 0);
        s.toggle_all(["a", "b"]);
        s.retain(["b", "c"]);
        assert_eq!(s.checked().collect::<Vec<_>>(), vec!["b"]);
    }
}
