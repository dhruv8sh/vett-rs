//! Colours, spacing and type for the phone: a dark theme with one accent.

use eframe::egui::{self, Color32, CornerRadius, Margin, Stroke};
use vett_mobile::badges::Tone;

pub const BG: Color32 = Color32::from_rgb(0x0d, 0x11, 0x17);
pub const SURFACE: Color32 = Color32::from_rgb(0x16, 0x1b, 0x22);
pub const SURFACE_HI: Color32 = Color32::from_rgb(0x1f, 0x26, 0x31);
pub const STROKE: Color32 = Color32::from_rgb(0x2a, 0x33, 0x41);
pub const TEXT: Color32 = Color32::from_rgb(0xe6, 0xed, 0xf3);
pub const WEAK: Color32 = Color32::from_rgb(0x8b, 0x97, 0xa6);
pub const ACCENT: Color32 = Color32::from_rgb(0x8b, 0x9c, 0xff);
pub const GOOD: Color32 = Color32::from_rgb(0x3f, 0xb9, 0x50);
pub const BAD: Color32 = Color32::from_rgb(0xf8, 0x51, 0x49);
pub const WAIT: Color32 = Color32::from_rgb(0xe3, 0xb3, 0x41);

/// Smallest touch target, in points (Material guidance is 48dp).
pub const TOUCH: f32 = 48.0;
pub const RADIUS: u8 = 14;
pub const GAP: f32 = 12.0;

pub fn tone(tone: Tone) -> Color32 {
    match tone {
        Tone::Good => GOOD,
        Tone::Bad => BAD,
        Tone::Waiting => WAIT,
        Tone::Quiet => WEAK,
    }
}

/// `color` at `alpha` (0-255) over the background, for tinted fills.
pub fn tint(color: Color32, alpha: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), alpha)
}

/// A stable colour per name, for project avatars.
pub fn avatar(name: &str) -> Color32 {
    const PALETTE: [Color32; 6] = [
        Color32::from_rgb(0x8b, 0x9c, 0xff),
        Color32::from_rgb(0x3f, 0xb9, 0x9f),
        Color32::from_rgb(0xe3, 0x8b, 0x41),
        Color32::from_rgb(0xd2, 0x6b, 0xd9),
        Color32::from_rgb(0x58, 0xa6, 0xff),
        Color32::from_rgb(0xe3, 0xb3, 0x41),
    ];
    let hash = name
        .bytes()
        .fold(0usize, |h, b| h.wrapping_mul(31).wrapping_add(b as usize));
    PALETTE[hash % PALETTE.len()]
}

pub fn card_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(SURFACE)
        .stroke(Stroke::new(1.0, STROKE))
        .corner_radius(CornerRadius::same(RADIUS))
        .inner_margin(Margin::same(14))
}

pub fn bar_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(BG)
        .inner_margin(Margin::symmetric(16, 10))
}

pub fn apply(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    crate::icons::install(&mut fonts);
    ctx.set_fonts(fonts);
    ctx.global_style_mut(|style| {
        let v = &mut style.visuals;
        *v = egui::Visuals::dark();
        v.panel_fill = BG;
        v.window_fill = SURFACE;
        v.extreme_bg_color = BG;
        v.faint_bg_color = SURFACE;
        v.override_text_color = Some(TEXT);
        v.hyperlink_color = ACCENT;
        v.selection.bg_fill = tint(ACCENT, 60);
        v.selection.stroke = Stroke::new(1.0, ACCENT);
        v.window_corner_radius = CornerRadius::same(RADIUS);
        for w in [
            &mut v.widgets.inactive,
            &mut v.widgets.hovered,
            &mut v.widgets.active,
            &mut v.widgets.open,
        ] {
            w.corner_radius = CornerRadius::same(10);
        }
        v.widgets.inactive.weak_bg_fill = SURFACE_HI;
        v.widgets.inactive.bg_fill = SURFACE_HI;
        v.widgets.hovered.weak_bg_fill = tint(ACCENT, 40);
        v.widgets.active.weak_bg_fill = tint(ACCENT, 70);
        v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, STROKE);

        // Rows stay compact; touch targets get their size explicitly (TOUCH).
        style.spacing.interact_size.y = 24.0;
        style.spacing.button_padding = egui::vec2(14.0, 10.0);
        style.spacing.item_spacing = egui::vec2(10.0, 8.0);
        style.spacing.scroll.bar_width = 4.0;
        for (text_style, size) in [
            (egui::TextStyle::Body, 16.0),
            (egui::TextStyle::Button, 16.0),
            (egui::TextStyle::Heading, 26.0),
            (egui::TextStyle::Small, 12.5),
            (egui::TextStyle::Monospace, 14.0),
        ] {
            if let Some(font) = style.text_styles.get_mut(&text_style) {
                font.size = size;
            }
        }
    });
}
