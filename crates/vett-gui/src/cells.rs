//! Paints a grid of character cells (the TUI's frame, a terminal's screen) with the GUI's
//! fonts and palette. Boxes drawn with box-drawing characters become rounded cards with a
//! header strip; other box characters become lines that meet across rows.

use eframe::egui::{self, Color32, CornerRadius, FontId, Painter, Pos2, Rect, Stroke, vec2};

use crate::theme;

/// How one cell looks.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Look {
    pub fg: Color32,
    pub bg: Option<Color32>,
    pub bold: bool,
    pub underline: bool,
}

impl Default for Look {
    fn default() -> Self {
        Self {
            fg: theme::dark::TEXT,
            bg: None,
            bold: false,
            underline: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Cell {
    pub symbol: String,
    pub look: Look,
}

/// Rows of cells, all of one width.
pub struct Grid {
    pub cols: u16,
    pub rows: Vec<Vec<Cell>>,
}

/// Which edges a box-drawing character reaches: up, right, down, left.
pub fn box_arms(sym: &str) -> Option<[bool; 4]> {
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

/// A box found in the grid: its corner cells and border colour.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Card {
    pub x0: u16,
    pub y0: u16,
    pub x1: u16,
    pub y1: u16,
    pub border: Color32,
}

fn is(cell: &Cell, arms: [bool; 4]) -> bool {
    box_arms(&cell.symbol) == Some(arms)
}

const TL: [bool; 4] = [false, true, true, false];
const TR: [bool; 4] = [false, false, true, true];
const BL: [bool; 4] = [true, true, false, false];
const BR: [bool; 4] = [true, false, false, true];

/// Boxes whose four corners and left and right edges are all there (the top edge may hold a
/// title, the bottom edge hints).
pub fn cards(grid: &Grid) -> Vec<Card> {
    let h = grid.rows.len();
    let at = |x: u16, y: usize| &grid.rows[y][usize::from(x)];
    let mut out = Vec::new();
    for y0 in 0..h {
        for x0 in 0..grid.cols {
            if !is(at(x0, y0), TL) {
                continue;
            }
            let Some(x1) = (x0 + 1..grid.cols).find(|&x| is(at(x, y0), TR)) else {
                continue;
            };
            let Some(y1) = (y0 + 1..h).find(|&y| is(at(x0, y), BL)) else {
                continue;
            };
            if !is(at(x1, y1), BR) {
                continue;
            }
            let sides = (y0 + 1..y1).all(|y| {
                box_arms(&at(x0, y).symbol).is_some_and(|a| a[0] && a[2])
                    && box_arms(&at(x1, y).symbol).is_some_and(|a| a[0] && a[2])
            });
            if sides && x1 > x0 + 1 {
                #[allow(clippy::cast_possible_truncation)]
                out.push(Card {
                    x0,
                    y0: y0 as u16,
                    x1,
                    y1: y1 as u16,
                    border: at(x0, y0).look.fg,
                });
            }
        }
    }
    out
}

/// A run of cells with one look, ready to paint.
#[derive(Debug, Clone, PartialEq)]
pub struct Run {
    pub row: u16,
    pub x: u16,
    pub len: u16,
    /// Box-drawing and card-border cells are spaces here.
    pub text: String,
    pub look: Look,
    /// Box characters in the run drawn as lines: (column, arms).
    pub lines: Vec<(u16, [bool; 4])>,
}

/// A grid turned into what is painted: cards and runs. Built once per change of the grid,
/// painted every frame.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Prepared {
    pub cols: u16,
    pub rows: u16,
    pub cards: Vec<Card>,
    pub runs: Vec<Run>,
}

impl Prepared {
    pub fn new(grid: &Grid) -> Self {
        let cards = cards(grid);
        let mut hidden = vec![vec![false; usize::from(grid.cols)]; grid.rows.len()];
        for c in &cards {
            for x in c.x0..=c.x1 {
                for y in [c.y0, c.y1] {
                    let cell = &grid.rows[usize::from(y)][usize::from(x)];
                    if box_arms(&cell.symbol).is_some() {
                        hidden[usize::from(y)][usize::from(x)] = true;
                    }
                }
            }
            for y in c.y0..=c.y1 {
                hidden[usize::from(y)][usize::from(c.x0)] = true;
                hidden[usize::from(y)][usize::from(c.x1)] = true;
            }
        }
        let mut runs = Vec::new();
        for (y, row) in grid.rows.iter().enumerate() {
            #[allow(clippy::cast_possible_truncation)]
            let y16 = y as u16;
            let mut x = 0u16;
            while x < grid.cols {
                let look = row[usize::from(x)].look;
                let start = x;
                let mut text = String::new();
                let mut lines = Vec::new();
                while x < grid.cols && row[usize::from(x)].look == look {
                    let cell = &row[usize::from(x)];
                    if hidden[y][usize::from(x)] {
                        text.push(' ');
                    } else if let Some(arms) = box_arms(&cell.symbol) {
                        lines.push((x, arms));
                        text.push(' ');
                    } else {
                        text.push_str(&cell.symbol);
                    }
                    x += 1;
                }
                // Nothing to paint: no background, no lines, only blanks.
                if look.bg.is_none() && lines.is_empty() && text.trim().is_empty() {
                    continue;
                }
                runs.push(Run {
                    row: y16,
                    x: start,
                    len: x - start,
                    text,
                    look,
                    lines,
                });
            }
        }
        #[allow(clippy::cast_possible_truncation)]
        let rows = grid.rows.len() as u16;
        Self {
            cols: grid.cols,
            rows,
            cards,
            runs,
        }
    }
}

/// Paints `prep` into `rect` with cells `cw` × `ch`. `cursor`: a block drawn at that cell.
pub fn paint(
    painter: &Painter,
    rect: Rect,
    (cw, ch): (f32, f32),
    (font, bold): (&FontId, &FontId),
    prep: &Prepared,
    cursor: Option<(u16, u16)>,
) {
    let origin = rect.min;
    let cell_rect = |x: u16, y: u16| {
        Rect::from_min_size(
            Pos2::new(origin.x + f32::from(x) * cw, origin.y + f32::from(y) * ch),
            vec2(cw, ch),
        )
    };
    for c in &prep.cards {
        paint_card(painter, c, &cell_rect);
    }
    for run in &prep.runs {
        let first = cell_rect(run.x, run.row);
        let area = Rect::from_min_size(first.min, vec2(f32::from(run.len) * cw, ch));
        let look = run.look;
        if let Some(bg) = look.bg {
            painter.rect_filled(area.shrink2(vec2(0.0, 1.0)), 3.0, bg);
        }
        let line = if look.fg == theme::dark::TEXT {
            theme::dark::LINE_HI
        } else {
            look.fg.gamma_multiply(0.6)
        };
        for &(cx, arms) in &run.lines {
            draw_box(
                painter,
                cell_rect(cx, run.row),
                arms,
                Stroke::new(1.0, line),
            );
        }
        if !run.text.trim().is_empty() {
            painter.text(
                Pos2::new(first.left(), first.center().y),
                egui::Align2::LEFT_CENTER,
                &run.text,
                if look.bold { bold } else { font }.clone(),
                look.fg,
            );
            if look.underline {
                let uy = area.bottom() - 2.0;
                painter.line_segment(
                    [Pos2::new(area.left(), uy), Pos2::new(area.right(), uy)],
                    Stroke::new(1.0, look.fg.gamma_multiply(0.6)),
                );
            }
        }
    }
    if let Some((cx, cy)) = cursor
        && cy < prep.rows
    {
        painter.rect_filled(
            cell_rect(cx, cy),
            1.0,
            theme::dark::ACCENT.gamma_multiply(0.75),
        );
    }
}

/// A box as a rounded card with a header strip; accented when its border is coloured (the
/// pane with focus).
fn paint_card(painter: &Painter, c: &Card, cell_rect: &dyn Fn(u16, u16) -> Rect) {
    let tl = cell_rect(c.x0, c.y0);
    let br = cell_rect(c.x1, c.y1);
    let outer = Rect::from_min_max(
        Pos2::new(tl.center().x, tl.top()),
        Pos2::new(br.center().x, br.center().y),
    );
    let focused = ![theme::dark::TEXT, theme::dark::TEXT2, theme::dark::TEXT3].contains(&c.border);
    let stroke = if focused {
        Stroke::new(1.0, c.border.gamma_multiply(0.75))
    } else {
        Stroke::new(1.0, theme::dark::LINE)
    };
    let r = CornerRadius::same(theme::dark::R_CARD);
    painter.rect_filled(outer, r, theme::dark::BG1);
    let header = Rect::from_min_max(outer.min, Pos2::new(outer.max.x, tl.bottom()));
    painter.rect_filled(
        header,
        CornerRadius {
            nw: theme::dark::R_CARD,
            ne: theme::dark::R_CARD,
            sw: 0,
            se: 0,
        },
        if focused {
            c.border.gamma_multiply(0.10)
        } else {
            theme::dark::BG2
        },
    );
    painter.line_segment(
        [header.left_bottom(), header.right_bottom()],
        Stroke::new(1.0, theme::dark::LINE),
    );
    painter.rect_stroke(outer, r, stroke, egui::StrokeKind::Inside);
}

/// Lines from the cell's centre to the edges in `arms`; a corner with two arms is rounded.
fn draw_box(p: &Painter, cell: Rect, [up, right, down, left]: [bool; 4], stroke: Stroke) {
    let c = cell.center();
    let corner = match (up, right, down, left) {
        (false, true, true, false) => Some((cell.right_center(), cell.center_bottom())),
        (false, false, true, true) => Some((cell.left_center(), cell.center_bottom())),
        (true, true, false, false) => Some((cell.right_center(), cell.center_top())),
        (true, false, false, true) => Some((cell.left_center(), cell.center_top())),
        _ => None,
    };
    if let Some((a, b)) = corner {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn grid(lines: &[&str]) -> Grid {
        let rows: Vec<Vec<Cell>> = lines
            .iter()
            .map(|l| {
                l.chars()
                    .map(|c| Cell {
                        symbol: c.to_string(),
                        look: Look::default(),
                    })
                    .collect()
            })
            .collect();
        #[allow(clippy::cast_possible_truncation)]
        let cols = rows[0].len() as u16;
        Grid { cols, rows }
    }

    #[test]
    fn a_titled_box_is_a_card() {
        let g = grid(&["┌Title─┐ ", "│ text │ ", "└──────┘ "]);
        let c = cards(&g);
        assert_eq!(c.len(), 1);
        assert_eq!((c[0].x0, c[0].y0, c[0].x1, c[0].y1), (0, 0, 7, 2));
    }

    #[test]
    fn prepared_runs_hide_card_borders_and_skip_blanks() {
        let g = grid(&["┌Ti─┐   ", "│ab │ ─ ", "└───┘   "]);
        let p = Prepared::new(&g);
        assert_eq!(p.cards.len(), 1);
        assert_eq!(p.runs[0].text, " Ti     ");
        assert_eq!(p.runs[1].lines, vec![(6, [false, true, false, true])]);
        assert!(p.runs[1].text.starts_with(" ab "));
    }

    #[test]
    fn a_broken_box_is_not() {
        let g = grid(&["┌──────┐", "│ text  ", "└──────┘"]);
        assert_eq!(cards(&g), []);
    }

    #[test]
    fn box_characters_have_arms_and_text_does_not() {
        assert_eq!(box_arms("┌"), Some(TL));
        assert_eq!(box_arms("┼"), Some([true; 4]));
        assert_eq!(box_arms("x"), None);
        assert_eq!(box_arms("ab"), None);
    }
}
