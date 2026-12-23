//! Styles shared across views. Only the terminal's own palette: the 16 named colours,
//! the default foreground and background, and attributes (bold, dim, reverse). Nothing
//! paints its own background or picks a fixed colour, so the TUI follows the terminal's
//! theme, light or dark.

use std::collections::BTreeMap;
use std::sync::{PoisonError, RwLock};

use ratatui::style::{Color, Modifier, Style};

/// Colors `theme.ron` overrides, by name. Empty: the terminal's own palette.
static COLORS: RwLock<BTreeMap<String, [u8; 3]>> = RwLock::new(BTreeMap::new());

/// Applies the person's color overrides (`theme.ron`); `appearance` is the terminal's own.
pub fn set_colors(colors: BTreeMap<String, [u8; 3]>) {
    *COLORS.write().unwrap_or_else(PoisonError::into_inner) = colors;
}

fn custom(name: &str) -> Option<Color> {
    COLORS
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .get(name)
        .map(|[r, g, b]| Color::Rgb(*r, *g, *b))
}

/// The colour of a scripted-view tone (`info`, `success`, `warning`, `danger`, `muted`),
/// from the terminal's own palette unless `theme.ron` says otherwise.
pub fn tone_color(tone: crate::scripted::Tone) -> Color {
    use crate::scripted::Tone;
    match tone {
        Tone::Info => custom("info").unwrap_or(Color::Cyan),
        Tone::Success => custom("success").unwrap_or(Color::Green),
        Tone::Warning => custom("warning").unwrap_or(Color::Yellow),
        Tone::Danger => custom("danger").unwrap_or(Color::Red),
        // Dimmed default text (see `tone_style`); never a fixed grey.
        Tone::Muted => custom("muted").unwrap_or(Color::Reset),
        Tone::Accent => custom("accent").unwrap_or(Color::Cyan),
    }
}

/// Text in `tone`, or unstyled without one.
pub fn tone_style(tone: Option<crate::scripted::Tone>) -> Style {
    match tone {
        None => Style::new(),
        Some(crate::scripted::Tone::Muted) if custom("muted").is_none() => {
            Style::new().add_modifier(Modifier::DIM)
        }
        Some(t) => Style::new().fg(tone_color(t)),
    }
}

/// A badge: the tone's text reversed, so the terminal swaps its own colours (the
/// background becomes the tone, the text the terminal's background).
pub fn badge_style(tone: Option<crate::scripted::Tone>) -> Style {
    tone_style(tone).add_modifier(Modifier::REVERSED | Modifier::BOLD)
}

/// The accent: keys in help text.
pub fn key_style() -> Style {
    Style::new().fg(custom("accent").unwrap_or(Color::Cyan))
}

/// What is chosen among tabs, and the band of the pages that belong to it: the accent
/// reversed, so the terminal's own background is the text.
pub fn chosen_style() -> Style {
    key_style().add_modifier(Modifier::REVERSED)
}
