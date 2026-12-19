//! Styles shared across views.

use ratatui::style::{Color, Modifier, Style};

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
