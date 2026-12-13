//! A devtools palette: near-black panels, hairline borders, monospace everywhere, status in
//! colour.

use eframe::egui::{self, Color32, FontFamily, FontId, Stroke, TextStyle, Visuals};

pub const BG: Color32 = Color32::from_rgb(0x0d, 0x11, 0x17);
pub const PANEL: Color32 = Color32::from_rgb(0x16, 0x1b, 0x22);
pub const RAISED: Color32 = Color32::from_rgb(0x1f, 0x26, 0x30);
pub const BORDER: Color32 = Color32::from_rgb(0x30, 0x36, 0x3d);
pub const TEXT: Color32 = Color32::from_rgb(0xc9, 0xd1, 0xd9);
pub const DIM: Color32 = Color32::from_rgb(0x6e, 0x76, 0x81);
pub const ACCENT: Color32 = Color32::from_rgb(0x58, 0xa6, 0xff);
pub const GREEN: Color32 = Color32::from_rgb(0x3f, 0xb9, 0x50);
pub const YELLOW: Color32 = Color32::from_rgb(0xd2, 0x99, 0x22);
pub const RED: Color32 = Color32::from_rgb(0xf8, 0x51, 0x49);
pub const PURPLE: Color32 = Color32::from_rgb(0xbc, 0x8c, 0xff);

pub fn apply(ctx: &egui::Context) {
    let mut v = Visuals::dark();
    v.panel_fill = PANEL;
    v.window_fill = PANEL;
    v.extreme_bg_color = BG;
    v.faint_bg_color = RAISED;
    v.override_text_color = Some(TEXT);
    v.selection.bg_fill = RAISED;
    v.selection.stroke = Stroke::new(1.0, ACCENT);
    v.hyperlink_color = ACCENT;
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, BORDER);
    v.widgets.inactive.weak_bg_fill = PANEL;
    v.widgets.hovered.weak_bg_fill = RAISED;
    v.widgets.active.weak_bg_fill = RAISED;
    for w in [
        &mut v.widgets.inactive,
        &mut v.widgets.hovered,
        &mut v.widgets.active,
    ] {
        w.corner_radius = 2.into();
    }
    ctx.set_visuals_of(egui::Theme::Dark, v);
    ctx.set_theme(egui::Theme::Dark);
    ctx.all_styles_mut(|s| {
        let mono = |size| FontId::new(size, FontFamily::Monospace);
        s.text_styles = [
            (TextStyle::Small, mono(10.5)),
            (TextStyle::Body, mono(12.5)),
            (TextStyle::Monospace, mono(12.5)),
            (TextStyle::Button, mono(12.5)),
            (TextStyle::Heading, mono(13.5)),
        ]
        .into();
        s.spacing.item_spacing = egui::vec2(8.0, 3.0);
        s.spacing.button_padding = egui::vec2(6.0, 2.0);
    });
}

/// The colour of a task status or event kind.
pub fn status(s: &str) -> Color32 {
    match s {
        x if x.contains("fail") || x.contains("error") || x.contains("abandon") => RED,
        x if x.contains("done") || x.contains("merged") || x.contains("posted") => GREEN,
        x if x.contains("running") || x.contains("active") || x.contains("progress") => YELLOW,
        x if x.contains("review") || x.contains("pr") => PURPLE,
        x if x.contains("planned") || x.contains("created") => ACCENT,
        _ => DIM,
    }
}
