//! Small building blocks shared by the views.

use eframe::egui::{self, Align, Layout, Margin, RichText, Sense};
use vett_mobile::badges::{Badge, Tone};

use crate::{icons, theme};

/// A tappable card filling the width; true when tapped.
pub fn card(ui: &mut egui::Ui, body: impl FnOnce(&mut egui::Ui)) -> bool {
    status_card(ui, None, body)
}

/// A tappable card with a coloured stripe down its left edge for `tone`.
pub fn status_card(
    ui: &mut egui::Ui,
    tone: Option<Tone>,
    body: impl FnOnce(&mut egui::Ui),
) -> bool {
    let response = theme::card_frame()
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            body(ui);
        })
        .response
        .interact(Sense::click());
    if let Some(tone) = tone.filter(|t| *t != Tone::Quiet) {
        let r = response.rect;
        let stripe = egui::Rect::from_min_max(
            egui::pos2(r.left() + 1.0, r.top() + 16.0),
            egui::pos2(r.left() + 4.0, r.bottom() - 16.0),
        );
        ui.painter().rect_filled(stripe, 2.0, theme::tone(tone));
    }
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    ui.add_space(theme::GAP - ui.spacing().item_spacing.y);
    response.clicked()
}

/// A card that does nothing when tapped.
pub fn panel(ui: &mut egui::Ui, body: impl FnOnce(&mut egui::Ui)) {
    theme::card_frame().show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        body(ui);
    });
    ui.add_space(theme::GAP - ui.spacing().item_spacing.y);
}

/// In a wrapping row, starts a new row when a pill of `text` would not fit.
/// (A frame's size is known only after it is laid out, too late to wrap.)
fn wrap_for(ui: &mut egui::Ui, text: &str) {
    let font = egui::TextStyle::Small.resolve(ui.style());
    let width = ui
        .painter()
        .layout_no_wrap(text.to_string(), font, egui::Color32::WHITE)
        .size()
        .x
        + 18.0;
    let at_row_start = ui.cursor().min.x <= ui.max_rect().min.x + 0.5;
    // `available_width` is the whole row's here, not what is left of it.
    let left = ui.max_rect().right() - ui.cursor().min.x;
    if !at_row_start && width > left {
        ui.end_row();
    }
}

/// A rounded, tinted label.
pub fn pill(ui: &mut egui::Ui, badge: &Badge) {
    let color = theme::tone(badge.tone);
    let text = match badge.tone {
        Tone::Good => format!("{} {}", icons::OK, badge.text),
        Tone::Bad => format!("{} {}", icons::BAD, badge.text),
        Tone::Waiting => format!("{} {}", icons::WAIT, badge.text),
        Tone::Quiet => badge.text.clone(),
    };
    wrap_for(ui, &text);
    egui::Frame::new()
        .fill(theme::tint(color, 38))
        .corner_radius(egui::CornerRadius::same(255))
        .inner_margin(Margin::symmetric(9, 3))
        .show(ui, |ui| {
            ui.add(egui::Label::new(RichText::new(text).small().strong().color(color)).extend());
        });
}

/// A plain pill in the weak colour, for neutral facts (author, branch), with
/// an icon from [`icons`] (or `""`).
pub fn chip(ui: &mut egui::Ui, icon: &str, text: &str) {
    let text = if icon.is_empty() {
        text.to_string()
    } else {
        format!("{icon} {text}")
    };
    let text = text.as_str();
    wrap_for(ui, text);
    egui::Frame::new()
        .fill(theme::SURFACE_HI)
        .corner_radius(egui::CornerRadius::same(255))
        .inner_margin(Margin::symmetric(9, 3))
        .show(ui, |ui| {
            ui.add(egui::Label::new(RichText::new(text).small().color(theme::TEXT2)).extend());
        });
}

/// A wrapping row of pills and chips, tight vertically.
pub fn pills(ui: &mut egui::Ui, body: impl FnOnce(&mut egui::Ui)) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = egui::vec2(6.0, 6.0);
        ui.spacing_mut().interact_size.y = 0.0;
        body(ui);
    });
}

/// The title row of a card: strong text, wrapping.
pub fn title(ui: &mut egui::Ui, text: &str) {
    ui.add(egui::Label::new(RichText::new(text).size(17.0).strong()).wrap());
}

/// A section heading above a group of cards.
pub fn section(ui: &mut egui::Ui, text: &str) {
    ui.add_space(6.0);
    ui.label(
        RichText::new(text.to_uppercase())
            .small()
            .strong()
            .color(theme::WEAK),
    );
    ui.add_space(2.0);
}

/// `name    value` on one line, the value right-aligned.
pub fn field(ui: &mut egui::Ui, name: &str, value: &str) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(name).color(theme::WEAK));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.add(egui::Label::new(value).truncate());
        });
    });
}

/// An icon in a tinted circle.
pub fn icon_badge(ui: &mut egui::Ui, icon: &str, color: egui::Color32, size: f32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(size, size), Sense::hover());
    ui.painter()
        .circle_filled(rect.center(), size / 2.0, theme::tint(color, 40));
    ui.painter().text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        icon,
        egui::FontId::proportional(size * 0.52),
        color,
    );
}

/// Centered icon and text for an empty list.
pub fn empty(ui: &mut egui::Ui, glyph: &str, text: &str) {
    ui.add_space(70.0);
    ui.vertical_centered(|ui| {
        let (rect, _) = ui.allocate_exact_size(egui::vec2(88.0, 88.0), Sense::hover());
        ui.painter()
            .circle_filled(rect.center(), 44.0, theme::SURFACE);
        ui.painter().text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            glyph,
            egui::FontId::proportional(40.0),
            theme::WEAK,
        );
        ui.add_space(4.0);
        ui.label(RichText::new(text).color(theme::WEAK));
    });
}

/// A round avatar with the name's first letter.
pub fn avatar(ui: &mut egui::Ui, name: &str, size: f32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(size, size), Sense::hover());
    let color = theme::avatar(name);
    ui.painter()
        .circle_filled(rect.center(), size / 2.0, theme::tint(color, 60));
    let letter = name
        .chars()
        .next()
        .unwrap_or('?')
        .to_uppercase()
        .to_string();
    ui.painter().text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        letter,
        egui::FontId::proportional(size * 0.5),
        color,
    );
}

/// A small filled circle, e.g. the connection light.
pub fn dot(ui: &mut egui::Ui, color: egui::Color32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), Sense::hover());
    ui.painter().circle_filled(rect.center(), 4.5, color);
}

/// `text` rendered as markdown (headings, lists, code, links), like the
/// desktop client's `widgets::md`.
pub fn md(ui: &mut egui::Ui, text: &str) {
    type Cache = std::sync::Arc<std::sync::Mutex<egui_commonmark::CommonMarkCache>>;
    let id = egui::Id::unique("markdown-cache");
    let cache: Cache = ui.data_mut(|d| d.get_temp_mut_or_default::<Cache>(id).clone());
    if let Ok(mut c) = cache.lock() {
        ui.scope(|ui| {
            ui.style_mut()
                .text_styles
                .insert(egui::TextStyle::Heading, egui::FontId::proportional(22.0));
            egui_commonmark::CommonMarkViewer::new().show(ui, &mut c, text);
        });
    }
}

/// How a button looks.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// The main action: accent fill.
    Primary,
    /// A plain action.
    Plain,
    /// Cannot be undone: red.
    Danger,
}

/// A rounded button at least [`theme::TOUCH`] tall; true when tapped.
pub fn button(ui: &mut egui::Ui, icon: &str, label: &str, kind: Kind) -> bool {
    let (fill, text) = match kind {
        Kind::Primary => (theme::ACCENT, theme::ON_ACCENT),
        Kind::Plain => (theme::SURFACE_HI, theme::TEXT),
        Kind::Danger => (theme::tint(theme::BAD, 46), theme::BAD),
    };
    let label = RichText::new(format!("{icon}  {label}"))
        .size(16.0)
        .strong()
        .color(text);
    ui.add(
        egui::Button::new(label)
            .fill(fill)
            .stroke(egui::Stroke::NONE)
            .corner_radius(egui::CornerRadius::same(255))
            .min_size(egui::vec2(0.0, theme::TOUCH)),
    )
    .clicked()
}

/// A row of buttons sharing the width equally.
pub fn button_row(ui: &mut egui::Ui, buttons: &[(&str, &str, Kind)]) -> Option<usize> {
    let mut tapped = None;
    ui.columns(buttons.len().max(1), |cols| {
        for (i, (col, (icon, label, kind))) in cols.iter_mut().zip(buttons).enumerate() {
            col.vertical_centered_justified(|ui| {
                if button(ui, icon, label, *kind) {
                    tapped = Some(i);
                }
            });
        }
    });
    tapped
}

/// A rounded search field; returns the new text when it changed.
pub fn search(ui: &mut egui::Ui, current: &str) -> Option<String> {
    let mut text = current.to_string();
    let mut changed = false;
    egui::Frame::new()
        .fill(theme::SURFACE)
        .stroke(egui::Stroke::new(1.0, theme::STROKE_HI))
        .corner_radius(egui::CornerRadius::same(255))
        .inner_margin(Margin::symmetric(14, 8))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(icons::ph::MAGNIFYING_GLASS)
                        .size(18.0)
                        .color(theme::WEAK),
                );
                let clear_w = if text.is_empty() { 0.0 } else { 28.0 };
                changed |= ui
                    .add(
                        egui::TextEdit::singleline(&mut text)
                            .hint_text("Search")
                            .frame(egui::Frame::NONE)
                            .desired_width(ui.available_width() - clear_w),
                    )
                    .changed();
                if !text.is_empty()
                    && ui
                        .add(
                            egui::Button::new(
                                RichText::new(icons::ph::X_CIRCLE)
                                    .size(18.0)
                                    .color(theme::WEAK),
                            )
                            .frame(false),
                        )
                        .clicked()
                {
                    text.clear();
                    changed = true;
                }
            });
        });
    ui.add_space(theme::GAP);
    changed.then_some(text)
}

/// The last `n` path components, for long paths on narrow screens.
pub fn path_tail(path: &str, n: usize) -> String {
    let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    if parts.len() <= n {
        path.to_string()
    } else {
        format!("…/{}", parts[parts.len() - n..].join("/"))
    }
}

/// `2026-12-13T07:54:36Z` ➡ `Dec 13 07:54`; anything else unchanged.
pub fn when(ts: &str) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let month = ts.get(5..7).and_then(|m| m.parse::<usize>().ok());
    match (month, ts.get(8..10), ts.get(11..16)) {
        (Some(m @ 1..=12), Some(day), Some(time)) => {
            format!("{} {} {time}", MONTHS[m - 1], day.trim_start_matches('0'))
        }
        _ => ts.to_string(),
    }
}

/// `3725` seconds ➡ `1h 2m`.
pub fn duration(secs: u64) -> String {
    match secs {
        0..60 => format!("{secs}s"),
        60..3600 => format!("{}m", secs / 60),
        3600..86_400 => format!("{}h {}m", secs / 3600, secs % 3600 / 60),
        _ => format!("{}d {}h", secs / 86_400, secs % 86_400 / 3600),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats() {
        assert_eq!(path_tail("/a/b/c/d", 2), "…/c/d");
        assert_eq!(path_tail("/a", 2), "/a");
        assert_eq!(when("2026-12-03T07:54:36Z"), "Dec 3 07:54");
        assert_eq!(when("garbage"), "garbage");
        assert_eq!(duration(59), "59s");
        assert_eq!(duration(3725), "1h 2m");
        assert_eq!(duration(90_000), "1d 1h");
    }
}
