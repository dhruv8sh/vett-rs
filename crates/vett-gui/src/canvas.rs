//! Draws the TUI app's frame in the window: `vett_tui::ui::draw` renders into an off-screen
//! buffer sized to the panel, and each cell is painted with the GUI's font and palette. Clicks,
//! hovering and the wheel go back to the app as mouse events at the cell under the pointer.

use std::time::Instant;

use crossterm::event::MouseEventKind;
use eframe::egui::{self, Color32, FontFamily, FontId, Pos2, Rect, Sense, Stroke, vec2};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::Cell;
use ratatui::style::{Color, Modifier};
use vett_tui::msg::Msg;

use crate::engine::Engine;
use crate::input;
use crate::theme;

pub const FONT_SIZE: f32 = 13.0;

pub struct Canvas {
    term: Terminal<TestBackend>,
    hover: Option<(u16, u16)>,
    wheel: f32,
}

impl Canvas {
    pub fn new() -> Self {
        Self {
            term: Terminal::new(TestBackend::new(80, 24)).expect("a test backend never fails"),
            hover: None,
            wheel: 0.0,
        }
    }

    /// Fills the rest of `ui` with the app's frame, minus its first `skip` rows (the tab row
    /// and focus bar, which the window draws itself).
    pub fn show(&mut self, ui: &mut egui::Ui, engine: &mut Engine, skip: u16) {
        let font = FontId::new(FONT_SIZE, FontFamily::Monospace);
        let bold = FontId::new(FONT_SIZE, theme::mono_bold_family());
        let (cw, ch) = ui
            .ctx()
            .fonts_mut(|f| (f.glyph_width(&font, 'M'), f.row_height(&font) + 3.0));
        let (rect, resp) = ui.allocate_exact_size(ui.available_size(), Sense::click_and_drag());
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let (cols, rows) = (
            ((rect.width() / cw).floor() as u16).max(20),
            ((rect.height() / ch).floor() as u16).max(5),
        );
        let height = rows + skip;
        if self.term.backend().buffer().area.width != cols
            || self.term.backend().buffer().area.height != height
        {
            self.term.backend_mut().resize(cols, height);
            let _ = self
                .term
                .resize(ratatui::layout::Rect::new(0, 0, cols, height));
        }
        self.mouse(ui, engine, &resp, rect, cw, ch, skip);
        let _ = self.term.draw(|f| vett_tui::ui::draw(&engine.app, f));

        let buf = self.term.backend().buffer();
        let painter = ui.painter_at(rect);
        for y in skip..height {
            let top = rect.top() + f32::from(y - skip) * ch;
            let mut x = 0;
            while x < cols {
                // A run of cells with one style, painted as one text.
                let first = &buf[(x, y)];
                let style = Look::of(first);
                let mut text = String::new();
                let start = x;
                let mut lines = Vec::new();
                while x < cols && Look::of(&buf[(x, y)]) == style {
                    let sym = buf[(x, y)].symbol();
                    if let Some(arms) = box_arms(sym) {
                        lines.push((x, arms));
                        text.push(' ');
                    } else {
                        text.push_str(sym);
                    }
                    x += 1;
                }
                let left = rect.left() + f32::from(start) * cw;
                let run =
                    Rect::from_min_size(Pos2::new(left, top), vec2(f32::from(x - start) * cw, ch));
                if let Some(bg) = style.bg {
                    painter.rect_filled(run, 2.0, bg);
                }
                // Box drawing as lines that meet across rows, whatever the row height.
                let line = if style.fg == theme::TEXT {
                    theme::LINE
                } else {
                    style.fg.gamma_multiply(0.7)
                };
                for (cx, arms) in lines {
                    let cell = Rect::from_min_size(
                        Pos2::new(rect.left() + f32::from(cx) * cw, top),
                        vec2(cw, ch),
                    );
                    draw_box(&painter, cell, arms, Stroke::new(1.0, line));
                }
                if text.trim().is_empty() {
                    continue;
                }
                let id = if style.bold {
                    bold.clone()
                } else {
                    font.clone()
                };
                painter.text(
                    Pos2::new(left, top + 1.5),
                    egui::Align2::LEFT_TOP,
                    &text,
                    id,
                    style.fg,
                );
                if style.underline {
                    let y = run.bottom() - 2.0;
                    painter.line_segment(
                        [Pos2::new(run.left(), y), Pos2::new(run.right(), y)],
                        Stroke::new(1.0, style.fg.gamma_multiply(0.6)),
                    );
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn mouse(
        &mut self,
        ui: &egui::Ui,
        engine: &mut Engine,
        resp: &egui::Response,
        rect: Rect,
        cw: f32,
        ch: f32,
        skip: u16,
    ) {
        let m = ui.input(|i| i.modifiers);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let cell = resp.hover_pos().map(|p| {
            (
                ((p.x - rect.left()) / cw) as u16,
                ((p.y - rect.top()) / ch) as u16 + skip,
            )
        });
        let at = Instant::now();
        let send = |engine: &mut Engine, kind, (c, r): (u16, u16)| {
            engine.send(Msg::Mouse {
                event: input::mouse(kind, c, r, m),
                at,
            });
        };
        if cell != self.hover {
            if let Some(c) = cell {
                send(engine, MouseEventKind::Moved, c);
            }
            self.hover = cell;
        }
        let Some(c) = cell else { return };
        for b in [egui::PointerButton::Primary, egui::PointerButton::Secondary] {
            let Some(button) = input::button(b) else {
                continue;
            };
            if ui.input(|i| i.pointer.button_pressed(b)) {
                send(engine, MouseEventKind::Down(button), c);
            }
            if ui.input(|i| i.pointer.button_released(b)) {
                send(engine, MouseEventKind::Up(button), c);
            }
        }
        self.wheel += ui.input(|i| i.smooth_scroll_delta.y);
        while self.wheel.abs() >= ch {
            let kind = if self.wheel > 0.0 {
                MouseEventKind::ScrollUp
            } else {
                MouseEventKind::ScrollDown
            };
            send(engine, kind, c);
            self.wheel -= ch * self.wheel.signum();
        }
    }
}

/// Which edges a box-drawing character reaches: up, right, down, left. `None` for other
/// symbols.
fn box_arms(sym: &str) -> Option<[bool; 4]> {
    let mut chars = sym.chars();
    let (Some(c), None) = (chars.next(), chars.next()) else {
        return None;
    };
    Some(match c {
        '─' | '━' | '═' | '╌' | '┄' => [false, true, false, true],
        '│' | '┃' | '║' | '╎' | '┆' => [true, false, true, false],
        '┌' | '╭' | '┏' | '╔' => [false, true, true, false],
        '┐' | '╮' | '┓' | '╗' => [false, false, true, true],
        '└' | '╰' | '┗' | '╚' => [true, true, false, false],
        '┘' | '╯' | '┛' | '╝' => [true, false, false, true],
        '├' | '┣' | '╠' => [true, true, true, false],
        '┤' | '┫' | '╣' => [true, false, true, true],
        '┬' | '┳' | '╦' => [false, true, true, true],
        '┴' | '┻' | '╩' => [true, true, false, true],
        '┼' | '╋' | '╬' => [true, true, true, true],
        _ => return None,
    })
}

/// Lines from the cell's centre to the edges in `arms`; a corner with two arms is rounded.
fn draw_box(p: &egui::Painter, cell: Rect, [up, right, down, left]: [bool; 4], stroke: Stroke) {
    let c = cell.center();
    let corner = match (up, right, down, left) {
        (false, true, true, false) => Some((cell.right_center(), cell.center_bottom())),
        (false, false, true, true) => Some((cell.left_center(), cell.center_bottom())),
        (true, true, false, false) => Some((cell.right_center(), cell.center_top())),
        (true, false, false, true) => Some((cell.left_center(), cell.center_top())),
        _ => None,
    };
    if let Some((a, b)) = corner {
        // A quadratic curve bent at the centre: a rounded corner.
        let pts: Vec<Pos2> = (0..=8u8)
            .map(|i| {
                let t = f32::from(i) / 8.0;
                let u = 1.0 - t;
                Pos2::new(
                    u * u * a.x + 2.0 * u * t * c.x + t * t * b.x,
                    u * u * a.y + 2.0 * u * t * c.y + t * t * b.y,
                )
            })
            .collect();
        p.add(egui::Shape::line(pts, stroke));
        return;
    }
    for (on, end) in [
        (up, cell.center_top()),
        (right, cell.right_center()),
        (down, cell.center_bottom()),
        (left, cell.left_center()),
    ] {
        if on {
            p.line_segment([c, end], stroke);
        }
    }
}

/// How one cell looks in the window.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Look {
    fg: Color32,
    bg: Option<Color32>,
    bold: bool,
    underline: bool,
}

impl Look {
    fn of(cell: &Cell) -> Self {
        let m = cell.modifier;
        let mut fg = fg(cell.fg);
        let mut bg = bg(cell.bg);
        if m.contains(Modifier::REVERSED) {
            // The TUI's selection: a tinted bar in the text's colour, text kept bright.
            let tint = if cell.fg == Color::Reset {
                theme::ACCENT
            } else {
                fg
            };
            bg = Some(tint.gamma_multiply(0.22));
            fg = if cell.fg == Color::Reset {
                theme::TEXT
            } else {
                fg
            };
        }
        if m.contains(Modifier::DIM) {
            fg = fg.gamma_multiply(0.55);
        }
        Self {
            fg,
            bg,
            bold: m.contains(Modifier::BOLD),
            underline: m.contains(Modifier::UNDERLINED),
        }
    }
}

/// Terminal colours in the GUI palette.
fn fg(c: Color) -> Color32 {
    match c {
        Color::Black => theme::BG0,
        Color::Red | Color::LightRed => theme::RED,
        Color::Green | Color::LightGreen => theme::GREEN,
        Color::Yellow | Color::LightYellow => theme::YELLOW,
        Color::Blue | Color::LightBlue => theme::BLUE,
        Color::Magenta | Color::LightMagenta => theme::VIOLET,
        Color::Cyan | Color::LightCyan => theme::ACCENT,
        Color::Gray => theme::TEXT2,
        Color::DarkGray => theme::TEXT3,
        Color::White => Color32::WHITE,
        Color::Rgb(r, g, b) => Color32::from_rgb(r, g, b),
        Color::Reset | Color::Indexed(_) => theme::TEXT,
    }
}

fn bg(c: Color) -> Option<Color32> {
    match c {
        Color::Reset => None,
        // The TUI's hover row.
        Color::DarkGray => Some(theme::BG3),
        Color::Black => Some(theme::BG0),
        other => Some(fg(other).gamma_multiply(0.25)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reversed_cells_become_a_tinted_bar() {
        let mut cell = Cell::default();
        cell.set_symbol("x").modifier = Modifier::REVERSED;
        let look = Look::of(&cell);
        assert_eq!(look.fg, theme::TEXT);
        assert!(look.bg.is_some());
    }

    #[test]
    fn box_characters_have_arms_and_text_does_not() {
        assert_eq!(box_arms("┌"), Some([false, true, true, false]));
        assert_eq!(box_arms("┼"), Some([true; 4]));
        assert_eq!(box_arms("x"), None);
        assert_eq!(box_arms("ab"), None);
    }

    #[test]
    fn hover_rows_use_the_hover_surface() {
        assert_eq!(bg(Color::DarkGray), Some(theme::BG3));
        assert_eq!(bg(Color::Reset), None);
    }
}
