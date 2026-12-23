//! Draws a canvas's operations in cells. Everything is clipped to the canvas before it is
//! walked, so the cost is bounded by the screen, not by the coordinates.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use vett_api::drawing::CellRow;
use vett_view::{CanvasColor, CanvasOp, CellRun};

use super::widget::Tone;
use crate::theme::tone_style;

fn style(color: Option<CanvasColor>) -> Style {
    match color {
        None => Style::new(),
        Some(CanvasColor::Accent) => tone_style(Some(Tone::Accent)),
        Some(c) => tone_style(Some(match c {
            CanvasColor::Info => Tone::Info,
            CanvasColor::Success => Tone::Success,
            CanvasColor::Warning => Tone::Warning,
            CanvasColor::Danger => Tone::Danger,
            _ => Tone::Muted,
        })),
    }
}

/// A package's color. The basic named ones follow the theme's roles, so a drawing made
/// with `Color::Red` looks like the rest of vett.
fn cell_color(name: &str) -> Option<Color> {
    let color: Color = name.parse().ok()?;
    let tone = match color {
        Color::Red => Tone::Danger,
        Color::Green => Tone::Success,
        Color::Yellow => Tone::Warning,
        Color::Blue => Tone::Info,
        Color::Cyan => Tone::Accent,
        Color::DarkGray => Tone::Muted,
        _ => return Some(color),
    };
    Some(tone_style(Some(tone)).fg.unwrap_or(color))
}

fn run_style(run: &CellRun) -> Style {
    let mut style = Style::new();
    style.fg = run.fg.as_deref().and_then(cell_color);
    style.bg = run.bg.as_deref().and_then(cell_color);
    for (on, modifier) in [
        (run.bold, Modifier::BOLD),
        (run.dim, Modifier::DIM),
        (run.italic, Modifier::ITALIC),
        (run.underlined, Modifier::UNDERLINED),
        (run.reversed, Modifier::REVERSED),
    ] {
        if on {
            style = style.add_modifier(modifier);
        }
    }
    style
}

/// A coordinate in whole cells (they are checked to be within ±100 000).
fn cell(v: f32) -> i64 {
    #[allow(clippy::cast_possible_truncation, reason = "bounded when decoded")]
    let v = v.round() as i64;
    v
}

struct Cells<'a> {
    area: Rect,
    buf: &'a mut Buffer,
}

impl Cells<'_> {
    fn put(&mut self, x: i64, y: i64, symbol: &str, style: Style) {
        if x < 0 || y < 0 || x >= i64::from(self.area.width) || y >= i64::from(self.area.height) {
            return;
        }
        let (Ok(x), Ok(y)) = (u16::try_from(x), u16::try_from(y)) else {
            return;
        };
        self.buf[(self.area.x + x, self.area.y + y)]
            .set_symbol(symbol)
            .set_style(style);
    }

    /// `from..=to` cut to `0..len`.
    fn span(from: i64, to: i64, len: u16) -> std::ops::RangeInclusive<i64> {
        from.max(0)..=to.min(i64::from(len) - 1)
    }

    fn rect(&mut self, x: i64, y: i64, w: i64, h: i64, fill: bool, style: Style) {
        if w <= 0 || h <= 0 {
            return;
        }
        let (right, bottom) = (x + w - 1, y + h - 1);
        if fill {
            for row in Self::span(y, bottom, self.area.height) {
                for col in Self::span(x, right, self.area.width) {
                    self.put(col, row, "█", style);
                }
            }
            return;
        }
        for col in Self::span(x, right, self.area.width) {
            self.put(col, y, "─", style);
            self.put(col, bottom, "─", style);
        }
        for row in Self::span(y, bottom, self.area.height) {
            self.put(x, row, "│", style);
            self.put(right, row, "│", style);
        }
        for (col, row, corner) in [
            (x, y, "┌"),
            (right, y, "┐"),
            (x, bottom, "└"),
            (right, bottom, "┘"),
        ] {
            self.put(col, row, corner, style);
        }
    }

    fn line(&mut self, (x1, y1): (f32, f32), (x2, y2): (f32, f32), style: Style) {
        let (dx, dy) = (x2 - x1, y2 - y1);
        // The part of the line inside the canvas (Liang-Barsky).
        let (mut start, mut end) = (0.0_f32, 1.0_f32);
        let right = f32::from(self.area.width);
        let bottom = f32::from(self.area.height);
        for (p, q) in [
            (-dx, x1 + 0.5),
            (dx, right - 0.5 - x1),
            (-dy, y1 + 0.5),
            (dy, bottom - 0.5 - y1),
        ] {
            if p == 0.0 {
                if q < 0.0 {
                    return;
                }
            } else if p < 0.0 {
                start = start.max(q / p);
            } else {
                end = end.min(q / p);
            }
        }
        if start > end {
            return;
        }
        let symbol = if cell(y1) == cell(y2) {
            "─"
        } else if cell(x1) == cell(x2) {
            "│"
        } else {
            "•"
        };
        let (ax, ay) = (x1 + dx * start, y1 + dy * start);
        let (lx, ly) = (dx * (end - start), dy * (end - start));
        let steps = cell(lx.abs().max(ly.abs()).ceil()).max(1);
        for i in 0..=steps {
            #[allow(clippy::cast_precision_loss, reason = "at most a screen's width")]
            let t = i as f32 / steps as f32;
            self.put(cell(ax + lx * t), cell(ay + ly * t), symbol, style);
        }
    }

    /// Every cell of the canvas against the circle, so a huge radius costs no more than a
    /// small one.
    fn circle(&mut self, x: f32, y: f32, r: f32, fill: bool, style: Style) {
        for row in 0..self.area.height {
            for col in 0..self.area.width {
                let d = (f32::from(col) - x).hypot(f32::from(row) - y);
                if (fill && d <= r + 0.5) || (!fill && (d - r).abs() < 0.5) {
                    let symbol = if fill { "█" } else { "•" };
                    self.put(i64::from(col), i64::from(row), symbol, style);
                }
            }
        }
    }
}

/// The rows of a component; what does not fit is cut.
pub fn rows(rows: &[CellRow], area: Rect, buf: &mut Buffer) {
    let area = area.intersection(buf.area);
    for row in rows.iter().filter(|r| r.y < area.height) {
        let mut at = area.x;
        for run in &row.runs {
            let room = usize::from(area.right().saturating_sub(at));
            let y = area.y + row.y;
            (at, _) = buf.set_stringn(at, y, &run.text, room, run_style(run));
        }
    }
}

pub fn draw(ops: &[CanvasOp], area: Rect, buf: &mut Buffer) {
    let area = area.intersection(buf.area);
    let mut cells = Cells { area, buf };
    for op in ops {
        match op {
            CanvasOp::Cells { x, y, runs } => {
                // A buffer's rows start inside the canvas; anything else is dropped.
                let (Ok(x), Ok(y)) = (u16::try_from(cell(*x)), u16::try_from(cell(*y))) else {
                    continue;
                };
                if x >= area.width || y >= area.height {
                    continue;
                }
                let mut at = area.x + x;
                for run in runs {
                    let room = usize::from(area.right().saturating_sub(at));
                    (at, _) =
                        cells
                            .buf
                            .set_stringn(at, area.y + y, &run.text, room, run_style(run));
                }
            }
            CanvasOp::Text {
                x,
                y,
                text,
                color,
                bold,
                ..
            } => {
                let (x, y) = (cell(*x), cell(*y));
                if y < 0 || y >= i64::from(area.height) || x >= i64::from(area.width) {
                    continue;
                }
                let mut st = style(*color);
                if *bold {
                    st = st.bold();
                }
                // Only what falls inside is drawn; wide characters are placed as ratatui
                // measures them.
                let skip = usize::try_from(-x).unwrap_or(0);
                let shown: String = text.chars().skip(skip).collect();
                let at = u16::try_from(x.max(0)).unwrap_or(u16::MAX);
                let row = u16::try_from(y).unwrap_or(0);
                cells.buf.set_stringn(
                    area.x + at,
                    area.y + row,
                    shown,
                    usize::from(area.width - at.min(area.width)),
                    st,
                );
            }
            CanvasOp::Rect {
                x,
                y,
                w,
                h,
                color,
                fill,
            } => cells.rect(cell(*x), cell(*y), cell(*w), cell(*h), *fill, style(*color)),
            CanvasOp::Line {
                x1,
                y1,
                x2,
                y2,
                color,
            } => cells.line((*x1, *y1), (*x2, *y2), style(*color)),
            CanvasOp::Circle {
                x,
                y,
                r,
                color,
                fill,
            } => cells.circle(*x, *y, *r, *fill, style(*color)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(buf: &Buffer) -> Vec<String> {
        (0..buf.area.height)
            .map(|y| (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect())
            .collect()
    }

    #[test]
    fn draws_clipped_to_the_canvas() {
        let mut buf = Buffer::empty(Rect::new(0, 0, 8, 4));
        let ops = serde_json::from_value::<Vec<CanvasOp>>(serde_json::json!([
            { "op": "rect", "x": 0, "y": 0, "w": 4, "h": 3 },
            { "op": "text", "x": -1, "y": 3, "text": "abcdefghijk" },
            { "op": "line", "x1": -90000, "y1": 1, "x2": 90000, "y2": 1 },
            { "op": "rect", "x": 6, "y": -5, "w": 90000, "h": 6, "fill": true },
            { "op": "circle", "x": 0, "y": 0, "r": 90000 },
        ]))
        .unwrap();
        draw(&ops, Rect::new(0, 0, 8, 4), &mut buf);
        assert_eq!(text(&buf), ["┌──┐  ██", "────────", "└──┘    ", "bcdefghi"]);
    }
}
