//! Top-level drawing: tab bar, the current view, status line and any modal.

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout};
use ratatui::style::{Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Tabs};

use crate::app::{App, Modal, ViewId};
use crate::msg::Connection;
use crate::views;
use crate::widgets::modal::render_modal;

/// Global keys, for the help overlay.
pub const GLOBAL_KEYS: &[(&str, &str)] = &[
    ("1-6", "switch view (tab / shift-tab cycle)"),
    ("j/k ↑/↓", "move"),
    ("g/G", "first / last"),
    ("r", "refresh this view"),
    ("?", "this help"),
    ("q, ctrl-c", "quit"),
];

pub fn draw(app: &App, frame: &mut Frame) {
    let [tabs, body, status] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Fill(1),
        Constraint::Length(1),
    ])
    .areas(frame.area());
    let titles = ViewId::ALL
        .iter()
        .enumerate()
        .map(|(i, v)| format!("{} {}", i + 1, v.title()));
    frame.render_widget(
        Tabs::new(titles)
            .select(app.view.index())
            .highlight_style(Style::new().bold().reversed()),
        tabs,
    );
    views::draw(app, frame, body);
    frame.render_widget(status_line(app, status.width), status);
    match &app.modal {
        None => {}
        Some(Modal::Help) => draw_help(app, frame),
        Some(Modal::Confirm { dialog, .. }) => dialog.render(frame),
        Some(Modal::Picker { picker, .. }) => picker.render(frame),
        Some(Modal::Notice(notice)) => notice.render(frame),
        Some(Modal::LabelPicker { picker, .. }) => picker.render(frame),
    }
}

fn status_line(app: &App, width: u16) -> Paragraph<'static> {
    let conn = match &app.connection {
        Connection::Connected => Span::from("● connected").green(),
        Connection::Connecting => Span::from("○ connecting…").yellow(),
        Connection::Disconnected { .. } => Span::from("○ daemon disconnected").red().bold(),
    };
    let right = vec![conn, Span::from("  ? help ").dim()];
    let right_w: usize = right.iter().map(Span::width).sum();
    let room = usize::from(width).saturating_sub(right_w + 1);
    let left = match &app.status {
        Some(s) => {
            let text: String = s.text.chars().take(room).collect();
            if s.error {
                Span::from(text).red()
            } else {
                Span::from(text)
            }
        }
        None => match &app.connection {
            Connection::Disconnected { reason } => {
                Span::from(reason.chars().take(room).collect::<String>()).dim()
            }
            _ => Span::from(""),
        },
    };
    let pad = usize::from(width).saturating_sub(left.width() + right_w);
    let mut spans = vec![
        Span::from(" "),
        left,
        Span::from(" ".repeat(pad.saturating_sub(1))),
    ];
    spans.extend(right);
    Paragraph::new(Line::from(spans))
}

fn draw_help(app: &App, frame: &mut Frame) {
    let mut lines = vec![Line::from("Global".bold())];
    let row = |(k, d): &(&str, &str)| {
        Line::from(vec![
            Span::from(format!("  {k:<12}")).cyan(),
            Span::from(d.to_string()),
        ])
    };
    lines.extend(GLOBAL_KEYS.iter().map(row));
    let (heading, view_keys) = views::keys(app);
    if !view_keys.is_empty() {
        lines.push(Line::default());
        lines.push(Line::from(heading.to_string().bold()));
        lines.extend(view_keys.iter().map(row));
    }
    lines.push(Line::default());
    lines.push(Line::from("any key closes".dim()));
    render_modal(frame, " Keys ", lines, 60);
}

#[cfg(test)]
mod tests {
    use crate::app::update;
    use crate::msg::{Connection, Msg};
    use crate::testutil::*;

    #[test]
    fn tabs_and_status_line() {
        let mut app = app();
        update(&mut app, Msg::Connection(Connection::Connected));
        let screen = render(&app, 100, 20);
        for t in [
            "1 Dashboard",
            "2 Reviews",
            "3 PRs",
            "4 Builds",
            "5 Tasks",
            "6 Milestones",
        ] {
            assert!(screen.contains(t), "{t}: {screen}");
        }
        assert!(screen.contains("● connected"));
    }

    #[test]
    fn disconnected_indicator_and_error_message() {
        let mut app = app();
        update(
            &mut app,
            Msg::Connection(Connection::Disconnected {
                reason: "socket gone".into(),
            }),
        );
        let screen = render(&app, 100, 20);
        assert!(screen.contains("daemon disconnected"), "{screen}");
        assert!(screen.contains("socket gone"));
        app.error("cannot load tasks: boom");
        assert!(render(&app, 100, 20).contains("cannot load tasks: boom"));
    }

    #[test]
    fn help_lists_global_and_view_keys() {
        let mut app = app();
        update(&mut app, key('4'));
        update(&mut app, key('?'));
        let screen = render(&app, 100, 30);
        assert!(screen.contains("refresh this view"), "{screen}");
        assert!(screen.contains("cancel the selected build"));
    }
}
