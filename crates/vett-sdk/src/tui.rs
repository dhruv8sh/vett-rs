//! Terminal components, drawn with ratatui inside the package: see
//! [`Package::cells`](crate::Package::cells).
//!
//! Use the ratatui re-exported as [`crate::ratatui`], so the versions match. Vett's theme
//! applies to `Color::Red`, `Green`, `Yellow`, `Blue`, `Cyan` and `DarkGray`.

use ratatui::buffer::{Buffer, Cell};
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier};
use ratatui::text::Span;
use serde_json::{Map, Value};

use crate::drawing::{CellRow, CellRun, Picture};
use crate::protocol::{Error, FrameEvent, FrameReply, FrameRequest};

const NOT_NAMED: &str = "a component uses the terminal's own sixteen colours, by name";

/// No screen is larger; this bounds what a bad size can allocate.
const MAX: (f32, f32) = (1000.0, 500.0);

fn cells_area(width: f32, height: f32) -> Rect {
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "clamped"
    )]
    let cells = |v: f32, max: f32| v.clamp(0.0, max) as u16;
    Rect::new(0, 0, cells(width, MAX.0), cells(height, MAX.1))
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

/// The colour of a tone: `info`, `success`, `warning`, `danger`, `accent` or `muted`; else the
/// terminal's own.
pub fn tone(name: &str) -> Color {
    match name {
        "info" => Color::Blue,
        "success" => Color::Green,
        "warning" => Color::Yellow,
        "danger" => Color::Red,
        "accent" => Color::Cyan,
        "muted" => Color::DarkGray,
        _ => Color::Reset,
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
    let area = buf.area;
    let mut rows = Vec::new();
    for y in area.top()..area.bottom() {
        let mut runs: Vec<CellRun> = Vec::new();
        let mut x = area.left();
        while x < area.right() {
            let cell = &buf[(x, y)];
            let symbol = cell.symbol();
            let mut run = style(cell);
            match runs.last_mut() {
                Some(last) if same_style(last, &run) => last.text.push_str(symbol),
                _ => {
                    symbol.clone_into(&mut run.text);
                    runs.push(run);
                }
            }
            // A wide character covers the cells after it.
            let width = u16::try_from(Span::raw(symbol).width()).unwrap_or(1);
            x = x.saturating_add(width.max(1));
        }
        let plain = CellRun::default();
        runs.pop_if(|r| same_style(r, &plain) && r.text.trim().is_empty());
        if !runs.is_empty() {
            let y = y - area.top();
            rows.push(CellRow { y, runs });
        }
    }
    rows
}

fn same_style(a: &CellRun, b: &CellRun) -> bool {
    let style = |r: &CellRun| (r.bold, r.dim, r.italic, r.underlined, r.reversed);
    (&a.fg, &a.bg) == (&b.fg, &b.bg) && style(a) == style(b)
}

/// A run without text, styled like `cell`.
fn style(cell: &Cell) -> CellRun {
    let color = |c: Color| (c != Color::Reset).then(|| c.to_string());
    let has = |m| cell.modifier.contains(m);
    CellRun {
        text: String::new(),
        fg: color(cell.fg),
        bg: color(cell.bg),
        bold: has(Modifier::BOLD),
        dim: has(Modifier::DIM),
        italic: has(Modifier::ITALIC),
        underlined: has(Modifier::UNDERLINED),
        reversed: has(Modifier::REVERSED),
    }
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
        let run = |text: &str, fg: Option<&str>| CellRun {
            text: text.into(),
            fg: fg.map(str::to_owned),
            ..CellRun::default()
        };
        let runs = vec![run("a\u{4e16}b", None), run("x", Some("Red"))];
        assert_eq!(rows(&buf), [CellRow { y: 0, runs }]);
    }
}
