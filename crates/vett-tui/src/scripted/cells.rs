//! The cells of a component its package drew.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use vett_api::drawing::{CellRow, CellRun};

use super::widget::Tone;
use crate::theme::tone_style;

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
