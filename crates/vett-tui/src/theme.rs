//! Styles shared across views. Only the terminal's own palette: the 16 named colours,
//! the default foreground and background, and attributes (bold, dim, reverse). Nothing
//! paints its own background or picks a fixed colour, so the TUI follows the terminal's
//! theme, light or dark.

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
        // Dimmed default text (see `tone_style`); never a fixed grey.
        Tone::Muted => Color::Reset,
    }
}

/// Text in `tone`, or unstyled without one.
pub fn tone_style(tone: Option<crate::scripted::Tone>) -> Style {
    match tone {
        None => Style::new(),
        Some(crate::scripted::Tone::Muted) => Style::new().add_modifier(Modifier::DIM),
        Some(t) => Style::new().fg(tone_color(t)),
    }
}

/// A badge: the tone's text reversed, so the terminal swaps its own colours (the
/// background becomes the tone, the text the terminal's background).
pub fn badge_style(tone: Option<crate::scripted::Tone>) -> Style {
    tone_style(tone).add_modifier(Modifier::REVERSED | Modifier::BOLD)
}

/// A key in help text.
pub const KEY: Style = Style::new().fg(Color::Cyan);
