//! What the dashboard draws itself in the terminal.

use vett_sdk::ratatui::layout::{Constraint, Layout, Rect};
use vett_sdk::ratatui::style::{Style, Stylize};
use vett_sdk::ratatui::text::{Line, Span};
use vett_sdk::ratatui::widgets::{Block, Paragraph, Widget};
use vett_sdk::tui::{Cells, tone};

use crate::view::{Card, Day};

const ACROSS: usize = 3;
/// The lines the cards need: two rows of them and a gap.
pub(crate) const CARDS: u16 = 9;

pub(crate) fn cards(cells: &mut Cells<'_>, cards: &[Card]) {
    let rows = cards.chunks(ACROSS);
    let areas = Layout::vertical(rows.clone().map(|_| Constraint::Length(4)))
        .spacing(1)
        .split(cells.area);
    for (row, area) in rows.zip(areas.iter()) {
        let across = Layout::horizontal([Constraint::Fill(1); ACROSS]).spacing(1);
        for (card, area) in row.iter().zip(across.split(*area).iter()) {
            let style = Style::new().fg(tone(card.tone.unwrap_or_default()));
            let title = Span::styled(format!(" {} ", card.title), style.bold());
            Paragraph::new(vec![
                Line::styled(card.value.clone(), style.bold()),
                Line::from(card.subtitle.clone()).dim(),
            ])
            .block(Block::bordered().border_style(style).title(title))
            .render(*area, cells.buf);
        }
    }
}

/// The columns a date (`MM-DD`) takes, with a gap.
const DATE: usize = 6;
const EIGHTHS: [&str; 9] = [" ", "▁", "▂", "▃", "▄", "▅", "▆", "▇", "█"];

/// A bar for each day over its date, with the amount of the highest above it. The newest days
/// show when there is no room for all.
pub(crate) fn cost(cells: &mut Cells<'_>, days: &[Day]) {
    let area = cells.area;
    let (width, height) = (usize::from(area.width), usize::from(area.height));
    let days = &days[days.len().saturating_sub(width)..];
    if days.is_empty() || height < 3 {
        return;
    }
    let each = (width / days.len()).min(12);
    // A gap between bars, where there is room for one.
    let bar = if each > 1 { (each - 1).min(6) } else { 1 };
    let room = height - 2;
    let top = days.iter().map(|d| d.cost).fold(0.0, f64::max);
    let every = DATE.div_ceil(each);
    // Everything is inside `area`, which is at most as large as a screen.
    let at = |x: usize, y: usize, wide: usize| {
        let cell = |v: usize| u16::try_from(v).unwrap_or(u16::MAX);
        let wanted = Rect::new(area.x + cell(x), area.y + cell(y), cell(wide), 1);
        wanted.intersection(area)
    };
    let text = |cells: &mut Cells<'_>, x: usize, y: usize, text: &str, style: Style| {
        let wide = text.chars().count();
        let x = x.min(width.saturating_sub(wide));
        Span::styled(text.to_owned(), style).render(at(x, y, wide), cells.buf);
    };
    let mut labelled = false;
    for (i, day) in days.iter().enumerate() {
        let x = i * each;
        let share = if top > 0.0 { day.cost / top } else { 0.0 };
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            clippy::cast_precision_loss,
            reason = "at most the height of a screen"
        )]
        let filled = (share.clamp(0.0, 1.0) * (room * 8) as f64).round() as usize;
        // A day that cost anything shows.
        let filled = filled.max(usize::from(day.cost > 0.0));
        let green = Style::new().fg(tone("success"));
        for line in 0..room {
            let part = filled.saturating_sub(line * 8).min(8);
            if part > 0 {
                text(
                    cells,
                    x,
                    height - 2 - line,
                    &EIGHTHS[part].repeat(bar),
                    green,
                );
            }
        }
        if (days.len() - 1 - i).is_multiple_of(every) {
            text(cells, x, height - 1, &day.date, Style::new().dim());
        }
        if !labelled && day.cost > 0.0 && day.cost >= top {
            labelled = true;
            text(cells, x, 0, &day.amount, Style::new().bold());
        }
    }
}
