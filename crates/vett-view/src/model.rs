//! The model a view sees: the instance's filtered, sorted (and optionally windowed) rows plus
//! list state. One Rust struct feeds both [`DefaultView`](crate::DefaultView) and package views.

use std::collections::{BTreeMap, BTreeSet};

use vett_protocol::{Column, ModelError, Row, RowId, TabId};
use vett_query::Problem;

/// A visible range of the filtered rows, 0-based.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Window {
    /// Index (into the filtered rows) of the first row shown.
    pub first: usize,
    /// How many rows the frontend can show.
    pub count: usize,
}

/// What a view renders from.
#[derive(Debug, Clone)]
pub struct ViewModel<'a> {
    pub tab: &'a TabId,
    pub title: &'a str,
    pub columns: &'a [Column],
    /// The rows to show: every filtered row, or the window's.
    pub rows: Vec<&'a Row>,
    /// The window, when the frontend set a height; `rows` then starts at `window.first`.
    pub window: Option<Window>,
    /// Rows in the model (as the daemon counts them).
    pub total: u64,
    /// Rows passing the query and focus.
    pub shown: usize,
    pub rule_counts: &'a BTreeMap<String, u64>,
    pub error: Option<&'a ModelError>,
    /// The model's `summary` data (`null` without one).
    pub extras: &'a serde_json::Value,
    pub query: &'a str,
    pub query_problems: &'a [Problem],
    /// The focused projects (empty: all).
    pub focus: &'a [String],
    /// The cursor, 0-based into the filtered rows.
    pub cursor: Option<usize>,
    pub selected: &'a BTreeSet<RowId>,
    pub focused: Option<&'a Row>,
    /// No refresh has arrived yet: the rows and extras are not known, not empty.
    pub loading: bool,
}

impl ViewModel<'_> {
    /// The cursor's index into [`ViewModel::rows`], when it is among them.
    pub fn cursor_in_rows(&self) -> Option<usize> {
        let first = self.window.map_or(0, |w| w.first);
        self.cursor
            .and_then(|c| c.checked_sub(first))
            .filter(|c| *c < self.rows.len())
    }
}
