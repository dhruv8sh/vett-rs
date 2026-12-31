//! The desktop app's look, shared so that a package measures and colours its drawing as the
//! app does.

use std::sync::{Arc, OnceLock};

use egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Margin, Shadow,
    Stroke, TextStyle, Visuals,
};

// Soft grey surfaces (after a neumorphic dashboard mock): layers get lighter as they rise,
// hairlines are faint highlights, and the navigation is a darker rail.
/// The colours of the desktop app.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Palette {
    pub bg0: Color32,
    pub bg1: Color32,
    pub bg2: Color32,
    pub bg3: Color32,
    pub line: Color32,
    pub line_hi: Color32,
    pub text: Color32,
    pub text2: Color32,
    pub text3: Color32,
    pub accent: Color32,
    pub green: Color32,
    pub yellow: Color32,
    pub red: Color32,
    pub blue: Color32,
    pub link: Color32,
    pub dark: bool,
}

pub const DARK: Palette = Palette {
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

pub const LIGHT: Palette = Palette {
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

impl Palette {
    /// Its colours by the names operations and `theme.ron` use.
    #[must_use]
    pub fn named(&self) -> [(&'static str, Color32); 15] {
        [
            ("bg", self.bg0),
            ("surface", self.bg1),
            ("card", self.bg2),
            ("raised", self.bg3),
            ("line", self.line),
            ("line_strong", self.line_hi),
            ("text", self.text),
            ("text_dim", self.text2),
            ("text_faint", self.text3),
            ("accent", self.accent),
            ("success", self.green),
            ("warning", self.yellow),
            ("danger", self.red),
            ("info", self.blue),
            ("link", self.link),
        ]
    }
}

pub const R_CARD: u8 = 14;
pub const R_WIDGET: u8 = 10;

/// The face of headings.
pub fn bold() -> FontFamily {
    FontFamily::Name("bold".into())
}

/// The bold face of terminals: the regular one where there is no other.
pub fn mono_bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("mono-bold".into()))
}

/// The interface face (sans), as opposed to `Monospace` for content.
pub fn ui_font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Proportional)
}

/// The colour of a tone: `info`, `success`, `warning`, `danger`, `accent` or `muted`; else
/// that of text.
pub fn tone(name: &str) -> Color32 {
    match name {
        "info" => DARK.blue,
        "success" => DARK.green,
        "warning" => DARK.yellow,
        "danger" => DARK.red,
        "accent" => DARK.accent,
        "muted" => DARK.text3,
        _ => DARK.text,
    }
}

/// Applies the colours of `p`.
pub fn visuals(ctx: &egui::Context, p: &Palette) {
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

/// Applies vett's text sizes and spacing.
pub fn styles(ctx: &egui::Context) {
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
        "/system/fonts".to_string(),
    ];
    files.iter().find_map(|f| {
        dirs.iter()
            .find_map(|d| std::fs::read(format!("{d}/{f}")).ok())
    })
}

/// The app's faces: what the system has of them, else egui's own. Read from disk once.
pub fn fonts() -> FontDefinitions {
    static FONTS: OnceLock<FontDefinitions> = OnceLock::new();
    FONTS.get_or_init(load_fonts).clone()
}

fn load_fonts() -> FontDefinitions {
    let mut defs = FontDefinitions::default();
    // The marks (→ ✓ ✗ ⋯) of a system whose text faces have none, such as Android.
    if let Some(b) = find(&["NotoSansSymbols-Regular-Subsetted.ttf"]) {
        defs.font_data
            .insert("symbols".into(), Arc::new(FontData::from_owned(b)));
        for fam in [FontFamily::Proportional, FontFamily::Monospace] {
            defs.families.entry(fam).or_default().push("symbols".into());
        }
    }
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
    let mut mono_family = defs.families[&FontFamily::Monospace].clone();
    if let Some(b) = find(&["JetBrainsMono-Bold.ttf"]) {
        defs.font_data
            .insert("mono-bold".into(), Arc::new(FontData::from_owned(b)));
        mono_family.insert(0, "mono-bold".into());
    }
    defs.families.insert(mono_bold(0.0).family, mono_family);
    defs
}
