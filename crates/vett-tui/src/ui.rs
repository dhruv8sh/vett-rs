//! Top-level drawing: tab bar, the current view, status line and any modal.

use crossterm::event::KeyCode;
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Tabs};

use crate::app::{App, Modal};
use crate::msg::Connection;
use crate::theme;
use crate::views;
use crate::widgets::modal::{Button, render_scrolling_lines};
use crate::widgets::{ModalHit, Scroll};

/// Global keys, for the help overlay.
pub const GLOBAL_KEYS: &[(&str, &str)] = &[
    (
        "1-9 / 10+ / 0",
        "switch tab by number (auto-waits for 10+ when >9 tabs; 0 opens switcher)",
    ),
    (
        "/",
        "filter the focused list (any column, labels, milestone)",
    ),
    ("  enter", "keep the filter and move in the matching rows"),
    (
        "  esc",
        "clear the filter (keys type into it until enter/esc)",
    ),
    ("j/k ↑/↓", "move"),
    ("g/G", "first / last"),
    ("r", "refresh this view"),
    ("F", "focus repos for this session (empty = all)"),
    ("T", "save view as custom tab (with condition picker)"),
    ("E", "rename / edit custom tab"),
    ("X", "delete custom tab (active or pick)"),
    ("W", "workflows (copy, paste, export, import, switch)"),
    ("!", "capture bug bundle (UI trace + network + snapshot)"),
    ("Z", "browse saved bug reports (copy, open, repro steps)"),
    ("?", "this help"),
    ("q, ctrl-c", "quit"),
];

/// Mouse actions, for the help overlay.
pub const MOUSE_KEYS: &[(&str, &str)] = &[
    (
        "click",
        "a tab: switch; a row: focus its pane and select it",
    ),
    ("double-click", "a row: same as enter"),
    ("click [ ]", "check / uncheck the row"),
    (
        "click [key]",
        "a dialog button: same as the key (still asks first)",
    ),
    ("wheel", "scroll the list, log or dialog under the pointer"),
];

/// Draws the app and records what it drew where in [`App::hits`] for the mouse.
pub fn draw(app: &App, frame: &mut Frame) {
    // Under a modal nothing but the modal is hovered.
    app.hits.reset(app.pointer.filter(|_| app.modal.is_none()));
    let (tabs, body, status) = if app.is_focused() {
        let [focus_bar, tabs, body, status] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Fill(1),
            Constraint::Length(1),
        ])
        .areas(frame.area());
        let labels = app.focused_labels().join(", ");
        let line = Line::from(vec![
            Span::from(" Focus: ").cyan().bold(),
            Span::from(labels).bold(),
            Span::from("  (F to change)").dim(),
        ]);
        frame.render_widget(Paragraph::new(line), focus_bar);
        (tabs, body, status)
    } else {
        let [tabs, body, status] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Fill(1),
            Constraint::Length(1),
        ])
        .areas(frame.area());
        (tabs, body, status)
    };
    let resolved_tabs = app.tabs();
    let titles: Vec<String> = resolved_tabs
        .iter()
        .enumerate()
        .map(|(i, t)| {
            let prefix = match t.shortcut {
                Some(sc) => format!("{sc} "),
                None => format!("{} ", i + 1),
            };
            if t.is_custom() {
                format!("{prefix}*{}", t.title)
            } else {
                format!("{prefix}{}", t.title)
            }
        })
        .collect();
    // `Tabs` draws ` title ` per tab, a one-cell divider between.
    let mut x = tabs.x;
    for (i, t) in titles.iter().enumerate() {
        let w = u16::try_from(Span::from(t.as_str()).width()).unwrap_or(u16::MAX) + 2;
        let area = Rect::new(x, tabs.y, w, 1).intersection(tabs);
        if !area.is_empty() {
            app.hits.tab(area, i);
        }
        x = x.saturating_add(w + 1);
    }
    frame.render_widget(
        Tabs::new(titles)
            .select(app.active_tab_index())
            .highlight_style(Style::new().bold().reversed()),
        tabs,
    );
    views::draw(app, frame, body);
    frame.render_widget(status_line(app, status.width), status);
    let modal = match &app.modal {
        None => None,
        Some(Modal::Help(scroll)) => Some(draw_help(app, frame, scroll)),
        Some(Modal::Confirm { dialog, .. }) => Some(dialog.render(frame)),
        Some(Modal::Picker { picker, .. }) => Some(picker.render(frame)),
        Some(Modal::Notice(notice)) => Some(notice.render(frame)),
        Some(Modal::CaptureSaved(d)) => Some(d.dialog.render(frame)),
        Some(
            Modal::Input { dialog, .. }
            | Modal::LinkInput { dialog, .. }
            | Modal::GraphInput { dialog, .. }
            | Modal::CaptureInput(dialog)
            | Modal::WorkflowInput { dialog, .. },
        ) => Some(dialog.render(frame)),
        Some(Modal::SaveTabForm(form)) => {
            Some(crate::tabs::render_save_tab_form(form, app.view, frame))
        }
        Some(
            Modal::LabelPicker { picker, .. }
            | Modal::FocusProjects(picker)
            | Modal::TabQueryPicker { picker, .. }
            | Modal::TabRepoPicker { picker, .. },
        ) => Some(picker.render(frame)),
        Some(Modal::Launch(form)) => Some(crate::views::launch::render(form, frame)),
        Some(Modal::ReviewStart(form)) => Some(crate::views::review_start::render(form, frame)),
        Some(Modal::NewTask(form)) => Some(crate::views::new_task::render(form, frame, app.now)),
        Some(Modal::Author(form)) => Some(crate::views::author::render(form, frame, app.now)),
    };
    if let Some(hit) = modal {
        if let Some(p) = app.pointer
            && let Some((row, _)) = hit.options.iter().find(|(r, _)| r.contains(p))
        {
            theme::paint_hover(frame.buffer_mut(), *row);
        }
        app.hits.modal(hit);
    }
}

/// A newer vett release, or a restart waiting on the updated binary, for the status line.
fn update_hint(status: &vett_api::StatusDto) -> Option<String> {
    if status.restart_pending {
        return Some("⟳ restart pending  ".to_string());
    }
    status
        .update
        .as_ref()
        .map(|u| format!("↑ vett {} (`vett update`)  ", u.latest))
}

fn status_line(app: &App, width: u16) -> Paragraph<'static> {
    let conn = match &app.connection {
        Connection::Connected => Span::from("● connected").green(),
        Connection::Connecting => Span::from("○ connecting…").yellow(),
        Connection::Disconnected { .. } => Span::from("○ daemon disconnected").red().bold(),
    };
    let mut right = Vec::new();
    if let Some(hint) = app.data.status.as_ref().and_then(update_hint) {
        right.push(Span::from(hint).magenta());
    }
    if app
        .data
        .status
        .as_ref()
        .is_some_and(|s| s.keep_awake.active)
    {
        right.push(Span::from("☕ ").yellow());
    }
    let focus_hint = if app.is_focused() {
        Span::from(format!("  [F] focus ({})", app.focused_projects.len())).cyan()
    } else {
        Span::from("  [F] focus").dim()
    };
    right.extend([
        conn,
        focus_hint,
        Span::from("  Z bugs").dim(),
        Span::from("  ? help ").dim(),
    ]);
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
            _ => app.last_capture.as_ref().map_or_else(
                || Span::from(""),
                |p| {
                    let full = format!("bug report: {}", p.display());
                    let skip = full.chars().count().saturating_sub(room);
                    Span::from(full.chars().skip(skip).collect::<String>()).dim()
                },
            ),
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

fn draw_help(app: &App, frame: &mut Frame, scroll: &Scroll) -> ModalHit {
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
    lines.push(Line::from("Mouse".bold()));
    lines.extend(MOUSE_KEYS.iter().map(row));
    lines.push(Line::default());
    lines.push(Line::from("any key closes; the wheel scrolls".dim()));
    render_scrolling_lines(
        frame,
        Line::from(" Keys "),
        lines,
        &[Button::new(
            "esc",
            "close",
            KeyCode::Esc,
            Style::new().green(),
        )],
        Style::new().yellow(),
        scroll,
        frame.area().width.saturating_sub(4).clamp(20, 72),
    )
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
            "7 Worktrees",
        ] {
            assert!(screen.contains(t), "{t}: {screen}");
        }
        assert!(screen.contains("● connected"));
        assert!(!screen.contains('☕'), "{screen}");
    }

    #[test]
    fn the_status_line_shows_a_cup_while_the_machine_is_kept_awake() {
        let mut app = app();
        let mut status = status();
        status.keep_awake.active = true;
        status.keep_awake.reason = Some("1 review running".into());
        update(&mut app, Msg::Loaded(crate::msg::Loaded::Status(status)));
        let screen = render(&app, 100, 20);
        assert!(screen.contains('☕'), "{screen}");
    }

    #[test]
    fn the_status_line_hints_a_new_release_and_a_pending_restart() {
        let mut app = app();
        let mut status = status();
        status.update = Some(Box::new(vett_api::UpdateDto {
            current: "0.2.0".into(),
            latest: "0.3.0".into(),
            tag: "v0.3.0".into(),
            notes_url: "https://example.com".into(),
        }));
        update(
            &mut app,
            Msg::Loaded(crate::msg::Loaded::Status(status.clone())),
        );
        let screen = render(&app, 120, 20);
        assert!(screen.contains("vett 0.3.0 (`vett update`)"), "{screen}");
        status.restart_pending = true;
        update(&mut app, Msg::Loaded(crate::msg::Loaded::Status(status)));
        let screen = render(&app, 120, 20);
        assert!(screen.contains("restart pending"), "{screen}");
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
        let screen = render(&app, 100, 50);
        for text in [
            "filter the focused list",
            "double-click",
            "check / uncheck the row",
            "[esc close]",
        ] {
            assert!(screen.contains(text), "{text}: {screen}");
        }
    }
}
