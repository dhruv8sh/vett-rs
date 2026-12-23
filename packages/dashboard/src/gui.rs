//! What the dashboard draws itself on the desktop.

use vett_sdk::egui::{Align2, FontId, Frame, Margin, RichText, Sense, Stroke, Ui, pos2, vec2};
use vett_sdk::gui::style::{self, DARK, tone};

use crate::view::{Card, Day};

/// The points the cards need.
pub(crate) const CARDS: u16 = 112;
pub(crate) const COST: u16 = 150;

const GAP: f32 = 10.0;
/// The points a date under a bar takes, with some air.
const DATE: f32 = 38.0;

pub(crate) fn cards(ui: &mut Ui, cards: &[Card]) {
    ui.spacing_mut().item_spacing.x = GAP;
    ui.columns(cards.len().max(1), |columns| {
        for (ui, card) in columns.iter_mut().zip(cards) {
            Frame::new()
                .fill(DARK.bg2)
                .stroke(Stroke::new(1.0, DARK.line))
                .corner_radius(style::R_CARD)
                .inner_margin(Margin::same(14))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let small = |t: &str| RichText::new(t).size(10.5).color(DARK.text3);
                    ui.label(small(card.title).extra_letter_spacing(0.6));
                    let value = RichText::new(&card.value)
                        .font(FontId::new(26.0, style::bold()))
                        .color(tone(card.tone.unwrap_or_default()));
                    ui.label(value);
                    let about = RichText::new(&card.subtitle).size(12.0);
                    // A narrow card cuts it; the whole of it is a hover away.
                    ui.add(vett_sdk::egui::Label::new(about.color(DARK.text2)).truncate());
                });
        }
    });
}

/// A bar for each day, its amount above the one under the pointer and the highest.
pub(crate) fn cost(ui: &mut Ui, days: &[Day]) {
    let (area, _) = ui.allocate_exact_size(ui.available_size(), Sense::hover());
    let (label, small) = (18.0, style::ui_font(11.0));
    let top = days.iter().map(|d| d.cost).fold(0.0, f64::max);
    #[allow(clippy::cast_precision_loss, reason = "a few days")]
    let each = area.width() / days.len().max(1) as f32;
    // Dates that would run into each other are left out, the last day's never.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a few days"
    )]
    let every = (DATE / each.max(1.0)).ceil().max(1.0) as usize;
    let floor = area.max.y - label;
    let room = (area.height() - 2.0 * label).max(1.0);
    let mut left = area.min.x;
    for (i, day) in days.iter().enumerate() {
        let column =
            vett_sdk::egui::Rect::from_min_size(pos2(left, area.min.y), vec2(each, area.height()));
        left += each;
        let hovered = ui
            .interact(column, ui.scope_id().with(i), Sense::hover())
            .hovered();
        #[allow(clippy::cast_possible_truncation, reason = "0 to 1")]
        let share = if top > 0.0 {
            (day.cost / top) as f32
        } else {
            0.0
        };
        let (width, high) = ((each * 0.6).min(36.0), (room * share).max(2.0));
        let x = column.center().x;
        let bar = vett_sdk::egui::Rect::from_min_max(
            pos2(x - width / 2.0, floor - high),
            pos2(x + width / 2.0, floor),
        );
        let painter = ui.painter();
        painter.rect_filled(bar, 4.0, if hovered { DARK.accent } else { DARK.green });
        if (days.len() - 1 - i).is_multiple_of(every) {
            painter.text(
                pos2(x, area.max.y),
                Align2::CENTER_BOTTOM,
                &day.date,
                small.clone(),
                DARK.text3,
            );
        }
        if hovered || (top > 0.0 && day.cost >= top) {
            let at = pos2(x, bar.min.y - 3.0);
            painter.text(
                at,
                Align2::CENTER_BOTTOM,
                &day.amount,
                small.clone(),
                DARK.text,
            );
        }
    }
}
