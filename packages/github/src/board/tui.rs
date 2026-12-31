//! The columns in the terminal: as many as fit, those around the highlighted item.

use serde_json::{Value, json};
use vett_sdk::protocol::ViewContext;
use vett_sdk::ratatui::buffer::Buffer;
use vett_sdk::ratatui::layout::{Constraint, Layout, Rect};
use vett_sdk::ratatui::style::{Modifier, Style};
use vett_sdk::ratatui::text::Span;
use vett_sdk::ratatui::widgets::{Block, Widget};
use vett_sdk::tui::{Cells, tone};
use vett_ui::s;

use super::shown::{Card, Column, Shown};
use super::view::clicked;

/// The least a column needs, borders and all.
const WIDTH: u16 = 24;
/// The lines of a card: two of its title, and one about it.
const CARD: u16 = 3;

/// Where the columns and cards are, as drawn last.
struct Place {
    /// The first column shown, and how many are.
    first: usize,
    count: usize,
    /// The first card shown in each column.
    tops: Vec<usize>,
}

fn width(text: &str) -> usize {
    Span::raw(text).width()
}

/// `text` over at most `lines` lines of `max` cells, broken at spaces where it can be; what
/// does not fit ends in `…`.
fn wrap(text: &str, max: usize, lines: usize) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut rest = text.trim();
    while !rest.is_empty() && out.len() < lines && max > 0 {
        if width(rest) <= max {
            out.push(rest.to_owned());
            break;
        }
        let last = out.len() + 1 == lines;
        let room = if last { max - 1 } else { max };
        let mut end = 0;
        for (i, c) in rest.char_indices() {
            let next = i + c.len_utf8();
            if width(&rest[..next]) > room {
                break;
            }
            end = next;
        }
        if end == 0 && !last {
            break;
        }
        if last {
            out.push(format!("{}…", rest[..end].trim_end()));
            break;
        }
        // A word is cut only when it is alone on its line.
        if !rest[end..].starts_with(' ')
            && let Some(space) = rest[..end].rfind(' ').filter(|at| *at > 0)
        {
            end = space;
        }
        out.push(rest[..end].trim_end().to_owned());
        rest = rest[end..].trim_start();
    }
    out
}

/// What fits of each column in `height` lines.
fn fits(height: u16) -> usize {
    usize::from(height.saturating_sub(2) / CARD).max(1)
}

/// Where everything goes: as in `memory`, moved so that a card highlighted since shows, and
/// `turned` lines of the wheel on in the highlighted card's column.
fn place(cells: &mut Cells<'_>, b: &Shown<'_>) -> Place {
    let count = usize::from((cells.area.width / WIDTH).max(1)).min(b.columns.len());
    let fits = fits(cells.area.height);
    let last = |c: &Column<'_>| c.cards.len().saturating_sub(fits);
    let number = |v: &Value| {
        v.as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .unwrap_or(0)
    };
    let mut first = number(&cells.memory["first"]);
    // By name: the columns come and go.
    let mut tops: Vec<usize> = b
        .columns
        .iter()
        .map(|c| number(&cells.memory["tops"][c.title()]).min(last(c)))
        .collect();
    let on = b.at.map(|(c, i)| b.columns[c].cards[i].id);
    let size = json!([cells.area.width, cells.area.height]);
    let place = json!([on, b.at, size]);
    if let Some((c, i)) = b.at {
        // Only when it moved: else the wheel could not turn it out of sight.
        if cells.memory.get("at") != Some(&place) {
            first = first.clamp((c + 1).saturating_sub(count), c);
            tops[c] = tops[c].clamp((i + 1).saturating_sub(fits), i);
        }
        let turned = cells.wheel();
        if turned > 0.0 {
            tops[c] = (tops[c] + 1).min(last(&b.columns[c]));
        } else if turned < 0.0 {
            tops[c] = tops[c].saturating_sub(1);
        }
    }
    first = first.min(b.columns.len() - count);
    let named: Value = b
        .columns
        .iter()
        .zip(&tops)
        .map(|(c, top)| (c.title().to_owned(), json!(top)))
        .collect::<serde_json::Map<_, _>>()
        .into();
    cells.memory.insert("at".into(), place);
    cells.memory.insert("first".into(), json!(first));
    cells.memory.insert("tops".into(), named);
    Place { first, count, tops }
}

/// Draws the columns; answers with what a click does.
pub(super) fn draw(cells: &mut Cells<'_>, view: &ViewContext, b: &Shown<'_>) -> Value {
    for key in ["at", "first", "tops"] {
        cells.memory.entry(key).or_insert(Value::Null);
    }
    if cells.area.is_empty() {
        return Value::Null;
    }
    let p = place(cells, b);
    let areas = Layout::horizontal(vec![Constraint::Fill(1); p.count]).split(cells.area);
    let mut effects = Value::Null;
    let clicks: Vec<(u16, u16)> = cells.clicks().collect();
    for (at, area) in (p.first..).zip(areas.iter()) {
        let column = &b.columns[at];
        let inside = frame(cells.buf, *area, column, at, &p, b);
        let mut y = inside.top();
        for (i, card) in column.cards.iter().enumerate().skip(p.tops[at]) {
            let area = Rect::new(inside.x, y, inside.width, CARD).intersection(inside);
            if area.is_empty() {
                break;
            }
            y += CARD;
            draw_card(cells.buf, area, card, b.at == Some((at, i)));
            if clicks.iter().any(|(x, y)| area.contains((*x, *y).into())) {
                effects = clicked(view, card.id);
            }
        }
    }
    effects
}

/// The border and title of `column`, with how much of it and of the board is out of sight.
fn frame(
    buf: &mut Buffer,
    area: Rect,
    column: &Column<'_>,
    at: usize,
    p: &Place,
    b: &Shown<'_>,
) -> Rect {
    let color = Style::new().fg(tone(&column.tone));
    let on = b.at.is_some_and(|(c, _)| c == at);
    let left = if at == p.first && at > 0 { "‹" } else { "" };
    let more = at + 1 == p.first + p.count && at + 1 < b.columns.len();
    let right = if more { "›" } else { "" };
    let count = column.cards.len();
    let room = usize::from(area.width).saturating_sub(6 + count.to_string().len() + 2);
    let name = wrap(column.title(), room, 1).pop().unwrap_or_default();
    let mut block = Block::bordered()
        .border_style(if on {
            color
        } else {
            Style::new().add_modifier(Modifier::DIM)
        })
        .title(Span::styled(
            format!("{left} {name} {count} {right}"),
            color.add_modifier(Modifier::BOLD),
        ));
    let inside = block.inner(area);
    let top = p.tops[at];
    let below = count.saturating_sub(top + usize::from(inside.height.div_ceil(CARD)));
    let hidden = match (top, below) {
        (0, 0) => String::new(),
        (0, n) => format!(" ↓{n} "),
        (n, 0) => format!(" ↑{n} "),
        (up, down) => format!(" ↑{up} ↓{down} "),
    };
    if !hidden.is_empty() {
        block = block.title_bottom(hidden);
    }
    block.render(area, buf);
    inside
}

fn draw_card(buf: &mut Buffer, area: Rect, card: &Card<'_>, on: bool) {
    let r = card.row;
    let max = usize::from(area.width.saturating_sub(2));
    let number = format!("#{} ", s(&r["number"]));
    let title = wrap(&format!("{number}{}", s(&r["title"])), max, 2);
    let bold = if on {
        Style::new().add_modifier(Modifier::BOLD)
    } else {
        Style::new()
    };
    let lines = u16::try_from(title.len()).unwrap_or(1);
    for (y, line) in (area.top()..area.bottom()).zip(&title) {
        buf.set_stringn(area.x + 1, y, line, max, bold);
    }
    if let Some(first) = title.first().filter(|l| l.starts_with(&number)) {
        let shown = &first[..number.len()];
        buf.set_stringn(area.x + 1, area.y, shown, max, bold.fg(tone("accent")));
    }
    if area.height > lines {
        let (about, style) = if card.moving {
            ("moving…".to_owned(), Style::new().fg(tone("info")))
        } else {
            (about(r), Style::new().add_modifier(Modifier::DIM))
        };
        let about = wrap(&about, max, 1).pop().unwrap_or_default();
        buf.set_stringn(area.x + 1, area.y + lines, about, max, style);
    }
    if on {
        for y in area.top()..area.bottom().min(area.y + lines + 1) {
            buf.set_string(area.x, y, "▌", Style::new().fg(tone("accent")));
        }
    }
}

/// `blocked · P1 · ann · bug`.
fn about(r: &Value) -> String {
    let blocked = if s(&r["blocked_by"]).is_empty() {
        String::new()
    } else {
        "blocked".to_owned()
    };
    let parts = [blocked, s(&r["priority"]), s(&r["who"]), s(&r["labels"])];
    let parts: Vec<String> = parts.into_iter().filter(|p| !p.is_empty()).collect();
    parts.join(" · ")
}

#[cfg(test)]
mod tests {
    use super::wrap;

    #[test]
    fn titles_break_at_spaces_and_end_in_an_ellipsis() {
        assert_eq!(wrap("short", 10, 2), ["short"]);
        assert_eq!(wrap("one two three", 8, 2), ["one two", "three"]);
        assert_eq!(wrap("one two three four", 8, 2), ["one two", "three f…"]);
        assert_eq!(wrap("abcdefghij", 4, 2), ["abcd", "efg…"]);
        assert_eq!(wrap("世界世界", 4, 1), ["世…"]);
        assert!(wrap("x", 0, 2).is_empty() && wrap("", 5, 2).is_empty());
    }
}
