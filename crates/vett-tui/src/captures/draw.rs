use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Cell, Paragraph};
use vett_client::trace::human_size;

use crate::app::App;
use crate::views::settings::Pane;
use crate::widgets::{PaneId, SelectableTable, TableRow};

use super::{list_len, selected};

/// Most steps the preview lists (the JSON has them all).
const MAX_STEPS_SHOWN: usize = 30;

/// The summary lines above the JSON in the preview: metadata, then the reproduction steps.
pub(super) fn summary_lines(l: &vett_client::trace::LoadedCapture) -> Vec<String> {
    let s = &l.summary;
    let kinds: Vec<String> = l
        .event_counts
        .iter()
        .map(|(k, n)| format!("{k}={n}"))
        .collect();
    let mut out = vec![
        format!("path:    {}", s.path.display()),
        format!("created: {}", s.created),
        format!(
            "note:    {} · {} · tab {}",
            s.note.as_deref().unwrap_or("-"),
            s.surface,
            s.active_tab.as_deref().unwrap_or("-")
        ),
        format!("events:  {} ({})", s.events, kinds.join(" ")),
        format!("size:    {}", human_size(s.size_bytes)),
    ];
    if l.steps.is_empty() {
        out.push("steps:   (none recorded)".to_string());
    } else {
        out.push(format!(
            "steps:   {} (vett capture repro --minimize)",
            l.steps.len()
        ));
        for (i, st) in l.steps.iter().take(MAX_STEPS_SHOWN).enumerate() {
            out.push(format!("  {}. {st}", i + 1));
        }
        if l.steps.len() > MAX_STEPS_SHOWN {
            out.push(format!("  … {} more", l.steps.len() - MAX_STEPS_SHOWN));
        }
    }
    out.push("── JSON ──".to_string());
    out
}

const HINT: &str =
    "c path · y JSON · m model prompt · o open · r reveal · x delete · v full · Enter actions";
const HINT_UNFOCUSED: &str = "→ / l focus the list to browse bug reports";
const HINT_FULL: &str = "j/k J/K PgUp/PgDn scroll · c/y/m copy · o open · v/Esc back";

/// Draws Settings › Bug reports into `area` from cached state only.
pub fn draw(app: &App, frame: &mut Frame, area: Rect) {
    let [main, footer] = Layout::vertical([Constraint::Fill(1), Constraint::Length(1)]).areas(area);
    let full = app.settings.captures.full;
    if full {
        draw_preview(app, frame, main);
    } else {
        let list_h = u16::try_from(list_len(app).max(1) + 3)
            .unwrap_or(u16::MAX)
            .clamp(5, (main.height * 2 / 5).max(5));
        let [list, preview] =
            Layout::vertical([Constraint::Length(list_h), Constraint::Fill(1)]).areas(main);
        draw_list(app, frame, list);
        draw_preview(app, frame, preview);
    }
    let hint = if full {
        HINT_FULL
    } else if app.settings.focus == Pane::Rows {
        HINT
    } else {
        HINT_UNFOCUSED
    };
    frame.render_widget(Paragraph::new(Line::from(hint).dim()), footer);
}

fn draw_list(app: &App, frame: &mut Frame, area: Rect) {
    let rows: Vec<TableRow> = app
        .settings
        .captures
        .list
        .iter()
        .map(|c| {
            TableRow::new(
                c.name.clone(),
                [
                    Cell::from(c.created.clone()),
                    Cell::from(c.note.clone().unwrap_or_else(|| "-".into())),
                    Cell::from(c.surface.clone()),
                    Cell::from(c.active_tab.clone().unwrap_or_else(|| "-".into())),
                    Cell::from(c.events.to_string()),
                    Cell::from(human_size(c.size_bytes)),
                ],
            )
        })
        .collect();
    SelectableTable::new(
        Line::from(format!(" Bug reports ({}) ", list_len(app))),
        &["Time", "Note", "Surface", "Tab", "Events", "Size"],
        vec![
            Constraint::Length(20),
            Constraint::Fill(1),
            Constraint::Length(8),
            Constraint::Length(14),
            Constraint::Length(7),
            Constraint::Length(9),
        ],
        rows,
    )
    .empty("no bug reports yet: press `!` to capture one")
    .cursor(app.settings.sel.selected(list_len(app)))
    .focused(app.settings.focus == Pane::Rows)
    .record(&app.hits, PaneId::SettingsRows, 0)
    .render(frame, area);
}

fn draw_preview(app: &App, frame: &mut Frame, area: Rect) {
    let st = &app.settings.captures;
    let title = selected(app).map_or_else(|| " Preview ".to_string(), |s| format!(" {} ", s.name));
    let block = Block::bordered()
        .title(title)
        .border_style(Style::new().cyan());
    let rows = usize::from(area.height.saturating_sub(2));
    let lines: Vec<Line> = match &st.preview {
        None => vec![Line::from("(select a bug report)".dim())],
        Some(Err(e)) => vec![Line::from(Span::from(e.clone()).red())],
        Some(Ok(l)) => {
            let summary = summary_lines(l);
            summary
                .into_iter()
                .map(|l| Line::from(l).dim())
                .chain(l.json.lines().map(crate::workflows::tint))
                .skip(st.scroll)
                .take(rows)
                .collect()
        }
    };
    frame.render_widget(Paragraph::new(lines).block(block), area);
}
