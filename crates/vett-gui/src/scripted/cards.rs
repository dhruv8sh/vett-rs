//! The model's rows as cards, for a narrow screen that is touched: a title over lines of the
//! other cells. A tap is a click on the row, a long press selects it. While
//! some are selected each card has a check box, and a tap selects or deselects too.

use std::collections::HashSet;

use eframe::egui::{self, Align, Layout, RichText, Sense, Ui, Vec2};

use super::render::{Cx, badge, group_heading, note_pulled, nothing_yet, tags, wire_color};
use super::shell::Command;
use super::widget::Tone;
use super::{format, widget};
use crate::components as c;
use crate::theme;
use vett_view::GroupLine;

const PAD: f32 = 12.0;
/// The margin of a phone's page: the rows go over it to the edges of the screen, their texts
/// begin where everything else does.
pub const MARGIN: f32 = 16.0;
const TITLE: f32 = 22.0;
const LINE: f32 = 20.0;
/// The least height a finger hits.
const TOUCH: f32 = 48.0;

/// What a `cards` widget shows of each row, as column keys.
pub(super) struct Look<'a> {
    pub title: &'a str,
    pub lines: &'a [Vec<String>],
    pub tags: bool,
    pub empty: Option<&'a str>,
    pub only: Option<&'a [String]>,
}

pub(super) fn cards(ui: &mut Ui, look: &Look<'_>, cx: &mut Cx<'_>) {
    if nothing_yet(ui, look.empty, cx) {
        return;
    }
    let data = &cx.frame.table;
    let only: Option<HashSet<&str>> = look.only.map(|l| l.iter().map(String::as_str).collect());
    if let Some(only) = &only
        && !data.rows.iter().any(|r| only.contains(r.id.0.as_str()))
    {
        ui.label(RichText::new(look.empty.unwrap_or_default()).color(theme::text2()));
        return;
    }
    let rows: Vec<GroupLine> = match &data.groups {
        // A heading would count the rows that are not here too.
        _ if only.is_some() => (0..data.rows.len())
            .filter(|i| {
                only.as_ref()
                    .is_some_and(|o| o.contains(data.rows[*i].id.0.as_str()))
            })
            .map(GroupLine::Row)
            .collect(),
        Some(g) => g.lines(data.rows.len()),
        None => (0..data.rows.len()).map(GroupLine::Row).collect(),
    };
    // A line that no row here has anything on would only be a gap in each.
    let there = |key: &String| {
        rows.iter().any(|line| match line {
            GroupLine::Row(i) => {
                let cell = data.rows[*i]
                    .cells
                    .get(key)
                    .map(|v| format::cell(v, cx.now));
                cell.is_some_and(|c| !c.text.is_empty() || !c.tags.is_empty())
            }
            GroupLine::Heading(_) => false,
        })
    };
    let lines: Vec<&[String]> = look.lines.iter().map(Vec::as_slice).collect();
    let lines: Vec<&[String]> = lines.into_iter().filter(|l| l.iter().any(there)).collect();
    #[allow(clippy::cast_precision_loss, reason = "a few lines")]
    let height = (2.0 * PAD + TITLE + LINE * lines.len() as f32).max(TOUCH);
    let selecting = !data.selected.is_empty();
    let mut clicked = None;
    ui.spacing_mut().item_spacing = Vec2::ZERO;
    let wide = ui
        .available_rect_before_wrap()
        .expand2(Vec2::new(MARGIN, 0.0));
    let ui = &mut ui.new_child(egui::UiBuilder::new().max_rect(wide));
    let shown = egui::ScrollArea::vertical()
        .id_salt(("cards", &cx.frame.active))
        .auto_shrink([false, false])
        .show_rows(ui, height, rows.len(), |ui, range| {
            for line in &rows[range] {
                let size = Vec2::new(ui.available_width(), height);
                let (at, resp) = ui.allocate_exact_size(size, Sense::click());
                let i = match *line {
                    GroupLine::Row(i) => i,
                    GroupLine::Heading(g) => {
                        if let Some(g) = data.groups.as_ref().and_then(|a| a.list.get(g)) {
                            let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(at));
                            group_heading(&ui, g, at.x_range());
                            ui.expand_to_include_rect(at);
                        }
                        continue;
                    }
                };
                let row = &data.rows[i];
                let selected = data.selected.contains(&row.id);
                if selected || resp.is_pointer_button_down_on() {
                    ui.painter().rect_filled(at, 0.0, theme::bg3());
                }
                let rule = egui::Stroke::new(1.0, theme::bg3());
                let mut inner = at.shrink2(Vec2::new(MARGIN, PAD));
                ui.painter().hline(inner.x_range(), at.bottom(), rule);
                if selecting {
                    let center = egui::pos2(inner.left() + c::CHECK_SIDE / 2.0, at.center().y);
                    let id = egui::Id::unique(("check-card", &cx.frame.active, &row.id));
                    c::check_box(ui, id, center, selected.into(), 0.0);
                    inner.min.x += c::CHECK_SIDE + PAD;
                }
                card(ui, inner, row, look, &lines, cx.now);
                if resp.secondary_clicked() {
                    clicked = Some((i, true));
                } else if resp.clicked() && !resp.double_clicked() && !resp.triple_clicked() {
                    clicked = Some((i, selecting));
                }
            }
        });
    note_pulled(ui, &shown);
    if let Some((row, ctrl)) = clicked {
        cx.out.push(Command::Click {
            row,
            ctrl,
            shift: false,
        });
    }
}

fn card(
    ui: &mut Ui,
    at: egui::Rect,
    row: &vett_protocol::Row,
    look: &Look<'_>,
    lines: &[&[String]],
    now: jiff::Timestamp,
) {
    let mut top = at.top();
    let mut place = |ui: &mut Ui, height: f32, layout: Layout| {
        let rect =
            egui::Rect::from_min_size(egui::pos2(at.left(), top), Vec2::new(at.width(), height));
        top += height;
        let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(rect).layout(layout));
        ui.set_clip_rect(ui.clip_rect().intersect(rect));
        ui
    };
    let mut first = place(ui, TITLE, Layout::right_to_left(Align::Center));
    if let Some(tag) = row.tag.as_ref().filter(|_| look.tags) {
        badge(&mut first, &tag.label, Tone::from_protocol(tag.tone));
        first.add_space(8.0);
    }
    let rest = Layout::left_to_right(Align::Center);
    let rest = egui::UiBuilder::new()
        .max_rect(first.available_rect_before_wrap())
        .layout(rest);
    let title = row.cells.get(look.title).map(|v| format::cell(v, now));
    let title = RichText::new(title.unwrap_or_default().text).size(15.0);
    let title = egui::Label::new(title.color(theme::text()));
    first
        .new_child(rest)
        .add(title.truncate().selectable(false));
    for keys in lines {
        let mut ui = place(ui, LINE, Layout::left_to_right(Align::Center));
        line(&mut ui, row, keys, now);
    }
}

/// The cells with something in them, a dot between.
fn line(ui: &mut Ui, row: &vett_protocol::Row, keys: &[String], now: jiff::Timestamp) {
    let small = |t: &str, c| egui::Label::new(RichText::new(t).size(13.0).color(c));
    let mut first = true;
    for key in keys {
        let Some(c) = row.cells.get(key).map(|v| format::cell(v, now)) else {
            continue;
        };
        if c.text.is_empty() && c.tags.is_empty() {
            continue;
        }
        if !std::mem::take(&mut first) {
            ui.add(small("  ·  ", theme::text3()).selectable(false));
        }
        if !c.tags.is_empty() {
            tags(ui, &c.tags);
        } else if c.badge {
            badge(ui, &c.text, c.tone);
        } else {
            let tone = row.styles.get(key).and_then(|s| s.tone);
            let color = tone.map_or_else(theme::text2, wire_color);
            ui.add(small(&c.text, color).truncate().selectable(false));
        }
    }
}

impl<'a> Look<'a> {
    pub fn of(w: &'a widget::GuiWidget) -> Option<Self> {
        match w {
            widget::GuiWidget::Cards {
                title,
                lines,
                show_tags,
                empty,
                only,
            } => Some(Look {
                title,
                lines,
                tags: show_tags.unwrap_or(true),
                empty: empty.as_deref(),
                only: only.as_deref(),
            }),
            _ => None,
        }
    }
}
