//! The devtools look: layered near-black surfaces, hairline borders, `JetBrains Mono` when it is
//! installed, and colour reserved for status.

use std::sync::Arc;

use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Margin, RichText,
    Sense, Stroke, TextStyle, Visuals,
};

pub const BG: Color32 = Color32::from_rgb(0x0b, 0x0e, 0x14);
pub const PANEL: Color32 = Color32::from_rgb(0x11, 0x15, 0x1c);
pub const RAISED: Color32 = Color32::from_rgb(0x19, 0x1f, 0x29);
pub const HOVER: Color32 = Color32::from_rgb(0x15, 0x1a, 0x23);
pub const BORDER: Color32 = Color32::from_rgb(0x23, 0x2a, 0x35);
pub const TEXT: Color32 = Color32::from_rgb(0xd4, 0xdb, 0xe4);
pub const DIM: Color32 = Color32::from_rgb(0x6b, 0x75, 0x84);
pub const FAINT: Color32 = Color32::from_rgb(0x46, 0x4e, 0x5b);
pub const ACCENT: Color32 = Color32::from_rgb(0x6c, 0xb6, 0xff);
pub const GREEN: Color32 = Color32::from_rgb(0x4a, 0xd6, 0x8a);
pub const YELLOW: Color32 = Color32::from_rgb(0xf0, 0xb4, 0x4c);
pub const RED: Color32 = Color32::from_rgb(0xff, 0x6b, 0x6b);
pub const PURPLE: Color32 = Color32::from_rgb(0xc3, 0x9b, 0xff);
pub const CYAN: Color32 = Color32::from_rgb(0x5f, 0xd7, 0xd7);

/// The family for bold text; falls back to the regular face when no bold one is found.
pub fn bold() -> FontFamily {
    FontFamily::Name("bold".into())
}

pub fn apply(ctx: &egui::Context) {
    fonts(ctx);
    let mut v = Visuals::dark();
    v.panel_fill = PANEL;
    v.window_fill = PANEL;
    v.window_stroke = Stroke::new(1.0, BORDER);
    v.window_corner_radius = CornerRadius::same(8);
    v.extreme_bg_color = BG;
    v.faint_bg_color = HOVER;
    v.override_text_color = Some(TEXT);
    v.selection.bg_fill = ACCENT.gamma_multiply(0.25);
    v.selection.stroke = Stroke::new(1.0, ACCENT);
    v.hyperlink_color = ACCENT;
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, BORDER);
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, TEXT);
    v.widgets.inactive.weak_bg_fill = RAISED;
    v.widgets.inactive.bg_fill = RAISED;
    v.widgets.inactive.bg_stroke = Stroke::new(1.0, BORDER);
    v.widgets.hovered.weak_bg_fill = BORDER;
    v.widgets.hovered.bg_stroke = Stroke::new(1.0, FAINT);
    v.widgets.active.weak_bg_fill = BORDER;
    for w in [
        &mut v.widgets.noninteractive,
        &mut v.widgets.inactive,
        &mut v.widgets.hovered,
        &mut v.widgets.active,
        &mut v.widgets.open,
    ] {
        w.corner_radius = CornerRadius::same(4);
    }
    ctx.set_visuals_of(egui::Theme::Dark, v);
    ctx.set_theme(egui::Theme::Dark);
    ctx.all_styles_mut(|s| {
        let mono = |size| FontId::new(size, FontFamily::Monospace);
        s.text_styles = [
            (TextStyle::Small, mono(10.5)),
            (TextStyle::Body, mono(12.5)),
            (TextStyle::Monospace, mono(12.5)),
            (TextStyle::Button, mono(12.0)),
            (TextStyle::Heading, FontId::new(15.0, bold())),
        ]
        .into();
        s.spacing.item_spacing = egui::vec2(8.0, 4.0);
        s.spacing.button_padding = egui::vec2(8.0, 3.0);
        s.spacing.interact_size.y = 22.0;
    });
}

/// `JetBrains Mono` from the usual font folders, if it is there.
fn fonts(ctx: &egui::Context) {
    let mut defs = FontDefinitions::default();
    let home = std::env::var("HOME").unwrap_or_default();
    let dirs = [
        "/usr/share/fonts/TTF".to_string(),
        "/usr/share/fonts/truetype/jetbrains-mono".to_string(),
        "/usr/share/fonts/jetbrains-mono".to_string(),
        format!("{home}/.local/share/fonts"),
        format!("{home}/Library/Fonts"),
        "/Library/Fonts".to_string(),
    ];
    let find = |file: &str| {
        dirs.iter()
            .find_map(|d| std::fs::read(format!("{d}/{file}")).ok())
    };
    let regular = find("JetBrainsMono-Regular.ttf");
    let bold_face = find("JetBrainsMono-Bold.ttf");
    let mut bold_family = defs.families[&FontFamily::Monospace].clone();
    if let Some(bytes) = regular {
        defs.font_data
            .insert("jbm".into(), Arc::new(FontData::from_owned(bytes)));
        for fam in [FontFamily::Monospace, FontFamily::Proportional] {
            defs.families
                .entry(fam)
                .or_default()
                .insert(0, "jbm".into());
        }
        bold_family.insert(0, "jbm".into());
    }
    if let Some(bytes) = bold_face {
        defs.font_data
            .insert("jbm-bold".into(), Arc::new(FontData::from_owned(bytes)));
        bold_family.insert(0, "jbm-bold".into());
    }
    defs.families.insert(bold(), bold_family);
    ctx.set_fonts(defs);
}

pub fn strong(text: impl Into<String>) -> RichText {
    RichText::new(text).family(bold())
}

/// A small rounded tag: tinted fill, coloured text.
pub fn pill(ui: &mut egui::Ui, text: &str, color: Color32) -> egui::Response {
    egui::Frame::new()
        .fill(color.gamma_multiply(0.14))
        .stroke(Stroke::new(1.0, color.gamma_multiply(0.35)))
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

/// An uppercase section label.
pub fn section(ui: &mut egui::Ui, label: &str) {
    ui.label(RichText::new(label).color(FAINT).small().family(bold()));
}
