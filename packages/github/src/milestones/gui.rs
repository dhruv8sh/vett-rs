//! How far the highlighted milestone is, on the desktop.

use vett_sdk::egui::{FontId, Frame, Margin, ProgressBar, RichText, Stroke, Ui};
use vett_sdk::gui::style::{self, DARK, tone};

use super::view::Progress;

/// The points it needs.
pub(super) const HEIGHT: u16 = 116;

pub(super) fn draw(ui: &mut Ui, p: &Progress) {
    ui.spacing_mut().item_spacing.x = 10.0;
    ui.columns(p.numbers.len() + 1, |columns| {
        let tile = |ui: &mut Ui, title: &str, value: &str, color, more: &mut dyn FnMut(&mut Ui)| {
            Frame::new()
                .fill(DARK.bg2)
                .stroke(Stroke::new(1.0, DARK.line))
                .corner_radius(style::R_CARD)
                .inner_margin(Margin::same(12))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(RichText::new(title).size(10.5).color(DARK.text3));
                    let big = FontId::new(24.0, style::bold());
                    ui.label(RichText::new(value).font(big).color(color));
                    more(ui);
                });
        };
        for (ui, n) in columns.iter_mut().zip(&p.numbers) {
            let color = tone(n.tone.unwrap_or_default());
            tile(ui, n.title, &n.value, color, &mut |ui| {
                if !n.about.is_empty() {
                    let about = RichText::new(&n.about).size(12.0).color(DARK.text2);
                    ui.add(vett_sdk::egui::Label::new(about).truncate());
                }
            });
        }
        if let Some(ui) = columns.last_mut() {
            tile(ui, "progress", &p.percent(), DARK.text, &mut |ui| {
                #[allow(clippy::cast_possible_truncation, reason = "0 to 1")]
                let bar = ProgressBar::new(p.done as f32);
                ui.add(bar.desired_height(6.0).fill(DARK.accent));
            });
        }
    });
}
