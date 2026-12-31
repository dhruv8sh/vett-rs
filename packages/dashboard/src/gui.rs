//! What the dashboard draws itself on the desktop.

use vett_sdk::egui::text::LayoutJob;
use vett_sdk::egui::{
    Align2, FontId, Frame, Margin, RichText, Sense, Stroke, StrokeKind, Ui, pos2, vec2,
};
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

const PHONE_GAP: f32 = 8.0;
const PHONE_CARD: f32 = 70.0;
/// The points three lines of [`phone_cards`] need.
pub(crate) const PHONE_CARDS: u16 = 226;

/// The cards on a phone: two on a line, the value beside the title and what is about it on up
/// to two lines, as nothing can be hovered to see the rest.
pub(crate) fn phone_cards(ui: &mut Ui, cards: &[Card]) {
    const PAD: f32 = 10.0;
    ui.spacing_mut().item_spacing = vec2(PHONE_GAP, PHONE_GAP);
    let size = vec2((ui.available_width() - PHONE_GAP) / 2.0, PHONE_CARD);
    for pair in cards.chunks(2) {
        ui.horizontal(|ui| {
            for card in pair {
                let (at, _) = ui.allocate_exact_size(size, Sense::hover());
                let painter = ui.painter();
                painter.rect(
                    at,
                    style::R_CARD,
                    DARK.bg2,
                    Stroke::new(1.0, DARK.line),
                    StrokeKind::Inside,
                );
                let inner = at.shrink2(vec2(PAD, 8.0));
                let middle = inner.min.y + 10.0;
                painter.text(
                    pos2(inner.min.x, middle),
                    Align2::LEFT_CENTER,
                    card.title,
                    style::ui_font(11.0),
                    DARK.text3,
                );
                painter.text(
                    pos2(inner.max.x, middle),
                    Align2::RIGHT_CENTER,
                    &card.value,
                    FontId::new(18.0, style::bold()),
                    tone(card.tone.unwrap_or_default()),
                );
                let mut about = LayoutJob::simple(
                    card.subtitle.clone(),
                    style::ui_font(11.5),
                    DARK.text2,
                    inner.width(),
                );
                about.wrap.max_rows = 2;
                let about = painter.layout_job(about);
                painter.galley(pos2(inner.min.x, inner.min.y + 24.0), about, DARK.text2);
            }
        });
    }
}

/// A bar for each day, its amount above the one under the pointer and the highest. On a
/// phone (`inside`) what is written at an edge moves in, not to be cut there.
pub(crate) fn cost(ui: &mut Ui, days: &[Day], inside: bool) {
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
    let write = |ui: &Ui, x: f32, y: f32, text: &str, color| {
        let painter = ui.painter();
        let mut x = x;
        if inside {
            let shape = painter.layout_no_wrap(text.to_owned(), small.clone(), color);
            let half = shape.size().x / 2.0;
            x = x.min(area.max.x - half).max(area.min.x + half);
        }
        painter.text(
            pos2(x, y),
            Align2::CENTER_BOTTOM,
            text,
            small.clone(),
            color,
        );
    };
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
        ui.painter()
            .rect_filled(bar, 4.0, if hovered { DARK.accent } else { DARK.green });
        if (days.len() - 1 - i).is_multiple_of(every) {
            write(ui, x, area.max.y, &day.date, DARK.text3);
        }
        if hovered || (top > 0.0 && day.cost >= top) {
            write(ui, x, bar.min.y - 3.0, &day.amount, DARK.text);
        }
    }
}

#[cfg(test)]
mod tests {
    use vett_sdk::egui::{self, Rect, Shape};

    use super::*;

    const ROOM: f32 = 328.0;

    /// Where each text lands when `draw` has a small phone's width.
    fn texts(height: f32, draw: impl Fn(&mut Ui)) -> Vec<(String, Rect)> {
        fn collect(shape: &Shape, out: &mut Vec<(String, Rect)>) {
            match shape {
                Shape::Text(t) => out.push((t.galley.text().to_owned(), t.visual_bounding_rect())),
                Shape::Vec(all) => all.iter().for_each(|s| collect(s, out)),
                _ => {}
            }
        }
        let ctx = egui::Context::default();
        ctx.set_fonts(style::fonts());
        let size = vec2(ROOM, height);
        let input = || egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, size)),
            ..egui::RawInput::default()
        };
        // egui lays out by the frame before.
        ctx.run_ui(input(), |ui| draw(ui)).textures_delta.clear();
        let mut frame = ctx.run_ui(input(), |ui| draw(ui));
        frame.textures_delta.clear();
        let mut out = Vec::new();
        for clipped in &frame.shapes {
            collect(&clipped.shape, &mut out);
        }
        out
    }

    #[test]
    fn a_phone_cuts_no_number() {
        let card = |title, value: &str, subtitle: &str| Card {
            title,
            value: value.to_owned(),
            subtitle: subtitle.to_owned(),
            tone: None,
        };
        let all = [
            card("Tasks", "128", "12 doing · 14 review · 10 blocked"),
            card("Cost today", "$1234.56", "week $5432.10 · cap $2000.00"),
            card("GitHub", "4200", "of 5000 requests left"),
        ];
        let found = texts(f32::from(PHONE_CARDS), |ui| phone_cards(ui, &all));
        for (text, at) in &found {
            assert!(at.min.x >= 0.0 && at.max.x <= ROOM, "`{text}` at {at}");
            assert!(at.max.y <= f32::from(PHONE_CARDS), "`{text}` at {at}");
        }
        let value = found.iter().find(|t| t.0 == "$1234.56").unwrap().1;
        let title = found.iter().find(|t| t.0 == "Cost today").unwrap().1;
        assert!(title.max.x < value.min.x, "{title} {value}");
    }

    #[test]
    fn a_phones_chart_keeps_its_texts_inside() {
        // The highest day is the first, at the very edge.
        let days: Vec<Day> = (0..30)
            .map(|i| Day {
                date: format!("12-{i:02}"),
                cost: f64::from(30 - i),
                amount: format!("${}.00", 1000 - i),
            })
            .collect();
        let found = texts(f32::from(COST), |ui| cost(ui, &days, true));
        assert!(found.iter().any(|t| t.0 == "$1000.00"));
        assert!(found.iter().any(|t| t.0 == "12-29"));
        for (text, at) in found {
            assert!(at.min.x >= -0.5 && at.max.x <= ROOM + 0.5, "`{text}` {at}");
        }
    }
}
