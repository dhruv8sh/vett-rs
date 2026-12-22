//! Draw a view with ratatui. The package has no terminal of its own: it draws into a buffer
//! the size of its tab, and the finished cells go to vett as a `canvas` widget.
//!
//! ```ignore
//! fn render(&self, _host: &Host, view: ViewContext) -> Result<Value, Error> {
//!     Ok(tui::draw(&view, &[], |area, buf| {
//!         Paragraph::new("hello").render(area, buf);
//!     }))
//! }
//! ```
//!
//! Use the ratatui re-exported as [`crate::ratatui`], so the versions match. Vett's theme
//! applies to `Color::Red`, `Green`, `Yellow`, `Blue`, `Cyan` and `DarkGray`.

use ratatui::buffer::{Buffer, Cell};
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier};
use ratatui::text::Span;
use serde_json::{Map, Value, json};

use crate::protocol::{Surface, ViewContext};

/// Points per cell on the desktop.
const GUI_CELL: (f32, f32) = (8.0, 16.0);
/// No screen is larger; this bounds what a bad size can allocate.
const MAX: (f32, f32) = (1000.0, 500.0);

/// The buffer area for this view, in cells.
#[must_use]
pub fn area(view: &ViewContext) -> Rect {
    let (w, h) = match view.surface {
        Surface::Tui => (1.0, 1.0),
        Surface::Gui => GUI_CELL,
    };
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "clamped"
    )]
    let cells = |v: f32, max: f32| v.clamp(0.0, max) as u16;
    Rect::new(
        0,
        0,
        cells(view.size.width / w, MAX.0),
        cells(view.size.height / h, MAX.1),
    )
}

/// Runs `draw` on an empty buffer covering the tab and returns it as a widget. `keys` are
/// the extra keys to receive as input while it shows.
pub fn draw(view: &ViewContext, keys: &[&str], draw: impl FnOnce(Rect, &mut Buffer)) -> Value {
    let area = area(view);
    let mut buf = Buffer::empty(area);
    draw(area, &mut buf);
    json!({ "type": "canvas", "ops": ops(&buf), "keys": keys })
}

/// One `cells` operation per row that shows anything.
fn ops(buf: &Buffer) -> Vec<Value> {
    let area = buf.area;
    let mut ops = Vec::new();
    for y in area.top()..area.bottom() {
        let mut runs: Vec<(Map<String, Value>, String)> = Vec::new();
        let mut x = area.left();
        while x < area.right() {
            let cell = &buf[(x, y)];
            let symbol = cell.symbol();
            let style = style(cell);
            match runs.last_mut() {
                Some((last, text)) if *last == style => text.push_str(symbol),
                _ => runs.push((style, symbol.to_owned())),
            }
            // A wide character covers the cells after it.
            let width = u16::try_from(Span::raw(symbol).width()).unwrap_or(1);
            x = x.saturating_add(width.max(1));
        }
        if runs
            .last()
            .is_some_and(|(s, t)| s.is_empty() && t.trim().is_empty())
        {
            runs.pop();
        }
        if runs.is_empty() {
            continue;
        }
        let runs: Vec<Value> = runs
            .into_iter()
            .map(|(mut run, text)| {
                run.insert("text".into(), text.into());
                Value::Object(run)
            })
            .collect();
        ops.push(json!({ "op": "cells", "x": 0, "y": y - area.top(), "runs": runs }));
    }
    ops
}

fn style(cell: &Cell) -> Map<String, Value> {
    let mut out = Map::new();
    for (key, color) in [("fg", cell.fg), ("bg", cell.bg)] {
        if color != Color::Reset {
            out.insert(key.into(), color.to_string().into());
        }
    }
    for (key, modifier) in [
        ("bold", Modifier::BOLD),
        ("dim", Modifier::DIM),
        ("italic", Modifier::ITALIC),
        ("underlined", Modifier::UNDERLINED),
        ("reversed", Modifier::REVERSED),
    ] {
        if cell.modifier.contains(modifier) {
            out.insert(key.into(), true.into());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use ratatui::style::Style;

    use super::*;

    #[test]
    fn rows_become_styled_runs_and_wide_characters_keep_their_place() {
        let mut buf = Buffer::empty(Rect::new(0, 0, 8, 2));
        buf.set_string(0, 0, "a\u{4e16}b", Style::new());
        buf.set_string(4, 0, "x", Style::new().fg(Color::Red));
        assert_eq!(
            ops(&buf),
            [json!({ "op": "cells", "x": 0, "y": 0, "runs": [
                { "text": "a\u{4e16}b" },
                { "text": "x", "fg": "Red" },
            ]})]
        );
    }
}
