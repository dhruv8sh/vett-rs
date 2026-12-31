//! The columns on the desktop. A card is dragged to another column to move it there.

use serde_json::{Value, json};
use vett_sdk::egui::text::{LayoutJob, TextFormat, TextWrapping};
use vett_sdk::egui::{
    self, Align, Align2, Color32, CursorIcon, FontId, Id, LayerId, Layout, Order, Pos2, Rect,
    ScrollArea, Sense, Stroke, StrokeKind, Ui, UiBuilder, pos2, vec2,
};
use vett_sdk::gui::style::{self, DARK, tone};
use vett_sdk::protocol::ViewContext;
use vett_ui::s;

use super::shown::{Card, Column, Shown};
use super::view::{clicked, move_to};

const GAP: f32 = 10.0;
/// The least width of a column; a board with more of them scrolls sideways.
const WIDTH: f32 = 220.0;
const HEAD: f32 = 30.0;
/// Every card is as tall as any, so that only those in sight are drawn.
const CARD: f32 = 82.0;
const SPACE: f32 = 6.0;
const PAD: f32 = 10.0;

/// Draws the columns; answers with what a click or drop does.
pub(super) fn draw(ui: &mut Ui, view: &ViewContext, b: &Shown<'_>) -> Value {
    // What was highlighted in the frame before: the board scrolls only to a new one.
    let seen = Id::unique("board highlight");
    let on = b.at.map(|(c, i)| b.columns[c].cards[i].id.to_owned());
    let before: Option<(String, usize)> = ui.data(|d| d.get_temp(seen));
    let now = on.zip(b.at.map(|at| at.0));
    let follow = now.is_some() && before != now;
    ui.data_mut(|d| match now {
        Some(now) => drop(d.insert_temp(seen, now)),
        None => d.remove::<(String, usize)>(seen),
    });

    let size = ui.available_size();
    #[allow(clippy::cast_precision_loss, reason = "a few columns")]
    let n = b.columns.len() as f32;
    let width = ((size.x - GAP * (n - 1.0)) / n).max(WIDTH);
    let mut effects = Value::Null;
    let mut areas = Vec::new();
    let mut dragged = None;
    let mut across = ScrollArea::horizontal()
        .id_salt("board")
        .auto_shrink(false)
        .animated(false);
    if let Some((c, _)) = b.at.filter(|_| follow) {
        #[allow(clippy::cast_precision_loss, reason = "a few columns")]
        let left = c as f32 * (width + GAP);
        let from = ui
            .data(|d| d.get_temp::<f32>(seen.with("x")))
            .unwrap_or(0.0);
        let to = from.min(left).max(left + width - size.x).max(0.0);
        across = across.horizontal_scroll_offset(to);
    }
    let output = across.show(ui, |ui| {
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = GAP;
            let height = ui.available_height();
            for (at, column) in b.columns.iter().enumerate() {
                let (area, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
                areas.push(area);
                head(ui, area, column);
                let mut inside = area;
                inside.min.y += HEAD;
                inside = inside.shrink2(vec2(SPACE, 0.0));
                let place = UiBuilder::new()
                    .max_rect(inside)
                    .id_salt(column.title())
                    .layout(Layout::top_down(Align::Min));
                ui.scope_builder(place, |ui| {
                    ui.spacing_mut().item_spacing.y = SPACE;
                    let on = b.at.filter(|(c, _)| *c == at).map(|(_, i)| i);
                    let mut scroll = ScrollArea::vertical()
                        .id_salt("cards")
                        .auto_shrink(false)
                        .animated(false);
                    let kept = seen.with(column.title());
                    if let Some(i) = on.filter(|_| follow) {
                        #[allow(clippy::cast_precision_loss, reason = "a few thousand cards")]
                        let top = i as f32 * (CARD + SPACE);
                        let from = ui.data(|d| d.get_temp::<f32>(kept)).unwrap_or(0.0);
                        let to = from.min(top).max(top + CARD - inside.height()).max(0.0);
                        scroll = scroll.vertical_scroll_offset(to);
                    }
                    let output = scroll.show_rows(ui, CARD, column.cards.len(), |ui, range| {
                        for i in range {
                            let card = &column.cards[i];
                            let (area, _) = ui.allocate_exact_size(
                                vec2(ui.available_width(), CARD),
                                Sense::hover(),
                            );
                            // By item: a drag goes on whatever scrolls by.
                            let id = Id::unique(("board card", card.id));
                            let r = ui.interact(area, id, Sense::click_and_drag());
                            paint(ui, area, card, on == Some(i), r.hovered());
                            // The second click of a double click would undo the first.
                            if r.clicked() && !r.double_clicked() && !r.triple_clicked() {
                                effects = clicked(view, card.id);
                            }
                            if r.dragged() || r.drag_stopped() {
                                dragged = Some((at, card, area, r.drag_stopped()));
                            }
                        }
                    });
                    ui.data_mut(|d| d.insert_temp(kept, output.state.clamped_offset().y));
                });
            }
        });
    });
    ui.data_mut(|d| d.insert_temp(seen.with("x"), output.state.clamped_offset().x));

    if let Some((from, card, area, dropped)) = dragged
        && let Some(pointer) = ui.input(|i| i.pointer.latest_pos())
    {
        let to = areas.iter().position(|a| a.contains(pointer));
        let to = to.filter(|to| *to != from);
        let status = to.and_then(|to| b.columns[to].status.as_deref());
        if dropped {
            if let Some(status) = status {
                effects = dropped_on(view, card, status);
            }
        } else {
            let target = to.zip(status).map(|(to, _)| areas[to]);
            carry(ui, card, area, target, to.is_none() || status.is_some());
        }
    }
    effects
}

/// The background and title of a column.
fn head(ui: &Ui, area: Rect, column: &Column<'_>) {
    ui.painter().rect_filled(area, style::R_CARD, DARK.bg1);
    let middle = area.min.y + HEAD / 2.0;
    let dot = pos2(area.min.x + PAD + 4.0, middle);
    ui.painter().circle_filled(dot, 4.0, tone(&column.tone));
    let count = pos2(area.max.x - PAD, middle);
    let count = ui.painter().text(
        count,
        Align2::RIGHT_CENTER,
        column.cards.len(),
        style::ui_font(12.0),
        DARK.text3,
    );
    let left = dot.x + 10.0;
    let bold = FontId::new(13.0, style::bold());
    let room = count.min.x - left - 6.0;
    line(
        ui,
        pos2(left, middle - 8.0),
        column.title(),
        bold,
        DARK.text,
        room,
        1,
    );
}

/// What dropping `card` on the column of `status` does; the card is highlighted too.
fn dropped_on(view: &ViewContext, card: &Card<'_>, status: &str) -> Value {
    vett_ui::merge(
        move_to(view, card.row, status),
        json!({ "highlight": card.id }),
    )
}

/// The card under the pointer, and the column it would be dropped on.
fn carry(ui: &Ui, card: &Card<'_>, from: Rect, target: Option<Rect>, allowed: bool) {
    ui.set_cursor_icon(if allowed {
        CursorIcon::Grabbing
    } else {
        CursorIcon::NotAllowed
    });
    let over = ui
        .ctx()
        .layer_painter(LayerId::new(Order::Tooltip, Id::unique("board drag")));
    if let Some(target) = target {
        let line = Stroke::new(2.0, DARK.blue);
        over.rect_stroke(target, style::R_CARD, line, StrokeKind::Inside);
    }
    if let Some(moved) = ui.input(|i| {
        let start = i.pointer.press_origin()?;
        Some(i.pointer.latest_pos()? - start)
    }) {
        let area = Rect::from_min_size(from.min + moved, vec2(from.width(), 34.0));
        over.rect(
            area,
            style::R_WIDGET,
            DARK.bg3,
            Stroke::new(1.0, DARK.blue),
            StrokeKind::Inside,
        );
        let says = format!("#{} {}", s(&card.row["number"]), s(&card.row["title"]));
        let room = area.width() - 2.0 * PAD;
        let text = laid(ui, &says, style::ui_font(13.0), DARK.text, room, 1);
        over.galley(area.min + vec2(PAD, 9.0), text, DARK.text);
    }
}

fn laid(
    ui: &Ui,
    text: &str,
    font: FontId,
    color: Color32,
    width: f32,
    rows: usize,
) -> std::sync::Arc<egui::Galley> {
    let mut job = LayoutJob::single_section(text.to_owned(), TextFormat::simple(font, color));
    job.wrap = TextWrapping {
        max_width: width.max(1.0),
        max_rows: rows,
        ..TextWrapping::default()
    };
    ui.painter().layout_job(job)
}

/// `text` from `at` on, in at most `rows` rows.
fn line(ui: &Ui, at: Pos2, text: &str, font: FontId, color: Color32, width: f32, rows: usize) {
    if !text.is_empty() {
        let text = laid(ui, text, font, color, width, rows);
        ui.painter().galley(at, text, color);
    }
}

fn paint(ui: &Ui, area: Rect, card: &Card<'_>, on: bool, hovered: bool) {
    let r = card.row;
    let edge = if on {
        Stroke::new(1.5, DARK.accent)
    } else {
        Stroke::new(1.0, if hovered { DARK.line_hi } else { DARK.line })
    };
    let fill = if on { DARK.bg3 } else { DARK.bg2 };
    ui.painter()
        .rect(area, style::R_WIDGET, fill, edge, StrokeKind::Inside);
    let small = || style::ui_font(11.0);
    let (left, right) = (area.min.x + PAD, area.max.x - PAD);
    let top = area.min.y + 8.0;
    let number = ui.painter().text(
        pos2(left, top),
        Align2::LEFT_TOP,
        format!("#{}", s(&r["number"])),
        small(),
        DARK.text3,
    );
    let (note, color) = if card.moving {
        ("moving…".to_owned(), DARK.blue)
    } else if s(&r["blocked_by"]).is_empty() {
        (s(&r["priority"]), DARK.text2)
    } else {
        ("blocked".to_owned(), DARK.yellow)
    };
    let at = pos2(number.max.x + 8.0, top);
    line(ui, at, &note, small(), color, right - at.x, 1);
    let title = pos2(left, top + 16.0);
    let font = style::ui_font(13.0);
    line(ui, title, &s(&r["title"]), font, DARK.text, right - left, 2);
    let about: Vec<String> = [s(&r["who"]), s(&r["labels"])]
        .into_iter()
        .filter(|p| !p.is_empty())
        .collect();
    let bottom = pos2(left, area.max.y - 20.0);
    line(
        ui,
        bottom,
        &about.join(" · "),
        small(),
        DARK.text3,
        right - left,
        1,
    );
}
