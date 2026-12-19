//! Styles shared across views.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};

/// The row under the mouse pointer. Only a background, and from the terminal's own palette
/// (ANSI bright black), so it follows light and dark themes and the text keeps its colours.
/// It stays distinct from the cursor row (reversed when focused, underlined when not) and from
/// checked rows (a `[x]` mark).
pub const HOVER: Style = Style::new().bg(Color::DarkGray);

/// Paints `area`, the row under the pointer, with [`HOVER`]. A row drawn reversed shows the
/// selection, which wins: it is left as it is.
pub fn paint_hover(buf: &mut Buffer, area: Rect) {
    let area = area.intersection(buf.area);
    let selected = area
        .positions()
        .any(|p| buf[p].modifier.contains(Modifier::REVERSED));
    if !selected {
        buf.set_style(area, HOVER);
    }
}

/// The colour of a scripted-view tone (`info`, `success`, `warning`, `danger`, `muted`),
/// from the terminal's own palette like the rest of the TUI.
pub fn tone_color(tone: crate::scripted::Tone) -> Color {
    use crate::scripted::Tone;
    match tone {
        Tone::Info => Color::Cyan,
        Tone::Success => Color::Green,
        Tone::Warning => Color::Yellow,
        Tone::Danger => Color::Red,
        Tone::Muted => Color::DarkGray,
    }
}

/// Text in `tone`, or unstyled without one.
pub fn tone_style(tone: Option<crate::scripted::Tone>) -> Style {
    tone.map_or_else(Style::new, |t| Style::new().fg(tone_color(t)))
}

/// A badge: the text on the tone's colour (reversed when there is no tone).
pub fn badge_style(tone: Option<crate::scripted::Tone>) -> Style {
    match tone {
        Some(t) => Style::new()
            .bg(tone_color(t))
            .fg(Color::Black)
            .add_modifier(Modifier::BOLD),
        None => Style::new().add_modifier(Modifier::REVERSED | Modifier::BOLD),
    }
}

/// A key in help text.
pub const KEY: Style = Style::new().fg(Color::Cyan);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hover_is_a_background_only_and_never_paints_over_the_selection() {
        assert!(HOVER.fg.is_none());
        assert!(HOVER.add_modifier.is_empty());
        let mut buf = Buffer::empty(Rect::new(0, 0, 4, 2));
        buf.set_style(
            Rect::new(0, 1, 4, 1),
            Style::new().add_modifier(Modifier::REVERSED),
        );
        paint_hover(&mut buf, Rect::new(0, 0, 4, 1));
        paint_hover(&mut buf, Rect::new(0, 1, 4, 1));
        assert!((0..4).all(|x| buf[(x, 0)].bg == Color::DarkGray));
        assert!((0..4).all(|x| buf[(x, 1)].bg == Color::Reset));
    }
}
