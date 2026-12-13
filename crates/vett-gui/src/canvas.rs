//! Draws the TUI app's frame in the window: `vett_tui::ui::draw` renders into an off-screen
//! buffer sized to the panel, and each cell is painted with the GUI's font and palette. Clicks,
//! hovering and the wheel go back to the app as mouse events at the cell under the pointer.

use std::time::Instant;

use crossterm::event::MouseEventKind;
use eframe::egui::{self, Color32, FontFamily, FontId, Rect, Sense};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::Cell;
use ratatui::style::{Color, Modifier};
use vett_tui::msg::Msg;

use crate::cells::{self, Grid, Look, Prepared};
use crate::engine::Engine;
use crate::input;
use crate::theme;

pub const FONT_SIZE: f32 = 13.0;

pub struct Canvas {
    term: Terminal<TestBackend>,
    hover: Option<(u16, u16)>,
    wheel: f32,
    /// The last frame drawn, and what it was prepared into.
    last: Option<(ratatui::buffer::Buffer, u16)>,
    prep: Prepared,
    pub stats: Stats,
}

/// How much work the canvas did, for the performance overlay.
#[derive(Debug, Clone, Copy, Default)]
pub struct Stats {
    pub draws: u64,
    pub prepares: u64,
    pub runs: usize,
}

impl Canvas {
    pub fn new() -> Self {
        Self {
            term: Terminal::new(TestBackend::new(80, 24)).expect("a test backend never fails"),
            hover: None,
            wheel: 0.0,
            last: None,
            prep: Prepared::default(),
            stats: Stats::default(),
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
        let resized = self.term.backend().buffer().area.width != cols
            || self.term.backend().buffer().area.height != height;
        if resized {
            self.term.backend_mut().resize(cols, height);
            let _ = self
                .term
                .resize(ratatui::layout::Rect::new(0, 0, cols, height));
        }
        self.mouse(ui, engine, &resp, rect, cw, ch, skip);
        // Draw only when the app says its state shows differently, and prepare only when
        // the frame differs from the last one.
        if resized || engine.dirty || self.last.is_none() {
            engine.dirty = false;
            let _ = self.term.draw(|f| vett_tui::ui::draw(&engine.app, f));
            self.stats.draws += 1;
            let buf = self.term.backend().buffer();
            let same = self
                .last
                .as_ref()
                .is_some_and(|(b, s)| *s == skip && b == buf);
            if !same {
                self.prep = Prepared::new(&grid(buf, skip));
                self.last = Some((buf.clone(), skip));
                self.stats.prepares += 1;
                self.stats.runs = self.prep.runs.len();
            }
        }
        cells::paint(
            &ui.painter_at(rect),
            rect,
            (cw, ch),
            (&font, &bold),
            &self.prep,
            None,
        );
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

/// The frame's cells below its first `skip` rows.
fn grid(buf: &ratatui::buffer::Buffer, skip: u16) -> Grid {
    let area = buf.area;
    Grid {
        cols: area.width,
        rows: (skip..area.height)
            .map(|y| {
                (0..area.width)
                    .map(|x| {
                        let c = &buf[(x, y)];
                        cells::Cell {
                            symbol: c.symbol().to_string(),
                            look: look_of(c),
                        }
                    })
                    .collect()
            })
            .collect(),
    }
}

/// How a TUI cell looks in the window.
fn look_of(cell: &Cell) -> Look {
    let m = cell.modifier;
    let mut fg = fg(cell.fg);
    let mut bg = bg(cell.bg);
    if m.contains(Modifier::REVERSED) {
        // The TUI's selection: a tinted bar in the text's colour, text kept bright.
        let tint = if cell.fg == Color::Reset {
            theme::dark::ACCENT
        } else {
            fg
        };
        bg = Some(tint.gamma_multiply(0.22));
        fg = if cell.fg == Color::Reset {
            theme::dark::TEXT
        } else {
            fg
        };
    }
    if m.contains(Modifier::DIM) {
        fg = fg.gamma_multiply(0.55);
    }
    Look {
        fg,
        bg,
        bold: m.contains(Modifier::BOLD),
        underline: m.contains(Modifier::UNDERLINED),
    }
}

/// Terminal colours in the GUI palette.
fn fg(c: Color) -> Color32 {
    match c {
        Color::Black => theme::dark::BG0,
        Color::Red | Color::LightRed => theme::dark::RED,
        Color::Green | Color::LightGreen => theme::dark::GREEN,
        Color::Yellow | Color::LightYellow => theme::dark::YELLOW,
        Color::Blue | Color::LightBlue => theme::dark::BLUE,
        Color::Magenta | Color::LightMagenta => theme::dark::VIOLET,
        Color::Cyan | Color::LightCyan => theme::dark::ACCENT,
        Color::Gray => theme::dark::TEXT2,
        Color::DarkGray => theme::dark::TEXT3,
        Color::White => Color32::WHITE,
        Color::Rgb(r, g, b) => Color32::from_rgb(r, g, b),
        Color::Reset | Color::Indexed(_) => theme::dark::TEXT,
    }
}

fn bg(c: Color) -> Option<Color32> {
    match c {
        Color::Reset => None,
        // The TUI's hover row.
        Color::DarkGray => Some(theme::dark::BG3),
        Color::Black => Some(theme::dark::BG0),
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
        let look = look_of(&cell);
        assert_eq!(look.fg, theme::dark::TEXT);
        assert!(look.bg.is_some());
    }

    #[test]
    fn hover_rows_use_the_hover_surface() {
        assert_eq!(bg(Color::DarkGray), Some(theme::dark::BG3));
        assert_eq!(bg(Color::Reset), None);
    }
}
