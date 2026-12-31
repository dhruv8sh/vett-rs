//! A terminal's screen, turned into what is painted: once per change, painted every frame.
//! Text is drawn in the window's fonts and colours; box and block characters are drawn as
//! shapes, so that they meet across cells.

use eframe::egui::text::{LayoutJob, TextFormat};
use eframe::egui::{Color32, FontId, Painter, Pos2, Rect, Stroke, StrokeKind, pos2, vec2};

use crate::components as c;
use crate::theme;

#[derive(Debug, Clone, Copy, PartialEq)]
struct Look {
    fg: Color32,
    bg: Option<Color32>,
    bold: bool,
    italic: bool,
    underline: bool,
}

/// Which edges of its cell a line character reaches: up, right, down, left.
type Arms = [bool; 4];

#[derive(Debug, Clone, PartialEq)]
enum Drawn {
    Text(String),
    Lines(Arms),
    /// Filled parts of the cell: left, top, right, bottom, each from 0 to 1.
    Blocks(Vec<[f32; 4]>),
}

/// Cells with one look, side by side.
#[derive(Debug, Clone, PartialEq)]
struct Run {
    row: u16,
    x: u16,
    len: u16,
    look: Look,
    drawn: Drawn,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Prepared {
    runs: Vec<Run>,
    /// Backgrounds: row, first column, columns.
    bars: Vec<(u16, u16, u16, Color32)>,
}

/// A line character's arms. Only light and heavy lines, which a hairline stands for.
fn arms(c: char) -> Option<Arms> {
    Some(match c {
        '─' | '━' | '╌' | '╍' | '┄' | '┅' | '┈' | '┉' => [false, true, false, true],
        '│' | '┃' | '╎' | '╏' | '┆' | '┇' | '┊' | '┋' => [true, false, true, false],
        '┌' | '╭' | '┏' => [false, true, true, false],
        '┐' | '╮' | '┓' => [false, false, true, true],
        '└' | '╰' | '┗' => [true, true, false, false],
        '┘' | '╯' | '┛' => [true, false, false, true],
        '├' | '┣' => [true, true, true, false],
        '┤' | '┫' => [true, false, true, true],
        '┬' | '┳' => [false, true, true, true],
        '┴' | '┻' => [true, true, false, true],
        '┼' | '╋' => [true, true, true, true],
        '╴' => [false, false, false, true],
        '╵' => [true, false, false, false],
        '╶' => [false, true, false, false],
        '╷' => [false, false, true, false],
        _ => return None,
    })
}

/// The parts of its cell a block character fills.
fn blocks(c: char) -> Option<Vec<[f32; 4]>> {
    let eighths = |from: char| f32::from(u8::try_from(c as u32 - from as u32 + 1).unwrap_or(8));
    // Upper left, upper right, lower left, lower right.
    let quarters = |on: [bool; 4]| {
        let all = [
            [0.0, 0.0, 0.5, 0.5],
            [0.5, 0.0, 1.0, 0.5],
            [0.0, 0.5, 0.5, 1.0],
            [0.5, 0.5, 1.0, 1.0],
        ];
        let filled = all.into_iter().zip(on).filter(|(_, on)| *on);
        Some(filled.map(|(part, _)| part).collect())
    };
    let whole = |part| Some(vec![part]);
    match c {
        '▀' => whole([0.0, 0.0, 1.0, 0.5]),
        '▁'..='█' => whole([0.0, 1.0 - eighths('▁') / 8.0, 1.0, 1.0]),
        '▉'..='▏' => whole([0.0, 0.0, 1.0 - eighths('▉') / 8.0, 1.0]),
        '▐' => whole([0.5, 0.0, 1.0, 1.0]),
        '▔' => whole([0.0, 0.0, 1.0, 0.125]),
        '▕' => whole([0.875, 0.0, 1.0, 1.0]),
        '▖' => quarters([false, false, true, false]),
        '▗' => quarters([false, false, false, true]),
        '▘' => quarters([true, false, false, false]),
        '▙' => quarters([true, false, true, true]),
        '▚' => quarters([true, false, false, true]),
        '▛' => quarters([true, true, true, false]),
        '▜' => quarters([true, true, false, true]),
        '▝' => quarters([false, true, false, false]),
        '▞' => quarters([false, true, true, false]),
        '▟' => quarters([false, true, true, true]),
        _ => None,
    }
}

fn drawn(symbol: &str) -> Drawn {
    let mut chars = symbol.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        if let Some(a) = arms(c) {
            return Drawn::Lines(a);
        }
        if let Some(b) = blocks(c) {
            return Drawn::Blocks(b);
        }
    }
    Drawn::Text(symbol.to_owned())
}

/// The 16 ANSI colours in the window's palette, the 256-colour cube and greys, true colour.
fn color(c: vt100::Color) -> Option<Color32> {
    use vt100::Color::{Default, Idx, Rgb};
    let level = |v: u8| if v == 0 { 0 } else { 55 + v * 40 };
    Some(match c {
        Default => return None,
        Rgb(r, g, b) => Color32::from_rgb(r, g, b),
        Idx(i) => match i {
            0 => theme::bg3(),
            1 | 9 => theme::red(),
            2 | 10 => theme::green(),
            3 | 11 => theme::yellow(),
            4 | 12 => theme::blue(),
            5 | 13 => c::mix(theme::red(), theme::blue(), 0.5),
            6 | 14 => theme::link(),
            7 => theme::text2(),
            8 => theme::text3(),
            15 => theme::text(),
            16..=231 => {
                let n = i - 16;
                Color32::from_rgb(level(n / 36), level((n / 6) % 6), level(n % 6))
            }
            232..=255 => Color32::from_gray(8 + (i - 232) * 10),
        },
    })
}

fn look(cell: &vt100::Cell) -> Look {
    let mut fg = color(cell.fgcolor()).unwrap_or_else(theme::text);
    let mut bg = color(cell.bgcolor());
    if cell.inverse() {
        (fg, bg) = (bg.unwrap_or_else(theme::bg0), Some(fg));
    }
    if cell.dim() {
        fg = c::mix(bg.unwrap_or_else(theme::bg0), fg, 0.6);
    }
    Look {
        fg,
        bg,
        bold: cell.bold(),
        italic: cell.italic(),
        underline: cell.underline(),
    }
}

impl Prepared {
    pub fn new(screen: &vt100::Screen) -> Self {
        let (rows, cols) = screen.size();
        let mut out = Self::default();
        for row in 0..rows.get() {
            for x in 0..cols.get() {
                if let Some(cell) = screen.cell(row, x)
                    && !cell.is_wide_continuation()
                {
                    out.push(row, x, cell);
                }
            }
        }
        out.runs.retain(|r| match &r.drawn {
            Drawn::Text(t) => r.look.underline || !t.trim().is_empty(),
            _ => true,
        });
        out
    }

    fn push(&mut self, row: u16, x: u16, cell: &vt100::Cell) {
        let (look, len) = (look(cell), 1 + u16::from(cell.is_wide()));
        if let Some(bg) = look.bg {
            match self.bars.last_mut() {
                Some((r, from, n, c)) if (*r, *from + *n, *c) == (row, x, bg) => *n += len,
                _ => self.bars.push((row, x, len, bg)),
            }
        }
        let symbol = if cell.has_contents() {
            cell.contents()
        } else {
            " "
        };
        // Only ASCII is sure to be as wide as its cells: anything else gets its own place.
        if symbol.is_ascii()
            && let Some(last) = self.runs.last_mut()
            && (last.row, last.x + last.len, last.look) == (row, x, look)
            && let Drawn::Text(t) = &mut last.drawn
            && t.is_ascii()
        {
            t.push_str(symbol);
            last.len += len;
            return;
        }
        self.runs.push(Run {
            row,
            x,
            len,
            look,
            drawn: drawn(symbol),
        });
    }

    /// Paints it with its first cell at `origin`, over `selection` and `cursor` (whether the
    /// keyboard is on the terminal).
    pub fn paint(
        &self,
        p: &Painter,
        grid: &Metrics,
        selection: &[(u16, u16, u16)],
        cursor: Option<((u16, u16), bool)>,
    ) {
        for (row, x, len, bg) in &self.bars {
            p.rect_filled(grid.cells(*row, *x, *len), 0.0, *bg);
        }
        for (row, x, len) in selection {
            let c = theme::blue().gamma_multiply(0.35);
            p.rect_filled(grid.cells(*row, *x, *len), 0.0, c);
        }
        if let Some(((row, x), focused)) = cursor {
            let cell = grid.cells(row, x, 1);
            if focused {
                p.rect_filled(cell, 1.0, theme::text().gamma_multiply(0.55));
            } else {
                let line = Stroke::new(1.0, theme::text3());
                p.rect_stroke(cell, 1.0, line, StrokeKind::Inside);
            }
        }
        for run in &self.runs {
            run.paint(p, grid);
        }
    }
}

/// Where cells are and what they are drawn with.
pub struct Metrics {
    pub origin: Pos2,
    pub cell: (f32, f32),
    pub font: FontId,
    pub bold: FontId,
}

impl Metrics {
    pub fn cells(&self, row: u16, x: u16, len: u16) -> Rect {
        let (w, h) = self.cell;
        let at = self.origin + vec2(f32::from(x) * w, f32::from(row) * h);
        Rect::from_min_size(at, vec2(f32::from(len) * w, h))
    }
}

impl Run {
    fn paint(&self, p: &Painter, grid: &Metrics) {
        let area = grid.cells(self.row, self.x, self.len);
        match &self.drawn {
            Drawn::Text(text) => {
                let format = TextFormat {
                    font_id: if self.look.bold {
                        grid.bold.clone()
                    } else {
                        grid.font.clone()
                    },
                    color: self.look.fg,
                    italics: self.look.italic,
                    ..TextFormat::default()
                };
                let g = p.layout_job(LayoutJob::single_section(text.clone(), format));
                let y = area.center().y - g.size().y / 2.0;
                p.galley(pos2(area.left(), y), g, self.look.fg);
            }
            Drawn::Lines(arms) => lines(p, area, *arms, Stroke::new(1.0, self.look.fg)),
            Drawn::Blocks(parts) => {
                for [x0, y0, x1, y1] in parts {
                    let at = |x: &f32, y: &f32| area.min + area.size() * vec2(*x, *y);
                    let part = Rect::from_min_max(at(x0, y0), at(x1, y1));
                    p.rect_filled(part, 0.0, self.look.fg);
                }
            }
        }
        if self.look.underline {
            let y = area.bottom() - 1.5;
            p.hline(area.x_range(), y, Stroke::new(1.0, self.look.fg));
        }
    }
}

fn lines(p: &Painter, cell: Rect, arms: Arms, stroke: Stroke) {
    let c = cell.center();
    let ends = [
        cell.center_top(),
        cell.right_center(),
        cell.center_bottom(),
        cell.left_center(),
    ];
    for (on, end) in arms.into_iter().zip(ends) {
        if on {
            p.line_segment([c, end], stroke);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prepared(output: &str) -> Prepared {
        let size = |n| std::num::NonZeroU16::new(n).unwrap();
        let mut p = vt100::Parser::new(size(2), size(12), 0);
        p.process(output.as_bytes());
        Prepared::new(p.screen())
    }

    #[test]
    fn plain_text_is_one_run_and_blanks_are_none() {
        let p = prepared("ab cd");
        assert_eq!(p.runs.len(), 1);
        assert_eq!(p.runs[0].drawn, Drawn::Text("ab cd       ".into()));
        assert_eq!(prepared(""), Prepared::default());
    }

    #[test]
    fn what_may_be_wider_gets_its_own_place() {
        let p = prepared("a✻b世c");
        let at: Vec<_> = p.runs.iter().map(|r| (r.x, r.len)).collect();
        assert_eq!(at, [(0, 1), (1, 1), (2, 1), (3, 2), (5, 7)]);
    }

    #[test]
    fn boxes_and_blocks_are_shapes() {
        let p = prepared("┌─▄█▌");
        assert_eq!(p.runs[0].drawn, Drawn::Lines([false, true, true, false]));
        let part = |i: usize| match &p.runs[i].drawn {
            Drawn::Blocks(b) => b[0],
            other => panic!("{other:?}"),
        };
        assert_eq!(part(2), [0.0, 0.5, 1.0, 1.0]);
        assert_eq!(part(3), [0.0, 0.0, 1.0, 1.0]);
        assert_eq!(part(4), [0.0, 0.0, 0.5, 1.0]);
    }

    #[test]
    fn a_background_is_one_bar() {
        let p = prepared("a\x1b[41mbc d\x1b[0m");
        assert_eq!(p.bars, [(0, 1, 4, theme::red())]);
        let p = prepared("\x1b[7mx\x1b[0m");
        assert_eq!(p.bars, [(0, 0, 1, theme::text())]);
        assert_eq!(p.runs[0].look.fg, theme::bg0());
    }

    #[test]
    fn colours_cover_the_cube_and_greys() {
        use vt100::Color::{Default, Idx};
        assert_eq!(color(Default), None);
        assert_eq!(color(Idx(16)), Some(Color32::BLACK));
        assert_eq!(color(Idx(231)), Some(Color32::WHITE));
        assert_eq!(color(Idx(232)), Some(Color32::from_gray(8)));
    }
}
