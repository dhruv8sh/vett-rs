//! How far the highlighted milestone is, in the terminal.

use vett_sdk::ratatui::layout::{Constraint, Layout, Rect};
use vett_sdk::ratatui::style::{Style, Stylize};
use vett_sdk::ratatui::text::{Line, Span};
use vett_sdk::ratatui::widgets::{Block, Paragraph, Widget};
use vett_sdk::tui::{Cells, tone};

use super::view::Progress;

/// The lines it needs.
pub(super) const HEIGHT: u16 = 5;

pub(super) fn draw(cells: &mut Cells<'_>, p: &Progress) {
    let areas = Layout::horizontal(vec![Constraint::Fill(1); p.numbers.len() + 1])
        .spacing(1)
        .split(cells.area);
    let mut tile = |area: Rect, title: &str, style: Style, lines: Vec<Line<'_>>| {
        let title = Span::styled(format!(" {title} "), style.bold());
        Paragraph::new(lines)
            .block(Block::bordered().border_style(style).title(title))
            .render(area, cells.buf);
    };
    for (n, area) in p.numbers.iter().zip(areas.iter()) {
        let style = Style::new().fg(tone(n.tone.unwrap_or_default()));
        let value = Line::styled(n.value.as_str(), style.bold());
        tile(
            *area,
            n.title,
            style,
            vec![value, Line::from(n.about.as_str()).dim()],
        );
    }
    if let Some(area) = areas.last() {
        let width = usize::from(area.width.saturating_sub(2));
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            clippy::cast_precision_loss,
            reason = "within 0..=width"
        )]
        let done = (p.done * width as f64).round() as usize;
        let bar = Line::from(vec![
            Span::from("█".repeat(done)),
            Span::from("░".repeat(width.saturating_sub(done))).dim(),
        ]);
        let percent = Line::from(p.percent()).bold();
        tile(*area, "progress", Style::new(), vec![percent, bar]);
    }
}
