//! Worktrees: every worktree of every registered project, the Claude Code sessions running
//! in it (vett's or not), and idle ones marked. Open a terminal, launch claude, prune.

use std::fmt::Write as _;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Frame;
use ratatui::layout::{Constraint, Rect};
use ratatui::style::Stylize;
use ratatui::widgets::Cell;
use vett_api::{AgentDto, PruneReportDto, WorktreeRowDto};

use crate::app::{Action, App};
use crate::effect::Effect;
use crate::fmt;
use crate::msg::Resource;
use crate::widgets::{
    ConfirmDialog, Filter, ListSelection, Nav, PaneId, SelectableTable, TableRow,
};

pub const SHOWN: &[Resource] = &[Resource::Worktrees, Resource::WorktreeSizes];
pub const KEYS: &[(&str, &str)] = &[
    (
        "enter",
        "inspect worktree and pick action (terminal, remove)",
    ),
    ("t", "open a terminal with your shell in the worktree"),
    ("l", "launch an agent/IDE there (asks if one already runs)"),
    ("x", "remove this worktree (asks first; branches kept)"),
    (
        "P",
        "remove idle non-task and finished-task worktrees (asks first)",
    ),
    ("i", "show only the worktrees without an agent"),
];

#[derive(Debug, Default)]
pub struct WorktreesState {
    /// Over [`visible`].
    pub sel: ListSelection,
    pub filter: Filter,
    /// `i`: only the worktrees without an agent.
    pub idle_only: bool,
    /// The status line already said the process scan failed.
    pub scan_warned: bool,
}

fn is_idle(row: &WorktreeRowDto) -> bool {
    row.agents
        .as_ref()
        .is_some_and(|a| !a.iter().any(AgentDto::is_active_agent))
}

fn is_busy(row: &WorktreeRowDto) -> bool {
    row.agents
        .as_ref()
        .is_some_and(|a| a.iter().any(AgentDto::is_active_agent))
}

/// The texts `/` matches.
fn fields(r: &WorktreeRowDto) -> [&str; 5] {
    [
        &r.project,
        &r.path,
        r.branch.as_deref().unwrap_or(""),
        &r.kind,
        r.task.as_deref().unwrap_or(""),
    ]
}

/// The rows the filter and the idle toggle let through, in the daemon's order.
pub fn visible(app: &App) -> Vec<&WorktreeRowDto> {
    let rows = app
        .data
        .worktrees
        .as_ref()
        .map_or(&[][..], |m| m.items.as_slice());
    rows.iter()
        .filter(|r| app.matches_project_name(Some(&r.project)))
        .filter(|r| !app.worktrees.idle_only || is_idle(r))
        .filter(|r| app.worktrees.filter.matches(fields(r)))
        .collect()
}

fn selected(app: &App) -> Option<WorktreeRowDto> {
    let rows = visible(app);
    app.worktrees
        .sel
        .selected(rows.len())
        .map(|i| rows[i].clone())
}

pub fn on_key(app: &mut App, key: KeyEvent) -> Option<Vec<Effect>> {
    if key
        .modifiers
        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
    {
        return None;
    }
    match key.code {
        KeyCode::Char('i') => {
            remember(app);
            app.worktrees.idle_only = !app.worktrees.idle_only;
            on_loaded(app);
            Some(Vec::new())
        }
        KeyCode::Enter => {
            inspect_selected(app);
            Some(Vec::new())
        }
        KeyCode::Char('t') => Some(with_row(app, |_, row| {
            vec![Effect::OpenShell {
                path: row.path.clone(),
                project: row.project.clone(),
            }]
        })),
        KeyCode::Char('l') => Some(with_row(app, launch)),
        KeyCode::Char('x') => Some(if let Some(row) = selected(app) {
            confirm_remove(app, &row)
        } else {
            app.error("no worktree selected");
            Vec::new()
        }),
        KeyCode::Char('P') => {
            app.info("looking for idle worktrees…");
            Some(vec![Effect::PruneWorktrees {
                dry_run: true,
                force: false,
                only: None,
            }])
        }
        _ => None,
    }
}

pub(crate) fn launch_from_popup(app: &mut App, row: &WorktreeRowDto) -> Vec<Effect> {
    if row.missing {
        app.error(format!("the worktree is missing: {}", row.path));
        return Vec::new();
    }
    launch(app, row)
}

pub(crate) fn confirm_remove(app: &mut App, row: &WorktreeRowDto) -> Vec<Effect> {
    if row.kind == "main" {
        app.error("cannot remove a project's main checkout");
        return Vec::new();
    }
    if is_busy(row) {
        app.error(format!("an agent is running in {}", row.path));
        return Vec::new();
    }
    if row.agents.is_none() {
        app.error("agent scan failed; cannot verify the worktree is idle");
        return Vec::new();
    }
    if let Some(slug) = &row.task
        && let Some(task) = app
            .data
            .tasks
            .as_deref()
            .unwrap_or_default()
            .iter()
            .find(|t| &t.slug == slug && t.project == row.project)
            .cloned()
        && task.status != "done"
        && task.status != "abandoned"
    {
        return super::tasks::confirm_delete(app, &task);
    }
    let dirty = !row.missing && row.dirty == Some(true);
    let mut lines = vec![
        format!("project  {}", row.project),
        format!("path     {}", row.path),
        format!("branch   {}", row.branch.as_deref().unwrap_or("(detached)")),
        String::new(),
    ];
    let (title, button) = if row.missing {
        lines.push("Directory is missing; this cleans up git's worktree entry.".to_string());
        ("Clean up missing worktree?", "clean up")
    } else if dirty {
        lines.push("✘ Worktree has uncommitted changes — removing will discard them!".to_string());
        lines.push("Branch is kept.".to_string());
        ("Force remove dirty worktree?", "force remove")
    } else {
        lines.push("Branch is kept.".to_string());
        ("Remove idle worktree?", "remove")
    };
    app.confirm(
        ConfirmDialog::new(title, lines)
            .with_marks()
            .with_key('y', button),
        Action::RemoveWorktree {
            path: row.path.clone(),
            force: dirty,
        },
    );
    Vec::new()
}

pub(crate) fn execute_remove(app: &mut App, path: String, force: bool) -> Vec<Effect> {
    app.info(format!("removing worktree {path}…"));
    vec![Effect::PruneWorktrees {
        dry_run: false,
        force,
        only: Some(vec![path]),
    }]
}

fn inspect_selected(app: &mut App) {
    let Some(row) = selected(app) else {
        app.info("no worktree selected");
        return;
    };
    let branch = row
        .branch
        .clone()
        .unwrap_or_else(|| format!("detached {}", row.head.chars().take(8).collect::<String>()));
    let kind = match &row.task {
        Some(slug) => format!("{} (task {slug})", row.kind),
        None => row.kind.clone(),
    };
    let dirty = if row.missing {
        "missing on disk".to_string()
    } else {
        match row.dirty {
            Some(true) => "dirty (uncommitted changes)".to_string(),
            Some(false) => "clean".to_string(),
            None => "unknown".to_string(),
        }
    };
    let agents = match &row.agents {
        None => "unknown (process scan failed)".to_string(),
        Some(a) if a.is_empty() => "idle".to_string(),
        Some(a) => a
            .iter()
            .map(|p| {
                let mut parts = vec![fmt::age(&p.started, app.wall)];
                if let Some(t) = &p.vett_task {
                    parts.push(format!("task {t}"));
                }
                if let Some(s) = &p.status {
                    parts.push(s.clone());
                }
                format!("{} {} ({})", p.launcher, p.pid, parts.join(", "))
            })
            .collect::<Vec<_>>()
            .join(", "),
    };
    let mut lines = vec![
        format!("project  {}", row.project),
        format!("path     {}", row.path),
        format!("branch   {branch}"),
        format!("kind     {kind}"),
        format!("state    {dirty}"),
        format!("agents   {agents}"),
    ];
    let removable = row.kind != "main" && is_idle(&row);
    if !removable {
        lines.push(String::new());
        if row.kind == "main" {
            lines.push("● Main checkout cannot be removed.".to_string());
        } else if is_busy(&row) {
            lines.push("● Cannot remove while an agent is running.".to_string());
        }
    }

    let title = format!("Worktree: {}", row.project);
    if row.missing {
        let dialog = ConfirmDialog::new(title, lines)
            .with_marks()
            .with_key('x', "clean up")
            .with_esc("close");
        app.confirm(dialog, Action::ConfirmRemoveWorktree(Box::new(row)));
        return;
    }

    let mut dialog = ConfirmDialog::new(title, lines)
        .with_marks()
        .with_key('t', "terminal")
        .with_extra('l', "launch")
        .with_extra('c', "vscode")
        .with_esc("close");
    let mut extras = vec![
        ('l', Action::LaunchWorktree(Box::new(row.clone()))),
        (
            'c',
            Action::OpenVscode {
                path: row.path.clone(),
                project: row.project.clone(),
            },
        ),
    ];
    if removable {
        let remove_label = if row.dirty == Some(true) {
            "force remove"
        } else {
            "remove"
        };
        dialog = dialog.with_extra('x', remove_label);
        extras.push(('x', Action::ConfirmRemoveWorktree(Box::new(row.clone()))));
    }
    app.confirm_with(
        dialog,
        Action::OpenShell {
            path: row.path,
            project: row.project,
        },
        extras,
    );
}

/// Runs `f` on the selected row that still has a directory; says why when there is none.
fn with_row(
    app: &mut App,
    f: impl FnOnce(&mut App, &WorktreeRowDto) -> Vec<Effect>,
) -> Vec<Effect> {
    let Some(row) = selected(app) else {
        app.error("no worktree selected");
        return Vec::new();
    };
    if row.missing {
        app.error(format!("the worktree is missing: {}", row.path));
        return Vec::new();
    }
    f(app, &row)
}

/// `l`: a task's worktree opens the launch form, any other one plain claude; both ask first
/// when an agent already runs there.
fn launch(app: &mut App, row: &WorktreeRowDto) -> Vec<Effect> {
    let busy = is_busy(row);
    let plain = || Action::LaunchPlain {
        path: row.path.clone(),
        project: row.project.clone(),
    };
    let action = match &row.task {
        Some(slug) => {
            let task = app
                .data
                .tasks
                .as_deref()
                .unwrap_or_default()
                .iter()
                .find(|t| &t.slug == slug && t.project == row.project)
                .cloned();
            let Some(task) = task else {
                app.error(format!("task {slug} is not loaded; try again in a moment"));
                return Vec::new();
            };
            Action::LaunchTask {
                task: Box::new(task),
                prompt: String::new(),
            }
        }
        None => plain(),
    };
    if busy {
        app.confirm(
            ConfirmDialog::new(
                "An agent already runs here",
                vec![
                    row.path.clone(),
                    String::new(),
                    "Launch another one anyway?".to_string(),
                ],
            )
            .with_key('y', "launch"),
            action,
        );
        return Vec::new();
    }
    crate::app::perform(app, action)
}

/// The dry run's answer opens the confirm modal; the real run's answer is counted in the
/// status line.
pub fn on_pruned(
    app: &mut App,
    dry_run: bool,
    result: Result<PruneReportDto, vett_api::ErrorBody>,
) -> Vec<Effect> {
    let report = match result {
        Ok(r) => r,
        Err(e) => {
            app.error(format!(
                "cannot prune worktrees: {}",
                crate::msg::describe(&e)
            ));
            return Vec::new();
        }
    };
    if dry_run {
        if report.removed.is_empty() {
            app.info(format!(
                "no idle worktree to remove ({} kept)",
                report.skipped.len()
            ));
            return Vec::new();
        }
        let mut lines: Vec<String> = report
            .removed
            .iter()
            .map(|p| format!("remove  {p}"))
            .collect();
        lines.extend(
            report
                .skipped
                .iter()
                .map(|s| format!("keep    {} ({})", s.path, s.reason)),
        );
        lines.push(String::new());
        lines.push("Branches are kept.".to_string());
        app.confirm(
            ConfirmDialog::new(
                format!("Remove {} idle worktree(s)?", report.removed.len()),
                lines,
            )
            .with_key('y', "remove"),
            Action::PruneWorktrees(report.removed.clone()),
        );
        return Vec::new();
    }
    let text = format!(
        "removed {}, kept {}, failed {}",
        report.removed.len(),
        report.skipped.len(),
        report.failed.len()
    );
    if let Some(f) = report.failed.first() {
        app.error(format!("{text}: {}: {}", f.path, f.error.message));
    } else {
        app.info(text);
    }
    app.request(&[Resource::Worktrees, Resource::Tasks])
}

pub fn nav(app: &mut App, nav: Nav) {
    let len = visible(app).len();
    app.worktrees.sel.nav(nav, len);
}

/// Keeps the cursor on its row, and says once that the process scan failed.
pub fn on_loaded(app: &mut App) {
    let keys: Vec<String> = visible(app).iter().map(|r| r.path.clone()).collect();
    let keys: Vec<&str> = keys.iter().map(String::as_str).collect();
    app.worktrees.sel.follow(&keys);
    let failure = app
        .data
        .worktrees
        .as_ref()
        .and_then(|m| m.agents_error.as_ref())
        .map(crate::msg::describe);
    match failure {
        Some(why) if !app.worktrees.scan_warned => {
            app.worktrees.scan_warned = true;
            app.info(format!("⚠ cannot tell which agents run where: {why}"));
        }
        None if app.data.worktrees.is_some() => app.worktrees.scan_warned = false,
        _ => {}
    }
}

pub fn remember(app: &mut App) {
    let rows = visible(app);
    let key = app
        .worktrees
        .sel
        .selected(rows.len())
        .map(|i| rows[i].path.clone());
    app.worktrees.sel.remember(key.as_deref());
}

/// `● 1 (3h)` for one claude session, `● 1 vett (12m)` when vett launched it, `● 1 codex (3h)`
/// for other launchers (the oldest of several gives the age), `idle`, or `?` when the scan failed.
fn agents_cell(agents: Option<&[AgentDto]>, now: jiff::Timestamp) -> Cell<'static> {
    let Some(agents) = agents else {
        return Cell::from("?").yellow();
    };
    let Some(oldest) = agents
        .iter()
        .min_by_key(|a| a.started.parse::<jiff::Timestamp>().ok())
    else {
        return Cell::from("idle").dim();
    };
    let mut launchers: Vec<&str> = agents
        .iter()
        .map(|a| a.launcher.as_str())
        .filter(|l| *l != "claude")
        .collect();
    launchers.sort_unstable();
    launchers.dedup();
    let launcher_tag = if launchers.is_empty() {
        String::new()
    } else {
        format!(" {}", launchers.join(","))
    };
    let vett = if agents.iter().any(|a| a.vett_task.is_some()) {
        " vett"
    } else {
        ""
    };
    let status = oldest
        .status
        .as_deref()
        .map(|s| format!(", {s}"))
        .unwrap_or_default();
    Cell::from(format!(
        "● {}{launcher_tag}{vett} ({}{status})",
        agents.len(),
        fmt::age(&oldest.started, now)
    ))
    .green()
}

/// The size column: the worktree's total, `…` until measured.
fn size_cell(app: &App, row: &WorktreeRowDto) -> Cell<'static> {
    let Some(sizes) = &app.data.worktree_sizes else {
        return Cell::from("…").dim();
    };
    match sizes.items.iter().find(|d| d.path == row.path) {
        Some(d) if d.missing => Cell::from(""),
        Some(d) => Cell::from(vett_api::units::human_bytes(d.total_bytes)),
        None => Cell::from("?").dim(),
    }
}

pub fn draw(app: &App, frame: &mut Frame, area: Rect) {
    let rows = visible(app);
    let all = app.data.worktrees.as_ref();
    let total = all.map_or(0, |m| m.items.len());
    let filter = &app.worktrees.filter;
    let table_rows = rows
        .iter()
        .map(|r| {
            let branch = r.branch.clone().unwrap_or_else(|| {
                format!("detached {}", r.head.chars().take(8).collect::<String>())
            });
            let kind = match &r.task {
                Some(_) if r.missing => "task (gone)".to_string(),
                _ if r.missing => format!("{} (gone)", r.kind),
                _ => r.kind.clone(),
            };
            TableRow::new(
                r.path.clone(),
                [
                    Cell::from(r.project.clone()),
                    Cell::from(r.path.clone()),
                    Cell::from(branch),
                    Cell::from(kind),
                    match r.dirty {
                        Some(true) => Cell::from("*").yellow(),
                        Some(false) => Cell::from(""),
                        None => Cell::from("?").dim(),
                    },
                    size_cell(app, r),
                    agents_cell(r.agents.as_deref(), app.wall),
                ],
            )
            .checkable(false)
        })
        .collect();
    let count = if rows.len() != total || filter.is_active() {
        format!("{}/{total}", rows.len())
    } else {
        total.to_string()
    };
    let mut title = format!(" Worktrees ({count}){}", filter.suffix());
    if app.worktrees.idle_only {
        title.push_str(" idle only");
    }
    if all.is_some_and(|m| !m.warnings.is_empty()) {
        title.push_str(" ⚠ some projects failed");
    }
    if let (Some(map), Some(tasks)) = (all, app.data.tasks.as_deref()) {
        let missing = tasks
            .iter()
            .filter(|t| app.matches_project_id(&t.project_id))
            .filter(|t| t.status != "done" && t.status != "abandoned")
            .filter(|t| !map.items.iter().any(|w| w.path == t.worktree))
            .count();
        if missing == 1 {
            title.push_str(" · 1 task missing worktree (5 Tasks)");
        } else if missing > 1 {
            let _ = write!(title, " · {missing} tasks missing worktree (5 Tasks)");
        }
    }
    title.push(' ');
    SelectableTable::new(
        title,
        &[
            "project", "path", "branch", "kind", "dirty", "size", "agents",
        ],
        vec![
            Constraint::Fill(1),
            Constraint::Fill(4),
            Constraint::Fill(2),
            Constraint::Length(11),
            Constraint::Length(5),
            Constraint::Length(10),
            Constraint::Length(16),
        ],
        table_rows,
    )
    .cursor(app.worktrees.sel.selected(rows.len()))
    .record(&app.hits, PaneId::Worktrees, 0)
    .empty(if all.is_none() {
        "loading…"
    } else if filter.is_active() || app.worktrees.idle_only {
        crate::widgets::filter::NO_MATCH
    } else {
        "no worktrees; register a project with `vett project add`"
    })
    .render(frame, area);
}

#[cfg(test)]
mod tests {
    use crate::app::{Action, Modal, update};
    use crate::effect::Effect;
    use crate::msg::{Loaded, Msg, Resource};
    use crate::testutil::*;

    fn open() -> crate::app::App {
        let mut app = app();
        update(&mut app, key('7'));
        update(&mut app, Msg::Loaded(Loaded::Worktrees(worktree_map())));
        app
    }

    fn paths(app: &crate::app::App) -> Vec<String> {
        super::visible(app).iter().map(|r| r.path.clone()).collect()
    }

    #[test]
    fn renders_rows_with_agents_dirty_and_idle() {
        let app = open();
        let screen = render(&app, 150, 12);
        assert!(screen.contains("Worktrees (4)"), "{screen}");
        let row = |p: &str| screen.lines().find(|l| l.contains(p)).unwrap().to_string();
        assert!(row("/repo").contains("● 1 (3h)"), "{screen}");
        let fix = row("/wt/fix-login");
        assert!(
            fix.contains("● 1 vett (12m)") && fix.contains('*'),
            "{screen}"
        );
        assert!(row("/wt/docs").contains("idle"), "{screen}");
        assert!(row("/wt/scratch").contains("other"), "{screen}");
    }

    #[test]
    fn the_size_column_shows_each_worktrees_disk_use() {
        let mut app = open();
        let screen = render(&app, 170, 12);
        assert!(screen.contains("size"), "{screen}");
        let sizes = vett_api::ListDto {
            items: vec![vett_api::DiskUsageDto {
                project: "widget".into(),
                path: "/wt/fix-login".into(),
                kind: "task".into(),
                task: Some("fix-login".into()),
                missing: false,
                total_bytes: 3 * 1024 * 1024 * 1024,
                build_bytes: 2 * 1024 * 1024 * 1024,
            }],
            warnings: Vec::new(),
        };
        update(&mut app, Msg::Loaded(Loaded::WorktreeSizes(sizes)));
        let screen = render(&app, 170, 12);
        let row = |p: &str| screen.lines().find(|l| l.contains(p)).unwrap().to_string();
        assert!(row("/wt/fix-login").contains("3.0 GiB"), "{screen}");
    }

    #[test]
    fn the_sizes_are_fetched_only_with_the_tab_open() {
        assert!(super::SHOWN.contains(&Resource::WorktreeSizes));
        assert!(Resource::WorktreeSizes.only_when_shown());
    }

    #[test]
    fn unknown_agents_show_a_question_mark_and_a_failed_scan_is_said_once() {
        let mut app = open();
        let mut map = worktree_map();
        for r in &mut map.items {
            r.agents = None;
        }
        map.agents_error = Some(vett_api::ErrorBody::new(
            vett_api::ErrorCode::Unavailable,
            "no /proc",
        ));
        update(&mut app, Msg::Loaded(Loaded::Worktrees(map.clone())));
        assert!(app.status.as_ref().unwrap().text.contains("no /proc"));
        app.status = None;
        update(&mut app, Msg::Loaded(Loaded::Worktrees(map)));
        assert!(app.status.is_none(), "said once");
        let screen = render(&app, 150, 12);
        assert!(
            screen
                .lines()
                .find(|l| l.contains("/repo"))
                .unwrap()
                .contains('?'),
            "{screen}"
        );
    }

    #[test]
    fn i_toggles_idle_only() {
        let mut app = open();
        assert_eq!(paths(&app).len(), 4);
        update(&mut app, key('i'));
        assert_eq!(paths(&app), ["/wt/docs", "/wt/scratch"]);
        assert!(render(&app, 150, 12).contains("idle only"));
        update(&mut app, key('i'));
        assert_eq!(paths(&app).len(), 4);
    }

    #[test]
    fn the_filter_matches_branch_and_task() {
        let mut app = open();
        update(&mut app, key('/'));
        type_text(&mut app, "scratch");
        assert_eq!(paths(&app), ["/wt/scratch"]);
    }

    #[test]
    fn t_opens_a_shell_in_the_selected_worktree() {
        let mut app = open();
        update(&mut app, key('j'));
        let fx = update(&mut app, key('t'));
        assert_eq!(
            fx,
            [Effect::OpenShell {
                path: "/wt/fix-login".into(),
                project: "vett".into(),
            }]
        );
    }

    #[test]
    fn l_on_an_idle_task_opens_the_launch_form() {
        let mut app = open();
        update(&mut app, key('j'));
        update(&mut app, key('j'));
        update(&mut app, key('l'));
        assert!(
            matches!(app.modal, Some(Modal::Launch(_))),
            "{:?}",
            app.modal
        );
    }

    #[test]
    fn l_on_an_idle_other_worktree_launches_plain_claude() {
        let mut app = open();
        update(&mut app, key('G'));
        let fx = update(&mut app, key('l'));
        assert_eq!(
            fx,
            [Effect::LaunchPlain {
                path: "/wt/scratch".into(),
                project: "vett".into(),
            }]
        );
    }

    #[test]
    fn l_on_a_busy_row_asks_first() {
        let mut app = open();
        // The main checkout has a session.
        let fx = update(&mut app, key('l'));
        assert!(fx.is_empty(), "{fx:?}");
        let Some(Modal::Confirm { dialog, on_yes, .. }) = &app.modal else {
            panic!("{:?}", app.modal);
        };
        assert!(dialog.title.contains("already runs"));
        assert_eq!(
            *on_yes,
            Action::LaunchPlain {
                path: "/repo".into(),
                project: "vett".into(),
            }
        );
        let fx = update(&mut app, key('y'));
        assert_eq!(
            fx,
            [Effect::LaunchPlain {
                path: "/repo".into(),
                project: "vett".into(),
            }]
        );
    }

    #[test]
    fn l_on_a_busy_task_asks_before_the_launch_form() {
        let mut app = open();
        update(&mut app, key('j'));
        update(&mut app, key('l'));
        assert!(matches!(app.modal, Some(Modal::Confirm { .. })));
        update(&mut app, key('y'));
        assert!(
            matches!(app.modal, Some(Modal::Launch(_))),
            "{:?}",
            app.modal
        );
    }

    #[test]
    fn p_lists_the_idle_worktrees_in_a_confirm_then_prunes() {
        let mut app = open();
        let fx = update(&mut app, key('P'));
        assert_eq!(
            fx,
            [Effect::PruneWorktrees {
                dry_run: true,
                force: false,
                only: None
            }]
        );
        let report = vett_api::PruneReportDto {
            removed: vec!["/wt/docs".into(), "/wt/scratch".into()],
            skipped: vec![vett_api::SkippedDto {
                path: "/wt/dirty".into(),
                reason: "local changes".into(),
            }],
            failed: vec![],
        };
        update(
            &mut app,
            Msg::WorktreesPruned {
                dry_run: true,
                result: Ok(report.clone()),
            },
        );
        let screen = render(&app, 120, 30);
        assert!(
            screen.contains("Remove 2 idle worktree(s)?")
                && screen.contains("/wt/scratch")
                && screen.contains("local changes"),
            "{screen}"
        );
        let fx = update(&mut app, key('y'));
        assert_eq!(
            fx,
            [Effect::PruneWorktrees {
                dry_run: false,
                force: false,
                only: Some(vec!["/wt/docs".into(), "/wt/scratch".into()])
            }]
        );
        let fx = update(
            &mut app,
            Msg::WorktreesPruned {
                dry_run: false,
                result: Ok(report),
            },
        );
        assert!(fx.contains(&Effect::Fetch(Resource::Worktrees)), "{fx:?}");
        assert_eq!(
            app.status.as_ref().unwrap().text,
            "removed 2, kept 1, failed 0"
        );
    }

    #[test]
    fn p_with_nothing_idle_does_not_ask() {
        let mut app = open();
        update(
            &mut app,
            Msg::WorktreesPruned {
                dry_run: true,
                result: Ok(vett_api::PruneReportDto::default()),
            },
        );
        assert!(app.modal.is_none());
        assert!(
            app.status
                .as_ref()
                .unwrap()
                .text
                .contains("no idle worktree")
        );
    }

    #[test]
    fn worktrees_are_fetched_only_while_the_tab_is_open() {
        let mut app = app_fresh();
        let fx = app.init();
        assert!(!fx.contains(&Effect::Fetch(Resource::Worktrees)), "{fx:?}");
        let fx = update(&mut app, key('7'));
        assert!(fx.contains(&Effect::Fetch(Resource::Worktrees)), "{fx:?}");
    }

    #[test]
    fn help_lists_the_keys() {
        let mut app = open();
        update(&mut app, key('?'));
        let screen = render(&app, 120, 50);
        assert!(
            screen.contains("remove idle non-task and finished-task worktrees"),
            "{screen}"
        );
    }

    #[test]
    fn enter_opens_worktree_popup_and_x_removes_single_idle_worktree() {
        let mut app = open();
        // Move to idle non-task worktree `/wt/scratch` (row index 3).
        update(&mut app, key('j'));
        update(&mut app, key('j'));
        update(&mut app, key('j'));
        update(&mut app, code(crossterm::event::KeyCode::Enter));
        let screen = render(&app, 120, 30);
        assert!(screen.contains("[t terminal]"), "{screen}");
        assert!(screen.contains("[l launch]"), "{screen}");
        assert!(screen.contains("[x remove]"), "{screen}");

        // Pressing `x` opens confirmation for ONLY `/wt/scratch`.
        update(&mut app, key('x'));
        let screen = render(&app, 120, 30);
        assert!(screen.contains("Remove idle worktree?"), "{screen}");
        assert!(screen.contains("/wt/scratch"), "{screen}");

        let fx = update(&mut app, key('y'));
        assert_eq!(
            fx,
            [Effect::PruneWorktrees {
                dry_run: false,
                force: false,
                only: Some(vec!["/wt/scratch".into()])
            }]
        );
    }

    #[test]
    fn x_on_active_task_worktree_routes_to_task_delete() {
        let mut app = open();
        // Move to active task `docs` (`/wt/docs`, row index 2).
        update(&mut app, key('j'));
        update(&mut app, key('j'));
        update(&mut app, key('x'));
        let screen = render(&app, 120, 30);
        assert!(screen.contains("Delete task?"), "{screen}");
        assert!(screen.contains("[a abandon]"), "{screen}");
        assert!(screen.contains("/wt/docs"), "{screen}");
    }

    #[test]
    fn title_shows_filtered_count_when_idle_or_project_focus_narrows_rows() {
        let mut app = open();
        update(&mut app, key('i'));
        let screen = render(&app, 150, 12);
        assert!(screen.contains("Worktrees (2/4)"), "{screen}");
    }

    #[test]
    fn plain_vscode_window_shows_in_map_but_counts_as_idle() {
        let mut app = open();
        let mut map = worktree_map();
        map.items[2].agents = Some(vec![vett_api::AgentDto {
            pid: 99,
            started: "2026-12-08T09:00:00Z".into(),
            vett_task: None,
            launcher: "vscode".into(),
            status: Some("open".into()),
        }]);
        update(&mut app, Msg::Loaded(Loaded::Worktrees(map)));
        update(&mut app, key('i'));
        let screen = render(&app, 150, 12);
        assert!(screen.contains("Worktrees (2/4)"), "{screen}");
        assert!(screen.contains("vscode"), "{screen}");

        // `/wt/docs` has only a plain `vscode` window, so when `docs` is abandoned `x` allows
        // removing it directly via worktree prune.
        if let Some(tasks) = app.data.tasks.as_mut() {
            tasks[1].status = "abandoned".into();
        }
        update(&mut app, key('j'));
        update(&mut app, key('x'));
        let screen = render(&app, 120, 30);
        assert!(screen.contains("Remove idle worktree?"), "{screen}");
    }

    #[test]
    fn title_notes_active_tasks_missing_from_worktree_map() {
        let mut app = open();
        if let Some(tasks) = app.data.tasks.as_mut() {
            tasks[1].worktree = "/wt/orphaned".into();
        }
        let screen = render(&app, 160, 12);
        assert!(
            screen.contains("1 task missing worktree (5 Tasks)"),
            "{screen}"
        );
    }
}
