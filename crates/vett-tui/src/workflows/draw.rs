use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Cell, Paragraph};

use crate::app::App;
use crate::views::settings::Pane;
use crate::widgets::{PaneId, SelectableTable, TableRow};

use super::state::{PreviewMode, list_len, selected};

// Most-used keys first: on narrow terminals the tail is what gets clipped (`?` lists all keys).
const HINT: &str = "Enter switch · o edit · O $EDITOR · n save · v full · c copy · l link · p paste · i/e import/export · x del";
const HINT_UNFOCUSED: &str = "→ / l focus the list to manage workflows";
const HINT_EDIT: &str = "Ctrl+S save · Esc cancel · Ctrl+E $EDITOR · Ctrl+U clear line";
const HINT_FULL: &str = "j/k J/K PgUp/PgDn scroll · c copy · l link · e export · v/Esc back";

/// Draws Settings › Workflows into `area`.
pub fn draw(app: &App, frame: &mut Frame, area: Rect) {
    let [main, footer] = Layout::vertical([Constraint::Fill(1), Constraint::Length(1)]).areas(area);
    match app.workflows.preview {
        PreviewMode::Full => draw_json(app, frame, main),
        PreviewMode::Half => {
            // Size the list to its rows (current + saved, header, borders) but never more than
            // 40% of the page, so the JSON preview gets the remaining space.
            let rows = u16::try_from(app.workflows.saved.len() + 1).unwrap_or(u16::MAX);
            let list_h = rows
                .saturating_add(3)
                .clamp(5, (main.height * 2 / 5).max(5));
            let [list, json] =
                Layout::vertical([Constraint::Length(list_h), Constraint::Fill(1)]).areas(main);
            draw_list(app, frame, list);
            draw_json(app, frame, json);
        }
    }
    let hint = if app.workflows.editor.is_some() {
        HINT_EDIT
    } else if app.workflows.preview == PreviewMode::Full {
        HINT_FULL
    } else if app.settings.focus != Pane::Rows {
        HINT_UNFOCUSED
    } else {
        HINT
    };
    frame.render_widget(Paragraph::new(Line::from(hint).dim()), footer);
}

fn draw_list(app: &App, frame: &mut Frame, area: Rect) {
    let tabs = app.tab_config.tabs.len();
    let current_state = match &app.active_workflow {
        Some(name) => Span::from(format!("profile: {name}")).green(),
        None => Span::from("unsaved").yellow(),
    };
    let mut rows = vec![TableRow::new(
        "wf-current",
        [
            Cell::from("Current workspace"),
            Cell::from(format!("{tabs} tab(s)")),
            Cell::from(current_state),
        ],
    )];
    rows.extend(app.workflows.saved.iter().map(|w| {
        let badge = if w.tab_count.is_none() {
            Span::from("invalid").red().bold()
        } else if w.active {
            Span::from("active").green().bold()
        } else {
            Span::from("saved").cyan()
        };
        TableRow::new(
            format!("wf-{}", w.name),
            [
                Cell::from(w.name.clone()),
                Cell::from(
                    w.tab_count
                        .map_or_else(|| "?".to_string(), |n| format!("{n} tab(s)")),
                ),
                Cell::from(badge),
            ],
        )
    }));
    let title = match &app.active_workflow {
        Some(name) => format!(" Workflows (active: {name}) "),
        None => " Workflows (no active profile) ".to_string(),
    };
    let table = SelectableTable::new(
        Line::from(title),
        &["Workflow", "Tabs", "State"],
        vec![
            Constraint::Length(26),
            Constraint::Length(10),
            Constraint::Fill(1),
        ],
        rows,
    )
    .cursor(app.settings.sel.selected(list_len(app)))
    .focused(app.settings.focus == Pane::Rows);
    // While editing, the editor owns the pane's hits (wheel); list rows are not clickable.
    let table = if app.workflows.editor.is_some() {
        table
    } else {
        table.record(&app.hits, PaneId::SettingsRows, 0)
    };
    table.render(frame, area);
}

fn draw_json(app: &App, frame: &mut Frame, area: Rect) {
    if let Some(ed) = &app.workflows.editor {
        super::editor::draw(ed, app, frame, area);
        return;
    }
    let st = &app.workflows;
    let total = st.preview_json.lines().count();
    let title = format!(
        " JSON — {} · line {}/{} ",
        selected(app).label(),
        usize::from(st.preview_scroll) + 1,
        total.max(1)
    );
    let block = Block::bordered()
        .title(title)
        .border_style(Style::new().cyan());
    let lines: Vec<Line> = if st.preview_json.is_empty() {
        vec![Line::from("(loading…)".dim())]
    } else {
        st.preview_json.lines().map(tint).collect()
    };
    frame.render_widget(
        Paragraph::new(lines)
            .block(block)
            .scroll((st.preview_scroll, 0)),
        area,
    );
}

/// Byte length of the JSON string at the start of `s` (through its closing quote).
fn string_len(s: &str) -> usize {
    let mut escaped = false;
    for (i, b) in s.bytes().enumerate().skip(1) {
        match b {
            _ if escaped => escaped = false,
            b'\\' => escaped = true,
            b'"' => return i + 1,
            _ => {}
        }
    }
    s.len()
}

/// One pretty-printed JSON line with keys, strings, numbers and literals tinted.
pub(crate) fn tint(line: &str) -> Line<'static> {
    let rest = line.trim_start();
    let (indent, rest) = line.split_at(line.len() - rest.len());
    let mut spans = vec![Span::from(indent.to_string())];
    if rest.starts_with('"') {
        let (token, after) = rest.split_at(string_len(rest));
        if let Some(value) = after.strip_prefix(':') {
            spans.push(Span::styled(token.to_string(), Style::new().cyan()));
            spans.push(Span::from(":").dim());
            spans.extend(value_spans(value));
            return Line::from(spans);
        }
    }
    spans.extend(value_spans(rest));
    Line::from(spans)
}

fn value_spans(v: &str) -> Vec<Span<'static>> {
    let value = v.trim_start();
    let lead = &v[..v.len() - value.len()];
    let body = value.trim_end_matches(',');
    let tail = &value[body.len()..];
    let style = match body.chars().next() {
        Some('"') => Style::new().green(),
        Some(c) if c.is_ascii_digit() || c == '-' => Style::new().yellow(),
        Some('t' | 'f' | 'n') => Style::new().magenta(),
        _ => Style::new(),
    };
    vec![
        Span::from(lead.to_string()),
        Span::styled(body.to_string(), style),
        Span::from(tail.to_string()),
    ]
}
