//! Tasks: every task with its state, branch and worktree.

use ratatui::Frame;
use ratatui::layout::{Constraint, Rect};
use ratatui::style::Stylize;
use ratatui::widgets::Cell;

use crate::app::App;
use crate::fmt;
use crate::msg::Resource;
use crate::widgets::{ListSelection, Nav, SelectableTable, TableRow};

pub const SHOWN: &[Resource] = &[Resource::Tasks];
pub const KEYS: &[(&str, &str)] = &[];

#[derive(Debug, Default)]
pub struct TasksState {
    pub sel: ListSelection,
}

fn len(app: &App) -> usize {
    app.data.tasks.as_ref().map_or(0, Vec::len)
}

pub fn nav(app: &mut App, nav: Nav) {
    let len = len(app);
    app.tasks.sel.nav(nav, len);
}

pub fn on_loaded(app: &mut App) {
    let tasks = app.data.tasks.as_deref().unwrap_or_default();
    let keys: Vec<&str> = tasks.iter().map(|t| t.id.as_str()).collect();
    app.tasks.sel.follow(&keys);
}

/// Remembers the highlighted task so a refetch keeps the cursor on it.
pub fn remember(app: &mut App) {
    let tasks = app.data.tasks.as_deref().unwrap_or_default();
    let key = app
        .tasks
        .sel
        .selected(tasks.len())
        .map(|i| tasks[i].id.clone());
    app.tasks.sel.remember(key.as_deref());
}

pub fn draw(app: &App, frame: &mut Frame, area: Rect) {
    let tasks = app.data.tasks.as_deref().unwrap_or_default();
    let rows = tasks
        .iter()
        .map(|t| {
            TableRow::new(
                t.id.clone(),
                [
                    Cell::from(t.slug.as_str()),
                    Cell::from(t.project.as_str()),
                    Cell::from(t.status.as_str()).style(fmt::state_style(&t.status)),
                    Cell::from(t.kind.as_str()),
                    Cell::from(t.branch.as_str()),
                    Cell::from(t.worktree.as_str()).dim(),
                ],
            )
        })
        .collect();
    SelectableTable::new(
        format!(" Tasks ({}) ", tasks.len()),
        &["task", "project", "state", "kind", "branch", "worktree"],
        vec![
            Constraint::Fill(2),
            Constraint::Fill(1),
            Constraint::Length(11),
            Constraint::Length(7),
            Constraint::Fill(2),
            Constraint::Fill(3),
        ],
        rows,
    )
    .cursor(app.tasks.sel.selected(tasks.len()))
    .empty(if app.data.tasks.is_none() {
        "loading…"
    } else {
        "no tasks; create one with `trd task new`"
    })
    .render(frame, area);
}

#[cfg(test)]
mod tests {
    use crate::app::update;
    use crate::testutil::*;

    #[test]
    fn renders_tasks_with_state_branch_and_worktree() {
        let mut app = app();
        update(&mut app, key('5'));
        let screen = render(&app, 140, 12);
        assert!(screen.contains("Tasks (2)"), "{screen}");
        assert!(screen.contains("fix-login"));
        assert!(screen.contains("in_progress"));
        assert!(screen.contains("trd/fix-login"));
        assert!(screen.contains("/wt/fix-login"));
    }

    #[test]
    fn cursor_moves_within_tasks() {
        let mut app = app();
        update(&mut app, key('5'));
        update(&mut app, key('G'));
        assert_eq!(app.tasks.sel.cursor(), 1);
        update(&mut app, key('k'));
        update(&mut app, key('k'));
        assert_eq!(app.tasks.sel.cursor(), 0);
    }
}
