use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};

pub const HEALTH: &str = "/v1/health";
/// Loaded packages and their diagnostics.
pub const SCRIPTS: &str = "/v1/scripts";
/// Reloads every package (after installing or editing one).
pub const SCRIPTS_RELOAD: &str = "/v1/scripts/reload";
/// Runs a package command.
pub const SCRIPTS_RUN: &str = "/v1/scripts/run";
/// Recent mutating calls and previews.
pub const JOURNAL: &str = "/v1/journal";
pub const STATUS: &str = "/v1/status";
/// The GitHub API budgets; `?fresh=true` asks GitHub instead of using a recent reading.
pub const GITHUB_LIMITS: &str = "/v1/github/limits";
pub const SHUTDOWN: &str = "/v1/daemon/shutdown";
/// [`SHUTDOWN`], refused with 409 unless no build and no review is queued or running, and no
/// agent session is open.
pub const SHUTDOWN_IF_IDLE: &str = "/v1/daemon/shutdown?if_idle=true";
/// [`SHUTDOWN`], refused with 409 while an agent session is open.
pub const SHUTDOWN_UNLESS_AGENTS: &str = "/v1/daemon/shutdown?unless_agents=true";
pub const PROJECTS: &str = "/v1/projects";
/// axum route pattern; build concrete paths with [`project`].
pub const PROJECT: &str = "/v1/projects/{selector}";
pub const FORGE_PRS: &str = "/v1/forge/prs";
pub const FORGE_PRS_STREAM: &str = "/v1/forge/prs/stream";
pub const FORGE_ISSUES: &str = "/v1/forge/issues";
/// One issue with its description and comments.
pub const FORGE_ISSUE_SHOW: &str = "/v1/forge/issues/show";
/// The dependency graph across issues, filtered, with its views.
pub const FORGE_ISSUE_GRAPH: &str = "/v1/forge/issues/graph";
/// The open issues split into waves and lanes for parallel work.
pub const FORGE_ISSUE_PLAN: &str = "/v1/forge/issues/plan";
pub const FORGE_MILESTONES: &str = "/v1/forge/milestones";
pub const FORGE_MILESTONE_ITEMS: &str = "/v1/forge/milestones/items";
pub const FORGE_MILESTONE_SHOW: &str = "/v1/forge/milestones/show";
pub const FORGE_MILESTONE_CREATE: &str = "/v1/forge/milestones/create";
pub const FORGE_MILESTONE_EDIT: &str = "/v1/forge/milestones/edit";
pub const FORGE_MILESTONE_CLOSE: &str = "/v1/forge/milestones/close";
pub const FORGE_MILESTONE_REOPEN: &str = "/v1/forge/milestones/reopen";
pub const FORGE_MILESTONE_DELETE: &str = "/v1/forge/milestones/delete";
pub const FORGE_MILESTONE_NEXT: &str = "/v1/forge/milestones/next";
pub const FORGE_MILESTONE_ROLL: &str = "/v1/forge/milestones/roll";
pub const FORGE_MILESTONE_NOTES: &str = "/v1/forge/milestones/notes";
pub const FORGE_MILESTONE_RELEASE: &str = "/v1/forge/milestones/release";
pub const FORGE_PROJECT_VIEWS: &str = "/v1/forge/project-views";
pub const FORGE_PROJECT_VIEW_ITEMS: &str = "/v1/forge/project-views/items";
/// GitHub Actions: recent workflow runs, a run's jobs, the end of a job's log, and running a
/// run's failed jobs again.
pub const FORGE_CI_RUNS: &str = "/v1/forge/ci/runs";
pub const FORGE_CI_JOBS: &str = "/v1/forge/ci/jobs";
pub const FORGE_CI_LOG: &str = "/v1/forge/ci/log";
pub const FORGE_CI_RERUN: &str = "/v1/forge/ci/rerun";
pub const FORGE_LABELS: &str = "/v1/forge/labels";
/// axum route pattern; build concrete paths with [`forge_item_milestone`].
pub const FORGE_ITEM_MILESTONE: &str = "/v1/forge/items/{owner}/{name}/{number}/milestone";
/// axum route pattern; build concrete paths with [`forge_item_labels`].
pub const FORGE_ITEM_LABELS: &str = "/v1/forge/items/{owner}/{name}/{number}/labels";

/// `/v1/forge/items/{owner}/{name}/{number}` of `repo` (`owner/name`).
fn forge_item(repo: &str, number: u64) -> String {
    let (owner, name) = repo.split_once('/').unwrap_or((repo, ""));
    format!(
        "/v1/forge/items/{}/{}/{number}",
        utf8_percent_encode(owner, NON_ALPHANUMERIC),
        utf8_percent_encode(name, NON_ALPHANUMERIC)
    )
}

pub fn forge_item_milestone(repo: &str, number: u64) -> String {
    format!("{}/milestone", forge_item(repo, number))
}

pub fn forge_item_labels(repo: &str, number: u64) -> String {
    format!("{}/labels", forge_item(repo, number))
}

/// axum route pattern; build concrete paths with [`forge_item_parent`].
pub const FORGE_ITEM_PARENT: &str = "/v1/forge/items/{owner}/{name}/{number}/parent";
/// axum route pattern; build concrete paths with [`forge_item_blocked_by`].
pub const FORGE_ITEM_BLOCKED_BY: &str = "/v1/forge/items/{owner}/{name}/{number}/blocked-by";
/// axum route pattern; build concrete paths with [`forge_item_comment`].
pub const FORGE_ITEM_COMMENT: &str = "/v1/forge/items/{owner}/{name}/{number}/comment";
/// axum route pattern; build concrete paths with [`forge_item_assignees`].
pub const FORGE_ITEM_ASSIGNEES: &str = "/v1/forge/items/{owner}/{name}/{number}/assignees";

pub fn forge_item_comment(repo: &str, number: u64) -> String {
    format!("{}/comment", forge_item(repo, number))
}

pub fn forge_item_assignees(repo: &str, number: u64) -> String {
    format!("{}/assignees", forge_item(repo, number))
}

/// axum route pattern; build concrete paths with [`forge_item_status`].
pub const FORGE_ITEM_STATUS: &str = "/v1/forge/items/{owner}/{name}/{number}/status";

pub fn forge_item_parent(repo: &str, number: u64) -> String {
    format!("{}/parent", forge_item(repo, number))
}

pub fn forge_item_blocked_by(repo: &str, number: u64) -> String {
    format!("{}/blocked-by", forge_item(repo, number))
}

pub fn forge_item_status(repo: &str, number: u64) -> String {
    format!("{}/status", forge_item(repo, number))
}
/// axum route pattern; build concrete paths with [`forge_pr_draft`].
pub const FORGE_PR_DRAFT: &str = "/v1/forge/prs/{owner}/{name}/{number}/draft";
pub fn forge_pr_draft(repo: &str, number: u64) -> String {
    let (owner, name) = repo.split_once('/').unwrap_or((repo, ""));
    format!("/v1/forge/prs/{owner}/{name}/{number}/draft")
}
pub const FORGE_PR_MERGE: &str = "/v1/forge/prs/{owner}/{name}/{number}/merge";
pub fn forge_pr_merge(repo: &str, number: u64) -> String {
    let (owner, name) = repo.split_once('/').unwrap_or((repo, ""));
    format!("/v1/forge/prs/{owner}/{name}/{number}/merge")
}
pub const WORKTREES: &str = "/v1/worktrees";
pub const WORKTREES_MAP: &str = "/v1/worktrees/map";
pub const WORKTREES_PRUNE: &str = "/v1/worktrees/prune";
pub const WORKTREES_GC: &str = "/v1/worktrees/gc";
pub const WORKTREES_DU: &str = "/v1/worktrees/du";
/// Deletes the local branches that are safe to delete (`POST`).
pub const BRANCHES_PRUNE: &str = "/v1/branches/prune";
pub const EVENTS: &str = "/v1/events";
/// SSE event name of the frame the daemon sends just before it ends event streams on
/// shutdown. A stream that ends without it should be resumed.
pub const SHUTDOWN_EVENT: &str = "shutdown";
pub const IDENTITY: &str = "/v1/setup/identity";

pub const FOCUS_GROUPS: &str = "/v1/focus-groups";
/// axum route pattern; build concrete paths with [`focus_group`].
pub const FOCUS_GROUP: &str = "/v1/focus-groups/{name}";

pub fn focus_group(name: &str) -> String {
    format!(
        "{FOCUS_GROUPS}/{}",
        utf8_percent_encode(name, NON_ALPHANUMERIC)
    )
}

pub fn project(selector: &str) -> String {
    format!(
        "/v1/projects/{}",
        utf8_percent_encode(selector, NON_ALPHANUMERIC)
    )
}

/// axum route pattern; build concrete paths with [`review_guides`].
pub const REVIEW_GUIDES: &str = "/v1/projects/{selector}/review-guides";
/// axum route pattern; build concrete paths with [`review_guide`].
pub const REVIEW_GUIDE: &str = "/v1/projects/{selector}/review-guide";

/// The review guides of a project: candidates and the remembered choice.
pub fn review_guides(selector: &str) -> String {
    format!("{}/review-guides", project(selector))
}

/// A project's remembered review guide choice (`PUT` sets, `DELETE` forgets).
pub fn review_guide(selector: &str) -> String {
    format!("{}/review-guide", project(selector))
}

/// axum route pattern; build concrete paths with [`project_selection`].
pub const PROJECT_SELECTION: &str = "/v1/projects/{selector}/selection";
/// axum route pattern; build concrete paths with [`project_selection_resolve`].
pub const PROJECT_SELECTION_RESOLVE: &str = "/v1/projects/{selector}/selection/resolve";
/// axum route pattern; build concrete paths with [`project_profile`].
pub const PROJECT_PROFILE: &str = "/v1/projects/{selector}/profiles/{name}";
/// axum route pattern; build concrete paths with [`project_default`].
pub const PROJECT_DEFAULT: &str = "/v1/projects/{selector}/defaults/{kind}";
/// axum route pattern; build concrete paths with [`user_default`].
pub const USER_DEFAULT: &str = "/v1/defaults/{kind}";

/// The profiles, personas and defaults of a project (`GET`).
pub fn project_selection(selector: &str) -> String {
    format!("{}/selection", project(selector))
}

/// Resolves a selection for a kind of work (`POST`; stores nothing).
pub fn project_selection_resolve(selector: &str) -> String {
    format!("{}/selection/resolve", project(selector))
}

/// One profile (`GET`).
pub fn project_profile(selector: &str, name: &str) -> String {
    format!(
        "{}/profiles/{}",
        project(selector),
        utf8_percent_encode(name, NON_ALPHANUMERIC)
    )
}

/// A project's default profile for `kind` (`PUT` sets, `DELETE` forgets).
pub fn project_default(selector: &str, kind: &str) -> String {
    format!(
        "{}/defaults/{}",
        project(selector),
        utf8_percent_encode(kind, NON_ALPHANUMERIC)
    )
}

/// The user's default profile for `kind` (`PUT` sets, `DELETE` forgets).
pub fn user_default(kind: &str) -> String {
    format!(
        "/v1/defaults/{}",
        utf8_percent_encode(kind, NON_ALPHANUMERIC)
    )
}

/// Sends one test desktop notification (`POST`), whatever the settings say.
pub const NOTIFY_TEST: &str = "/v1/notify/test";

/// Checks for a new vett release now, even with `updates.check` off (`POST`,
/// [`crate::UpdateCheckDto`]).
pub const UPDATE_CHECK: &str = "/v1/update/check";
/// `vett update` replaced the binary (`POST` [`crate::UpdateInstalledReq`],
/// [`crate::UpdateInstalledDto`]): records it and restarts the daemon once idle.
pub const UPDATE_INSTALLED: &str = "/v1/update/installed";

/// Agent cost totals (`GET`, [`crate::CostParams`]).
pub const COSTS: &str = "/v1/costs";
/// Today and the last 7 days by action, and the daily cap (`GET`, `?project=`).
pub const COSTS_SUMMARY: &str = "/v1/costs/summary";

pub const SETTINGS: &str = "/v1/settings";
/// axum route pattern; build concrete paths with [`setting`].
pub const SETTING: &str = "/v1/settings/{key}";

/// One setting (`PUT` sets it, `DELETE` unsets it; `?project=` for a project's).
pub fn setting(key: &str) -> String {
    format!(
        "/v1/settings/{}",
        utf8_percent_encode(key, NON_ALPHANUMERIC)
    )
}

pub const TASKS: &str = "/v1/tasks";
/// Suggests a new task's base branch (`POST`).
pub const TASKS_SUGGEST_BASE: &str = "/v1/tasks/suggest-base";
/// axum route pattern; build concrete paths with [`task`].
pub const TASK: &str = "/v1/tasks/{key}";
/// axum route pattern; build concrete paths with [`task_abandon`].
pub const TASK_ABANDON: &str = "/v1/tasks/{key}/abandon";

pub fn task(key: &str) -> String {
    format!("/v1/tasks/{}", utf8_percent_encode(key, NON_ALPHANUMERIC))
}

pub fn task_abandon(key: &str) -> String {
    format!("{}/abandon", task(key))
}

/// axum route pattern; build concrete paths with [`task_priority`].
pub const TASK_PRIORITY: &str = "/v1/tasks/{key}/priority";

/// Sets a task's priority (`PUT`).
pub fn task_priority(key: &str) -> String {
    format!("{}/priority", task(key))
}

/// axum route pattern; build concrete paths with [`task_status`].
pub const TASK_STATUS: &str = "/v1/tasks/{key}/status";

/// Sets a task's status (`PUT`).
pub fn task_status(key: &str) -> String {
    format!("{}/status", task(key))
}

/// Moves tasks along from their pull requests (`POST`): open → `in_review`, merged → `done`.
pub const TASKS_SYNC_PRS: &str = "/v1/tasks/sync-prs";

/// axum route pattern; build concrete paths with [`task_launched`].
pub const TASK_LAUNCHED: &str = "/v1/tasks/{key}/launched";

/// Records that a Claude Code session was launched for the task (`task.launched`).
pub fn task_launched(key: &str) -> String {
    format!("{}/launched", task(key))
}

/// Saved workflows: `GET` lists them, `POST` saves a new one.
pub const WORKFLOWS: &str = "/v1/workflows";
/// axum route pattern; build concrete paths with [`workflow`].
pub const WORKFLOW: &str = "/v1/workflows/{id}";
/// `POST` a [`crate::workflow::SuggestReq`].
pub const WORKFLOW_SUGGESTIONS: &str = "/v1/workflow-suggestions";
pub const WORKFLOW_OPTIONS: &str = "/v1/workflow-options";
/// `GET` lists the runs, newest first ([`crate::workflow::RunsQuery`]).
pub const WORKFLOW_RUNS: &str = "/v1/workflow-runs";
/// `GET` says how the newest run of each task is doing, now ([`crate::workflow::RunProgressDto`]).
pub const WORKFLOW_PROGRESS: &str = "/v1/workflow-progress";
/// axum route pattern; build concrete paths with [`workflow_run`].
pub const WORKFLOW_RUN: &str = "/v1/workflow-runs/{id}";
/// axum route pattern; build concrete paths with [`task_workflow_runs`].
pub const TASK_WORKFLOW_RUNS: &str = "/v1/tasks/{key}/workflow-runs";

/// One saved workflow (`GET`, `PUT`, `DELETE`).
pub fn workflow(id: &str) -> String {
    format!("{WORKFLOWS}/{}", utf8_percent_encode(id, NON_ALPHANUMERIC))
}

/// One run: `GET` it, or `POST` a [`crate::workflow::RunActionReq`]. Both answer the run.
pub fn workflow_run(id: &str) -> String {
    format!(
        "{WORKFLOW_RUNS}/{}",
        utf8_percent_encode(id, NON_ALPHANUMERIC)
    )
}

/// Makes a run of the task (`POST`).
pub fn task_workflow_runs(key: &str) -> String {
    format!("{}/workflow-runs", task(key))
}

/// axum route pattern; build concrete paths with [`task_launch_plan`].
pub const TASK_LAUNCH_PLAN: &str = "/v1/tasks/{key}/launch-plan";

/// Resolves the profile, persona and context a task's session runs with (`POST`; changes
/// nothing).
pub fn task_launch_plan(key: &str) -> String {
    format!("{}/launch-plan", task(key))
}

/// axum route pattern; build concrete paths with [`task_pr_draft`].
pub const TASK_PR_DRAFT: &str = "/v1/tasks/{key}/pr/draft";
/// axum route pattern; build concrete paths with [`task_pr`].
pub const TASK_PR: &str = "/v1/tasks/{key}/pr";

/// Drafts the task's pull request (`POST`; changes nothing).
pub fn task_pr_draft(key: &str) -> String {
    format!("{}/pr/draft", task(key))
}

/// Pushes the task's branch and opens its pull request (`POST`).
pub fn task_pr(key: &str) -> String {
    format!("{}/pr", task(key))
}

/// Creates an issue (`POST`).
pub const ISSUES: &str = "/v1/issues";
/// Drafts an issue (`POST`; changes nothing).
pub const ISSUES_DRAFT: &str = "/v1/issues/draft";

/// axum route pattern; build concrete paths with [`project_board`].
pub const PROJECT_BOARD: &str = "/v1/projects/{selector}/board";

/// The board a project's new issues go on, with its Status options (`GET`).
pub fn project_board(selector: &str) -> String {
    format!("{}/board", project(selector))
}

pub const BUILDS: &str = "/v1/builds";
/// axum route pattern; build concrete paths with [`build`].
pub const BUILD: &str = "/v1/builds/{key}";
/// axum route pattern; build concrete paths with [`build_cancel`].
pub const BUILD_CANCEL: &str = "/v1/builds/{key}/cancel";
/// axum route pattern; build concrete paths with [`build_log`].
pub const BUILD_LOG: &str = "/v1/builds/{key}/log";
/// axum route pattern; build concrete paths with [`build_fetch`].
pub const BUILD_FETCH: &str = "/v1/builds/{key}/fetch";

pub fn build(key: &str) -> String {
    format!("/v1/builds/{}", utf8_percent_encode(key, NON_ALPHANUMERIC))
}

pub fn build_cancel(key: &str) -> String {
    format!("{}/cancel", build(key))
}

pub fn build_log(key: &str) -> String {
    format!("{}/log", build(key))
}

/// Copy files from a remote build (`POST`).
pub fn build_fetch(key: &str) -> String {
    format!("{}/fetch", build(key))
}

pub const REVIEWS: &str = "/v1/reviews";
pub const REVIEW_REQUESTS: &str = "/v1/reviews/requests";
pub const REVIEW_REQUESTS_STREAM: &str = "/v1/reviews/requests/stream";
pub const REVIEWS_START: &str = "/v1/reviews/start";
/// axum route pattern; build concrete paths with [`review`].
pub const REVIEW: &str = "/v1/reviews/{key}";
/// axum route pattern; build concrete paths with [`review_draft`].
pub const REVIEW_DRAFT: &str = "/v1/reviews/{key}/draft";
/// axum route pattern; build concrete paths with [`review_post`].
pub const REVIEW_POST: &str = "/v1/reviews/{key}/post";
/// axum route pattern; build concrete paths with [`review_cancel`].
pub const REVIEW_CANCEL: &str = "/v1/reviews/{key}/cancel";
/// axum route pattern; build concrete paths with [`review_log`].
pub const REVIEW_LOG: &str = "/v1/reviews/{key}/log";

pub fn review(key: &str) -> String {
    format!("/v1/reviews/{}", utf8_percent_encode(key, NON_ALPHANUMERIC))
}

pub fn review_draft(key: &str) -> String {
    format!("{}/draft", review(key))
}

pub fn review_post(key: &str) -> String {
    format!("{}/post", review(key))
}

pub fn review_cancel(key: &str) -> String {
    format!("{}/cancel", review(key))
}

pub fn review_log(key: &str) -> String {
    format!("{}/log", review(key))
}

/// Installed packages and their state (`GET`, [`crate::PackagesDto`]).
pub const PACKAGES: &str = "/v1/packages";
/// Reads `vett.ron`, manifests and approvals again (`POST`).
pub const PACKAGES_RELOAD: &str = "/v1/packages/reload";
/// A tab's rows (`POST` [`crate::PackageSourceReq`]).
pub const PACKAGES_SOURCE: &str = "/v1/packages/source";
/// A tab's widget tree (`POST` `ViewContext`).
pub const PACKAGES_RENDER: &str = "/v1/packages/render";
pub const PACKAGES_FRAME: &str = "/v1/packages/frame";
/// A command bound to a key (`POST` [`crate::PackageCommandReq`]).
pub const PACKAGES_COMMAND: &str = "/v1/packages/command";
/// Tells a view how an action it started ended.
pub const PACKAGES_ACTION_RESULT: &str = "/v1/packages/action_result";
pub const PACKAGES_ACT: &str = "/v1/packages/act";
/// An action on rows (`POST` [`crate::PackageActionReq`]).
pub const PACKAGES_ACTION: &str = "/v1/packages/action";
/// Server-sent [`crate::PackageNotice`]s.
pub const PACKAGES_EVENTS: &str = "/v1/packages/events";
/// Key bindings and theme (`GET`, [`crate::UiDto`]).
pub const UI: &str = "/v1/ui";

/// Paired devices (local socket): `GET` lists them.
pub const DEVICES: &str = "/v1/devices";
/// A paired device (local socket): `DELETE` revokes it.
pub const DEVICE: &str = "/v1/devices/{id}";
/// Whether devices may connect at all (local socket): `GET`, `PUT`.
pub const DEVICES_ACCESS: &str = "/v1/devices/access";
/// Open pairing (local socket): `POST`.
pub const DEVICES_PAIRING: &str = "/v1/devices/pairing";
/// Redeem a pairing code (device listener only, no token): `POST`.
pub const DEVICES_PAIR: &str = "/v1/devices/pair";

pub fn device(id: &str) -> String {
    format!(
        "/v1/devices/{}",
        percent_encoding::utf8_percent_encode(id, percent_encoding::NON_ALPHANUMERIC)
    )
}

/// The tab-model protocol for a client that cannot reach its socket: `GET` with
/// `Upgrade: `[`MODELS_PROTOCOL`], after which the connection speaks it.
pub const MODELS: &str = "/v1/models";
pub const MODELS_PROTOCOL: &str = "vett-models";
