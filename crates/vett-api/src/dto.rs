use serde::{Deserialize, Serialize};

use crate::{ErrorBody, ErrorCode};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct HealthDto {
    pub ok: bool,
    pub version: String,
    pub pid: u32,
}

/// Answer of `POST /v1/notify/test`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct NotifyTestDto {
    /// Whether it was handed to the desktop (`false` never happens; failures are errors).
    pub sent: bool,
    /// `notifications.enabled`: whether events notify at all.
    pub enabled: bool,
}

/// A vett release newer than the running daemon.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct UpdateDto {
    /// The running version, e.g. `0.4.0`.
    pub current: String,
    /// The newest release, e.g. `0.4.1`.
    pub latest: String,
    /// Its tag, e.g. `v0.4.1`.
    pub tag: String,
    pub notes_url: String,
}

/// Answer of `POST /v1/update/check`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct UpdateCheckDto {
    /// The daemon's version.
    pub current: String,
    /// The newest newer release; `None` when vett is up to date.
    pub available: Option<UpdateDto>,
    /// `updates.auto`.
    pub auto: String,
    /// `updates.check`.
    pub checks: bool,
}

/// Body of `POST /v1/update/installed`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct UpdateInstalledReq {
    pub from: String,
    pub to: String,
    #[serde(default)]
    pub rolled_back: bool,
}

/// Answer of `POST /v1/update/installed`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct UpdateInstalledDto {
    /// The daemon restarts now (`false`: once the work in `waiting_for` ended).
    pub restarting_now: bool,
    /// What it waits for, e.g. `1 build running`; empty when restarting now.
    #[serde(default)]
    pub waiting_for: String,
    /// The installed vett is older than the daemon (a downgrade or rollback): it may not be
    /// able to open the daemon's database, so the daemon keeps running until restarted by
    /// hand (`vett daemon restart`, which checks first from vett 0.4.0 on).
    #[serde(default)]
    pub manual: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct StatusDto {
    pub version: String,
    pub pid: u32,
    pub started_at: String,
    pub uptime_secs: u64,
    pub projects: usize,
    pub socket: String,
    #[serde(default)]
    pub builds_running: usize,
    #[serde(default)]
    pub builds_queued: usize,
    #[serde(default)]
    pub reviews_running: usize,
    #[serde(default)]
    pub reviews_queued: usize,
    /// Queued reviews in start order, each with the limit holding it.
    #[serde(default)]
    pub review_queue: Vec<QueuedReviewDto>,
    /// Drafted reviews waiting to be posted (or discarded).
    #[serde(default)]
    pub reviews_drafted: usize,
    /// Whether the daemon keeps the machine awake (`power.keep_awake`).
    #[serde(default)]
    pub keep_awake: KeepAwakeDto,
    /// Each configured `[remote.NAME]` build host, by name.
    #[serde(default)]
    pub remotes: Vec<RemoteStatusDto>,
    /// What this daemon recovered at startup from a previous one that died.
    #[serde(default)]
    pub recovered: RecoveredDto,
    /// The GitHub API budgets; `None` when they could not be read.
    #[serde(default)]
    pub github: Option<GhLimitsDto>,
    /// A newer vett release, found by the last check (boxed: rarely there).
    #[serde(default)]
    pub update: Option<Box<UpdateDto>>,
    /// The binary was updated; the daemon restarts on it once idle.
    #[serde(default)]
    pub restart_pending: bool,
}

/// One GitHub API budget (`GET /rate_limit`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct GhBudgetDto {
    pub limit: u64,
    pub remaining: u64,
    pub used: u64,
    /// RFC 3339; when `remaining` goes back to `limit`.
    pub reset: String,
    /// Below `github.floor_pct` (of `github.max_calls_per_hour` when set): background
    /// polling of it pauses until `reset`.
    pub low: bool,
}

/// Both GitHub API budgets, and how vett routes its reads (`/v1/github/limits`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct GhLimitsDto {
    pub rest: GhBudgetDto,
    pub graphql: GhBudgetDto,
    /// `graphql`, or `rest` while GraphQL is low and REST is not (pull request and issue
    /// lists go over REST then).
    pub reads_via: String,
    /// RFC 3339; when GitHub reported these.
    pub fetched_at: String,
}

/// Work a previous daemon left running, and what this one did with it when it started.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct RecoveredDto {
    /// Interrupted reviews queued again: they draft again, and never post on their own.
    #[serde(default)]
    pub reviews_requeued: usize,
    /// Interrupted reviews failed: restarts interrupted them too often.
    #[serde(default)]
    pub reviews_failed: usize,
    /// Interrupted builds, cancelled (a build is not run twice on its own).
    #[serde(default)]
    pub builds_cancelled: usize,
    /// The ids of those builds, to offer running them again (`vett build rerun <id>`).
    #[serde(default)]
    pub builds_cancelled_ids: Vec<String>,
    /// Build process groups the previous daemon left running, stopped.
    #[serde(default)]
    pub builds_stopped: usize,
    /// Agent processes the previous daemon left running, stopped.
    #[serde(default)]
    pub agents_stopped: usize,
}

impl RecoveredDto {
    /// Whether there was anything to recover.
    pub fn any(&self) -> bool {
        *self != Self::default()
    }
}

/// A queued review and why it waits.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct QueuedReviewDto {
    pub id: String,
    pub repo: String,
    pub number: u64,
    pub priority: String,
    /// The limit holding it; `None` when it only waits its turn.
    #[serde(default)]
    pub held_by: Option<String>,
}

/// A remote build host's load.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct RemoteStatusDto {
    pub name: String,
    pub running: usize,
    pub queued: usize,
    pub max_concurrent: usize,
}

/// `power.keep_awake` and what it does right now. Also the payload of `power.keep_awake`
/// events.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct KeepAwakeDto {
    /// `off`, `while_busy` or `always`.
    pub mode: String,
    /// A sleep inhibitor is held.
    pub active: bool,
    /// Why, e.g. `2 reviews running`.
    #[serde(default)]
    pub reason: Option<String>,
}

impl Default for KeepAwakeDto {
    fn default() -> Self {
        Self {
            mode: "while_busy".to_string(),
            active: false,
            reason: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct ProjectDto {
    pub id: String,
    pub name: String,
    pub root: String,
    pub repo: String,
    pub default_branch: String,
    pub registered_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct RegisterProjectReq {
    /// Absolute path inside the repository.
    pub path: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
#[serde(rename_all = "snake_case")]
pub enum ItemStateDto {
    Open,
    Closed,
    Merged,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct CiCheckDto {
    pub name: String,
    /// `success`, `failure`, `pending` or `neutral`.
    pub state: String,
    #[serde(default)]
    pub detail: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, vett_engine::LuauType)]
pub struct CiStatusDto {
    /// `success`, `failure`, `pending`, `neutral`, or `null` when no checks exist.
    #[serde(default)]
    pub state: Option<String>,
    /// Failing checks (names and failure detail).
    #[serde(default)]
    pub failed: Vec<CiCheckDto>,
    #[serde(default)]
    pub total: u32,
    #[serde(default)]
    pub pending: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct PullRequestDto {
    pub repo: String,
    pub number: u64,
    pub title: String,
    pub author: String,
    pub state: ItemStateDto,
    pub draft: bool,
    pub url: String,
    pub head_ref: String,
    #[serde(default)]
    pub base_ref: String,
    /// Title of the milestone, if any.
    #[serde(default)]
    pub milestone: Option<String>,
    #[serde(default)]
    pub labels: Vec<String>,
    pub updated_at: String,
    /// Where it sits on its GitHub Projects board; `null` when on none or unknown.
    #[serde(default)]
    pub board_status: Option<BoardStatusDto>,
    /// The overall review status; `null` when unknown (an older daemon).
    #[serde(default)]
    pub review_status: Option<ReviewStatusDto>,
    /// `mergeable`, `conflicting`, or `unknown` (empty from older daemons).
    #[serde(default)]
    pub mergeable: String,
    /// Rollup of CI checks on the PR head; `null` when none or unknown.
    #[serde(default)]
    pub ci_status: Option<CiStatusDto>,
    /// Review threads neither resolved nor outdated; `null` when not fetched (only your own
    /// pull requests, `vett list my-prs`, are asked).
    #[serde(default)]
    pub unresolved_threads: Option<u32>,
}

/// A pull request's overall review status.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct ReviewStatusDto {
    /// `approved`, `changes_requested`, `pending` (requested reviews outstanding) or `none`.
    pub status: String,
    /// Submitted reviews that only comment.
    pub comments: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changes_requested_by: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub approved_by: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending_from: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct IssueDto {
    pub repo: String,
    pub number: u64,
    pub title: String,
    pub author: String,
    pub assignees: Vec<String>,
    pub state: ItemStateDto,
    pub labels: Vec<String>,
    /// Title of the milestone, if any.
    #[serde(default)]
    pub milestone: Option<String>,
    pub url: String,
    pub updated_at: String,
    /// Where it sits on its GitHub Projects board; `null` when on none or unknown.
    #[serde(default)]
    pub board_status: Option<BoardStatusDto>,
    /// The sub-issue parent's number; `null` when it has none.
    #[serde(default)]
    pub parent: Option<u64>,
    /// The open issues blocking it.
    #[serde(default)]
    pub blocked_by: Vec<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct WorktreeDto {
    pub project: String,
    pub path: String,
    pub branch: Option<String>,
    pub head: String,
    pub detached: bool,
    pub managed: bool,
}

fn default_launcher() -> String {
    "claude".to_string()
}

/// A live agent/launcher session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct AgentDto {
    pub pid: u32,
    /// When the process started (RFC 3339).
    pub started: String,
    /// The task slug when vett launched the session.
    #[serde(default)]
    pub vett_task: Option<String>,
    /// Which launcher or agent owns this session (`claude`, `codex`, `vscode-claude`, `vscode-codex`, ...).
    #[serde(default = "default_launcher")]
    pub launcher: String,
    /// Optional short status reported by the detector/launcher.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
}

impl AgentDto {
    /// Returns `true` when this entry represents an active AI agent session rather than a
    /// passive open IDE window (`vscode`).
    #[must_use]
    pub fn is_active_agent(&self) -> bool {
        self.launcher != "vscode"
    }
}

/// A worktree of a registered project and the sessions running in it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct WorktreeRowDto {
    pub project: String,
    pub path: String,
    pub branch: Option<String>,
    pub head: String,
    pub detached: bool,
    /// `main`, `task`, `review` or `other`.
    pub kind: String,
    /// The task's slug when `kind` is `task`.
    #[serde(default)]
    pub task: Option<String>,
    /// Uncommitted changes; `null` when unknown or the directory is missing.
    #[serde(default)]
    pub dirty: Option<bool>,
    /// The directory no longer exists.
    pub missing: bool,
    /// `null` when the process scan failed (see `agents_error`).
    #[serde(default)]
    pub agents: Option<Vec<AgentDto>>,
    /// `"removable"`, `"probably_done"`, or `null`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggestion: Option<String>,
    /// Why this worktree is suggested (`removable`/`probably_done`), or why it is kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggestion_reason: Option<String>,
    /// Linked PR number when known locally (cached or recorded on the task).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pr_number: Option<u64>,
    /// The linked PR's cached state (`open`, `closed`, `merged`), when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pr_state: Option<String>,
    /// The linked task's status (e.g. `in_progress`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_status: Option<String>,
    /// Commits not on any remote-tracking branch, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unpushed: Option<u64>,
}

/// `GET /v1/worktrees/map`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct WorktreeMapDto {
    /// Asked with `quick`: `dirty`, `unpushed` and the suggestion fields were not computed.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub quick: bool,
    pub items: Vec<WorktreeRowDto>,
    pub warnings: Vec<WarningDto>,
    /// Why the process scan failed, when it did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agents_error: Option<ErrorBody>,
}

/// `POST /v1/worktrees/prune`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, vett_engine::LuauType)]
#[allow(clippy::struct_excessive_bools)]
pub struct PruneReq {
    #[serde(default)]
    pub scope: ScopeParam,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Also remove worktrees with uncommitted changes.
    #[serde(default)]
    pub force: bool,
    /// Report what would be removed, remove nothing.
    #[serde(default)]
    pub dry_run: bool,
    /// Remove at most these worktrees (the confirmed dry run's `removed`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub only: Option<Vec<String>>,
    /// Only remove worktrees suggested as removable (clean, pushed/up-to-date, merged/done, idle).
    #[serde(default)]
    pub suggested: bool,
    /// Also delete each removed worktree's local branch (when safe).
    #[serde(default)]
    pub delete_branch: bool,
}

/// `POST /v1/branches/prune`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, vett_engine::LuauType)]
pub struct BranchPruneReq {
    #[serde(default)]
    pub scope: ScopeParam,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Every local branch, not only `vett/*` ones.
    #[serde(default)]
    pub all: bool,
    /// Also delete branches with unpushed commits and no open pull request, and branches
    /// checked out in a clean worktree without an agent (removing the worktree).
    #[serde(default)]
    pub force: bool,
    /// Report what would be deleted, delete nothing.
    #[serde(default)]
    pub dry_run: bool,
    /// Delete at most these branches (the confirmed dry run's `deleted`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub only: Option<Vec<BranchRefDto>>,
}

/// A local branch of a project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct BranchRefDto {
    pub project: String,
    pub branch: String,
}

/// A branch `vett branch prune` deleted (or would).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct PrunedBranchDto {
    pub project: String,
    pub branch: String,
    /// Why it is safe to delete.
    pub reason: String,
    /// The worktree removed with it (only with `force`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<String>,
    /// The linked task's slug, and the status it moved (or would move) to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_status: Option<String>,
}

/// A branch `vett branch prune` kept.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct SkippedBranchDto {
    pub project: String,
    pub branch: String,
    pub reason: String,
    /// `force` would delete it.
    pub forcible: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct FailedBranchDto {
    pub project: String,
    pub branch: String,
    pub error: ErrorBody,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, vett_engine::LuauType)]
pub struct BranchPruneReportDto {
    pub deleted: Vec<PrunedBranchDto>,
    pub skipped: Vec<SkippedBranchDto>,
    pub failed: Vec<FailedBranchDto>,
    #[serde(default)]
    pub warnings: Vec<String>,
}

/// `POST /v1/worktrees/gc`: applies each project's `worktree.gc.*` policy.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, vett_engine::LuauType)]
pub struct GcReq {
    #[serde(default)]
    pub scope: ScopeParam,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Report what would be done, change nothing.
    #[serde(default)]
    pub dry_run: bool,
    /// Act on at most these worktrees (the confirmed dry run's `actions`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub only: Option<Vec<String>>,
}

/// One thing garbage collection did (or, in a dry run, would do).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct GcActionDto {
    pub project: String,
    pub path: String,
    #[serde(default)]
    pub task: Option<String>,
    /// `remove` (the worktree; its branch is kept) or `clean_build` (only `target/`).
    pub action: String,
    pub reason: String,
    /// Bytes freed (or that would be).
    pub bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, vett_engine::LuauType)]
pub struct GcReportDto {
    pub actions: Vec<GcActionDto>,
    /// Worktrees a rule matched but that were kept (local changes, unpushed commits, a
    /// running agent).
    pub kept: Vec<SkippedDto>,
    pub failed: Vec<FailedDto>,
}

/// `GET /v1/worktrees/du`: the disk each worktree uses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct DiskUsageDto {
    pub project: String,
    pub path: String,
    /// `main`, `task`, `review` or `other`.
    pub kind: String,
    #[serde(default)]
    pub task: Option<String>,
    #[serde(default)]
    pub missing: bool,
    /// Everything in the directory, build output included.
    pub total_bytes: u64,
    /// The build output (`target/`).
    pub build_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct SkippedDto {
    pub path: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct FailedDto {
    pub path: String,
    pub error: ErrorBody,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct PrunedItemDto {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, vett_engine::LuauType)]
pub struct PruneReportDto {
    /// With `dry_run`: what would be removed.
    pub removed: Vec<String>,
    pub skipped: Vec<SkippedDto>,
    pub failed: Vec<FailedDto>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub items: Vec<PrunedItemDto>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub branches_deleted: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tasks_done: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct WarningDto {
    pub repo: String,
    pub code: ErrorCode,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    /// Only the board Status is missing: the items are listed, with their GitHub state.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub board: bool,
}

/// The Status column an issue or PR sits in on a GitHub Projects board.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct BoardStatusDto {
    /// The project's title.
    pub project: String,
    /// The Status option, e.g. `In Review`.
    pub name: String,
    /// GitHub's colour name of the option (`GRAY`, `BLUE`, `GREEN`, `YELLOW`, `ORANGE`,
    /// `RED`, `PINK`, `PURPLE`); empty when unknown.
    pub color: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct ListDto<T> {
    pub items: Vec<T>,
    pub warnings: Vec<WarningDto>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct EventDto {
    pub seq: u64,
    pub at: String,
    pub kind: String,
    pub project: Option<String>,
    pub payload: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct IdentityDto {
    pub login: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct StopDto {
    pub stopped: bool,
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, vett_engine::LuauType,
)]
#[serde(rename_all = "snake_case")]
pub enum ScopeParam {
    #[default]
    All,
    Current,
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, vett_engine::LuauType,
)]
#[serde(rename_all = "snake_case")]
pub enum StateParam {
    #[default]
    Open,
    Closed,
}

fn default_limit() -> u32 {
    30
}

#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_zero(v: &u32) -> bool {
    *v == 0
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct ListParams {
    #[serde(default)]
    pub scope: ScopeParam,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default)]
    pub state: StateParam,
    #[serde(default)]
    pub mine: bool,
    #[serde(default = "default_limit")]
    pub limit: u32,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub offset: u32,
    /// Comma-separated project selectors (name, id, root or `owner/name`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projects: Option<String>,
}

impl Default for ListParams {
    fn default() -> Self {
        Self {
            scope: ScopeParam::default(),
            cwd: None,
            state: StateParam::default(),
            mine: false,
            limit: default_limit(),
            offset: 0,
            projects: None,
        }
    }
}

/// Frame emitted on streaming list endpoints (`GET /v1/forge/prs/stream`,
/// `GET /v1/reviews/requests/stream`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum StreamFrameDto<T> {
    Batch {
        repo: String,
        items: Vec<T>,
        #[serde(default)]
        warnings: Vec<WarningDto>,
    },
    Done {
        has_more: bool,
    },
}

/// Query for `GET /v1/worktrees/map`: [`ScopeParams`], and `quick` to skip the slow
/// per-worktree git work (local changes, unpushed and merged state, removal suggestions).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, vett_engine::LuauType)]
pub struct WorktreeMapParams {
    #[serde(default)]
    pub scope: ScopeParam,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projects: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub quick: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, vett_engine::LuauType)]
pub struct ScopeParams {
    #[serde(default)]
    pub scope: ScopeParam,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Comma-separated project selectors, instead of `scope` (name, id, root or `owner/name`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projects: Option<String>,
}

/// Query for `GET /v1/events` (server-sent events). Where the stream starts, first match wins:
/// the `Last-Event-ID` header, then `after` (events with a greater `seq`), then `tail=true`
/// (only events newer than the newest one now; the first frame is then an `id:`-only frame
/// carrying that `seq`, so a client can resume from it), else from the start of the log.
///
/// The stream ends early, without a terminal frame, when the replay hits its page limit or the
/// client falls behind; the client then reconnects with the last `seq` it saw. On daemon
/// shutdown the last frame is `event: shutdown` ([`crate::routes::SHUTDOWN_EVENT`]).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, vett_engine::LuauType)]
pub struct EventsParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<u64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub tail: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct TaskDto {
    pub id: String,
    /// Project name.
    pub project: String,
    pub project_id: String,
    /// The project's repository, `owner/name` (empty from older daemons).
    #[serde(default)]
    pub repo: String,
    pub name: String,
    pub slug: String,
    pub kind: String,
    /// The owner's login, or `agent`.
    pub owner: Option<String>,
    pub branch: String,
    pub base: String,
    pub worktree: String,
    pub owned_paths: Vec<String>,
    pub status: String,
    /// The pull request vett opened for the branch (absent from older daemons).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pr_number: Option<u64>,
    /// The issue of the project's repository the task is for (`task new --from-issue`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issue: Option<u64>,
    /// `urgent`, `high`, `normal` or `low` (`normal` from older daemons).
    #[serde(default = "normal")]
    pub priority: String,
    pub created_at: String,
    pub updated_at: String,
}

fn normal() -> String {
    "normal".to_string()
}

/// The priorities of tasks and review runs, most urgent first.
pub const PRIORITIES: [&str; 4] = ["urgent", "high", "normal", "low"];

/// `PUT /v1/tasks/{key}/priority`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct SetPriorityReq {
    /// One of [`PRIORITIES`].
    pub priority: String,
}

/// A task's statuses, in the order work moves through them.
pub const TASK_STATUSES: [&str; 7] = [
    "planned",
    "claimed",
    "in_progress",
    "in_review",
    "done",
    "blocked",
    "abandoned",
];

/// `PUT /v1/tasks/{key}/status`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct SetTaskStatusReq {
    /// One of [`TASK_STATUSES`] but `abandoned` (that is `POST /v1/tasks/{key}/abandon`).
    pub status: String,
}

/// A task `POST /v1/tasks/sync-prs` moved.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct TaskMovedDto {
    pub task: TaskDto,
    /// Its status before; [`TaskDto::status`] is the new one.
    pub from: String,
    /// The pull request that moved it; absent when its branch merged without one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pr: Option<u64>,
}

/// `POST /v1/tasks/sync-prs` (the project is in the query, as for listing tasks).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, vett_engine::LuauType)]
pub struct TaskSyncDto {
    pub moved: Vec<TaskMovedDto>,
    /// Projects whose pull requests could not be read, with why.
    #[serde(default)]
    pub warnings: Vec<String>,
}

/// The project is `project` (name, id, root or `owner/name`), or else the one containing
/// `cwd`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct CreateTaskReq {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// `dev` (default), `review`, `triage` or `custom`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// Defaults to the project's default branch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    #[serde(default)]
    pub owned_paths: Vec<String>,
    /// One of [`PRIORITIES`]; default `normal`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority: Option<String>,
    /// The issue (of the project's repository) the task is for; it must exist. An empty
    /// `name` then means the issue's title. Its pull request closes the issue, and its
    /// sessions start with the issue's text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issue: Option<u64>,
    /// Pull request number (of the project's repository) whose `refs/pull/<pr>/head` commit
    /// seeds the worktree branch while keeping `base` (or the default branch) for PRs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pr: Option<u64>,
    /// An open pull request (of the project's repository) to work on: the task's branch is
    /// its head branch, so pushing it updates the pull request, and the task follows it. An
    /// empty `name` then means its title. Not with `base` or `pr`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adopt_pr: Option<u64>,
}

/// An issue a task is started from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct IssueRef {
    /// `owner/name`; empty means the project's repository.
    #[serde(default)]
    pub repo: String,
    pub number: u64,
}

/// `POST /v1/tasks/suggest-base`: asks the agent for a new task's base branch. Creates
/// nothing.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, vett_engine::LuauType)]
pub struct SuggestBaseReq {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// Used when `project` is not given, as for creating a task.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issue: Option<IssueRef>,
    /// Override the project's `agent.helper.*` profile for this suggestion.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// Run the agent even past `cost.daily_cap_usd` (else refused, exit 4).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub force_over_cap: bool,
}

/// The checked suggestion: `base` is a known branch (else the default branch, and `reason`
/// says so); `reason` is one line of at most 200 characters.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct SuggestBaseDto {
    pub base: String,
    pub reason: String,
    pub default_branch: String,
}

/// Narrows task lookups to one project (name or id).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, vett_engine::LuauType)]
pub struct TaskQuery {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, vett_engine::LuauType)]
pub struct AbandonTaskReq {
    #[serde(default)]
    pub remove_worktree: bool,
    #[serde(default)]
    pub force: bool,
}

/// Query parameters for `DELETE /v1/tasks/{key}`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, vett_engine::LuauType)]
pub struct DeleteTaskQuery {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(default)]
    pub remove_worktree: bool,
    #[serde(default)]
    pub force: bool,
    #[serde(default)]
    pub delete_branch: bool,
}

/// Outcome of `DELETE /v1/tasks/{key}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct DeletedTaskDto {
    #[serde(flatten)]
    pub task: TaskDto,
    #[serde(default)]
    pub branch_deleted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch_error: Option<String>,
}

/// An interactive session the client launched for a task. The prompt is never sent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct TaskLaunchedReq {
    /// The permission mode, e.g. `plan` or `bypassPermissions`.
    pub mode: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// The terminal program or target that opened the session, e.g. `kitty` or `vscode (openai.chatgpt)`.
    pub terminal: String,
    /// Which launcher opened the session (defaults to `claude` when omitted).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launcher: Option<String>,
}

/// Body of `POST /v1/tasks/{key}/launch-plan`: what the session of a task runs as. Nothing
/// is recorded; the client opens the window.
///
/// The selection's `model`, `effort` and `permission_mode` are the launch's own: the client
/// puts its flags there, and there are no separate outer fields (so no duplicate JSON keys).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, vett_engine::LuauType)]
pub struct TaskLaunchReq {
    /// The `@path` references of the prompt (without the `@`), in order. They come first in
    /// the context and are never read by the daemon: the prompt carries them. The prompt
    /// itself is never sent.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mentions: Vec<String>,
    /// The profile, persona, context and the launch's model, effort and mode.
    #[serde(flatten, default)]
    pub selection: SelectionRequestDto,
}

/// What `POST /v1/tasks/{key}/launch-plan` resolved.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct TaskLaunchPlanDto {
    /// The profile that applies, if any.
    #[serde(default)]
    pub profile: Option<String>,
    /// The permission mode; `default` when nothing sets one.
    pub mode: String,
    #[serde(default)]
    pub effort: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    /// The persona's text.
    #[serde(default)]
    pub persona: Option<String>,
    /// Context files (paths in the project clone, `/`-separated) to attach, read and checked by
    /// the daemon; the `@` mentions of the prompt are not among them.
    #[serde(default)]
    pub context: Vec<String>,
    /// The task's issue (title, labels, body, comments) to put at the start of the prompt;
    /// `None` when the task has no issue or it could not be read (then see `warnings`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issue: Option<String>,
    /// What the plan had to leave out, and why.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    /// The project's main checkout path (used when opening VS Code at the project root).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_root: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct BuildDto {
    pub id: String,
    /// Last 8 characters of `id` (ids made close together share their leading characters);
    /// accepted wherever a build id is.
    pub short_id: String,
    /// Project name, when the build belongs to a task or `cwd` is inside a registered project.
    pub project: Option<String>,
    pub task: Option<String>,
    pub command: String,
    pub cwd: String,
    pub priority: String,
    pub state: String,
    pub requested_by: String,
    pub queued_at: String,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    pub exit_code: Option<i32>,
    pub reason: Option<String>,
    pub log: String,
    /// Why a queued build is not running yet.
    pub waiting: Option<String>,
    /// Where it was asked to run: `local` or `remote:<name>`.
    #[serde(default = "local_target")]
    pub target: String,
    /// Where it runs: `target`, or `local` when a remote build fell back.
    #[serde(default = "local_target")]
    pub ran_on: String,
    /// Why a remote build ran locally instead.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback: Option<String>,
}

fn local_target() -> String {
    "local".to_string()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct SubmitBuildReq {
    pub command: String,
    /// Absolute directory to run in.
    pub cwd: String,
    /// `interactive` (default), `workflow` or `background`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority: Option<String>,
    /// Full task id the build belongs to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requested_by: Option<String>,
    /// Run on this `[remote.NAME]` instead of the project's default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote: Option<String>,
    /// Run locally even when the project has a default remote. Not with `remote`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub local: bool,
}

impl SubmitBuildReq {
    /// The request that queues `build` again: same command, directory, task, priority and
    /// target (a build asked to run locally stays local).
    pub fn again(build: &BuildDto, requested_by: Option<String>) -> Self {
        let remote = build.target.strip_prefix("remote:").map(str::to_string);
        Self {
            command: build.command.clone(),
            cwd: build.cwd.clone(),
            priority: Some(build.priority.clone()),
            task: build.task.clone(),
            requested_by,
            local: remote.is_none(),
            remote,
        }
    }
}

/// `POST /v1/builds/{key}/fetch`: copy files from a remote build's source tree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct FetchBuildReq {
    /// An existing absolute local directory.
    pub destination: String,
    /// Relative to the build's source tree; their layout is kept below `destination`.
    pub paths: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct FetchBuildDto {
    pub build: BuildDto,
    pub destination: String,
    /// The fetched paths, normalized.
    pub paths: Vec<String>,
}

fn default_build_limit() -> u32 {
    20
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct BuildListParams {
    /// Finished builds too (newest first); otherwise only queued and running ones.
    #[serde(default)]
    pub all: bool,
    #[serde(default = "default_build_limit")]
    pub limit: u32,
    /// Only this project's builds (name, id, root path or `owner/repo`), among the 500 newest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
}

impl Default for BuildListParams {
    fn default() -> Self {
        Self {
            all: false,
            limit: default_build_limit(),
            project: None,
        }
    }
}

/// Query for `POST /v1/daemon/shutdown`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, vett_engine::LuauType)]
pub struct ShutdownParams {
    /// Refuse (409 `conflict`) unless no build and no review is queued or running.
    #[serde(default)]
    pub if_idle: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, vett_engine::LuauType)]
pub struct CancelBuildReq {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, vett_engine::LuauType)]
pub struct BuildLogParams {
    #[serde(default)]
    pub offset: u64,
    /// Bytes to read: default 64 KiB, at least 4, at most 1 MiB.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<u32>,
}

/// A slice of a build's log. Keep requesting from `next_offset`; once `finished` is true and
/// `data` comes back empty, the whole log has been read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct BuildLogDto {
    pub offset: u64,
    pub next_offset: u64,
    pub data: String,
    pub finished: bool,
    pub state: String,
}

/// Review verdicts a draft may carry, as `ReviewDraftDto::verdict` spells them. Old rows and
/// clients may still hold `comment`, which the daemon refuses to save or post.
pub const REVIEW_VERDICTS: &[&str] = &["approve", "request_changes"];
/// Comment severities, as `DraftCommentDto::severity` spells them.
pub const REVIEW_SEVERITIES: &[&str] = &["blocker", "major", "minor", "nit"];
/// Diff sides, as `DraftCommentDto::side` spells them.
pub const REVIEW_SIDES: &[&str] = &["left", "right"];
/// Agent effort levels, as `StartReviewsRequest::effort` and `ReviewDto::effort` spell them.
pub const REVIEW_EFFORTS: &[&str] = &["low", "medium", "high", "xhigh", "max"];
/// Review states, as `ReviewDto::state` spells them. `posted`, `failed` and `cancelled` are
/// final.
pub const REVIEW_STATES: &[&str] = &[
    "queued",
    "running",
    "drafted",
    "posted",
    "failed",
    "cancelled",
];

fn default_side() -> String {
    "right".to_string()
}

fn default_true() -> bool {
    true
}

/// One inline comment of a review draft.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct DraftCommentDto {
    /// File path relative to the repository root.
    pub path: String,
    /// Line number (1-based) in the diff side's version of the file.
    pub line: u32,
    /// `left` (the base) or `right` (the head, default).
    #[serde(default = "default_side")]
    pub side: String,
    pub body: String,
    /// `blocker`, `major`, `minor` or `nit`.
    pub severity: String,
    /// Only included comments are posted (default true).
    #[serde(default = "default_true")]
    pub included: bool,
}

/// What the agent proposes to post; editable until posted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct ReviewDraftDto {
    /// `approve` or `request_changes` (a legacy `comment` is refused on save and post).
    pub verdict: String,
    /// The review body. Required (non-blank) to post `request_changes`.
    pub summary: String,
    #[serde(default)]
    pub comments: Vec<DraftCommentDto>,
}

/// A diff over what one agent reviews (sizes in bytes): the review did not run, and runs
/// only with `agents` agents, each reviewing part of the files.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct TooLargeDto {
    pub diff_bytes: u64,
    pub limit_bytes: u64,
    /// How many agents the diff takes.
    pub agents: u32,
}

fn one() -> u32 {
    1
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct ReviewDto {
    pub id: String,
    /// Last 8 characters of `id`; accepted wherever a review id is.
    pub short_id: String,
    /// Project name.
    pub project: String,
    pub project_id: String,
    /// `owner/name`.
    pub repo: String,
    pub number: u64,
    pub title: String,
    pub author: String,
    pub url: String,
    pub base_ref: String,
    /// The PR head commit reviewed (or to be reviewed).
    pub head_sha: String,
    /// `low`, `medium`, `high`, `xhigh` or `max`.
    pub effort: String,
    /// The model the agent runs with; `null`: the agent's default.
    #[serde(default)]
    pub model: Option<String>,
    /// One of [`REVIEW_STATES`].
    pub state: String,
    /// Why it failed or was cancelled.
    pub reason: Option<String>,
    pub queued_at: String,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    pub posted_at: Option<String>,
    /// The agent's log file.
    pub log: String,
    /// Set once drafted (kept when a drafted review is cancelled, i.e. discarded).
    pub draft: Option<ReviewDraftDto>,
    /// The review guide the agent was given, as read when the review was started.
    #[serde(default)]
    pub guide: Option<ReviewGuideDto>,
    /// Its place in the agent queue, one of [`PRIORITIES`].
    #[serde(default = "normal")]
    pub priority: String,
    /// What the agent call cost in US dollars, once it ended (`null`: not reported).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<f64>,
    /// How many agents may review the pull request, each a part of its files (1: one agent
    /// reviews the whole diff).
    #[serde(default = "one")]
    pub agents: u32,
    /// Set when it failed because its diff takes more agents than `agents`: start it again
    /// with that many to review it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub too_large: Option<TooLargeDto>,
    /// How many times a daemon restart interrupted it while it ran (it was queued again).
    #[serde(default)]
    pub interruptions: u32,
}

/// A review guide given to a review run (its content stays in the daemon).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct ReviewGuideDto {
    /// Relative to the project root.
    pub path: String,
    /// Bytes, as read when the review was started.
    pub size: u64,
}

/// A review guide file found in a project's clone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct GuideCandidateDto {
    /// Relative to the project root.
    pub path: String,
    pub size: u64,
}

/// A project's remembered review guide choice: `{"mode": "always", "path": ...}` or
/// `{"mode": "never"}` (no guide, and do not ask again). Body of
/// `PUT /v1/projects/{project}/review-guide`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum GuideChoiceDto {
    Always {
        /// Relative to the project root (or absolute inside it, when setting).
        path: String,
    },
    Never,
}

/// `GET /v1/projects/{project}/review-guides` (also the answer to setting or forgetting the
/// remembered choice).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct ReviewGuidesDto {
    /// Project name.
    pub project: String,
    pub project_id: String,
    /// The personas found in the project's clone (`.vett/personas`, `.claude/agents`, ...),
    /// by path relative to the project root.
    pub candidates: Vec<GuideCandidateDto>,
    /// `null` when nothing is remembered (clients ask).
    pub remembered: Option<GuideChoiceDto>,
    /// Why this route is going away (and what a change dropped).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

/// Which review guide a start uses for a project: `"default"` (the project's remembered
/// `always` guide, if any, else none), `"none"`, or `{"path": "..."}` (relative to the
/// project root, or absolute inside it).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, vett_engine::LuauType)]
#[serde(try_from = "GuideSelectionWire", into = "GuideSelectionWire")]
pub enum GuideSelectionDto {
    #[default]
    Default,
    None,
    Path(String),
}

impl GuideSelectionDto {
    pub fn is_default(&self) -> bool {
        *self == Self::Default
    }
}

#[derive(Serialize, Deserialize, vett_engine::LuauType)]
#[serde(untagged)]
enum GuideSelectionWire {
    Word(String),
    Path { path: String },
}

impl TryFrom<GuideSelectionWire> for GuideSelectionDto {
    type Error = String;
    fn try_from(w: GuideSelectionWire) -> Result<Self, String> {
        match w {
            GuideSelectionWire::Word(w) if w == "default" => Ok(Self::Default),
            GuideSelectionWire::Word(w) if w == "none" => Ok(Self::None),
            GuideSelectionWire::Word(w) => Err(format!(
                "`{w}` is not a guide selection (expected \"default\", \"none\" or {{\"path\": ...}})"
            )),
            GuideSelectionWire::Path { path } => Ok(Self::Path(path)),
        }
    }
}

impl From<GuideSelectionDto> for GuideSelectionWire {
    fn from(s: GuideSelectionDto) -> Self {
        match s {
            GuideSelectionDto::Default => Self::Word("default".to_string()),
            GuideSelectionDto::None => Self::Word("none".to_string()),
            GuideSelectionDto::Path(path) => Self::Path { path },
        }
    }
}

/// The newest review run of a review request's current head.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct ReviewRefDto {
    pub id: String,
    pub short_id: String,
    pub state: String,
}

/// An open pull request awaiting the current user's review.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct ReviewRequestDto {
    /// Project name.
    pub project: String,
    pub project_id: String,
    pub repo: String,
    pub number: u64,
    pub title: String,
    pub author: String,
    pub url: String,
    pub base_ref: String,
    pub head_ref: String,
    pub head_sha: String,
    pub updated_at: String,
    pub is_draft: bool,
    /// Title of the milestone, if any.
    #[serde(default)]
    pub milestone: Option<String>,
    #[serde(default)]
    pub labels: Vec<String>,
    /// The newest review run (any state) of this exact head, if any.
    pub review: Option<ReviewRefDto>,
    /// Where it sits on its GitHub Projects board; `null` when on none or unknown.
    #[serde(default)]
    pub board_status: Option<BoardStatusDto>,
    /// The overall review status; `null` when unknown (an older daemon).
    #[serde(default)]
    pub review_status: Option<ReviewStatusDto>,
    /// `mergeable`, `conflicting`, or `unknown` (empty from older daemons).
    #[serde(default)]
    pub mergeable: String,
    /// Rollup of CI checks on the PR head; `null` when none or unknown.
    #[serde(default)]
    pub ci_status: Option<CiStatusDto>,
}

/// Query for `GET /v1/reviews/requests` and `GET /v1/reviews/requests/stream`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, vett_engine::LuauType)]
pub struct ReviewRequestsParams {
    /// Project name, id, root path or `owner/name` repository; every project when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// Comma-separated project selectors (overrides `project` when set).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projects: Option<String>,
    /// Per-repo (and overall) page limit, clamped to 1..=200. Absent: no overall limit on
    /// `/v1/reviews/requests` (every request each repository returns), 200 on the stream.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub offset: u32,
}

/// A pull request to review.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct ReviewPrRef {
    /// Project name, id, root path or `owner/name` repository.
    pub project: String,
    pub number: u64,
}

/// What a piece of agent work runs as, as chosen on the command line; flattened into the
/// start requests. Every field is optional: `{}` is the default selection.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, vett_engine::LuauType)]
pub struct SelectionRequestDto {
    /// A profile name (`vett profile list`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    /// A persona: a name or a path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub persona: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_mode: Option<String>,
    /// Extra context files, paths in the project clone.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub context: Vec<String>,
    /// Leave out the default context files of profiles and settings.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub no_context_defaults: bool,
    /// What a failed build does: `explain`, `fix` or `off`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_fail: Option<String>,
}

/// A profile or persona file found for a project (`GET /v1/projects/{p}/selection`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct SelectionEntryDto {
    pub name: String,
    /// `project` or `user`.
    pub origin: String,
    pub path: String,
    /// A same-named entry from a higher-precedence place wins.
    pub shadowed: bool,
    /// Why the file cannot be used.
    #[serde(default)]
    pub error: Option<String>,
}

/// The profiles and personas of a project, and its effective defaults.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, vett_engine::LuauType)]
pub struct SelectionCatalogDto {
    pub profiles: Vec<SelectionEntryDto>,
    pub personas: Vec<SelectionEntryDto>,
    /// The effective `profile.task`, `profile.review`, `profile.build` and `persona.review`
    /// of the project (inherited ones included); only those that are set.
    pub defaults: std::collections::BTreeMap<String, String>,
}

/// One profile (`GET /v1/projects/{p}/profiles/{name}`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct ProfileDto {
    pub name: String,
    /// `project` or `user`.
    pub origin: String,
    /// The persona path or name.
    #[serde(default)]
    pub persona: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
    #[serde(default)]
    pub permission_mode: Option<String>,
    #[serde(default)]
    pub context: Vec<String>,
    /// `explain`, `fix` or `off`.
    #[serde(default)]
    pub on_fail: Option<String>,
    #[serde(default)]
    pub rebuild_after_fix: Option<bool>,
    pub path: String,
}

/// Body of `PUT /v1/projects/{p}/defaults/{kind}` and `PUT /v1/defaults/{kind}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct SetDefaultReq {
    pub profile: String,
}

/// A default profile after it was set or forgotten.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct DefaultDto {
    /// `task`, `review` or `build`.
    pub kind: String,
    /// The profile the scope now names; `None` after forgetting.
    #[serde(default)]
    pub profile: Option<String>,
    /// The setting cleared in the same scope because it excludes this one
    /// (`persona.review` when a review profile was set).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cleared: Option<String>,
}

/// Body of `POST /v1/projects/{p}/selection/resolve`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct ResolveRequestDto {
    /// `task`, `review` or `build`.
    pub kind: String,
    #[serde(flatten, default)]
    pub selection: SelectionRequestDto,
}

/// One context entry of a resolved selection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct ContextItemDto {
    /// The file path in the project clone; the label of a generated item.
    pub path: String,
    /// `mention`, `flag`, `profile:<name>`, `default`, `automatic` or `generated`.
    pub origin: String,
}

/// What a selection resolves to (nothing is stored).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct ResolvedSelectionDto {
    #[serde(default)]
    pub profile: Option<String>,
    #[serde(default)]
    pub profile_origin: Option<String>,
    #[serde(default)]
    pub persona: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
    #[serde(default)]
    pub permission_mode: Option<String>,
    #[serde(default)]
    pub context: Vec<ContextItemDto>,
    /// `explain`, `fix` or `off`.
    pub on_fail: String,
    pub rebuild_after_fix: bool,
}

/// Body of `POST /v1/reviews/start`: either `prs` (non-empty), or `pending: true` (with
/// `prs` empty) to review every non-draft pull request awaiting your review, optionally only
/// those last updated at least `older_than_secs` ago and only in `project`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, vett_engine::LuauType)]
pub struct StartReviewsRequest {
    #[serde(default)]
    pub prs: Vec<ReviewPrRef>,
    #[serde(default)]
    pub pending: bool,
    /// Only with `pending`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub older_than_secs: Option<u64>,
    /// Only with `pending`: project name, id, root path or `owner/name` repository.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// `low`, `medium`, `high`, `xhigh` or `max`; default: each project's
    /// `agent.review.effort` setting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// The model; default: each project's `agent.review.model` (`""`: the agent's default).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// The agent (only `claude`); default: each project's `agent.review.agent`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// The review guide of every project started (default `"default"`). A `{"path"}` is
    /// read from each project it applies to; one that lacks it fails the whole start
    /// (nothing is queued). A run deduplicated to an existing one keeps that run's guide.
    #[serde(default, skip_serializing_if = "GuideSelectionDto::is_default")]
    pub guide: GuideSelectionDto,
    /// Per-project overrides of `guide`, keyed by project name, id, root path or
    /// `owner/name` repository.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub guides: std::collections::BTreeMap<String, GuideSelectionDto>,
    /// The queue priority (one of [`PRIORITIES`]); default `high` for named pull requests,
    /// `normal` with `pending`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority: Option<String>,
    /// Start (and run) them even past `cost.daily_cap_usd` (else refused, exit 4).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub force_over_cap: bool,
    /// How many agents each review may split a diff too large for one among, each
    /// reviewing part of the files (1 to 8; default 1). A diff that takes more fails the
    /// review with `too_large`, saying how many it takes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agents: Option<u32>,
    /// The profile, persona and context of the reviews. Its `model` and `effort` are
    /// shadowed by the fields above, which take those names in the body.
    // `model` and `effort` here are shadowed: only the outer fields above are used.
    #[serde(flatten, default)]
    pub selection: SelectionRequestDto,
}

fn default_review_limit() -> u32 {
    20
}

/// Query for `GET /v1/reviews`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct ReviewListParams {
    /// Comma-separated states (see [`REVIEW_STATES`]); every state when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    /// Newest first; clamped to 1..=500.
    #[serde(default = "default_review_limit")]
    pub limit: u32,
    /// Pagination offset into matching reviews.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub offset: u32,
    /// Only this project (name, id, root path or `owner/repo`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// Comma-separated project selectors (name, id, root or `owner/name`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projects: Option<String>,
}

impl Default for ReviewListParams {
    fn default() -> Self {
        Self {
            state: None,
            limit: default_review_limit(),
            offset: 0,
            project: None,
            projects: None,
        }
    }
}

/// Body of `POST /v1/reviews/{id}/post`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, vett_engine::LuauType)]
pub struct PostReviewRequest {
    /// Post even though the pull request's head moved since the draft (the review is still
    /// posted against the reviewed commit).
    #[serde(default)]
    pub allow_stale: bool,
    /// The draft the client showed the user. When present and different from the stored
    /// draft, the post is refused with `conflict` instead of posting something unseen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_draft: Option<ReviewDraftDto>,
}

/// Body of `POST /v1/reviews/{id}/cancel`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, vett_engine::LuauType)]
pub struct CancelReviewReq {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Query for `GET /v1/reviews/{id}/log`; same as a build log's.
pub type ReviewLogParams = BuildLogParams;

/// A slice of a review agent's log; same semantics as [`BuildLogDto`]. `finished` is true
/// once the agent no longer runs (any state but `queued` and `running`).
pub type ReviewLogDto = BuildLogDto;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
#[serde(rename_all = "snake_case")]
pub enum MilestoneStateDto {
    Open,
    Closed,
}

/// Item of `GET /v1/forge/milestones`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct MilestoneDto {
    pub repo: String,
    pub number: u64,
    pub title: String,
    pub description: String,
    pub state: MilestoneStateDto,
    /// RFC 3339, if the milestone has a due date.
    pub due_on: Option<String>,
    pub open_issues: u64,
    pub closed_issues: u64,
    /// `closed_issues` as a whole percentage of all issues (0 when there are none).
    pub percent_complete: u8,
    pub url: String,
    /// How many open items are labelled P0 or P1: set by `GET /v1/forge/milestones` for
    /// open milestones whose items could be fetched, absent otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open_high_priority: Option<usize>,
}

/// Item of `GET /v1/forge/labels`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct LabelDto {
    pub repo: String,
    pub name: String,
    /// Six hex digits, without `#`.
    pub color: String,
    pub description: String,
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, vett_engine::LuauType,
)]
#[serde(rename_all = "snake_case")]
pub enum ItemKindDto {
    Issue,
    Pr,
}

/// An issue or pull request. Items of `GET /v1/forge/milestones/items` are issues only
/// (`kind` is always `issue`; the PRs are the issues' `linked_prs`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct ForgeItemDto {
    pub repo: String,
    pub kind: ItemKindDto,
    pub number: u64,
    pub title: String,
    pub author: String,
    pub state: ItemStateDto,
    pub url: String,
    pub milestone: Option<String>,
    pub labels: Vec<String>,
    pub updated_at: String,
    /// The description (empty when none).
    #[serde(default)]
    pub body: String,
    /// Issues only: the pull requests that close it, any state.
    #[serde(default)]
    pub linked_prs: Vec<LinkedPrDto>,
    /// Where it sits on its GitHub Projects board; `null` when on none or unknown.
    #[serde(default)]
    pub board_status: Option<BoardStatusDto>,
    /// Issues only: the sub-issue parent's number; `null` when none or unknown.
    #[serde(default)]
    pub parent: Option<u64>,
    /// Issues only: the open issues blocking it.
    #[serde(default)]
    pub blocked_by: Vec<u64>,
}

/// A pull request linked to (closing) an issue.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct LinkedPrDto {
    pub number: u64,
    pub title: String,
    pub author: String,
    pub state: ItemStateDto,
    pub url: String,
    /// Where it sits on its GitHub Projects board; `null` when on none or unknown.
    #[serde(default)]
    pub board_status: Option<BoardStatusDto>,
}

/// Query of `GET /v1/forge/milestones` and `GET /v1/forge/labels`. The repositories asked
/// are those of `repo` (`owner/name`, a registered project's), else of `project` (name, id,
/// root or `owner/name`), else of `scope`/`cwd` as for the other forge lists.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, vett_engine::LuauType)]
pub struct ForgeMetaParams {
    #[serde(default)]
    pub scope: ScopeParam,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    /// Comma-separated project selectors, after `repo` and `project` (name, id, root or `owner/name`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projects: Option<String>,
}

/// A table view of a GitHub Projects board.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct ProjectViewDto {
    pub number: u64,
    pub name: String,
    /// The view's filter query, if it has one.
    #[serde(default)]
    pub filter: Option<String>,
}

/// Item of `GET /v1/forge/project-views`: a repository's board and its table views.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct BoardViewsDto {
    pub repo: String,
    pub board: u64,
    pub title: String,
    pub views: Vec<ProjectViewDto>,
}

/// An issue of a project view.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct ViewItemDto {
    pub repo: String,
    pub number: u64,
    pub title: String,
    pub url: String,
    pub state: ItemStateDto,
    #[serde(default)]
    pub milestone: Option<String>,
    #[serde(default)]
    pub labels: Vec<String>,
    pub who: String,
    #[serde(default)]
    pub status: Option<BoardStatusDto>,
    #[serde(default)]
    pub priority: Option<BoardStatusDto>,
    #[serde(default)]
    pub linked_prs: Vec<u64>,
    /// The sub-issue parent, when in the same repository.
    #[serde(default)]
    pub parent: Option<u64>,
    /// The open issues of the same repository blocking it.
    #[serde(default)]
    pub blocked_by: Vec<u64>,
}

/// Body of `GET /v1/forge/project-views/items`: the view's issues, filtered by GitHub and
/// sorted as the view says.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct ViewItemsDto {
    pub items: Vec<ViewItemDto>,
}

/// Query of `GET /v1/forge/project-views/items`: view `view` of board `board` of `repo`
/// (`owner/name`); `refresh` bypasses the cached board snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct ViewItemsParams {
    pub repo: String,
    pub board: u64,
    pub view: u64,
    #[serde(default)]
    pub refresh: bool,
}

/// Query of `GET /v1/forge/milestones/items`: milestone `number` of `repo` (`owner/name`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct MilestoneItemsParams {
    pub repo: String,
    pub number: u64,
}

/// Body of `POST /v1/forge/items/{owner}/{name}/{number}/milestone`: the title of an open
/// milestone of the repo, or `null` to remove the item from its milestone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct SetMilestoneReq {
    pub kind: ItemKindDto,
    pub milestone: Option<String>,
}

/// Body of `POST /v1/forge/prs/{owner}/{name}/{number}/draft`: `true` marks the pull request
/// a draft, `false` ready for review.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct SetDraftReq {
    pub draft: bool,
}

/// Body of `POST /v1/forge/prs/{owner}/{name}/{number}/merge`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, vett_engine::LuauType)]
pub struct MergePrReq {
    /// `merge`, `squash` or `rebase`; absent: the first the repository allows, in that order.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
    /// Merge although some check is `blocked`.
    #[serde(default)]
    pub force: bool,
    /// Only check and report; merge nothing.
    #[serde(default)]
    pub dry_run: bool,
    /// Also merge the pull requests below it in its stack, bottom-up.
    #[serde(default)]
    pub stack: bool,
}

/// One check `vett pr merge` ran.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct MergeCheckDto {
    /// The pull request it is about.
    pub pr: u64,
    pub name: String,
    /// `ok`, `warn` or `blocked`.
    pub status: String,
    pub detail: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

/// A pull request below the one asked for, merged first (`--stack`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct StackMergeDto {
    pub number: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
    pub head_ref: String,
    /// The branch it was retargeted onto first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retargeted: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<TaskDto>,
    #[serde(default)]
    pub settled: bool,
}

/// An issue no longer blocked once the merged pull requests' issues close.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct UnblockedIssueDto {
    pub repo: String,
    pub number: u64,
    pub title: String,
    pub url: String,
}

/// Answer of `POST /v1/forge/prs/{owner}/{name}/{number}/merge`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
#[allow(clippy::struct_excessive_bools)] // Flat wire flags.
pub struct MergedPrDto {
    pub repo: String,
    pub number: u64,
    /// How it was merged; absent when it already was merged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
    pub already_merged: bool,
    /// The pull request's head branch.
    pub head_ref: String,
    /// The task it belongs to, as it is now.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<TaskDto>,
    /// The task moved to `done` just now.
    #[serde(default)]
    pub settled: bool,
    /// Every check, bottom of the stack first.
    #[serde(default)]
    pub checks: Vec<MergeCheckDto>,
    /// Pull requests below it merged first, bottom-up.
    #[serde(default)]
    pub stack: Vec<StackMergeDto>,
    /// The branch it was retargeted onto before merging.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retargeted: Option<String>,
    #[serde(default)]
    pub unblocked: Vec<UnblockedIssueDto>,
    /// Merged although some check was `blocked`.
    #[serde(default)]
    pub forced: bool,
    /// Nothing was merged: only checked.
    #[serde(default)]
    pub dry_run: bool,
}

/// Body of `POST /v1/forge/items/{owner}/{name}/{number}/labels`: existing labels to add
/// and to remove (at least one; no name twice).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct EditLabelsReq {
    pub kind: ItemKindDto,
    #[serde(default)]
    pub add: Vec<String>,
    #[serde(default)]
    pub remove: Vec<String>,
}

/// What a milestone or label change applied.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
#[serde(tag = "change", rename_all = "snake_case")]
pub enum ItemChangeDto {
    Milestone {
        milestone: Option<String>,
    },
    Labels {
        add: Vec<String>,
        remove: Vec<String>,
        /// The item's labels after the change.
        #[serde(default)]
        labels: Vec<String>,
    },
    Draft {
        draft: bool,
    },
    /// The issue is now a sub-issue of issue `parent` (`None`: of none).
    Parent {
        parent: Option<u64>,
    },
    /// The issue is now blocked by issue `by` (`blocked`), or no longer.
    BlockedBy {
        by: u64,
        blocked: bool,
    },
    /// These logins were added to the issue's assignees.
    Assignees {
        add: Vec<String>,
    },
    /// The item now has Status `status` on board `board` (its title).
    Status {
        board: String,
        status: String,
    },
}

/// Body of `POST /v1/forge/labels`: a label to create in `repo` (`owner/name`). `color` is
/// six hex digits (`#` optional); without it GitHub picks one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct CreateLabelReq {
    pub repo: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(default)]
    pub description: String,
}

/// Body of `POST /v1/forge/items/{owner}/{name}/{number}/parent`: the issue to make it a
/// sub-issue of, or `null` for none.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct SetParentReq {
    pub parent: Option<u64>,
}

/// Body of `POST /v1/forge/items/{owner}/{name}/{number}/assignees`: logins to add.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct AddAssigneesReq {
    pub add: Vec<String>,
}

/// Body of `POST /v1/forge/items/{owner}/{name}/{number}/comment`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct CommentReq {
    pub body: String,
}

/// A posted comment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct CommentDto {
    pub url: String,
}

/// Body of `POST /v1/forge/items/{owner}/{name}/{number}/blocked-by`: issue `number` is
/// blocked by issue `by` (`blocked`), or no longer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct SetBlockedByReq {
    pub by: u64,
    pub blocked: bool,
}

/// Body of `POST /v1/forge/items/{owner}/{name}/{number}/status`: the Status to set on the
/// repository's configured board.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct SetStatusReq {
    pub kind: ItemKindDto,
    pub status: String,
}

/// Answer of the item edit routes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct ItemUpdateDto {
    pub repo: String,
    pub kind: ItemKindDto,
    pub number: u64,
    #[serde(flatten)]
    pub change: ItemChangeDto,
}

/// Sections of [`SettingDto::section`], in display order.
pub const SETTING_SECTIONS: &[&str] = &[
    "context",
    "agents",
    "apps",
    "toggles",
    "reviews",
    "notifications",
    "cost",
    "ui",
];
/// Where a setting's value came from, as [`SettingDto::source`] spells it.
pub const SETTING_SOURCES: &[&str] = &["system", "global", "project"];

/// One setting, resolved for a scope (global, or a project).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct SettingDto {
    /// E.g. `agent.review.model`.
    pub key: String,
    /// One of [`SETTING_SECTIONS`].
    pub section: String,
    /// `bool`, `int`, `enum`, `text`, `command` or `files`.
    pub kind: String,
    /// The effective value. `null` for an app whose system default depends on the client's
    /// environment (see `default_hint`).
    pub value: serde_json::Value,
    /// One of [`SETTING_SOURCES`].
    pub source: String,
    /// The global value comes from the config file, not from `vett config set`.
    #[serde(default)]
    pub from_config: bool,
    /// What unsetting it in this scope would leave, and where that comes from.
    pub inherited: serde_json::Value,
    pub inherited_source: String,
    /// The system default (`null`: see `default_hint`).
    pub default: serde_json::Value,
    /// For environment-dependent defaults, what the default is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_hint: Option<String>,
    /// For `enum`: the allowed values (`""` means the agent's default).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub choices: Vec<String>,
    /// For `int`: the allowed range.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<i64>,
    pub description: String,
}

impl SettingDto {
    pub fn as_bool(&self) -> Option<bool> {
        self.value.as_bool()
    }

    pub fn as_i64(&self) -> Option<i64> {
        self.value.as_i64()
    }

    /// A text value; `None` when empty or not a string.
    pub fn as_text(&self) -> Option<&str> {
        self.value.as_str().filter(|s| !s.is_empty())
    }

    /// A file list (empty when not a list).
    pub fn files(&self) -> Vec<String> {
        self.value
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect()
    }
}

/// `GET /v1/settings`: every setting of a scope.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct SettingsDto {
    /// `global`, or the project's name.
    pub scope: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    /// The project's root, for completing file paths.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_root: Option<String>,
    pub settings: Vec<SettingDto>,
    /// What is wrong with the project's `.vett/project.toml` (those parts are ignored).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub problems: Vec<String>,
}

impl SettingsDto {
    pub fn get(&self, key: &str) -> Option<&SettingDto> {
        self.settings.iter().find(|s| s.key == key)
    }
}

/// Query of the settings routes: the project (name, id, root or `owner/name`); the global
/// scope when absent.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, vett_engine::LuauType)]
pub struct SettingsParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
}

/// Body of `PUT /v1/settings/{key}`. A string is accepted for any type and converted (`true`,
/// `12`, `a.md,b.md`), as the command line sends it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct SetSettingReq {
    pub value: serde_json::Value,
}

/// `POST /v1/tasks/{key}/pr/draft`: checks the task's branch has commits ahead of the base
/// and drafts the pull request (the agent writes what is not given). Changes nothing.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, vett_engine::LuauType)]
pub struct PrDraftReq {
    /// Default: the task's base.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    /// Override the project's `agent.pr_issue.*` profile.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// Run the agent even past `cost.daily_cap_usd` (else refused, exit 4).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub force_over_cap: bool,
}

/// The issue a task is for (its name starts with the number), as the forge has it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct LinkedIssueDto {
    pub number: u64,
    pub title: String,
    pub url: String,
    pub milestone: Option<String>,
    #[serde(default)]
    pub labels: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct PrDraftDto {
    pub task: TaskDto,
    /// `owner/name`.
    pub repo: String,
    pub base: String,
    pub head: String,
    /// Commits on the branch the base does not have.
    pub ahead: u32,
    pub title: String,
    pub body: String,
    /// Whether an agent wrote (part of) it.
    pub generated: bool,
    /// The pull request template the agent was given.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issue: Option<LinkedIssueDto>,
}

/// `POST /v1/tasks/{key}/pr`: pushes the branch (never forced) and opens the pull request.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, vett_engine::LuauType)]
pub struct CreatePrReq {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    pub title: String,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub draft: bool,
    /// Set after opening it (e.g. the linked issue's); failures are warnings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub milestone: Option<String>,
    #[serde(default)]
    pub labels: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct PrCreatedDto {
    pub task: TaskDto,
    pub repo: String,
    pub number: u64,
    pub url: String,
    pub base: String,
    pub head: String,
    pub draft: bool,
    /// The remote the branch was pushed to.
    pub remote: String,
    #[serde(default)]
    pub warnings: Vec<String>,
    /// `open_in_browser.on_create_pr` of the task's project.
    #[serde(default)]
    pub open_in_browser: bool,
}

/// A comment of a review run's draft (`comment` is 1-based, as listed).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct ReviewFindingRef {
    /// The run's id or short id.
    pub review: String,
    pub comment: usize,
}

/// `POST /v1/issues/draft`: drafts an issue. With a rough `description` (or a review
/// comment), the agent writes what is not given. Changes nothing.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, vett_engine::LuauType)]
pub struct IssueDraftReq {
    /// The project (default: the review's, else the one containing `cwd`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_review: Option<ReviewFindingRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub milestone: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    /// Override the project's `agent.pr_issue.*` profile.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// Run the agent even past `cost.daily_cap_usd` (else refused, exit 4).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub force_over_cap: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct IssueDraftDto {
    /// Project name.
    pub project: String,
    pub project_id: String,
    pub repo: String,
    pub title: String,
    pub body: String,
    pub generated: bool,
    /// The issue templates the agent was given.
    #[serde(default)]
    pub templates: Vec<String>,
    /// Where the description came from (a review comment's PR and `path:line`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

/// `POST /v1/issues`: creates an issue; its milestone, labels and board Status must exist.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, vett_engine::LuauType)]
pub struct CreateIssueReq {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    pub title: String,
    #[serde(default)]
    pub body: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub milestone: Option<String>,
    #[serde(default)]
    pub labels: Vec<String>,
    /// The Status to set on the project's configured board.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    /// The issue to make it a sub-issue of.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<u64>,
    /// The issues it is blocked by.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blocked_by: Vec<u64>,
}

/// How linking the new issue to another one (its parent or a blocker) went.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct LinkOutcomeDto {
    pub number: u64,
    /// Why it was not linked (the issue exists regardless).
    pub error: Option<String>,
}

/// How adding the new issue to the configured board went.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct BoardOutcomeDto {
    pub board: String,
    pub status: Option<String>,
    /// Why it was not added (the issue exists regardless).
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct IssueCreatedDto {
    pub project: String,
    pub project_id: String,
    pub repo: String,
    pub number: u64,
    pub url: String,
    pub title: String,
    pub milestone: Option<String>,
    #[serde(default)]
    pub labels: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub board: Option<BoardOutcomeDto>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<LinkOutcomeDto>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blocked_by: Vec<LinkOutcomeDto>,
    /// `open_in_browser.on_create_issue` of the project.
    #[serde(default)]
    pub open_in_browser: bool,
}

/// `GET /v1/projects/{selector}/board`: the board new issues go on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct BoardDto {
    /// Whether `[projects."owner/name"] board` is set for the project's repository.
    pub configured: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub number: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default)]
    pub statuses: Vec<String>,
}

/// How cost totals are grouped, as [`CostParams::by`] spells them.
pub const COST_GROUPS: &[&str] = &["project", "action", "day", "model"];

/// Query of `GET /v1/costs`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, vett_engine::LuauType)]
pub struct CostParams {
    /// `today` (default: since local midnight), `24h`, `7d`, `30d`, or a date (`2026-11-01`,
    /// from its local midnight).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<String>,
    /// Only this project (name, id, root or `owner/name`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// Comma-separated project selectors, instead of `project` (name, id, root or `owner/name`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projects: Option<String>,
    /// One of [`COST_GROUPS`] (default `action`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
}

/// Query of `GET /v1/costs/summary`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, vett_engine::LuauType)]
pub struct CostSummaryParams {
    /// Only this project (name, id, root or `owner/name`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// Comma-separated project selectors, instead of `project` (name, id, root or `owner/name`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projects: Option<String>,
}

/// A cost total: of one group, or of everything (`key` = `total`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct CostRowDto {
    pub key: String,
    pub calls: u64,
    pub cost_usd: f64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
}

/// Today's spending against `cost.daily_cap_usd`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct CostCapDto {
    /// `null`: no cap.
    pub cap_usd: Option<f64>,
    pub spent_usd: f64,
    /// `under`, `warn` (80% or more) or `reached`.
    pub level: String,
    /// `project` when the project's own cap applies (and `spent_usd` is that project's),
    /// else `global`.
    pub scope: String,
}

/// Answer of `GET /v1/costs`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct CostReportDto {
    /// RFC 3339.
    pub since: String,
    /// One of [`COST_GROUPS`].
    pub by: String,
    /// Largest first (days oldest first).
    pub rows: Vec<CostRowDto>,
    pub total: CostRowDto,
    pub cap: CostCapDto,
    /// What is not counted.
    pub note: String,
}

/// One local day's total.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct CostDayDto {
    /// `2026-11-28`.
    pub day: String,
    pub cost_usd: f64,
}

/// Answer of `GET /v1/costs/summary`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct CostSummaryDto {
    /// Today by action.
    pub today: Vec<CostRowDto>,
    pub today_total: CostRowDto,
    /// The last 7 local days (today included) by action.
    pub week: Vec<CostRowDto>,
    pub week_total: CostRowDto,
    /// The last 7 local days, oldest first.
    pub daily: Vec<CostDayDto>,
    pub cap: CostCapDto,
    pub note: String,
}
