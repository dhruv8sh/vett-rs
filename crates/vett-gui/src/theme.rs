//! The look: depth from four background layers and hairlines rather than heavy borders, one
//! cyan accent kept for focus and selection, status in colour, `JetBrains Mono` for content and
//! a sans face for the interface. (Layout ideas after the egui app Qccom; no code from it.)

use std::sync::Arc;

use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Margin, RichText,
    Sense, Shadow, Stroke, TextStyle, Visuals,
};

// Soft, dark grey surfaces (after a neumorphic dashboard mock, in dark mode): layers get
// lighter as they rise, hairlines are faint highlights, and the navigation is a black rail.
pub const BG0: Color32 = Color32::from_rgb(0x16, 0x16, 0x18); // the window
pub const BG1: Color32 = Color32::from_rgb(0x1e, 0x1e, 0x21); // the main surface
pub const BG2: Color32 = Color32::from_rgb(0x26, 0x27, 0x2a); // cards and inputs
pub const BG3: Color32 = Color32::from_rgb(0x32, 0x33, 0x37); // raised, hovered, selected
pub const LINE: Color32 = Color32::from_rgb(0x2f, 0x30, 0x34); // highlight hairline
pub const LINE_HI: Color32 = Color32::from_rgb(0x47, 0x49, 0x4e); // darker rule
pub const TEXT: Color32 = Color32::from_rgb(0xec, 0xec, 0xee);
pub const TEXT2: Color32 = Color32::from_rgb(0xb4, 0xb5, 0xba);
pub const TEXT3: Color32 = Color32::from_rgb(0x80, 0x82, 0x88);
/// Primary actions and focus: near white.
pub const ACCENT: Color32 = Color32::from_rgb(0xe6, 0xe6, 0xe8);
/// Text on [`ACCENT`].
pub const ON_ACCENT: Color32 = Color32::from_rgb(0x1a, 0x1a, 0x1c);
pub const GREEN: Color32 = Color32::from_rgb(0x6c, 0xcf, 0x9b);
pub const YELLOW: Color32 = Color32::from_rgb(0xe9, 0xc0, 0x5e);
pub const RED: Color32 = Color32::from_rgb(0xec, 0x7d, 0x7d);
pub const BLUE: Color32 = Color32::from_rgb(0x7d, 0xaa, 0xea);
pub const VIOLET: Color32 = Color32::from_rgb(0xae, 0x96, 0xee);
pub const LINK: Color32 = Color32::from_rgb(0x8f, 0xc7, 0xda);

// The navigation rail.
pub const RAIL: Color32 = Color32::from_rgb(0x0d, 0x0d, 0x0f);
pub const RAIL_HI: Color32 = Color32::from_rgb(0x2a, 0x2b, 0x2e);
pub const RAIL_TEXT: Color32 = Color32::from_rgb(0xf0, 0xf0, 0xf2);
pub const RAIL_TEXT2: Color32 = Color32::from_rgb(0x8d, 0x8e, 0x93);

pub const R_CARD: u8 = 14;
pub const R_WIDGET: u8 = 10;

/// The dark palette of terminal content (the pty and the TUI's own drawing), whose programs
/// pick colours for a dark background.
pub mod dark {
    use eframe::egui::Color32;
    pub const BG0: Color32 = Color32::from_rgb(0x1c, 0x1d, 0x1f);
    pub const BG1: Color32 = Color32::from_rgb(0x23, 0x24, 0x27);
    pub const BG2: Color32 = Color32::from_rgb(0x2b, 0x2c, 0x30);
    pub const BG3: Color32 = Color32::from_rgb(0x34, 0x36, 0x3a);
    pub const LINE: Color32 = Color32::from_rgb(0x38, 0x3a, 0x3f);
    pub const LINE_HI: Color32 = Color32::from_rgb(0x4a, 0x4d, 0x53);
    pub const TEXT: Color32 = Color32::from_rgb(0xe6, 0xe7, 0xea);
    pub const TEXT2: Color32 = Color32::from_rgb(0xa9, 0xac, 0xb3);
    pub const TEXT3: Color32 = Color32::from_rgb(0x7a, 0x7e, 0x86);
    pub const ACCENT: Color32 = Color32::from_rgb(0x7f, 0xd1, 0xc0);
    pub const GREEN: Color32 = Color32::from_rgb(0x6c, 0xcf, 0x9b);
    pub const YELLOW: Color32 = Color32::from_rgb(0xe9, 0xc0, 0x5e);
    pub const RED: Color32 = Color32::from_rgb(0xec, 0x7d, 0x7d);
    pub const BLUE: Color32 = Color32::from_rgb(0x7d, 0xaa, 0xea);
    pub const VIOLET: Color32 = Color32::from_rgb(0xae, 0x96, 0xee);
    pub const R_CARD: u8 = super::R_CARD;
}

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
    let mut v = Visuals::dark();
    v.panel_fill = BG1;
    v.window_fill = BG2;
    v.window_stroke = Stroke::new(1.0, LINE);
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
    v.extreme_bg_color = BG2;
    v.faint_bg_color = BG2;
    v.override_text_color = Some(TEXT);
    v.selection.bg_fill = BG3;
    v.selection.stroke = Stroke::new(1.0, TEXT);
    v.hyperlink_color = LINK;
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, LINE);
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, TEXT2);
    v.widgets.inactive.weak_bg_fill = BG2;
    v.widgets.inactive.bg_fill = BG3;
    // Visible outlines on idle controls (checkboxes, dropdowns, text boxes).
    v.widgets.inactive.bg_stroke = Stroke::new(1.2, TEXT3);
    v.widgets.noninteractive.weak_bg_fill = BG2;
    v.widgets.inactive.fg_stroke = Stroke::new(1.0, TEXT);
    v.widgets.hovered.weak_bg_fill = BG3;
    v.widgets.hovered.bg_fill = BG3;
    v.widgets.hovered.bg_stroke = Stroke::new(1.2, TEXT2);
    v.widgets.active.weak_bg_fill = BG3;
    v.widgets.active.bg_stroke = Stroke::new(1.0, LINE_HI);
    v.widgets.open.weak_bg_fill = BG3;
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
    ctx.set_theme(egui::Theme::Dark);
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
        s.spacing.interact_size.y = 26.0;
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
    // A bold monospace face for the TUI canvas' bold cells.
    let mut mono_bold = defs.families[&FontFamily::Monospace].clone();
    if let Some(b) = find(&["JetBrainsMono-Bold.ttf"]) {
        defs.font_data
            .insert("mono-bold".into(), Arc::new(FontData::from_owned(b)));
        mono_bold.insert(0, "mono-bold".into());
    }
    defs.families.insert(mono_bold_family(), mono_bold);
    // Phosphor icons (MIT), as a fallback of every family.
    egui_phosphor::add_to_fonts(&mut defs, egui_phosphor::Variant::Regular);
    for (fam, list) in &mut defs.families {
        if *fam != FontFamily::Proportional && !list.iter().any(|n| n == "phosphor") {
            list.push("phosphor".into());
        }
    }
    ctx.set_fonts(defs);
}

pub fn mono_bold_family() -> FontFamily {
    FontFamily::Name("mono-bold".into())
}

pub fn strong(text: impl Into<String>) -> RichText {
    RichText::new(text).family(bold())
}

/// A small rounded tag: tinted fill, coloured text.
pub fn pill(ui: &mut egui::Ui, text: &str, color: Color32) -> egui::Response {
    egui::Frame::new()
        .fill(color.gamma_multiply(0.10))
        .stroke(Stroke::new(1.0, color.gamma_multiply(0.22)))
        .corner_radius(CornerRadius::same(9))
        .inner_margin(Margin::symmetric(7, 1))
        .show(ui, |ui| ui.label(RichText::new(text).color(color).small()))
        .response
}

/// A filled dot with a soft halo.
pub fn dot(ui: &mut egui::Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(12.0, 12.0), Sense::hover());
    let p = ui.painter();
    p.circle_filled(rect.center(), 6.0, color.gamma_multiply(0.18));
    p.circle_filled(rect.center(), 3.5, color);
}

/// An uppercase group label.
pub fn section(ui: &mut egui::Ui, label: &str) {
    ui.label(RichText::new(label).color(TEXT3).size(10.5).family(bold()));
}
