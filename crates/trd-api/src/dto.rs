use serde::{Deserialize, Serialize};

use crate::ErrorCode;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HealthDto {
    pub ok: bool,
    pub version: String,
    pub pid: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectDto {
    pub id: String,
    pub name: String,
    pub root: String,
    pub repo: String,
    pub default_branch: String,
    pub registered_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegisterProjectReq {
    /// Absolute path inside the repository.
    pub path: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemStateDto {
    Open,
    Closed,
    Merged,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullRequestDto {
    pub repo: String,
    pub number: u64,
    pub title: String,
    pub author: String,
    pub state: ItemStateDto,
    pub draft: bool,
    pub url: String,
    pub head_ref: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssueDto {
    pub repo: String,
    pub number: u64,
    pub title: String,
    pub author: String,
    pub assignees: Vec<String>,
    pub state: ItemStateDto,
    pub labels: Vec<String>,
    pub url: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeDto {
    pub project: String,
    pub path: String,
    pub branch: Option<String>,
    pub head: String,
    pub detached: bool,
    pub managed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WarningDto {
    pub repo: String,
    pub code: ErrorCode,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListDto<T> {
    pub items: Vec<T>,
    pub warnings: Vec<WarningDto>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EventDto {
    pub seq: u64,
    pub at: String,
    pub kind: String,
    pub project: Option<String>,
    pub payload: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdentityDto {
    pub login: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StopDto {
    pub stopped: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScopeParam {
    #[default]
    All,
    Current,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StateParam {
    #[default]
    Open,
    Closed,
}

fn default_limit() -> u32 {
    30
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ScopeParams {
    #[serde(default)]
    pub scope: ScopeParam,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
}

/// Query for `GET /v1/events` (server-sent events). Where the stream starts, first match wins:
/// the `Last-Event-ID` header, then `after` (events with a greater `seq`), then `tail=true`
/// (only events newer than the newest one now; the first frame is then an `id:`-only frame
/// carrying that `seq`, so a client can resume from it), else from the start of the log.
///
/// The stream ends early, without a terminal frame, when the replay hits its page limit or the
/// client falls behind; the client then reconnects with the last `seq` it saw. On daemon
/// shutdown the last frame is `event: shutdown` ([`crate::routes::SHUTDOWN_EVENT`]).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct EventsParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<u64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub tail: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskDto {
    pub id: String,
    /// Project name.
    pub project: String,
    pub project_id: String,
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
    pub created_at: String,
    pub updated_at: String,
}

/// The project is `project` (name or id), or else the one containing `cwd`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
}

/// Narrows task lookups to one project (name or id).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TaskQuery {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct AbandonTaskReq {
    #[serde(default)]
    pub remove_worktree: bool,
    #[serde(default)]
    pub force: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
}

fn default_build_limit() -> u32 {
    20
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuildListParams {
    /// Finished builds too (newest first); otherwise only queued and running ones.
    #[serde(default)]
    pub all: bool,
    #[serde(default = "default_build_limit")]
    pub limit: u32,
}

impl Default for BuildListParams {
    fn default() -> Self {
        Self {
            all: false,
            limit: default_build_limit(),
        }
    }
}

/// Query for `POST /v1/daemon/shutdown`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ShutdownParams {
    /// Refuse (409 `conflict`) unless no build is queued or running.
    #[serde(default)]
    pub if_idle: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CancelBuildReq {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct BuildLogParams {
    #[serde(default)]
    pub offset: u64,
    /// Bytes to read: default 64 KiB, at least 4, at most 1 MiB.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<u32>,
}

/// A slice of a build's log. Keep requesting from `next_offset`; once `finished` is true and
/// `data` comes back empty, the whole log has been read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuildLogDto {
    pub offset: u64,
    pub next_offset: u64,
    pub data: String,
    pub finished: bool,
    pub state: String,
}
