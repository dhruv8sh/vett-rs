//! Colours, spacing and type for the phone, shared in look with the desktop
//! client (vett-gui): a soft dark theme with a near-white accent.

use eframe::egui::{self, Color32, CornerRadius, Margin, Stroke};
use vett_mobile::badges::Tone;

// The desktop client's palette (crates/vett-gui/src/theme.rs), so both
// clients look like one product: soft dark greys, a near-white accent.
pub const BG: Color32 = Color32::from_rgb(0x16, 0x16, 0x18);
pub const SURFACE: Color32 = Color32::from_rgb(0x1e, 0x1e, 0x21);
pub const SURFACE_HI: Color32 = Color32::from_rgb(0x26, 0x27, 0x2a);
pub const RAISED: Color32 = Color32::from_rgb(0x32, 0x33, 0x36);
pub const STROKE: Color32 = Color32::from_rgb(0x2f, 0x30, 0x34);
pub const STROKE_HI: Color32 = Color32::from_rgb(0x47, 0x49, 0x4e);
pub const TEXT: Color32 = Color32::from_rgb(0xec, 0xec, 0xee);
pub const TEXT2: Color32 = Color32::from_rgb(0xb4, 0xb5, 0xba);
pub const WEAK: Color32 = Color32::from_rgb(0x80, 0x82, 0x88);
pub const ACCENT: Color32 = Color32::from_rgb(0xe6, 0xe6, 0xe8);
/// Text on an [`ACCENT`] fill.
pub const ON_ACCENT: Color32 = Color32::from_rgb(0x1a, 0x1a, 0x1c);
pub const GOOD: Color32 = Color32::from_rgb(0x6c, 0xcf, 0x9b);
pub const BAD: Color32 = Color32::from_rgb(0xec, 0x7d, 0x7d);
pub const WAIT: Color32 = Color32::from_rgb(0xe9, 0xc0, 0x5e);
pub const BLUE: Color32 = Color32::from_rgb(0x7d, 0xaa, 0xea);
pub const VIOLET: Color32 = Color32::from_rgb(0xae, 0x96, 0xee);
pub const LINK: Color32 = Color32::from_rgb(0x8f, 0xc7, 0xda);
/// The bottom navigation bar, darker than the page like the desktop rail.
pub const RAIL: Color32 = Color32::from_rgb(0x0d, 0x0d, 0x0f);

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
    const PALETTE: [Color32; 5] = [BLUE, VIOLET, GOOD, WAIT, LINK];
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
        // Selectable labels take the touch: a tap on a card's or a row's text would
        // select it instead of opening the card.
        style.interaction.selectable_labels = false;
        let v = &mut style.visuals;
        *v = egui::Visuals::dark();
        v.panel_fill = BG;
        v.window_fill = SURFACE;
        v.extreme_bg_color = BG;
        v.faint_bg_color = SURFACE;
        v.override_text_color = Some(TEXT);
        v.hyperlink_color = LINK;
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
        // Idle controls keep a visible outline, as on the desktop.
        v.widgets.inactive.bg_stroke = Stroke::new(1.2, WEAK);
        v.widgets.hovered.weak_bg_fill = RAISED;
        v.widgets.active.weak_bg_fill = RAISED;
        v.window_shadow = egui::Shadow {
            offset: [0, 6],
            blur: 18,
            spread: 0,
            color: Color32::from_black_alpha(110),
        };
        v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, STROKE);

        // Rows stay compact; touch targets get their size explicitly (TOUCH).
        style.spacing.interact_size.y = 24.0;
        style.spacing.button_padding = egui::vec2(14.0, 10.0);
        style.spacing.item_spacing = egui::vec2(10.0, 8.0);
        style.spacing.scroll.bar_width = 4.0;
        for (text_style, size) in [
            (egui::TextStyle::Body, 16.0),
            (egui::TextStyle::Button, 16.0),
            (egui::TextStyle::Heading, 28.0),
            (egui::TextStyle::Small, 12.5),
            (egui::TextStyle::Monospace, 14.0),
        ] {
            if let Some(font) = style.text_styles.get_mut(&text_style) {
                font.size = size;
            }
        }
    });
}
