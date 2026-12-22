//! The look: depth from four background layers and hairlines rather than heavy borders, one
//! cyan accent kept for focus and selection, status in colour, `JetBrains Mono` for content and
//! a sans face for the interface. (Layout ideas after the egui app Qccom; no code from it.)

use std::sync::{Arc, PoisonError, RwLock};

use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Margin, Shadow,
    Stroke, TextStyle, Visuals,
};
use vett_view::{Appearance, Theme};

// Soft grey surfaces (after a neumorphic dashboard mock): layers get lighter as they rise,
// hairlines are faint highlights, and the navigation is a darker rail.
#[derive(Debug, Clone, Copy)]
struct Palette {
    bg0: Color32,
    bg1: Color32,
    bg2: Color32,
    bg3: Color32,
    line: Color32,
    line_hi: Color32,
    text: Color32,
    text2: Color32,
    text3: Color32,
    accent: Color32,
    green: Color32,
    yellow: Color32,
    red: Color32,
    blue: Color32,
    link: Color32,
    dark: bool,
}

const DARK: Palette = Palette {
    bg0: Color32::from_rgb(0x16, 0x16, 0x18),
    bg1: Color32::from_rgb(0x1e, 0x1e, 0x21),
    bg2: Color32::from_rgb(0x26, 0x27, 0x2a),
    bg3: Color32::from_rgb(0x32, 0x33, 0x37),
    line: Color32::from_rgb(0x2f, 0x30, 0x34),
    line_hi: Color32::from_rgb(0x47, 0x49, 0x4e),
    text: Color32::from_rgb(0xec, 0xec, 0xee),
    text2: Color32::from_rgb(0xb4, 0xb5, 0xba),
    text3: Color32::from_rgb(0x80, 0x82, 0x88),
    accent: Color32::from_rgb(0xe6, 0xe6, 0xe8),
    green: Color32::from_rgb(0x6c, 0xcf, 0x9b),
    yellow: Color32::from_rgb(0xe9, 0xc0, 0x5e),
    red: Color32::from_rgb(0xec, 0x7d, 0x7d),
    blue: Color32::from_rgb(0x7d, 0xaa, 0xea),
    link: Color32::from_rgb(0x8f, 0xc7, 0xda),
    dark: true,
};

const LIGHT: Palette = Palette {
    bg0: Color32::from_rgb(0xe9, 0xe9, 0xec),
    bg1: Color32::from_rgb(0xf4, 0xf4, 0xf6),
    bg2: Color32::from_rgb(0xff, 0xff, 0xff),
    bg3: Color32::from_rgb(0xe4, 0xe4, 0xe8),
    line: Color32::from_rgb(0xdc, 0xdc, 0xe0),
    line_hi: Color32::from_rgb(0xbd, 0xbe, 0xc4),
    text: Color32::from_rgb(0x1b, 0x1c, 0x1f),
    text2: Color32::from_rgb(0x4a, 0x4c, 0x52),
    text3: Color32::from_rgb(0x6d, 0x70, 0x77),
    accent: Color32::from_rgb(0x2b, 0x2c, 0x30),
    green: Color32::from_rgb(0x1f, 0x7a, 0x4d),
    yellow: Color32::from_rgb(0x8a, 0x61, 0x00),
    red: Color32::from_rgb(0xb3, 0x26, 0x1e),
    blue: Color32::from_rgb(0x1d, 0x5f, 0xb4),
    link: Color32::from_rgb(0x0b, 0x6e, 0x8f),
    dark: false,
};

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
            "text_faint" => p.text3 = c,
            "accent" => p.accent = c,
            "success" => p.green = c,
            "warning" => p.yellow = c,
            "danger" => p.red = c,
            "info" => p.blue = c,
            "link" => p.link = c,
            "muted" => p.text3 = c,
            _ => {}
        }
    }
    p
}

/// Applies `theme.ron` to the running window.
pub fn configure(ctx: &egui::Context, theme: &Theme) {
    let system_dark = ctx.system_theme() != Some(egui::Theme::Light);
    *CURRENT.write().unwrap_or_else(PoisonError::into_inner) = palette(theme, system_dark);
    visuals(ctx);
}

pub const R_CARD: u8 = 14;
pub const R_WIDGET: u8 = 10;

pub fn bold() -> FontFamily {
    FontFamily::Name("bold".into())
}

/// The interface face (sans), as opposed to `Monospace` for content.
pub fn ui_font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Proportional)
}

pub fn apply(ctx: &egui::Context) {
    fonts(ctx);
    // Anti-aliased shapes: a one-pixel feather on every edge (text is always smoothed).
    ctx.tessellation_options_mut(|t| {
        t.feathering = true;
        t.feathering_size_in_pixels = 1.0;
    });
    visuals(ctx);
    styles(ctx);
}

fn visuals(ctx: &egui::Context) {
    let p = current();
    let mut v = if p.dark {
        Visuals::dark()
    } else {
        Visuals::light()
    };
    v.panel_fill = p.bg1;
    v.window_fill = p.bg2;
    v.window_stroke = Stroke::new(1.0, p.line);
    v.window_corner_radius = CornerRadius::same(R_CARD);
    v.menu_corner_radius = CornerRadius::same(R_CARD);
    let shadow = Shadow {
        offset: [0, 10],
        blur: 32,
        spread: 0,
        color: Color32::from_black_alpha(150),
    };
    v.window_shadow = shadow;
    v.popup_shadow = shadow;
    v.extreme_bg_color = p.bg2;
    v.faint_bg_color = p.bg2;
    v.override_text_color = Some(p.text);
    v.selection.bg_fill = p.bg3;
    v.selection.stroke = Stroke::new(1.0, p.text);
    v.hyperlink_color = p.link;
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, p.line);
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, p.text2);
    v.widgets.inactive.weak_bg_fill = p.bg2;
    v.widgets.inactive.bg_fill = p.bg3;
    // Visible outlines on idle controls (checkboxes, dropdowns, text boxes).
    v.widgets.inactive.bg_stroke = Stroke::new(1.0, p.line_hi);
    v.widgets.noninteractive.weak_bg_fill = p.bg2;
    v.widgets.inactive.fg_stroke = Stroke::new(1.0, p.text);
    v.widgets.hovered.weak_bg_fill = p.bg3;
    v.widgets.hovered.bg_fill = p.bg3;
    v.widgets.hovered.bg_stroke = Stroke::new(1.0, p.text3);
    v.widgets.active.weak_bg_fill = p.bg3;
    v.widgets.active.bg_stroke = Stroke::new(1.0, p.line_hi);
    v.widgets.open.weak_bg_fill = p.bg3;
    for w in [
        &mut v.widgets.noninteractive,
        &mut v.widgets.inactive,
        &mut v.widgets.hovered,
        &mut v.widgets.active,
        &mut v.widgets.open,
    ] {
        w.corner_radius = CornerRadius::same(R_WIDGET);
    }
    // Both theme slots get the same look, so an OS theme change cannot whiten dialogs.
    ctx.set_visuals_of(egui::Theme::Dark, v.clone());
    ctx.set_visuals_of(egui::Theme::Light, v);
    ctx.set_theme(if p.dark {
        egui::Theme::Dark
    } else {
        egui::Theme::Light
    });
}

fn styles(ctx: &egui::Context) {
    ctx.all_styles_mut(|s| {
        s.text_styles = [
            (TextStyle::Small, ui_font(11.0)),
            (TextStyle::Body, ui_font(13.5)),
            (TextStyle::Monospace, FontId::monospace(13.0)),
            (TextStyle::Button, ui_font(13.0)),
            (TextStyle::Heading, FontId::new(15.0, bold())),
        ]
        .into();
        s.spacing.item_spacing = egui::vec2(8.0, 6.0);
        s.spacing.button_padding = egui::vec2(10.0, 4.0);
        s.spacing.interact_size.y = 30.0;
        s.spacing.icon_width = 16.0;
        s.spacing.icon_width_inner = 9.0;
        s.spacing.menu_margin = Margin::same(6);
        s.spacing.scroll = egui::style::ScrollStyle::thin();
        s.interaction.selectable_labels = false;
    });
}

/// The first of `files` found in the usual font folders.
fn find(files: &[&str]) -> Option<Vec<u8>> {
    let home = std::env::var("HOME").unwrap_or_default();
    let dirs = [
        "/usr/share/fonts/TTF".to_string(),
        "/usr/share/fonts/noto".to_string(),
        "/usr/share/fonts/inter".to_string(),
        "/usr/share/fonts/truetype/noto".to_string(),
        "/usr/share/fonts/truetype/jetbrains-mono".to_string(),
        "/usr/share/fonts/truetype/inter".to_string(),
        format!("{home}/.local/share/fonts"),
        format!("{home}/Library/Fonts"),
        "/Library/Fonts".to_string(),
        "/System/Library/Fonts/Supplemental".to_string(),
    ];
    files.iter().find_map(|f| {
        dirs.iter()
            .find_map(|d| std::fs::read(format!("{d}/{f}")).ok())
    })
}

fn fonts(ctx: &egui::Context) {
    let mut defs = FontDefinitions::default();
    let add = |defs: &mut FontDefinitions, name: &str, bytes: Vec<u8>, fam: FontFamily| {
        defs.font_data
            .insert(name.into(), Arc::new(FontData::from_owned(bytes)));
        defs.families.entry(fam).or_default().insert(0, name.into());
    };
    if let Some(b) = find(&["JetBrainsMono-Regular.ttf"]) {
        add(&mut defs, "mono", b, FontFamily::Monospace);
    }
    if let Some(b) = find(&[
        "Inter-Regular.ttf",
        "Inter-Regular.otf",
        "NotoSans-Regular.ttf",
        "Arial.ttf",
    ]) {
        add(&mut defs, "sans", b, FontFamily::Proportional);
    }
    let bold_face = find(&[
        "Inter-SemiBold.ttf",
        "Inter-SemiBold.otf",
        "NotoSans-SemiBold.ttf",
        "Arial Bold.ttf",
    ]);
    let mut bold_family = defs.families[&FontFamily::Proportional].clone();
    if let Some(b) = bold_face {
        defs.font_data
            .insert("sans-bold".into(), Arc::new(FontData::from_owned(b)));
        bold_family.insert(0, "sans-bold".into());
    }
    defs.families.insert(bold(), bold_family);
    ctx.set_fonts(defs);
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
