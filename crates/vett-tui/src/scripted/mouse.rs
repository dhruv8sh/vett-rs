//! What the mouse can click: drawing records an area and its [`Click`] for everything that
//! reacts, so a click always matches what is on screen.

use ratatui::layout::{Position, Rect};
use ratatui::text::{Line, Span};
use serde_json::Value as Json;
use vett_protocol::TabId;

use super::form::Target;
use crate::theme::key_style;

/// What a left click does.
#[derive(Debug, Clone, PartialEq)]
pub enum Click {
    /// Nothing: a panel that covers what is under it.
    Nothing,
    /// Switches to a tab of the bar.
    Tab(TabId),
    /// Presses a key of the view (a key hint).
    Key(String),
    /// Presses one of the shell's own keys, past the view.
    Shell(String),
    /// Presses a key in the open dialog.
    Dialog(String),
    /// Chooses a group or toggles a project of the focus dialog.
    Project(usize),
    /// Edits the query.
    Query,
    /// Highlights a table row (0-based into the filtered rows); again soon after: `enter`.
    Row(usize),
    /// Toggles a row's check box.
    Check(usize),
    /// Runs a list item's effect table.
    Effect(Json),
    /// Shows page `index` (1-based) of a `tabs` with `select = { state_key }`.
    Page { state_key: String, index: usize },
    /// Focuses a form's target and uses it: places the text cursor (the text starts at
    /// column `text_x`), opens a select, ticks a box, submits.
    Form {
        form: String,
        target: Target,
        text_x: u16,
    },
    /// Toggles an option of a form's `multi` field.
    Option {
        form: String,
        field: usize,
        option: usize,
    },
    /// Picks an option of the open select list.
    Pick(usize),
    /// Nothing, but the wheel scrolls: text `key` that shows from row `at` of at most `max`.
    Scroll { key: String, at: u16, max: u16 },
    /// Input on a component whose top left is at `x`, `y`.
    Component { id: String, x: u16, y: u16 },
    /// Input on a canvas whose top left is at `x`, `y`.
    Canvas { x: u16, y: u16 },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Hit {
    pub area: Rect,
    pub click: Click,
}

/// The click at `column`, `row`: the last drawn one, which is on top.
pub fn at(hits: &[Hit], column: u16, row: u16) -> Option<&Click> {
    let p = Position::new(column, row);
    hits.iter()
        .rev()
        .find(|h| h.area.contains(p))
        .map(|h| &h.click)
}

/// What the wheel turns over at `column`, `row`: what can be clicked there does not matter,
/// only what moves or scrolls.
pub fn under_wheel(hits: &[Hit], column: u16, row: u16) -> Option<&Click> {
    let p = Position::new(column, row);
    let passes = |c: &Click| {
        matches!(
            c,
            Click::Key(_) | Click::Shell(_) | Click::Effect(_) | Click::Page { .. }
        )
    };
    hits.iter()
        .rev()
        .find(|h| h.area.contains(p) && !passes(&h.click))
        .map(|h| &h.click)
}

/// Line `y` of `area`; empty when the area is not that high.
pub fn line(area: Rect, y: usize) -> Rect {
    match u16::try_from(y) {
        Ok(y) if y < area.height => Rect::new(area.x, area.y + y, area.width, 1),
        _ => Rect::default(),
    }
}

/// The key hints of `line`, drawn at the start of `area`: a key with the text after it.
pub fn keys(line: &Line<'_>, area: Rect, click: impl Fn(String) -> Click, out: &mut Vec<Hit>) {
    let mut x = area.x;
    let width = |s: &Span<'_>| u16::try_from(s.width()).unwrap_or(u16::MAX);
    for (i, s) in line.spans.iter().enumerate() {
        let w = width(s);
        if s.style == key_style() {
            // `k/up` names two keys for one action; `/` is a key itself.
            let name = match s.content.split('/').next() {
                Some(k) if !k.is_empty() => k,
                _ => "/",
            };
            let label = line
                .spans
                .get(i + 1)
                .filter(|n| n.style != key_style() && !n.content.trim().is_empty())
                .map_or(0, width);
            let r = Rect::new(x, area.y, w.saturating_add(label), 1).intersection(area);
            // A range (`ctrl+1-9`) is no key to press.
            if !name.contains("1-9") && !r.is_empty() {
                out.push(Hit {
                    area: r,
                    click: click(name.to_owned()),
                });
            }
        }
        x = x.saturating_add(w);
    }
}
