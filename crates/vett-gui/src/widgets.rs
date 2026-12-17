//! The component set the views are built from: page headers, toolbars, tables, cards, stat
//! tiles, buttons, pills, key/value rows, empty states, progress bars.

use eframe::egui::{
    self, Align, Color32, CornerRadius, Layout, Margin, Response, RichText, Sense, Stroke, Ui, vec2,
};
use egui_extras::{Column, TableBuilder};

use crate::theme;

/// The colour of a status word (task, review, build, PR, CI).
pub fn status_color(s: &str) -> Color32 {
    let s = s.to_ascii_lowercase();
    let has = |w: &[&str]| w.iter().any(|x| s.contains(x));
    if has(&["fail", "error", "abandon", "conflict", "changes", "red"]) {
        theme::RED
    } else if has(&["cancel", "discard", "closed", "skip", "missing"]) {
        theme::TEXT3
    } else if has(&[
        "done", "merged", "posted", "success", "approved", "pass", "clean", "ok",
    ]) {
        theme::GREEN
    } else if has(&[
        "running", "progress", "pending", "started", "waiting", "dirty",
    ]) {
        theme::YELLOW
    } else if has(&["drafted", "draft"]) {
        theme::ACCENT
    } else if has(&["review"]) {
        theme::VIOLET
    } else if has(&["planned", "queued", "open", "created", "new"]) {
        theme::BLUE
    } else {
        theme::TEXT2
    }
}

pub fn priority_color(p: &str) -> Color32 {
    match p {
        "urgent" => theme::RED,
        "high" => theme::YELLOW,
        "low" => theme::TEXT3,
        _ => theme::TEXT2,
    }
}

/// A status as a pill coloured by its meaning.
pub fn status(ui: &mut Ui, s: &str) -> Response {
    theme::pill(ui, s, status_color(s))
}

/// Title, subtitle and right-aligned actions at the top of a view.
pub fn page_header(ui: &mut Ui, title: &str, subtitle: &str, actions: impl FnOnce(&mut Ui)) {
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(title).size(28.0).color(theme::TEXT));
        if !subtitle.is_empty() {
            ui.add_space(6.0);
            ui.label(RichText::new(subtitle).color(theme::TEXT3));
        }
    });
    ui.add_space(4.0);
    ui.horizontal_wrapped(actions);
    ui.add_space(6.0);
}

/// Button kinds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Primary,
    Normal,
    Danger,
    Ghost,
}

pub fn button(ui: &mut Ui, kind: Kind, label: &str) -> Response {
    let (fill, fg, stroke) = match kind {
        Kind::Primary => (theme::ACCENT, theme::ON_ACCENT, Color32::TRANSPARENT),
        Kind::Normal => (theme::BG3, theme::TEXT, theme::LINE),
        Kind::Danger => (
            theme::RED.gamma_multiply(0.12),
            theme::RED,
            theme::RED.gamma_multiply(0.4),
        ),
        Kind::Ghost => (Color32::TRANSPARENT, theme::TEXT2, Color32::TRANSPARENT),
    };
    let text = if kind == Kind::Primary {
        theme::strong(label).color(fg)
    } else {
        RichText::new(label).color(fg)
    };
    ui.add(
        egui::Button::new(text)
            .fill(fill)
            .stroke(Stroke::new(1.0, stroke))
            .corner_radius(CornerRadius::same(theme::R_WIDGET))
            .min_size(vec2(0.0, 28.0)),
    )
}

/// A button with its keyboard key shown as a hint.
pub fn action(ui: &mut Ui, kind: Kind, label: &str, key: &str) -> bool {
    button(ui, kind, label)
        .on_hover_text(format!("key: {key}"))
        .clicked()
}

/// A bordered surface.
pub fn card<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    egui::Frame::new()
        .fill(theme::BG2)
        .stroke(Stroke::new(1.0, theme::LINE))
        .corner_radius(CornerRadius::same(theme::R_CARD))
        .inner_margin(Margin::same(16))
        .shadow(egui::Shadow {
            offset: [0, 4],
            blur: 16,
            spread: 0,
            color: Color32::from_black_alpha(70),
        })
        .show(ui, |ui| add(ui))
        .inner
}

/// A card with a title row (and optional right-side content).
pub fn titled_card<R>(
    ui: &mut Ui,
    title: &str,
    right: impl FnOnce(&mut Ui),
    add: impl FnOnce(&mut Ui) -> R,
) -> R {
    card(ui, |ui| {
        ui.horizontal(|ui| {
            ui.label(theme::strong(title).size(13.5));
            ui.with_layout(Layout::right_to_left(Align::Center), right);
        });
        ui.add_space(6.0);
        add(ui)
    })
}

/// A big number with a label and an optional coloured accent.
pub fn stat(ui: &mut Ui, label: &str, value: &str, note: &str, color: Color32) {
    card(ui, |ui| {
        ui.set_min_width(150.0);
        ui.label(RichText::new(label).color(theme::TEXT3).small());
        ui.label(RichText::new(value).size(40.0).color(color));
        if !note.is_empty() {
            ui.label(RichText::new(note).color(theme::TEXT3).small());
        }
    });
}

/// A thin progress bar, `frac` in 0..=1.
pub fn progress(ui: &mut Ui, frac: f32, color: Color32) {
    let w = ui.available_width().max(40.0);
    let (r, _) = ui.allocate_exact_size(vec2(w, 6.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(r, CornerRadius::same(3), theme::BG3);
    let mut done = r;
    done.set_width(r.width() * frac.clamp(0.0, 1.0));
    p.rect_filled(done, CornerRadius::same(3), color);
}

/// Bars for a small series (costs per day), highest = full height.
#[allow(clippy::many_single_char_names)] // geometry
pub fn bars(ui: &mut Ui, values: &[f64], height: f32, color: Color32) {
    let max = values.iter().copied().fold(0.0_f64, f64::max).max(1e-9);
    let w = ui.available_width();
    let (r, _) = ui.allocate_exact_size(vec2(w, height), Sense::hover());
    #[allow(clippy::cast_precision_loss)]
    let n = values.len().max(1) as f32;
    let bw = (r.width() / n).min(28.0);
    for (i, v) in values.iter().enumerate() {
        #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
        let h = ((v / max) as f32 * (height - 2.0)).max(2.0);
        #[allow(clippy::cast_precision_loss)]
        let x = r.left() + i as f32 * bw;
        let bar = egui::Rect::from_min_max(
            egui::pos2(x + 2.0, r.bottom() - h),
            egui::pos2(x + bw - 2.0, r.bottom()),
        );
        ui.painter()
            .rect_filled(bar, CornerRadius::same(2), color.gamma_multiply(0.85));
    }
}

/// A label/value row (inspectors).
pub fn kv(ui: &mut Ui, key: &str, value: impl FnOnce(&mut Ui)) {
    ui.horizontal(|ui| {
        ui.add_sized(
            [92.0, 18.0],
            egui::Label::new(RichText::new(key).color(theme::TEXT3)),
        );
        value(ui);
    });
}

pub fn kv_text(ui: &mut Ui, key: &str, value: &str) {
    kv(ui, key, |ui| {
        ui.add(egui::Label::new(RichText::new(value).color(theme::TEXT)).wrap());
    });
}

pub fn kv_mono(ui: &mut Ui, key: &str, value: &str) {
    kv(ui, key, |ui| {
        ui.add(egui::Label::new(RichText::new(value).monospace().color(theme::TEXT2)).wrap());
    });
}

/// Centred icon, title and hint for an empty list.
pub fn empty(ui: &mut Ui, icon: &str, title: &str, hint: &str) {
    ui.add_space(40.0);
    ui.vertical_centered(|ui| {
        ui.label(RichText::new(icon).size(30.0).color(theme::TEXT3));
        ui.add_space(6.0);
        ui.label(theme::strong(title).color(theme::TEXT2));
        ui.label(RichText::new(hint).color(theme::TEXT3));
    });
}

pub fn loading(ui: &mut Ui, what: &str) {
    ui.add_space(40.0);
    ui.vertical_centered(|ui| {
        ui.spinner();
        ui.label(RichText::new(format!("Loading {what}…")).color(theme::TEXT3));
    });
}

/// A column of a [`table`].
pub struct Col {
    pub title: &'static str,
    pub width: Width,
}

pub enum Width {
    Fixed(f32),
    Fill,
}

pub const fn col(title: &'static str, width: Width) -> Col {
    Col { title, width }
}

/// A striped table of `rows` rows with a selected one; `cell(ui, row, col)` fills each cell.
/// Returns the row clicked (and whether it was a double click).
pub fn table(
    ui: &mut Ui,
    id: &str,
    cols: &[Col],
    rows: usize,
    selected: Option<usize>,
    mut cell: impl FnMut(&mut Ui, usize, usize),
) -> Option<(usize, bool)> {
    let mut clicked = None;
    // Scroll to the selection only when it moved (keys, a click elsewhere): scrolling
    // the list by hand must not be pulled back to it.
    let last_id = egui::Id::unique(("table-selected", id, ui.scope_id()));
    let last: Option<Option<usize>> = ui.data(|d| d.get_temp(last_id));
    let follow = last.is_some_and(|l| l != selected);
    ui.data_mut(|d| d.insert_temp(last_id, selected));
    let min_width: f32 = cols
        .iter()
        .map(|c| match c.width {
            Width::Fixed(w) => w + 12.0,
            Width::Fill => 260.0,
        })
        .sum();
    egui::ScrollArea::horizontal()
        .id_salt(("table-h", id))
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.set_min_width(min_width.max(ui.available_width()));
            ui.push_id(id, |ui| {
                let mut t = TableBuilder::new(ui)
                    .striped(true)
                    .resizable(true)
                    .sense(Sense::click())
                    .cell_layout(Layout::left_to_right(Align::Center))
                    .auto_shrink([false, false]);
                for c in cols {
                    t = t.column(match c.width {
                        Width::Fixed(w) => Column::exact(w),
                        Width::Fill => Column::remainder().at_least(260.0).clip(true),
                    });
                }
                if let (true, Some(s)) = (follow, selected) {
                    t = t.scroll_to_row(s, None);
                }
                t.header(26.0, |mut h| {
                    for c in cols {
                        h.col(|ui| {
                            ui.label(
                                RichText::new(c.title)
                                    .color(theme::TEXT3)
                                    .small()
                                    .family(theme::bold()),
                            );
                        });
                    }
                })
                .body(|body| {
                    body.rows(30.0, rows, |mut row| {
                        let i = row.index();
                        row.set_selected(selected == Some(i));
                        for c in 0..cols.len() {
                            row.col(|ui| cell(ui, i, c));
                        }
                        let r = row.response();
                        if r.double_clicked() {
                            clicked = Some((i, true));
                        } else if r.clicked() {
                            clicked = Some((i, false));
                        }
                    });
                });
            });
        });
    clicked
}

/// Monospace, dimmed text (ids, hashes, branches).
pub fn mono(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).monospace().color(theme::TEXT2));
}

pub fn dim(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).color(theme::TEXT3));
}

/// Text that is clipped with an ellipsis to the cell.
pub fn clipped(ui: &mut Ui, text: &str) {
    ui.add(egui::Label::new(RichText::new(text).color(theme::TEXT)).truncate());
}

/// `2026-12-13T07:47:36Z` → `Dec 13 07:47` style: date and minute, or the text as it is.
pub fn when(at: &str) -> String {
    match at.split_once('T') {
        Some((d, t)) => format!("{} {}", d.get(5..).unwrap_or(d), t.get(..5).unwrap_or(t)),
        None => at.to_string(),
    }
}

/// `text` rendered as markdown (headings, lists, code, links, tables).
pub fn md(ui: &mut Ui, text: &str) {
    type Cache = std::sync::Arc<std::sync::Mutex<egui_commonmark::CommonMarkCache>>;
    let id = egui::Id::unique("markdown-cache");
    let cache: Cache = ui.data_mut(|d| d.get_temp_mut_or_default::<Cache>(id).clone());
    if let Ok(mut c) = cache.lock() {
        ui.scope(|ui| {
            // Heading levels scale from the body size up to this one (h1 ≈ 22, h3 ≈ 17).
            ui.style_mut().text_styles.insert(
                egui::TextStyle::Heading,
                egui::FontId::new(24.0, theme::bold()),
            );
            egui_commonmark::CommonMarkViewer::new().show(ui, &mut c, text);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn statuses_get_meaningful_colours() {
        assert_eq!(status_color("failed"), theme::RED);
        assert_eq!(status_color("posted"), theme::GREEN);
        assert_eq!(status_color("running"), theme::YELLOW);
        assert_eq!(status_color("drafted"), theme::ACCENT);
        assert_eq!(status_color("planned"), theme::BLUE);
    }

    #[test]
    fn when_shortens_timestamps() {
        assert_eq!(when("2026-12-13T07:47:36Z"), "12-13 07:47");
        assert_eq!(when("-"), "-");
    }
}
