//! Traits the core calls. Adapters implement them; `trd-testkit` provides fakes.

use std::path::Path;

use async_trait::async_trait;
use uuid::Uuid;

use crate::Timestamp;
use crate::error::PortError;
use crate::event::{Event, NewEvent};
use crate::forge::{Issue, ListQuery, PullRequest};
use crate::ids::ProjectId;
use crate::project::{Project, RepoSlug};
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
    /// Returns whether a project was deleted.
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
}
