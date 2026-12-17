//! Tasks: every task with its priority, state, branch and worktree, most urgent first.

use std::collections::HashMap;
use std::path::Path;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Frame;
use ratatui::layout::{Constraint, Rect};
use ratatui::style::Stylize;
use ratatui::text::Span;
use ratatui::widgets::Cell;

use crate::app::{Action, App};
use crate::effect::Effect;
use crate::fmt;
use crate::msg::Resource;
use vett_api::{ErrorBody, ErrorCode, TaskDto};

use crate::widgets::{
    ConfirmDialog, Filter, ListSelection, Nav, PaneId, SelectableTable, TableRow,
};

pub const SHOWN: &[Resource] = &[Resource::Tasks];
pub const KEYS: &[(&str, &str)] = &[
    (
        "enter",
        "inspect task and pick action (launch, terminal, vscode, delete)",
    ),
    ("l", "launch claude for the task in a new terminal window"),
    ("n", "new task (then launch, optionally)"),
    ("x", "delete task and remove its worktree (asks first)"),
    (
        "+ / -",
        "raise / lower the task's priority (urgent, high, normal, low)",
    ),
    (
        "p",
        "open the task's pull request (the agent drafts it; asks before pushing)",
    ),
    (
        "  space",
        "in the new task form's base: default branch / auto (the agent picks) / a branch",
    ),
    (
        "  + / -",
        "in the new task form's priority: raise / lower it",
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
        KeyCode::Char(c @ ('+' | '-')) => {
            let tasks = visible(app);
            let Some(task) = app
                .tasks
                .sel
                .selected(tasks.len())
                .map(|i| tasks[i].clone())
            else {
                app.error("no task selected");
                return Some(Vec::new());
            };
            let priority = step_priority(&task.priority, c == '+');
            if priority == task.priority {
                app.info(format!("{} is already {priority}", task.slug));
                return Some(Vec::new());
            }
            // Shown at once (the cursor stays on the task as it moves); the refetch after
            // the change confirms it.
            remember(app);
            if let Some(t) = app
                .data
                .tasks
                .as_mut()
                .and_then(|ts| ts.iter_mut().find(|t| t.id == task.id))
            {
                t.priority = priority.to_string();
            }
            on_loaded(app);
            Some(vec![Effect::SetTaskPriority {
                id: task.id,
                priority: priority.to_string(),
            }])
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
        KeyCode::Enter => {
            inspect_selected(app);
            Some(Vec::new())
        }
        KeyCode::Char('x') => {
            let tasks = visible(app);
            let task = app
                .tasks
                .sel
                .selected(tasks.len())
                .map(|i| tasks[i].clone());
            if let Some(task) = task {
                return Some(confirm_delete(app, &task));
            }
            app.error("no task selected");
            Some(Vec::new())
        }
        _ => None,
    }
}

fn inspect_selected(app: &mut App) {
    let tasks = visible(app);
    let Some(task) = app
        .tasks
        .sel
        .selected(tasks.len())
        .map(|i| tasks[i].clone())
    else {
        app.info("no task selected");
        return;
    };
    let wt_exists = Path::new(&task.worktree).exists();
    let wt_label = if wt_exists {
        task.worktree.clone()
    } else {
        format!("{} (missing on disk)", task.worktree)
    };
    let mut lines = vec![
        format!("project  {}", task.project),
        format!("task     {} ({})", task.slug, task.name),
        format!("status   {}", task.status),
        format!("kind     {} · priority {}", task.kind, task.priority),
        format!("branch   {} (base {})", task.branch, task.base),
        format!("worktree {wt_label}"),
    ];
    if let Some(pr) = task.pr_number {
        lines.push(format!("pr       #{pr}"));
    }
    if task.status == "abandoned" {
        lines.push(String::new());
        lines.push("● Task is abandoned and cannot be launched.".to_string());
    } else if !wt_exists {
        lines.push(String::new());
        lines.push("● Worktree directory is missing on disk.".to_string());
    }

    let title = format!("Task: {}", task.slug);
    let delete_action = Action::ConfirmDeleteTask(Box::new(task.clone()));
    let mut extras: Vec<(char, Action)> = Vec::new();

    let mut dialog = ConfirmDialog::new(title, lines)
        .with_marks()
        .with_esc("close");
    if wt_exists {
        dialog = dialog.with_extra('t', "terminal").with_extra('c', "vscode");
        extras.push((
            't',
            Action::OpenShell {
                path: task.worktree.clone(),
                project: task.project.clone(),
            },
        ));
        extras.push((
            'c',
            Action::OpenVscode {
                path: task.worktree.clone(),
                project: task.project.clone(),
            },
        ));
    }
    if task.status == "abandoned" {
        dialog = dialog.with_key('x', "delete");
        app.confirm_with(dialog, delete_action, extras);
    } else {
        dialog = dialog.with_key('l', "launch").with_extra('x', "delete");
        extras.push(('x', delete_action));
        let launch_action = Action::LaunchTask {
            task: Box::new(task),
            prompt: String::new(),
        };
        app.confirm_with(dialog, launch_action, extras);
    }
}

pub(crate) fn confirm_delete(app: &mut App, task: &TaskDto) -> Vec<Effect> {
    let wt_exists = Path::new(&task.worktree).exists();
    let mut lines = vec![
        format!("project  {}", task.project),
        format!("task     {}", task.slug),
        format!("status   {}", task.status),
        format!("branch   {}", task.branch),
        format!("worktree {}", task.worktree),
        String::new(),
    ];
    if wt_exists {
        lines.push("Removes the task and its worktree directory (branch is kept).".to_string());
    } else {
        lines.push("Worktree directory is already gone; cleans up git & task entry.".to_string());
    }
    let active_agent = app
        .data
        .worktrees
        .as_ref()
        .and_then(|map| {
            map.items
                .iter()
                .find(|w| w.task.as_deref() == Some(task.slug.as_str()) || w.path == task.worktree)
        })
        .is_some_and(super::worktrees::is_busy);
    if active_agent {
        lines.push("● An active agent session is running in this worktree.".to_string());
    }
    let mut dialog = ConfirmDialog::new("Delete task?", lines)
        .with_marks()
        .with_key('y', "delete")
        .with_extra('b', "delete + branch");
    let mut extras = vec![(
        'b',
        Action::DeleteTask {
            id: task.id.clone(),
            slug: task.slug.clone(),
            remove_worktree: true,
            force: false,
            delete_branch: true,
        },
    )];
    if task.status != "abandoned" {
        dialog = dialog.with_extra('a', "abandon");
        extras.push((
            'a',
            Action::AbandonTask {
                id: task.id.clone(),
                slug: task.slug.clone(),
                remove_worktree: true,
                force: false,
            },
        ));
    }
    app.confirm_with(
        dialog,
        Action::DeleteTask {
            id: task.id.clone(),
            slug: task.slug.clone(),
            remove_worktree: true,
            force: false,
            delete_branch: false,
        },
        extras,
    );
    Vec::new()
}

pub(crate) fn execute_delete(
    app: &mut App,
    id: String,
    slug: String,
    remove_worktree: bool,
    force: bool,
    delete_branch: bool,
) -> Vec<Effect> {
    app.info(format!("deleting {slug}…"));
    vec![Effect::DeleteTask {
        id,
        slug,
        remove_worktree,
        force,
        delete_branch,
    }]
}

pub(crate) fn execute_abandon(
    app: &mut App,
    id: String,
    slug: String,
    remove_worktree: bool,
    force: bool,
) -> Vec<Effect> {
    app.info(format!("abandoning {slug}…"));
    vec![Effect::AbandonTask {
        id,
        slug,
        remove_worktree,
        force,
    }]
}

pub(crate) fn on_delete_failed(
    app: &mut App,
    id: String,
    slug: String,
    delete_branch: bool,
    error: &ErrorBody,
) -> Vec<Effect> {
    let forceable = error.code == ErrorCode::Conflict
        && error.hint.as_deref().is_some_and(|h| h.contains("--force"));
    if forceable {
        app.confirm(
            ConfirmDialog::new(
                "Force delete task?",
                vec![
                    format!("task  {slug}"),
                    String::new(),
                    format!("✘ {}", crate::msg::describe(error)),
                    "Force deleting discards any uncommitted changes or unmerged commits."
                        .to_string(),
                ],
            )
            .with_marks()
            .with_key('y', "force delete"),
            Action::DeleteTask {
                id,
                slug,
                remove_worktree: true,
                force: true,
                delete_branch,
            },
        );
        return Vec::new();
    }
    app.error(format!(
        "cannot delete {slug}: {}",
        crate::msg::describe(error)
    ));
    Vec::new()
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

/// The texts `/` matches: every column, and the priority's name.
fn fields(t: &TaskDto) -> [&str; 7] {
    [
        &t.slug,
        &t.project,
        &t.priority,
        &t.status,
        &t.kind,
        &t.branch,
        &t.worktree,
    ]
}

/// 0 for `urgent` up to 3 for `low`; an unknown one ranks as `normal`.
fn rank(priority: &str) -> usize {
    vett_api::PRIORITIES
        .iter()
        .position(|p| *p == priority)
        .unwrap_or(2)
}

/// The priority one step more (`up`) or less urgent, stopping at urgent and low.
pub fn step_priority(priority: &str, up: bool) -> &'static str {
    let i = rank(priority);
    let i = if up {
        i.saturating_sub(1)
    } else {
        (i + 1).min(vett_api::PRIORITIES.len() - 1)
    };
    vett_api::PRIORITIES[i]
}

/// `!!` urgent (red), `!` high (yellow), nothing for normal, `↓` low (dim).
pub fn priority_span(priority: &str) -> Span<'static> {
    match priority {
        "urgent" => Span::from("!!").red().bold(),
        "high" => Span::from("!").yellow().bold(),
        "low" => Span::from("↓").dim(),
        _ => Span::from(""),
    }
}

/// The tasks the filter lets through, most urgent first, then most recently updated.
pub fn visible(app: &App) -> Vec<&TaskDto> {
    let tasks = app.data.tasks.as_deref().unwrap_or_default();
    let mut shown: Vec<&TaskDto> = tasks
        .iter()
        .filter(|t| app.matches_project_id(&t.project_id))
        .filter(|t| app.tasks.filter.matches(fields(t)))
        .collect();
    let updated = |t: &TaskDto| t.updated_at.parse::<jiff::Timestamp>().ok();
    shown.sort_by(|a, b| {
        rank(&a.priority)
            .cmp(&rank(&b.priority))
            .then_with(|| updated(b).cmp(&updated(a)))
            .then_with(|| a.slug.cmp(&b.slug))
    });
    let tab = app
        .active_tab_spec()
        .filter(|t| t.base_view == vett_api::flow::TabBaseView::Tasks);
    crate::tabs::filter_with_tab(tab, shown)
        .into_iter()
        .map(|(t, _)| t)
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
                    Cell::from(priority_span(&t.priority)),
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
            " {} ({}){} ",
            crate::tabs::view_title(app, "Tasks"),
            crate::tabs::count_text(app, filter, tasks.len(), total),
            filter.suffix()
        ),
        &[
            "!", "task", "project", "state", "kind", "launched", "branch", "worktree",
        ],
        vec![
            Constraint::Length(2),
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

    fn slugs(app: &crate::app::App) -> Vec<String> {
        super::visible(app).iter().map(|t| t.slug.clone()).collect()
    }

    #[test]
    fn tasks_sort_by_priority_then_most_recent() {
        let mut app = app();
        update(&mut app, key('5'));
        assert_eq!(slugs(&app), ["fix-login", "docs"], "newer first");
        let mut urgent = task("hotfix", "planned");
        urgent.priority = "urgent".into();
        let mut low = task("someday", "planned");
        low.priority = "low".into();
        low.updated_at = "2026-11-27T10:00:00Z".into();
        let mut tasks = tasks();
        tasks.extend([low, urgent]);
        update(
            &mut app,
            crate::msg::Msg::Loaded(crate::msg::Loaded::Tasks(tasks)),
        );
        assert_eq!(slugs(&app), ["hotfix", "fix-login", "docs", "someday"]);
        let screen = render(&app, 160, 12);
        let row = |slug: &str| {
            screen
                .lines()
                .find(|l| l.contains(slug))
                .unwrap()
                .to_string()
        };
        assert!(row("hotfix").contains("!!"), "{screen}");
        assert!(row("someday").contains('↓'), "{screen}");
        assert!(!row("docs").contains('!'), "{screen}");
        let buffer = render_buffer(&app, 160, 12);
        let marks = find_symbol(&buffer, "↓");
        assert_eq!(marks.len(), 1, "{marks:?}");
    }

    #[test]
    fn plus_and_minus_change_the_selected_tasks_priority() {
        use crate::effect::Effect;
        let mut app = app();
        update(&mut app, key('5'));
        // The cursor is on fix-login (normal).
        let fx = update(&mut app, key('+'));
        assert_eq!(
            fx,
            [Effect::SetTaskPriority {
                id: "task-fix-login".into(),
                priority: "high".into(),
            }]
        );
        let shown = super::visible(&app);
        assert_eq!(shown[0].priority, "high", "shown at once");
        let fx = update(&mut app, key('+'));
        assert!(fx.contains(&Effect::SetTaskPriority {
            id: "task-fix-login".into(),
            priority: "urgent".into(),
        }));
        assert_eq!(
            update(&mut app, key('+')),
            Vec::<Effect>::new(),
            "already urgent"
        );
        // The cursor follows the task as it moves; docs is now second.
        update(&mut app, key('j'));
        let fx = update(&mut app, key('-'));
        assert!(fx.contains(&Effect::SetTaskPriority {
            id: "task-docs".into(),
            priority: "low".into(),
        }));
        let mut done = task("fix-login", "in_progress");
        done.priority = "urgent".into();
        let fx = update(
            &mut app,
            crate::msg::Msg::Done(crate::msg::Done::TaskUpdated(Box::new(done))),
        );
        assert!(
            fx.contains(&Effect::Fetch(crate::msg::Resource::Tasks)),
            "{fx:?}"
        );
    }

    #[test]
    fn the_filter_matches_the_priority_name() {
        let mut app = app();
        update(&mut app, key('5'));
        update(&mut app, key('+'));
        update(&mut app, key('/'));
        type_text(&mut app, "high");
        assert_eq!(slugs(&app), ["fix-login"]);
    }

    #[test]
    fn help_lists_the_priority_keys() {
        let mut app = app();
        update(&mut app, key('5'));
        update(&mut app, key('?'));
        let screen = render(&app, 120, 50);
        assert!(
            screen.contains("raise / lower the task's priority"),
            "{screen}"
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

    #[test]
    fn enter_opens_task_details_and_actions_modal() {
        use crate::app::Modal;
        let mut app = app();
        let dir = tempfile::tempdir().unwrap();
        if let Some(tasks) = app.data.tasks.as_mut() {
            tasks[0].worktree = dir.path().display().to_string();
        }
        update(&mut app, key('5'));
        update(&mut app, code(crossterm::event::KeyCode::Enter));
        assert!(matches!(app.modal, Some(Modal::Confirm { .. })));
        let screen = render(&app, 140, 24);
        assert!(screen.contains("Task: fix-login"), "{screen}");
        assert!(screen.contains("[l launch]"), "{screen}");
        assert!(screen.contains("[t terminal]"), "{screen}");
        assert!(screen.contains("[c vscode]"), "{screen}");
        assert!(screen.contains("[x delete]"), "{screen}");

        // Pressing `c` opens VS Code at the worktree path.
        let fx = update(&mut app, key('c'));
        assert_eq!(
            fx,
            [crate::effect::Effect::OpenVscode {
                path: dir.path().display().to_string(),
                project: "vett".into(),
            }]
        );
    }

    #[test]
    fn x_confirms_delete_and_handles_dirty_conflict() {
        use crate::app::Modal;
        use crate::effect::Effect;
        use crate::msg::Msg;
        let mut app = app();
        update(&mut app, key('5'));
        update(&mut app, key('x'));
        let screen = render(&app, 140, 24);
        assert!(screen.contains("Delete task?"), "{screen}");
        assert!(screen.contains("[y delete]"), "{screen}");
        assert!(screen.contains("[b delete + branch]"), "{screen}");
        assert!(screen.contains("[a abandon]"), "{screen}");

        let fx = update(&mut app, key('b'));
        assert_eq!(
            fx,
            [Effect::DeleteTask {
                id: "task-fix-login".into(),
                slug: "fix-login".into(),
                remove_worktree: true,
                force: false,
                delete_branch: true,
            }]
        );

        // A dirty worktree returns Conflict with `--force` hint -> opens Force delete prompt.
        update(
            &mut app,
            Msg::TaskDeleteFailed {
                id: "task-fix-login".into(),
                slug: "fix-login".into(),
                delete_branch: true,
                error: vett_api::ErrorBody::new(
                    vett_api::ErrorCode::Conflict,
                    "worktree has local changes",
                )
                .with_hint("commit or stash the changes, or pass --force to discard them"),
            },
        );
        assert!(matches!(app.modal, Some(Modal::Confirm { .. })));
        let screen = render(&app, 140, 24);
        assert!(screen.contains("Force delete task?"), "{screen}");
        let fx = update(&mut app, key('y'));
        assert_eq!(
            fx,
            [Effect::DeleteTask {
                id: "task-fix-login".into(),
                slug: "fix-login".into(),
                remove_worktree: true,
                force: true,
                delete_branch: true,
            }]
        );

        // A non-forceable conflict (e.g. branch checked out in another worktree) shows an error
        // instead of looping back into Force delete.
        update(
            &mut app,
            Msg::TaskDeleteFailed {
                id: "task-fix-login".into(),
                slug: "fix-login".into(),
                delete_branch: true,
                error: vett_api::ErrorBody::new(
                    vett_api::ErrorCode::Conflict,
                    "branch vett/fix-login is checked out in /other",
                )
                .with_hint("check out another branch there, or omit --delete-branch"),
            },
        );
        assert_eq!(app.modal, None);
        let status = app.status.as_ref().unwrap();
        assert!(status.error);
        assert!(
            status.text.contains("checked out in /other"),
            "{}",
            status.text
        );

        // If branch deletion failed after task removal, report it rather than claiming removal.
        update(
            &mut app,
            Msg::Done(crate::msg::Done::TaskDeleted {
                slug: "fix-login".into(),
                worktree_removed: true,
                branch_deleted: false,
                branch_error: Some("ref lock".into()),
            }),
        );
        let status = app.status.as_ref().unwrap();
        assert!(status.error);
        assert!(
            status.text.contains("branch kept: ref lock"),
            "{}",
            status.text
        );
    }

    #[test]
    fn confirm_delete_warns_when_worktree_map_shows_active_agent() {
        use crate::msg::{Loaded, Msg};
        let mut app = app();
        update(&mut app, Msg::Loaded(Loaded::Worktrees(worktree_map())));
        update(&mut app, key('5'));
        update(&mut app, key('x'));
        let screen = render(&app, 140, 24);
        assert!(
            screen.contains("An active agent session is running in this worktree."),
            "{screen}"
        );
    }
}
