//! Tasks: every task with its state, branch and worktree.

use std::collections::HashMap;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Frame;
use ratatui::layout::{Constraint, Rect};
use ratatui::style::Stylize;
use ratatui::widgets::Cell;

use crate::app::App;
use crate::effect::Effect;
use crate::fmt;
use crate::msg::Resource;
use vett_api::TaskDto;

use crate::widgets::{Filter, ListSelection, Nav, PaneId, SelectableTable, TableRow};

pub const SHOWN: &[Resource] = &[Resource::Tasks];
pub const KEYS: &[(&str, &str)] = &[
    ("l", "launch claude for the task in a new terminal window"),
    ("n", "new task (then launch, optionally)"),
    (
        "p",
        "open the task's pull request (the agent drafts it; asks before pushing)",
    ),
    (
        "  space",
        "in the new task form's base: default branch / auto (the agent picks) / a branch",
    ),
    ("  @", "in the prompt: complete a file of the worktree"),
    ("  ctrl-f", "in the launch form: pick several files"),
    (
        "  alt-enter",
        "in the prompt: new line (ctrl-j too); enter launches",
    ),
];

/// `l` launches, `n` creates.
pub fn on_key(app: &mut App, key: KeyEvent) -> Option<Vec<Effect>> {
    if key
        .modifiers
        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
    {
        return None;
    }
    match key.code {
        KeyCode::Char('l') => {
            let tasks = visible(app);
            let task = app
                .tasks
                .sel
                .selected(tasks.len())
                .map(|i| tasks[i].clone());
            if let Some(task) = task {
                return Some(super::launch::open(app, &task));
            }
            app.error("no task selected");
            Some(Vec::new())
        }
        KeyCode::Char('p') => {
            let tasks = visible(app);
            let task = app
                .tasks
                .sel
                .selected(tasks.len())
                .map(|i| tasks[i].clone());
            if let Some(task) = task {
                return Some(super::author::open_pr(app, &task));
            }
            app.error("no task selected");
            Some(Vec::new())
        }
        KeyCode::Char('n') => {
            let tasks = visible(app);
            let project = app
                .tasks
                .sel
                .selected(tasks.len())
                .map(|i| tasks[i].project.clone());
            super::new_task::open(app, project);
            Some(Vec::new())
        }
        _ => None,
    }
}

/// The permission mode of each task's latest launch among the events seen, by task id.
fn launches(app: &App) -> HashMap<&str, &str> {
    let mut out = HashMap::new();
    // Newest first: the first one seen per task wins.
    for e in app.events.iter().filter(|e| e.kind == "task.launched") {
        if let (Some(task), Some(mode)) = (
            e.payload.get("task").and_then(serde_json::Value::as_str),
            e.payload.get("mode").and_then(serde_json::Value::as_str),
        ) {
            out.entry(task).or_insert(mode);
        }
    }
    out
}

#[derive(Debug, Default)]
pub struct TasksState {
    /// Over [`visible`].
    pub sel: ListSelection,
    pub filter: Filter,
}

/// The texts `/` matches: every column.
fn fields(t: &TaskDto) -> [&str; 6] {
    [
        &t.slug,
        &t.project,
        &t.status,
        &t.kind,
        &t.branch,
        &t.worktree,
    ]
}

/// The tasks the filter lets through, in order.
pub fn visible(app: &App) -> Vec<&TaskDto> {
    let tasks = app.data.tasks.as_deref().unwrap_or_default();
    tasks
        .iter()
        .filter(|t| app.tasks.filter.matches(fields(t)))
        .collect()
}

fn len(app: &App) -> usize {
    visible(app).len()
}

pub fn nav(app: &mut App, nav: Nav) {
    let len = len(app);
    app.tasks.sel.nav(nav, len);
}

pub fn on_loaded(app: &mut App) {
    let keys: Vec<String> = visible(app).iter().map(|t| t.id.clone()).collect();
    let keys: Vec<&str> = keys.iter().map(String::as_str).collect();
    app.tasks.sel.follow(&keys);
}

/// Remembers the highlighted task so a refetch keeps the cursor on it.
pub fn remember(app: &mut App) {
    let tasks = visible(app);
    let key = app
        .tasks
        .sel
        .selected(tasks.len())
        .map(|i| tasks[i].id.clone());
    app.tasks.sel.remember(key.as_deref());
}

pub fn draw(app: &App, frame: &mut Frame, area: Rect) {
    let tasks = visible(app);
    let total = app.data.tasks.as_ref().map_or(0, Vec::len);
    let filter = &app.tasks.filter;
    let launched = launches(app);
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
                    match launched.get(t.id.as_str()) {
                        Some(&"bypassPermissions") => Cell::from("bypass").red(),
                        Some(mode) => Cell::from(*mode).green(),
                        None => Cell::from(""),
                    },
                    Cell::from(t.branch.as_str()),
                    Cell::from(t.worktree.as_str()).dim(),
                ],
            )
        })
        .collect();
    SelectableTable::new(
        format!(
            " Tasks ({}){} ",
            filter.count(tasks.len(), total),
            filter.suffix()
        ),
        &[
            "task", "project", "state", "kind", "launched", "branch", "worktree",
        ],
        vec![
            Constraint::Fill(2),
            Constraint::Fill(1),
            Constraint::Length(11),
            Constraint::Length(7),
            Constraint::Length(11),
            Constraint::Fill(2),
            Constraint::Fill(3),
        ],
        rows,
    )
    .cursor(app.tasks.sel.selected(tasks.len()))
    .record(&app.hits, PaneId::Tasks, 0)
    .empty(if app.data.tasks.is_none() {
        "loading…"
    } else if filter.is_active() {
        crate::widgets::filter::NO_MATCH
    } else {
        "no tasks; n creates one (or `vett task new`)"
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
        assert!(screen.contains("vett/fix-login"));
        assert!(screen.contains("/wt/fix-login"));
    }

    #[test]
    fn launched_column_shows_the_latest_launch_mode() {
        let mut app = app();
        update(&mut app, key('5'));
        let mut e = event(1, "task.launched");
        e.payload = serde_json::json!({"task": "task-docs", "slug": "docs", "mode": "plan"});
        update(&mut app, crate::msg::Msg::Event(e));
        let mut e = event(2, "task.launched");
        e.payload =
            serde_json::json!({"task": "task-docs", "slug": "docs", "mode": "bypassPermissions"});
        update(&mut app, crate::msg::Msg::Event(e));
        let screen = render(&app, 160, 12);
        assert!(screen.contains("launched"), "{screen}");
        let docs = screen.lines().find(|l| l.contains("docs")).unwrap();
        assert!(docs.contains("bypass"), "{screen}");
        assert!(
            !screen
                .lines()
                .find(|l| l.contains("fix-login"))
                .unwrap()
                .contains("plan")
        );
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
