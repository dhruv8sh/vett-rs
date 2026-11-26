//! Traits the core calls. Adapters implement them; `trd-testkit` provides fakes.

use std::path::Path;

use async_trait::async_trait;
use uuid::Uuid;

use crate::Timestamp;
use crate::build::{BuildJob, BuildState, LoadSnapshot, StartedBuild};
use crate::error::PortError;
use crate::event::{Event, NewEvent};
use crate::forge::{Issue, ListQuery, PullRequest};
use crate::ids::{BuildJobId, ProjectId, TaskId};
use crate::project::{Project, RepoSlug};
use crate::task::Task;
use crate::vcs::{RepoInfo, WorktreeEntry};

pub trait Clock: Send + Sync {
    fn now(&self) -> Timestamp;
}

pub trait IdGen: Send + Sync {
    fn new_uuid(&self) -> Uuid;
}

/// Receives every event after it has been persisted.
pub trait Publisher: Send + Sync {
    fn publish(&self, event: &Event);
}

#[async_trait]
pub trait Store: Send + Sync {
    /// Fails with `PortErrorKind::Conflict` when the id, name or root is already used.
    async fn insert_project(&self, project: &Project) -> Result<(), PortError>;
    async fn list_projects(&self) -> Result<Vec<Project>, PortError>;
    async fn get_project(&self, id: ProjectId) -> Result<Option<Project>, PortError>;
    /// Returns whether a project was deleted. Conflict while tasks still belong to it.
    async fn delete_project(&self, id: ProjectId) -> Result<bool, PortError>;
    async fn append_event(&self, at: Timestamp, event: &NewEvent) -> Result<Event, PortError>;
    /// Events with `seq > after_seq`, oldest first, at most `limit`.
    async fn events_since(&self, after_seq: u64, limit: u32) -> Result<Vec<Event>, PortError>;
}

#[async_trait]
pub trait Forge: Send + Sync {
    async fn list_prs(
        &self,
        repo: &RepoSlug,
        query: &ListQuery,
    ) -> Result<Vec<PullRequest>, PortError>;
    async fn list_issues(
        &self,
        repo: &RepoSlug,
        query: &ListQuery,
    ) -> Result<Vec<Issue>, PortError>;
    /// Login of the authenticated user.
    async fn current_user(&self) -> Result<String, PortError>;
}

#[async_trait]
pub trait Vcs: Send + Sync {
    /// Fails with `PortErrorKind::NotFound` when `path` is not inside a git repository.
    async fn discover(&self, path: &Path) -> Result<RepoInfo, PortError>;
    async fn list_worktrees(&self, root: &Path) -> Result<Vec<WorktreeEntry>, PortError>;
    /// Whether the local branch `branch` exists in the repository at `root`.
    async fn branch_exists(&self, root: &Path, branch: &str) -> Result<bool, PortError>;
    /// Creates `branch` from `base` and checks it out in a new worktree at `path`, creating
    /// missing parent directories. `Conflict` when the branch or a non-empty `path` already
    /// exists, `NotFound` when `base` does not exist. On failure nothing is left behind.
    async fn create_worktree(
        &self,
        root: &Path,
        path: &Path,
        branch: &str,
        base: &str,
    ) -> Result<(), PortError>;
    /// Removes the worktree at `path`. `Conflict` when it has local changes and `force` is
    /// false. Succeeds when `path` is not a worktree (any more).
    async fn remove_worktree(&self, root: &Path, path: &Path, force: bool)
    -> Result<(), PortError>;
    /// Force-deletes the local branch. Succeeds when it does not exist.
    async fn delete_branch(&self, root: &Path, branch: &str) -> Result<(), PortError>;
}

#[async_trait]
pub trait TaskStore: Send + Sync {
    /// `Conflict` when the id, or the slug within the project, is already used.
    async fn insert_task(&self, task: &Task) -> Result<(), PortError>;
    /// Replaces the mutable fields of the task with `task.id`. Returns whether it existed.
    async fn update_task(&self, task: &Task) -> Result<bool, PortError>;
    async fn get_task(&self, id: TaskId) -> Result<Option<Task>, PortError>;
    /// Oldest first (by `created_at`, then slug); all projects when `project` is `None`.
    async fn list_tasks(&self, project: Option<ProjectId>) -> Result<Vec<Task>, PortError>;
}

/// CPU count, load average and available memory of the machine.
pub trait SystemLoad: Send + Sync {
    fn snapshot(&self) -> LoadSnapshot;
}

#[async_trait]
pub trait BuildRunner: Send + Sync {
    /// Runs `command` with `sh -c` in `cwd`, appending stdout and stderr to `log`.
    /// `cancel` ends the whole process tree; `done` then resolves to `Cancelled`.
    async fn start(&self, command: &str, cwd: &Path, log: &Path)
    -> Result<StartedBuild, PortError>;
}

#[async_trait]
pub trait BuildStore: Send + Sync {
    async fn insert_build(&self, job: &BuildJob) -> Result<(), PortError>;
    /// Updates only the changeable fields of the row with `job.id`: `priority`, `state`,
    /// `started_at`, `finished_at`, `exit_code` and `reason`. The rest (command, cwd, requester,
    /// `queued_at`, log, ...) is immutable and ignored. Returns whether the row existed.
    async fn update_build(&self, job: &BuildJob) -> Result<bool, PortError>;
    async fn get_build(&self, id: BuildJobId) -> Result<Option<BuildJob>, PortError>;
    /// Newest `queued_at` first, at most `limit`; every state when `states` is empty.
    async fn list_builds(
        &self,
        states: &[BuildState],
        limit: u32,
    ) -> Result<Vec<BuildJob>, PortError>;
}
