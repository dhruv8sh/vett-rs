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

use crate::drawing::{CellRow, CellRun, Picture};
use crate::protocol::{Error, FrameEvent, FrameReply, FrameRequest, Surface, ViewContext};

/// Points per cell on the desktop.
const NOT_NAMED: &str = "a component uses the terminal's own sixteen colours, by name";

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
    cells_area(view.size.width / w, view.size.height / h)
}

fn cells_area(width: f32, height: f32) -> Rect {
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "clamped"
    )]
    let cells = |v: f32, max: f32| v.clamp(0.0, max) as u16;
    Rect::new(0, 0, cells(width, MAX.0), cells(height, MAX.1))
}

/// Runs `draw` on an empty buffer covering the tab and returns it as a widget. `keys` are
/// the extra keys to receive as input while it shows.
pub fn draw(view: &ViewContext, keys: &[&str], draw: impl FnOnce(Rect, &mut Buffer)) -> Value {
    let area = area(view);
    let mut buf = Buffer::empty(area);
    draw(area, &mut buf);
    json!({ "type": "canvas", "ops": ops(&buf), "keys": keys })
}

/// A terminal component being drawn: see [`Package::cells`](crate::Package::cells).
pub struct Cells<'a> {
    pub area: Rect,
    pub buf: &'a mut Buffer,
    /// What happened since the last frame.
    pub events: &'a [FrameEvent],
    /// The keyboard goes to it.
    pub focused: bool,
    /// Seconds, on a clock of the app's own.
    pub time: f64,
    /// Kept from frame to frame while it shows: a scroll position, what is open. What must
    /// outlast the package belongs in the page's state.
    pub memory: &'a mut Map<String, Value>,
    /// Draw again after this many seconds, though nothing happens.
    pub repaint_after: Option<f32>,
    /// It is being typed in: every key comes here until this is `false` again.
    pub wants_keys: bool,
}

impl Cells<'_> {
    /// Where the main button was pressed.
    pub fn clicks(&self) -> impl Iterator<Item = (u16, u16)> {
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "clamped"
        )]
        let cell = |v: f32| v.clamp(0.0, MAX.0) as u16;
        self.events.iter().filter_map(move |e| match e {
            FrameEvent::Button {
                x,
                y,
                button: 1,
                down: true,
                ..
            } => Some((cell(*x), cell(*y))),
            _ => None,
        })
    }

    /// The keys pressed, as `keymaps.ron` writes them.
    pub fn keys(&self) -> impl Iterator<Item = &str> {
        self.events.iter().filter_map(|e| match e {
            FrameEvent::Key {
                key, down: true, ..
            } => Some(key.as_str()),
            _ => None,
        })
    }

    /// The rows the wheel turned, down being positive.
    pub fn wheel(&self) -> f32 {
        let turned = self.events.iter().map(|e| match e {
            FrameEvent::Wheel { dy, .. } => -dy,
            _ => 0.0,
        });
        turned.sum()
    }
}

/// Draws one frame. `draw` answers with effects.
pub(crate) fn frame(
    memory: &mut Map<String, Value>,
    req: &FrameRequest,
    draw: impl FnOnce(&mut Cells<'_>) -> Result<Value, Error>,
) -> Result<(Picture, FrameReply), Error> {
    let area = cells_area(req.size.width, req.size.height);
    let mut buf = Buffer::empty(area);
    let mut cells = Cells {
        area,
        buf: &mut buf,
        events: &req.events,
        focused: req.focused,
        time: req.time,
        memory,
        repaint_after: None,
        wants_keys: false,
    };
    let effects = draw(&mut cells)?;
    let own = |c: Color| matches!(c, Color::Rgb(..) | Color::Indexed(_));
    if cells.buf.content.iter().any(|c| own(c.fg) || own(c.bg)) {
        return Err(Error::failed(NOT_NAMED));
    }
    let reply = FrameReply {
        effects,
        repaint_after: cells.repaint_after,
        wants_keys: cells.wants_keys,
        ..FrameReply::default()
    };
    Ok((Picture::Cells(rows(&buf)), reply))
}

/// The lines that show anything.
fn rows(buf: &Buffer) -> Vec<CellRow> {
    let ops = ops(buf).into_iter();
    ops.filter_map(|op| {
        let y = u16::try_from(op["y"].as_u64()?).ok()?;
        let runs: Vec<CellRun> = serde_json::from_value(op["runs"].clone()).ok()?;
        Some(CellRow { y, runs })
    })
    .collect()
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
