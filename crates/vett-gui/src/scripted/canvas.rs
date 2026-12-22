//! Draws a canvas's operations in points, and reports the mouse on it.

use eframe::egui::{
    self, Align2, Color32, CornerRadius, Event, FontId, PointerButton, Sense, Stroke, StrokeKind,
    Ui, pos2, vec2,
};
use vett_view::{CanvasColor, CanvasOp, CellRun, Input};

use super::shell::Command;
use crate::theme;

/// The height of a canvas where the space has none of its own (inside a scroll).
const HEIGHT: f32 = 240.0;

fn color(c: Option<CanvasColor>) -> Color32 {
    match c {
        None => theme::text(),
        Some(CanvasColor::Info) => theme::blue(),
        Some(CanvasColor::Success) => theme::green(),
        Some(CanvasColor::Warning) => theme::yellow(),
        Some(CanvasColor::Danger) => theme::red(),
        Some(CanvasColor::Muted) => theme::text3(),
        Some(CanvasColor::Accent) => theme::accent(),
    }
}

/// The size of one cell of a [`CanvasOp::Cells`] grid, in points.
const CELL: (f32, f32) = (8.0, 16.0);

/// A package's cell color as the theme's, where ratatui's name stands for a role.
fn cell_color(name: &str) -> Option<Color32> {
    let lower = name.to_ascii_lowercase().replace([' ', '_', '-'], "");
    Some(match lower.as_str() {
        "red" | "lightred" => theme::red(),
        "green" | "lightgreen" => theme::green(),
        "yellow" | "lightyellow" => theme::yellow(),
        "blue" | "lightblue" => theme::blue(),
        "cyan" | "lightcyan" | "magenta" | "lightmagenta" => theme::accent(),
        "darkgray" | "gray" => theme::text3(),
        "white" => theme::text(),
        // Black, reset and palette indexes have no desktop meaning.
        _ => Color32::from_hex(name).ok()?,
    })
}

fn cells(painter: &egui::Painter, at: egui::Pos2, runs: &[CellRun]) {
    let mut column = 0.0;
    for run in runs {
        let mut fg = run
            .fg
            .as_deref()
            .and_then(cell_color)
            .unwrap_or_else(theme::text);
        let mut bg = run.bg.as_deref().and_then(cell_color);
        if run.reversed {
            (fg, bg) = (bg.unwrap_or_else(theme::bg0), Some(fg));
        }
        if run.dim {
            fg = fg.gamma_multiply(0.6);
        }
        for c in run.text.chars() {
            let cell = egui::Rect::from_min_size(at + vec2(column * CELL.0, 0.0), CELL.into());
            if let Some(bg) = bg {
                painter.rect_filled(cell, CornerRadius::ZERO, bg);
            }
            if c != ' ' {
                painter.text(cell.min, Align2::LEFT_TOP, c, FontId::monospace(13.0), fg);
            }
            column += 1.0;
        }
    }
}

fn shape(painter: &egui::Painter, origin: egui::Pos2, op: &CanvasOp) {
    let at = |x: f32, y: f32| origin + vec2(x, y);
    match op {
        CanvasOp::Cells { x, y, runs } => cells(painter, at(x * CELL.0, y * CELL.1), runs),
        CanvasOp::Text {
            x,
            y,
            text,
            color: c,
            bold,
            size,
        } => {
            let size = size.unwrap_or(13.0).clamp(6.0, 96.0);
            let font = if *bold {
                FontId::new(size, theme::bold())
            } else {
                theme::ui_font(size)
            };
            painter.text(at(*x, *y), Align2::LEFT_TOP, text, font, color(*c));
        }
        CanvasOp::Rect {
            x,
            y,
            w,
            h,
            color: c,
            fill,
        } => {
            let rect = egui::Rect::from_min_size(at(*x, *y), vec2(w.max(0.0), h.max(0.0)));
            if *fill {
                painter.rect_filled(rect, CornerRadius::same(2), color(*c));
            } else {
                painter.rect_stroke(
                    rect,
                    CornerRadius::same(2),
                    Stroke::new(1.0, color(*c)),
                    StrokeKind::Inside,
                );
            }
        }
        CanvasOp::Line {
            x1,
            y1,
            x2,
            y2,
            color: c,
        } => {
            painter.line_segment([at(*x1, *y1), at(*x2, *y2)], Stroke::new(1.5, color(*c)));
        }
        CanvasOp::Circle {
            x,
            y,
            r,
            color: c,
            fill,
        } => {
            if *fill {
                painter.circle_filled(at(*x, *y), r.max(0.0), color(*c));
            } else {
                painter.circle_stroke(at(*x, *y), r.max(0.0), Stroke::new(1.5, color(*c)));
            }
        }
    }
}

pub fn draw(ui: &mut Ui, ops: &[CanvasOp], out: &mut Vec<Command>) {
    let free = ui.available_size();
    let height = if free.y.is_finite() && free.y >= 40.0 {
        free.y
    } else {
        HEIGHT
    };
    let (rect, response) = ui.allocate_exact_size(vec2(free.x.max(40.0), height), Sense::click());
    let painter = ui.painter_at(rect);
    for op in ops {
        shape(&painter, rect.min, op);
    }
    let inside = |p: egui::Pos2| pos2(p.x - rect.min.x, p.y - rect.min.y);
    let button = [
        (PointerButton::Primary, 1),
        (PointerButton::Secondary, 2),
        (PointerButton::Middle, 3),
    ]
    .into_iter()
    .find(|(b, _)| response.clicked_by(*b));
    if let (Some((_, button)), Some(p)) = (button, response.interact_pointer_pos()) {
        let p = inside(p);
        out.push(Command::Input(Input::Click {
            x: p.x,
            y: p.y,
            button,
        }));
    }
    if let Some(p) = response.hover_pos() {
        let p = inside(p);
        let turns: Vec<f32> = ui.input(|i| {
            i.events
                .iter()
                .filter_map(|e| match e {
                    Event::MouseWheel { delta, .. } if delta.y != 0.0 => Some(-delta.y.signum()),
                    _ => None,
                })
                .collect()
        });
        for delta in turns {
            out.push(Command::Input(Input::Scroll {
                x: p.x,
                y: p.y,
                delta,
            }));
        }
    }
}
