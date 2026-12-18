use crate::app::{App, ViewId};
use crate::widgets::ChecklistItem;

/// Curated query-condition presets for the interactive `T` custom-tab builder, per view.
#[must_use]
pub fn query_presets(view: ViewId) -> Vec<ChecklistItem> {
    let item = |key: &str, text: &str, detail: &str| ChecklistItem {
        key: key.to_string(),
        swatch: None,
        text: text.to_string(),
        detail: format!("{detail} ({key})"),
    };
    match view {
        ViewId::Prs => vec![
            item(
                "is:conflicting",
                "Merge conflicts",
                "PR has merge conflicts",
            ),
            item(
                "review:changes_requested",
                "Changes requested",
                "Reviewers requested changes",
            ),
            item(
                "threads:>0",
                "Unresolved threads",
                "Has unresolved review comments",
            ),
            item("ci:failure", "Failing CI", "CI status is failing"),
            item("review:approved", "Approved", "Approved by reviewers"),
            item(
                "review:pending",
                "Pending review",
                "Waiting on requested reviewers",
            ),
            item("is:ready", "Ready (not draft)", "Exclude draft PRs"),
            item("is:draft", "Draft PRs", "Only draft PRs"),
            item("ci:success", "Passing CI", "CI checks succeeded"),
        ],
        ViewId::Worktrees => vec![
            item("is:idle", "Idle worktrees", "No active agent session"),
            item("is:stale", "Stale / removable", "Suggested for removal"),
            item("is:clean", "Clean tree", "No uncommitted changes"),
            item("is:dirty", "Dirty tree", "Has uncommitted changes"),
            item(
                "is:unpushed",
                "Unpushed commits",
                "Ahead of remote tracking",
            ),
            item(
                "-kind:main",
                "Exclude main",
                "Hide main repository worktree",
            ),
            item("kind:task", "Task worktrees", "Only task worktrees"),
            item("kind:review", "Review worktrees", "Only review worktrees"),
            item("is:missing", "Missing directory", "Directory gone on disk"),
        ],
        ViewId::Tasks => vec![
            item("is:planned", "Planned tasks", "Not started yet"),
            item("is:in_progress", "In progress", "Active tasks"),
            item("is:in_review", "In review", "Tasks awaiting PR review"),
            item("is:done", "Done", "Completed tasks"),
            item("priority:urgent", "Urgent priority", "Priority is urgent"),
            item("priority:high", "High priority", "Priority is high"),
            item("has:pr", "Has PR", "Linked to a pull request"),
            item("has:issue", "Has issue", "Linked to a GitHub issue"),
        ],
        ViewId::Builds => vec![
            item("is:running", "Running builds", "Currently executing"),
            item("is:queued", "Queued builds", "Waiting to run"),
            item("is:failed", "Failed builds", "Non-zero exit or error"),
            item("is:succeeded", "Succeeded builds", "Exited cleanly"),
        ],
        ViewId::Reviews => vec![
            item("is:drafted", "Drafted reviews", "Ready to inspect/post"),
            item("is:running", "Running reviews", "Agent still reviewing"),
            item("is:failed", "Failed reviews", "Review run errored"),
            item(
                "verdict:request_changes",
                "Verdict: request changes",
                "Draft requests changes",
            ),
            item("verdict:approve", "Verdict: approve", "Draft approves PR"),
        ],
        _ => Vec::new(),
    }
}

/// Removes known preset condition tokens and standalone `OR`/`AND` joiners from `query`,
/// leaving only user-typed free text / extra qualifiers.
#[must_use]
pub fn strip_preset_tokens(query: &str, presets: &[ChecklistItem]) -> String {
    let mut kept = Vec::new();
    for tok in query.split_whitespace() {
        if tok == "OR" || tok == "AND" {
            continue;
        }
        if presets.iter().any(|p| p.key.eq_ignore_ascii_case(tok)) {
            continue;
        }
        kept.push(tok);
    }
    kept.join(" ")
}

/// Joins picked conditions (with `OR` or `AND`) and any existing `/` filter text.
#[must_use]
pub fn build_picker_query(checked: &[String], match_any: bool, existing_filter: &str) -> String {
    let picked = if checked.is_empty() {
        String::new()
    } else if match_any {
        checked.join(" OR ")
    } else {
        checked.join(" ")
    };
    let extra = existing_filter.trim();
    match (picked.is_empty(), extra.is_empty()) {
        (true, true) => String::new(),
        (false, true) => picked,
        (true, false) => extra.to_string(),
        (false, false) => format!("{picked} {extra}"),
    }
}

/// Number of visible rows in `app`'s current active view/tab.
#[must_use]
pub fn current_view_count(app: &App) -> usize {
    match app.view {
        ViewId::Dashboard => crate::views::dashboard::projects_len(app),
        ViewId::Reviews => match app.reviews.focus {
            crate::views::reviews::Pane::Requests => {
                crate::views::reviews::visible_requests(app).len()
            }
            crate::views::reviews::Pane::Runs => crate::views::reviews::visible_runs(app).len(),
        },
        ViewId::Prs => crate::views::prs::entries(app).len(),
        ViewId::Builds => crate::views::builds::ordered(app).len(),
        ViewId::Tasks => crate::views::tasks::visible(app).len(),
        ViewId::Milestones => crate::views::milestones::list_rows(app).len(),
        ViewId::Worktrees => crate::views::worktrees::visible(app).len(),
        ViewId::Settings => {
            crate::views::settings::pane_len(app, crate::widgets::PaneId::SettingsRows)
        }
        ViewId::Graph => crate::views::graph::rows(app).len(),
    }
}
