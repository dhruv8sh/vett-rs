//! What the dashboard draws itself in the terminal.

use vett_sdk::ratatui::layout::{Constraint, Layout};
use vett_sdk::ratatui::style::{Style, Stylize};
use vett_sdk::ratatui::text::{Line, Span};
use vett_sdk::ratatui::widgets::{Block, Paragraph, Widget};
use vett_sdk::tui::{Cells, tone};

use crate::view::Card;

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
