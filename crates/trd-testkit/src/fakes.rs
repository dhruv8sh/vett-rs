use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use async_trait::async_trait;
use jiff::SignedDuration;
use trd_core::Timestamp;
use trd_core::error::{PortError, PortErrorKind};
use trd_core::event::{Event, NewEvent};
use trd_core::forge::{Issue, ListQuery, PullRequest};
use trd_core::ids::{ProjectId, TaskId};
use trd_core::ports::{Clock, Forge, IdGen, Publisher, Store, TaskStore, Vcs};
use trd_core::project::{Project, RepoSlug};
use trd_core::task::Task;
use trd_core::vcs::{RepoInfo, WorktreeEntry};
use uuid::Uuid;

use crate::builders::{slug, ts};

pub struct FixedClock(Mutex<Timestamp>);

impl FixedClock {
    pub fn at(s: &str) -> Self {
        Self(Mutex::new(ts(s)))
    }
    pub fn advance_secs(&self, secs: i64) {
        let mut now = self.0.lock().unwrap();
        *now = now.checked_add(SignedDuration::from_secs(secs)).unwrap();
    }
}

impl Default for FixedClock {
    fn default() -> Self {
        Self::at("2026-11-26T12:00:00Z")
    }
}

impl Clock for FixedClock {
    fn now(&self) -> Timestamp {
        *self.0.lock().unwrap()
    }
}

/// Deterministic ids: 1, 2, 3, ...
#[derive(Default)]
pub struct SeqIds(AtomicU64);

impl IdGen for SeqIds {
    fn new_uuid(&self) -> Uuid {
        Uuid::from_u128(u128::from(self.0.fetch_add(1, Ordering::SeqCst) + 1))
    }
}

#[derive(Default)]
pub struct RecordingPublisher(Mutex<Vec<Event>>);

impl RecordingPublisher {
    pub fn events(&self) -> Vec<Event> {
        self.0.lock().unwrap().clone()
    }
}

impl Publisher for RecordingPublisher {
    fn publish(&self, event: &Event) {
        self.0.lock().unwrap().push(event.clone());
    }
}

#[derive(Default)]
pub struct MemStore {
    projects: Mutex<Vec<Project>>,
    events: Mutex<Vec<Event>>,
    tasks: Mutex<Vec<Task>>,
}

#[async_trait]
impl TaskStore for MemStore {
    async fn insert_task(&self, task: &Task) -> Result<(), PortError> {
        let mut tasks = self.tasks.lock().unwrap();
        if tasks
            .iter()
            .any(|t| t.id == task.id || (t.project == task.project && t.slug == task.slug))
        {
            return Err(PortError::new(
                PortErrorKind::Conflict,
                format!("task `{}` already exists", task.slug),
            ));
        }
        tasks.push(task.clone());
        Ok(())
    }

    async fn update_task(&self, task: &Task) -> Result<bool, PortError> {
        let mut tasks = self.tasks.lock().unwrap();
        let Some(stored) = tasks.iter_mut().find(|t| t.id == task.id) else {
            return Ok(false);
        };
        stored.kind = task.kind;
        stored.owner.clone_from(&task.owner);
        stored.owned_paths.clone_from(&task.owned_paths);
        stored.status = task.status;
        stored.updated_at = task.updated_at;
        Ok(true)
    }

    async fn get_task(&self, id: TaskId) -> Result<Option<Task>, PortError> {
        Ok(self
            .tasks
            .lock()
            .unwrap()
            .iter()
            .find(|t| t.id == id)
            .cloned())
    }

    async fn list_tasks(&self, project: Option<ProjectId>) -> Result<Vec<Task>, PortError> {
        let mut tasks: Vec<_> = self
            .tasks
            .lock()
            .unwrap()
            .iter()
            .filter(|t| project.is_none_or(|p| t.project == p))
            .cloned()
            .collect();
        tasks.sort_by(|a, b| (a.created_at, &a.slug).cmp(&(b.created_at, &b.slug)));
        Ok(tasks)
    }
}

#[async_trait]
impl Store for MemStore {
    async fn insert_project(&self, project: &Project) -> Result<(), PortError> {
        let mut projects = self.projects.lock().unwrap();
        if projects
            .iter()
            .any(|p| p.id == project.id || p.name == project.name || p.root == project.root)
        {
            return Err(PortError::new(
                PortErrorKind::Conflict,
                "project already exists",
            ));
        }
        projects.push(project.clone());
        Ok(())
    }

    async fn list_projects(&self) -> Result<Vec<Project>, PortError> {
        Ok(self.projects.lock().unwrap().clone())
    }

    async fn get_project(&self, id: ProjectId) -> Result<Option<Project>, PortError> {
        Ok(self
            .projects
            .lock()
            .unwrap()
            .iter()
            .find(|p| p.id == id)
            .cloned())
    }

    async fn delete_project(&self, id: ProjectId) -> Result<bool, PortError> {
        if self.tasks.lock().unwrap().iter().any(|t| t.project == id) {
            return Err(PortError::new(
                PortErrorKind::Conflict,
                "the project still has tasks",
            ));
        }
        let mut projects = self.projects.lock().unwrap();
        let before = projects.len();
        projects.retain(|p| p.id != id);
        Ok(projects.len() != before)
    }

    async fn append_event(&self, at: Timestamp, event: &NewEvent) -> Result<Event, PortError> {
        let mut events = self.events.lock().unwrap();
        let stored = Event {
            seq: u64::try_from(events.len()).expect("event count fits u64") + 1,
            at,
            kind: event.kind,
            project: event.project,
            payload: event.payload.clone(),
        };
        events.push(stored.clone());
        Ok(stored)
    }

    async fn events_since(&self, after_seq: u64, limit: u32) -> Result<Vec<Event>, PortError> {
        let events = self.events.lock().unwrap();
        Ok(events
            .iter()
            .filter(|e| e.seq > after_seq)
            .take(usize::try_from(limit).unwrap_or(usize::MAX))
            .cloned()
            .collect())
    }
}

#[derive(Default)]
struct ForgeData {
    prs: Vec<PullRequest>,
    issues: Vec<Issue>,
    failures: HashMap<RepoSlug, PortError>,
    user: Option<String>,
}

#[derive(Default)]
pub struct FakeForge(Mutex<ForgeData>);

impl FakeForge {
    pub fn with_user(login: &str) -> Self {
        let forge = Self::default();
        forge.0.lock().unwrap().user = Some(login.to_string());
        forge
    }
    pub fn add_pr(&self, pr: PullRequest) {
        self.0.lock().unwrap().prs.push(pr);
    }
    pub fn add_issue(&self, issue: Issue) {
        self.0.lock().unwrap().issues.push(issue);
    }
    pub fn fail_repo(&self, repo: &str, error: PortError) {
        self.0.lock().unwrap().failures.insert(slug(repo), error);
    }
}

#[async_trait]
impl Forge for FakeForge {
    async fn list_prs(
        &self,
        repo: &RepoSlug,
        query: &ListQuery,
    ) -> Result<Vec<PullRequest>, PortError> {
        let data = self.0.lock().unwrap();
        if let Some(err) = data.failures.get(repo) {
            return Err(err.clone());
        }
        Ok(data
            .prs
            .iter()
            .filter(|p| &p.repo == repo && query.state.matches(p.state))
            .filter(|p| !query.mine || data.user.as_deref() == Some(p.author.as_str()))
            .take(usize::try_from(query.limit).unwrap_or(usize::MAX))
            .cloned()
            .collect())
    }

    async fn list_issues(
        &self,
        repo: &RepoSlug,
        query: &ListQuery,
    ) -> Result<Vec<Issue>, PortError> {
        let data = self.0.lock().unwrap();
        if let Some(err) = data.failures.get(repo) {
            return Err(err.clone());
        }
        Ok(data
            .issues
            .iter()
            .filter(|i| &i.repo == repo && query.state.matches(i.state))
            .filter(|i| !query.mine || data.user.as_ref().is_some_and(|u| i.assignees.contains(u)))
            .take(usize::try_from(query.limit).unwrap_or(usize::MAX))
            .cloned()
            .collect())
    }

    async fn current_user(&self) -> Result<String, PortError> {
        self.0.lock().unwrap().user.clone().ok_or_else(|| {
            PortError::new(PortErrorKind::Auth, "GitHub CLI is not authenticated")
                .with_hint("run `gh auth login`")
        })
    }
}

#[derive(Default)]
pub struct FakeVcs {
    repos: Mutex<Vec<(PathBuf, RepoInfo)>>,
    worktrees: Mutex<HashMap<PathBuf, Result<Vec<WorktreeEntry>, PortError>>>,
    branches: Mutex<HashMap<PathBuf, Vec<String>>>,
    dirty: Mutex<Vec<PathBuf>>,
    fail_next_create: Mutex<Option<PortError>>,
}

impl FakeVcs {
    /// Any path under `dir` discovers `info`. The repository starts with its default branch.
    pub fn add_repo(&self, dir: &str, info: RepoInfo) {
        self.add_branch(dir, &info.default_branch);
        self.repos.lock().unwrap().push((PathBuf::from(dir), info));
    }
    pub fn set_worktrees(&self, root: &str, entries: Vec<WorktreeEntry>) {
        self.worktrees
            .lock()
            .unwrap()
            .insert(PathBuf::from(root), Ok(entries));
    }
    pub fn fail_worktrees(&self, root: &str, error: PortError) {
        self.worktrees
            .lock()
            .unwrap()
            .insert(PathBuf::from(root), Err(error));
    }
    pub fn add_branch(&self, root: &str, branch: &str) {
        let mut branches = self.branches.lock().unwrap();
        let list = branches.entry(PathBuf::from(root)).or_default();
        if !list.iter().any(|b| b == branch) {
            list.push(branch.to_string());
        }
    }
    pub fn branches(&self, root: &str) -> Vec<String> {
        self.branches
            .lock()
            .unwrap()
            .get(Path::new(root))
            .cloned()
            .unwrap_or_default()
    }
    pub fn worktree_paths(&self, root: &str) -> Vec<PathBuf> {
        match self.worktrees.lock().unwrap().get(Path::new(root)) {
            Some(Ok(entries)) => entries.iter().map(|e| e.path.clone()).collect(),
            _ => Vec::new(),
        }
    }
    /// The next `create_worktree` fails with `error` and changes nothing.
    pub fn fail_next_create(&self, error: PortError) {
        *self.fail_next_create.lock().unwrap() = Some(error);
    }
    /// `remove_worktree(path, force = false)` fails with `Conflict`.
    pub fn set_dirty(&self, path: &str) {
        self.dirty.lock().unwrap().push(PathBuf::from(path));
    }
}

#[async_trait]
impl Vcs for FakeVcs {
    async fn discover(&self, path: &Path) -> Result<RepoInfo, PortError> {
        let repos = self.repos.lock().unwrap();
        repos
            .iter()
            .filter(|(dir, _)| path.starts_with(dir))
            .max_by_key(|(dir, _)| dir.components().count())
            .map(|(_, info)| info.clone())
            .ok_or_else(|| {
                PortError::new(
                    PortErrorKind::NotFound,
                    format!("{} is not inside a git repository", path.display()),
                )
            })
    }

    async fn list_worktrees(&self, root: &Path) -> Result<Vec<WorktreeEntry>, PortError> {
        self.worktrees
            .lock()
            .unwrap()
            .get(root)
            .cloned()
            .unwrap_or_else(|| Ok(Vec::new()))
    }

    async fn branch_exists(&self, root: &Path, branch: &str) -> Result<bool, PortError> {
        Ok(self
            .branches
            .lock()
            .unwrap()
            .get(root)
            .is_some_and(|list| list.iter().any(|b| b == branch)))
    }

    async fn create_worktree(
        &self,
        root: &Path,
        path: &Path,
        branch: &str,
        base: &str,
    ) -> Result<(), PortError> {
        if let Some(error) = self.fail_next_create.lock().unwrap().take() {
            return Err(error);
        }
        let mut branches = self.branches.lock().unwrap();
        let list = branches.entry(root.to_path_buf()).or_default();
        if list.iter().any(|b| b == branch) {
            return Err(PortError::new(
                PortErrorKind::Conflict,
                format!("branch `{branch}` already exists"),
            ));
        }
        if !list.iter().any(|b| b == base) {
            return Err(PortError::new(
                PortErrorKind::NotFound,
                format!("base `{base}` does not exist"),
            ));
        }
        let mut worktrees = self.worktrees.lock().unwrap();
        let entries = worktrees
            .entry(root.to_path_buf())
            .or_insert_with(|| Ok(Vec::new()))
            .as_mut()
            .map_err(|e| e.clone())?;
        if entries.iter().any(|e| e.path == path) {
            return Err(PortError::new(
                PortErrorKind::Conflict,
                format!("{} already exists", path.display()),
            ));
        }
        list.push(branch.to_string());
        entries.push(WorktreeEntry {
            path: path.to_path_buf(),
            branch: Some(branch.to_string()),
            head: "0000000".to_string(),
            detached: false,
            bare: false,
        });
        Ok(())
    }

    async fn remove_worktree(
        &self,
        root: &Path,
        path: &Path,
        force: bool,
    ) -> Result<(), PortError> {
        if !force && self.dirty.lock().unwrap().iter().any(|d| d == path) {
            return Err(PortError::new(
                PortErrorKind::Conflict,
                format!("worktree {} has local changes", path.display()),
            )
            .with_hint("commit or stash the changes, or pass --force to discard them"));
        }
        if let Some(Ok(entries)) = self.worktrees.lock().unwrap().get_mut(root) {
            entries.retain(|e| e.path != path);
        }
        Ok(())
    }

    async fn delete_branch(&self, root: &Path, branch: &str) -> Result<(), PortError> {
        if let Some(list) = self.branches.lock().unwrap().get_mut(root) {
            list.retain(|b| b != branch);
        }
        Ok(())
    }
}
