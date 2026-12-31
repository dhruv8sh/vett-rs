//! The model a view sees: the instance's filtered, sorted (and optionally windowed) rows plus
//! list state. One Rust struct feeds both [`DefaultView`](crate::DefaultView) and package views.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Map, Value as Json, json};
use vett_protocol::{Column, ModelError, Row, RowId, TabId};
use vett_query::Problem;

use crate::groups::Groups;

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
    /// The headings over [`ViewModel::rows`], when they are grouped.
    pub groups: Option<Groups>,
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

    /// The model as a package view receives it (`ViewContext.model`): rows as their typed
    /// cells, indices 1-based. The caller adds `state` and `forms`.
    pub fn to_json(&self) -> Json {
        let one = |i: Option<usize>| i.map(|i| i + 1);
        let window = self
            .window
            .map(|w| json!({ "first": w.first + 1, "count": self.rows.len(), "height": w.count }));
        json!({
            "tab": self.tab,
            "title": self.title,
            "columns": self.columns,
            "rows": self.rows.iter().map(|r| row_json(r)).collect::<Vec<_>>(),
            "total": self.total,
            "shown": self.shown,
            "rule_counts": self.rule_counts,
            "error": self.error,
            "extras": self.extras,
            "query": self.query,
            "query_problems": self.query_problems.iter().map(|p| json!({
                "message": p.message, "start": p.span.start + 1, "end": p.span.end,
            })).collect::<Vec<_>>(),
            "focus": self.focus,
            "cursor": one(self.cursor),
            "cursor_row": one(self.cursor_in_rows()),
            "window": window,
            "selected": self.selected.iter().collect::<Vec<_>>(),
            "focused": self.focused.map(row_json),
            "loading": self.loading,
        })
    }
}

/// A row as a package view sees it: its cells, plus `id`, `tag` and `prompt`.
pub fn row_json(r: &Row) -> Json {
    let mut m: Map<String, Json> = r
        .cells
        .iter()
        .map(|(k, v)| (k.clone(), serde_json::to_value(v).unwrap_or(Json::Null)))
        .collect();
    m.insert("id".into(), Json::String(r.id.0.clone()));
    if let Some(t) = &r.tag {
        m.insert("tag".into(), serde_json::to_value(t).unwrap_or(Json::Null));
    }
    if let Some(p) = &r.prompt {
        m.insert("prompt".into(), Json::String(p.clone()));
    }
    Json::Object(m)
}
