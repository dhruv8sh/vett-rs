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
            fg: theme::TEXT,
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

/// Paints `grid` into `rect` with cells `cw` × `ch`. `cursor`: a block drawn at that cell.
pub fn paint(
    painter: &Painter,
    rect: Rect,
    (cw, ch): (f32, f32),
    font: &FontId,
    bold: &FontId,
    grid: &Grid,
    cursor: Option<(u16, u16)>,
) {
    let origin = rect.min;
    let cell_rect = |x: u16, y: usize| {
        #[allow(clippy::cast_precision_loss)]
        let top = origin.y + y as f32 * ch;
        Rect::from_min_size(Pos2::new(origin.x + f32::from(x) * cw, top), vec2(cw, ch))
    };
    let hidden = paint_cards(painter, grid, &cell_rect);
    for (y, row) in grid.rows.iter().enumerate() {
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
            let first = cell_rect(start, y);
            let run = Rect::from_min_size(first.min, vec2(f32::from(x - start) * cw, ch));
            if let Some(bg) = look.bg {
                painter.rect_filled(run.shrink2(vec2(0.0, 1.0)), 3.0, bg);
            }
            let line = if look.fg == theme::TEXT {
                theme::LINE_HI
            } else {
                look.fg.gamma_multiply(0.6)
            };
            for (cx, arms) in lines {
                draw_box(painter, cell_rect(cx, y), arms, Stroke::new(1.0, line));
            }
            if !text.trim().is_empty() {
                let id = if look.bold { bold } else { font };
                painter.text(
                    Pos2::new(first.left(), first.center().y),
                    egui::Align2::LEFT_CENTER,
                    &text,
                    id.clone(),
                    look.fg,
                );
                if look.underline {
                    let uy = run.bottom() - 2.0;
                    painter.line_segment(
                        [Pos2::new(run.left(), uy), Pos2::new(run.right(), uy)],
                        Stroke::new(1.0, look.fg.gamma_multiply(0.6)),
                    );
                }
            }
        }
    }
    if let Some((cx, cy)) = cursor
        && usize::from(cy) < grid.rows.len()
    {
        let r = cell_rect(cx, usize::from(cy));
        painter.rect_filled(r, 1.0, theme::ACCENT.gamma_multiply(0.75));
    }
}

/// Paints the grid's boxes as cards, under the text, and marks their border cells, which are
/// not drawn as characters.
fn paint_cards(
    painter: &Painter,
    grid: &Grid,
    cell_rect: &dyn Fn(u16, usize) -> Rect,
) -> Vec<Vec<bool>> {
    let cards = cards(grid);
    let mut hidden = vec![vec![false; usize::from(grid.cols)]; grid.rows.len()];
    for c in &cards {
        let tl = cell_rect(c.x0, usize::from(c.y0));
        let br = cell_rect(c.x1, usize::from(c.y1));
        let outer = Rect::from_min_max(
            Pos2::new(tl.center().x, tl.top()),
            Pos2::new(br.center().x, br.center().y),
        );
        let focused =
            c.border != theme::TEXT && c.border != theme::TEXT2 && c.border != theme::TEXT3;
        let stroke = if focused {
            Stroke::new(1.0, c.border.gamma_multiply(0.75))
        } else {
            Stroke::new(1.0, theme::LINE)
        };
        let r = CornerRadius::same(theme::R_CARD);
        painter.rect_filled(outer, r, theme::BG1);
        let header = Rect::from_min_max(outer.min, Pos2::new(outer.max.x, tl.bottom()));
        painter.rect_filled(
            header,
            CornerRadius {
                nw: theme::R_CARD,
                ne: theme::R_CARD,
                sw: 0,
                se: 0,
            },
            if focused {
                c.border.gamma_multiply(0.10)
            } else {
                theme::BG2
            },
        );
        painter.line_segment(
            [header.left_bottom(), header.right_bottom()],
            Stroke::new(1.0, theme::LINE),
        );
        painter.rect_stroke(outer, r, stroke, egui::StrokeKind::Inside);
        for x in c.x0..=c.x1 {
            for y in [c.y0, c.y1] {
                if box_arms(&grid.rows[usize::from(y)][usize::from(x)].symbol).is_some() {
                    hidden[usize::from(y)][usize::from(x)] = true;
                }
            }
        }
        for y in c.y0..=c.y1 {
            hidden[usize::from(y)][usize::from(c.x0)] = true;
            hidden[usize::from(y)][usize::from(c.x1)] = true;
        }
    }

    hidden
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
