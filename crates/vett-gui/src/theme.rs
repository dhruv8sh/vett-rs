//! The look: depth from four background layers and hairlines rather than heavy borders, one
//! cyan accent kept for focus and selection, status in colour, `JetBrains Mono` for content and
//! a sans face for the interface. (Layout ideas after the egui app Qccom; no code from it.)

use std::sync::{PoisonError, RwLock};

use eframe::egui::{self, Color32};
use vett_sdk::gui::style::{self, DARK, LIGHT, Palette};
pub use vett_sdk::gui::style::{R_CARD, R_WIDGET, bold, mono_bold, ui_font};
use vett_view::{Appearance, Theme};

static CURRENT: RwLock<Palette> = RwLock::new(DARK);

fn current() -> Palette {
    *CURRENT.read().unwrap_or_else(PoisonError::into_inner)
}

pub fn bg0() -> Color32 {
    current().bg0
}

pub fn bg1() -> Color32 {
    current().bg1
}

pub fn bg2() -> Color32 {
    current().bg2
}

pub fn bg3() -> Color32 {
    current().bg3
}

pub fn line() -> Color32 {
    current().line
}

pub fn line_hi() -> Color32 {
    current().line_hi
}

pub fn text() -> Color32 {
    current().text
}

pub fn text2() -> Color32 {
    current().text2
}

pub fn text3() -> Color32 {
    current().text3
}

pub fn accent() -> Color32 {
    current().accent
}

pub fn green() -> Color32 {
    current().green
}

pub fn yellow() -> Color32 {
    current().yellow
}

pub fn red() -> Color32 {
    current().red
}

pub fn blue() -> Color32 {
    current().blue
}

pub fn link() -> Color32 {
    current().link
}

/// A colour a package drew with: a name of the palette, or `#rrggbbaa`.
pub fn drawn(color: &str) -> Color32 {
    current()
        .named()
        .into_iter()
        .find(|(name, _)| *name == color)
        .map(|(_, c)| c)
        .or_else(|| Color32::from_hex(color).ok())
        .unwrap_or(Color32::TRANSPARENT)
}

/// The palette for `theme.ron`: its appearance (`system`: what the desktop says, dark when it
/// does not), with its colors on top.
fn palette(theme: &Theme, system_dark: bool) -> Palette {
    let dark = match theme.appearance {
        Appearance::Dark => true,
        Appearance::Light => false,
        Appearance::System => system_dark,
    };
    let mut p = if dark { DARK } else { LIGHT };
    for (name, [r, g, b]) in &theme.colors {
        let c = Color32::from_rgb(*r, *g, *b);
        match name.as_str() {
            "bg" => p.bg0 = c,
            "surface" => p.bg1 = c,
            "card" => p.bg2 = c,
            "raised" => p.bg3 = c,
            "line" => p.line = c,
            "text" => p.text = c,
            "text_dim" => p.text2 = c,
            "text_faint" | "muted" => p.text3 = c,
            "accent" => p.accent = c,
            "success" => p.green = c,
            "warning" => p.yellow = c,
            "danger" => p.red = c,
            "info" => p.blue = c,
            "link" => p.link = c,
            _ => {}
        }
    }
    p
}

/// Applies `theme.ron` to the running window.
pub fn configure(ctx: &egui::Context, theme: &Theme) {
    let system_dark = ctx.system_theme() != Some(egui::Theme::Light);
    *CURRENT.write().unwrap_or_else(PoisonError::into_inner) = palette(theme, system_dark);
    style::visuals(ctx, &current());
}

pub fn apply(ctx: &egui::Context) {
    ctx.set_fonts(style::fonts());
    // Anti-aliased shapes: a one-pixel feather on every edge (text is always smoothed).
    ctx.tessellation_options_mut(|t| {
        t.feathering = true;
        t.feathering_size_in_pixels = 1.0;
    });
    style::visuals(ctx, &current());
    style::styles(ctx);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn theme_ron_picks_and_overrides_the_palette() {
        let mut t = Theme {
            appearance: Appearance::Light,
            ..Theme::default()
        };
        assert_eq!(palette(&t, true).bg1, LIGHT.bg1);
        t.appearance = Appearance::System;
        assert_eq!(palette(&t, false).text, LIGHT.text);
        t.colors.insert("accent".into(), [1, 2, 3]);
        let p = palette(&t, true);
        assert_eq!((p.accent, p.bg1), (Color32::from_rgb(1, 2, 3), DARK.bg1));
    }
}
