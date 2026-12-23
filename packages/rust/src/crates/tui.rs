//! The highlighted crate in the terminal.

use serde_json::Value;
use vett_sdk::ratatui::style::Stylize;
use vett_sdk::ratatui::text::{Line, Span};
use vett_sdk::ratatui::widgets::{Paragraph, Widget, Wrap};
use vett_sdk::tui::{Cells, tone};
use vett_ui::{s, truthy};

pub(super) fn draw(cells: &mut Cells<'_>, r: &Value) {
    let description = s(&r["description"]);
    let description = if truthy(&r["broken"]) {
        Line::from(description).fg(tone("danger"))
    } else if description.is_empty() {
        Line::from("no description").dim()
    } else {
        Line::from(description)
    };
    let lines = vec![
        Line::from(vec![
            Span::from(super::view::name(r)).bold(),
            Span::from("  "),
            Span::from(s(&r["version"])).fg(tone("accent")),
        ]),
        Line::from(format!("{} · {}", s(&r["project"]), s(&r["location"]))).dim(),
        Line::default(),
        description,
        Line::default(),
        Line::from(s(&r["path"])).dim(),
    ];
    Paragraph::new(lines)
        .wrap(Wrap { trim: true })
        .render(cells.area, cells.buf);
}
