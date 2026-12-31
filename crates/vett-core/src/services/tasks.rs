//! Creating tasks (branch + worktree + row), finding them, moving them along (by hand, or
//! from their pull requests) and abandoning them.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::json;

use crate::Timestamp;
use crate::error::{CoreError, CoreResult, PortError, PortErrorKind};
use crate::event::{EventKind, NewEvent};
use crate::forge::{CachedPr, ItemState, ListQuery, PullRequest, StateFilter};
use crate::ids::{ProjectId, TaskId};
use crate::ports::{Clock, Forge, IdGen, Processes, Store, TaskStore, Vcs};
use crate::project::Project;
use crate::services::events::EventLog;
use crate::services::settings::SettingsService;
use crate::settings::Scope;
use crate::task::{Task, TaskKind, TaskPriority, TaskStatus, branch_for, issue_prompt, slugify};

#[derive(Debug, Clone)]
pub struct NewTask {
    pub project: ProjectId,
    pub name: String,
    pub kind: TaskKind,
    /// Defaults to the project's default branch.
    pub base: Option<String>,
    pub owned_paths: Vec<String>,
    pub priority: TaskPriority,
    /// The issue (of the project's repository) the task is for. It must exist; an empty
    /// `name` then means the issue's title.
    pub issue: Option<u64>,
    /// Pull request number (of the project's repository) whose `refs/pull/<n>/head` commit
    /// seeds `base` when `base` is `None`. A `review` task records it as its pull request
    /// (a checkout for reviewing it), so it settles and is cleaned up with that PR, and
    /// keeps the fetched head at [`review_head_ref`].
    pub pr: Option<u64>,
    /// An open pull request (of the project's repository, from a branch of it) the task
    /// works on: its branch is the pull request's head branch, tracking the remote one, so a
    /// plain `git push` updates the pull request; its base is the pull request's base, and
    /// its status follows that pull request. An empty `name` means the pull request's title.
    /// Not with `base` or `pr`.
    pub adopt_pr: Option<u64>,
}

/// The pull request a task adopts, as [`TaskService::create`] read it.
struct Adopted {
    number: u64,
    head_ref: String,
    head_sha: String,
    base_ref: String,
}

/// What a launched Claude Code session was started with. The prompt is deliberately not
/// part of it: events are visible to every client.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Launch {
    pub mode: String,
    pub effort: Option<String>,
    /// The terminal program or target that opened the session, e.g. `kitty` or `vscode (openai.chatgpt)`.
    pub terminal: String,
    /// Which launcher opened the session, e.g. `claude`, `codex`, `vscode-codex`.
    pub launcher: Option<String>,
}

/// How many open and how many closed pull requests [`TaskService::sync_prs`] reads per
/// project. A task whose pull request is older than that keeps its status.
pub const SYNC_PR_LIMIT: u32 = 200;

/// A task [`TaskService::sync_prs`] moved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Synced {
    pub task: Task,
    pub from: TaskStatus,
    /// The pull request that moved it; `None` when its branch merged without one.
    pub pr: Option<u64>,
}

/// What [`TaskService::delete`] removed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeletedTask {
    pub task: Task,
    pub branch_deleted: bool,
    pub branch_error: Option<String>,
}

/// What [`TaskService::sync_prs`] did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SyncReport {
    pub moved: Vec<Synced>,
    /// Projects whose pull requests could not be read, with why.
    pub warnings: Vec<String>,
}

/// Makes a future that finishes after a pause.
pub type MergeableWait = Arc<dyn Fn() -> futures::future::BoxFuture<'static, ()> + Send + Sync>;

pub struct TaskService {
    pub(crate) store: Arc<dyn Store>,
    pub(crate) tasks: Arc<dyn TaskStore>,
    pub(crate) vcs: Arc<dyn Vcs>,
    pub(crate) forge: Arc<dyn Forge>,
    pub(crate) clock: Arc<dyn Clock>,
    ids: Arc<dyn IdGen>,
    pub(crate) events: Arc<EventLog>,
    worktree_root: PathBuf,
    pub(crate) settings: Option<Arc<SettingsService>>,
    /// What `merge_pr` waits on between asks while GitHub works out mergeability after a
    /// retarget; `None` asks again at once.
    pub(crate) mergeable_wait: Option<MergeableWait>,
    processes: Option<Arc<dyn Processes>>,
    /// Serializes create/abandon/settle so two requests cannot race for one task.
    pub(crate) write_lock: Arc<futures::lock::Mutex<()>>,
}

impl TaskService {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        store: Arc<dyn Store>,
        tasks: Arc<dyn TaskStore>,
        vcs: Arc<dyn Vcs>,
        forge: Arc<dyn Forge>,
        clock: Arc<dyn Clock>,
        ids: Arc<dyn IdGen>,
        events: Arc<EventLog>,
        worktree_root: PathBuf,
    ) -> Self {
        Self {
            store,
            tasks,
            vcs,
            forge,
            clock,
            ids,
            events,
            worktree_root,
            settings: None,
            mergeable_wait: None,
            processes: None,
            write_lock: Arc::new(futures::lock::Mutex::new(())),
        }
    }

    /// Shared lock serializing task writes across services.
    #[must_use]
    pub fn write_lock(&self) -> Arc<futures::lock::Mutex<()>> {
        Arc::clone(&self.write_lock)
    }

    /// The wait between mergeability asks after a retarget (the daemon sleeps; core has no
    /// runtime of its own).
    #[must_use]
    pub fn with_mergeable_wait(mut self, wait: MergeableWait) -> Self {
        self.mergeable_wait = Some(wait);
        self
    }

    #[must_use]
    pub fn with_settings(mut self, settings: Arc<SettingsService>) -> Self {
        self.settings = Some(settings);
        self
    }

    #[must_use]
    pub fn with_processes(mut self, processes: Arc<dyn Processes>) -> Self {
        self.processes = Some(processes);
        self
    }

    /// Resolves where a new task's worktree directory lives.
    ///
    /// Uses `worktree.dir` (project or global) when non-empty, otherwise
    /// `self.worktree_root/<project>/<slug>`. Paths inside `project.root` (or relative to it)
    /// place worktrees at `<dir>/<slug>`; external directories place them at
    /// `<dir>/<project>/<slug>`.
    async fn worktree_path(&self, project: &Project, slug: &str) -> CoreResult<PathBuf> {
        let configured = match &self.settings {
            Some(settings) => settings
                .get(Scope::Project(project.id), "worktree.dir")
                .await?
                .value
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string),
            None => None,
        };
        let Some(raw) = configured else {
            return Ok(self.worktree_root.join(&project.name).join(slug));
        };
        let expanded = expand_tilde(&raw)?;
        let root_canon = canonical_ancestor(&project.root);
        let base = if expanded.is_relative() {
            canonical_ancestor(&project.root.join(expanded))
        } else {
            canonical_ancestor(&expanded)
        };
        if base.starts_with(&root_canon) {
            Ok(base.join(slug))
        } else {
            Ok(base.join(&project.name).join(slug))
        }
    }

    /// Creates the branch, worktree and row, then emits `worktree.created` and `task.created`.
    ///
    /// A failure before the row is inserted is rolled back completely. An `Err` returned after
    /// the row was inserted (event emission failed) means the task, branch and worktree all
    /// exist; retrying the same name then returns `Conflict`.
    /// `refs/remotes/origin/<base>` when `base` is the default branch and origin has it:
    /// the local default branch is often behind (#143). `None` otherwise.
    async fn origin_default(&self, project: &Project, base: &str) -> CoreResult<Option<String>> {
        if base != project.default_branch {
            return Ok(None);
        }
        let remote = self.vcs.remote_branches(&project.root, usize::MAX).await?;
        Ok(remote
            .iter()
            .any(|b| b == base)
            .then(|| format!("refs/remotes/origin/{base}")))
    }

    pub async fn create(&self, mut new: NewTask) -> CoreResult<Task> {
        let project = self.project(new.project).await?;
        let adopted = match new.adopt_pr {
            Some(number) => Some(self.adoptable(&project, number, &mut new).await?),
            None => None,
        };
        let mut labels = Vec::new();
        if let Some(number) = new.issue {
            let issue = self.forge.issue(project.require_repo()?, number).await?;
            if new.name.trim().is_empty() {
                new.name = issue.title;
            }
            labels = issue.labels;
        }
        let slug = slugify(&new.name)?;
        let _guard = self.write_lock.lock().await;
        let existing = self.tasks.list_tasks(Some(project.id)).await?;
        if existing.iter().any(|t| t.slug == slug) {
            return Err(CoreError::Conflict {
                message: format!("task `{slug}` already exists in {}", project.name),
                hint: Some("pick another name, or see it with `vett task show`".to_string()),
            });
        }
        let now = self.clock.now();
        let mut base = new.base.unwrap_or_else(|| project.default_branch.clone());
        let mut branch = branch_for(&new.name, &labels)?;
        let mut status = TaskStatus::Planned;
        let mut start_point = match new.pr {
            Some(number) => Some(
                self.vcs
                    .fetch_pr_head(&project.root, project.require_repo()?, number)
                    .await?,
            ),
            None => self.origin_default(&project, &base).await?,
        };
        if let Some(pr) = &adopted {
            start_point = Some(self.adopt_start(&project, &existing, pr).await?);
            base.clone_from(&pr.base_ref);
            branch.clone_from(&pr.head_ref);
            status = TaskStatus::InReview;
        }
        let worktree = self.worktree_path(&project, &slug).await?;
        let task = Task {
            id: TaskId(self.ids.new_uuid()),
            project: project.id,
            name: new.name,
            branch,
            base,
            worktree,
            slug,
            kind: new.kind,
            owner: None,
            owned_paths: new.owned_paths,
            status,
            pr_number: adopted
                .as_ref()
                .map(|pr| pr.number)
                .or(new.pr.filter(|_| new.kind == TaskKind::Review)),
            issue: new.issue,
            priority: new.priority,
            created_at: now,
            updated_at: now,
        };
        let worktree_base = start_point.as_deref().unwrap_or(&task.base);
        let created_wt = self
            .vcs
            .create_worktree(&project.root, &task.worktree, &task.branch, worktree_base)
            .await;
        // A review checkout keeps the PR head's ref: `vett worktree prune` counts the
        // reviewer's own commits past it.
        if let Some(number) = new.pr.filter(|_| task.kind != TaskKind::Review) {
            let _ = self
                .vcs
                .delete_refs(&project.root, &format!("refs/vett/pr/{number}/"))
                .await;
        }
        created_wt?;
        if let Err(e) = self.tasks.insert_task(&task).await {
            // Best effort: the original error is what the caller needs to see.
            let _ = self
                .vcs
                .remove_worktree(&project.root, &task.worktree, true)
                .await;
            let _ = self.vcs.delete_branch(&project.root, &task.branch).await;
            return Err(e.into());
        }
        self.emit(
            EventKind::WorktreeCreated,
            &task,
            json!({ "task": task.id, "path": task.worktree, "branch": task.branch }),
        )
        .await?;
        self.emit(
            EventKind::TaskCreated,
            &task,
            serde_json::to_value(&task)
                .map_err(|e| PortError::internal(format!("serializing task: {e}")))?,
        )
        .await?;
        Ok(task)
    }

    /// Reads pull request `number` for [`NewTask::adopt_pr`]: it must be open. Fills an
    /// empty `new.name` with its title.
    async fn adoptable(
        &self,
        project: &Project,
        number: u64,
        new: &mut NewTask,
    ) -> CoreResult<Adopted> {
        if new.base.is_some() || new.pr.is_some() {
            return Err(CoreError::Invalid {
                message: "a task on a pull request's branch takes its base from the pull request"
                    .to_string(),
                hint: Some("leave out the base".to_string()),
            });
        }
        if new.issue.is_some() {
            return Err(CoreError::Invalid {
                message: "a task on a pull request's branch cannot also be for an issue"
                    .to_string(),
                hint: Some("the pull request itself says which issues it closes".to_string()),
            });
        }
        let repo = project.require_repo()?;
        let info = self.forge.pull_info(repo, number).await?;
        let state = self.forge.pr_merge_info(repo, number).await?.state;
        if state != ItemState::Open {
            return Err(CoreError::Conflict {
                message: format!("pull request #{number} is {}, not open", state.as_str()),
                hint: Some("only an open pull request's branch can be worked on".to_string()),
            });
        }
        if new.name.trim().is_empty() {
            new.name.clone_from(&info.title);
        }
        Ok(Adopted {
            number,
            head_ref: info.head_ref,
            head_sha: info.head_sha,
            base_ref: if info.base_ref.is_empty() {
                project.default_branch.clone()
            } else {
                info.base_ref
            },
        })
    }

    /// Checks no task already works on `pr` or its branch and that the branch is free, then
    /// fetches it; returns the remote-tracking ref the task's branch starts from (and so
    /// tracks). `Invalid` when the pull request's head is not that branch of the project's
    /// repository (a fork's pull request).
    async fn adopt_start(
        &self,
        project: &Project,
        existing: &[Task],
        pr: &Adopted,
    ) -> CoreResult<String> {
        if let Some(t) = existing.iter().find(|t| {
            !t.status.is_terminal() && (t.pr_number == Some(pr.number) || t.branch == pr.head_ref)
        }) {
            return Err(CoreError::Conflict {
                message: format!(
                    "task `{}` already works on pull request #{} ({})",
                    t.slug, pr.number, pr.head_ref
                ),
                hint: Some(format!("its worktree is {}", t.worktree.display())),
            });
        }
        if self.vcs.branch_exists(&project.root, &pr.head_ref).await? {
            return Err(CoreError::Conflict {
                message: format!(
                    "branch `{}` already exists in {}",
                    pr.head_ref, project.name
                ),
                hint: Some(format!(
                    "work on it where it is checked out, or delete it with `git branch -D {}` \
                     (after pushing anything it has)",
                    pr.head_ref
                )),
            });
        }
        let repo = project.require_repo()?;
        let fetched = self
            .vcs
            .fetch_branch(&project.root, repo, &pr.head_ref)
            .await;
        let (tracking, sha) = match fetched {
            Ok(f) => f,
            Err(e) if e.kind == PortErrorKind::NotFound => return Err(fork(pr)),
            Err(e) => return Err(e.into()),
        };
        if sha != pr.head_sha {
            return Err(fork(pr));
        }
        Ok(tracking)
    }

    /// The text of the task's issue (title, labels, body and comments) for the first prompt
    /// of its sessions; `None` when the task has no issue.
    pub async fn issue_context(&self, task: &Task) -> CoreResult<Option<String>> {
        let Some(number) = task.issue else {
            return Ok(None);
        };
        let project = self.project(task.project).await?;
        let repo = project.require_repo()?;
        let issue = self.forge.issue(repo, number).await?;
        let comments = self.forge.issue_comments(repo, number).await?;
        Ok(Some(issue_prompt(&issue, &comments)))
    }

    pub async fn list(&self, project: Option<ProjectId>) -> CoreResult<Vec<Task>> {
        Ok(self.tasks.list_tasks(project).await?)
    }

    pub async fn get(&self, id: TaskId) -> CoreResult<Task> {
        self.tasks
            .get_task(id)
            .await?
            .ok_or_else(|| CoreError::NotFound {
                what: format!("task {id}"),
            })
    }

    /// `key` is a task id, a slug, or else the branch of a task that is not finished. It must be
    /// unique in `project` (or everywhere).
    pub async fn resolve(&self, project: Option<ProjectId>, key: &str) -> CoreResult<Task> {
        if let Ok(id) = key.parse::<TaskId>() {
            return self.get(id).await;
        }
        let (mut matches, others): (Vec<Task>, Vec<Task>) = self
            .tasks
            .list_tasks(project)
            .await?
            .into_iter()
            .partition(|t| t.slug == key);
        if matches.is_empty() {
            let on_branch = |t: &Task| t.branch == key && !t.status.is_terminal();
            matches = others.into_iter().filter(on_branch).collect();
        }
        match matches.len() {
            0 => Err(CoreError::NotFound {
                what: format!("task `{key}`"),
            }),
            1 => Ok(matches.into_iter().next().expect("one match")),
            n => Err(CoreError::Invalid {
                message: format!("{n} projects have a task named `{key}`"),
                hint: Some("add --project <name> to pick one".to_string()),
            }),
        }
    }

    /// Marks the task abandoned. With `remove_worktree`, removes its worktree first (refused
    /// with `Conflict` if it has local changes, unless `force`). The branch is always kept.
    /// An already abandoned or done task with `remove_worktree` only has its worktree
    /// removed (no `task.updated`, its status kept), so a worktree left behind can be
    /// cleaned up later.
    pub async fn abandon(
        &self,
        id: TaskId,
        remove_worktree: bool,
        force: bool,
    ) -> CoreResult<Task> {
        let _guard = self.write_lock.lock().await;
        let mut task = self.get(id).await?;
        let from = task.status;
        let already = from.is_terminal() && remove_worktree;
        if !already {
            task.move_to(TaskStatus::Abandoned, self.clock.now())?;
        }
        if remove_worktree {
            let project = self.project(task.project).await?;
            self.remove_worktree_dir(&project.root, &task.worktree, force)
                .await?;
        }
        if !already {
            if !self.tasks.update_task(&task).await? {
                return Err(CoreError::NotFound {
                    what: format!("task {id}"),
                });
            }
            self.emit(
                EventKind::TaskUpdated,
                &task,
                json!({ "task": task.id, "from": from, "to": task.status }),
            )
            .await?;
        }
        if remove_worktree {
            self.emit(
                EventKind::WorktreeRemoved,
                &task,
                json!({ "task": task.id, "path": task.worktree }),
            )
            .await?;
        }
        Ok(task)
    }

    /// Deletes the task row. With `remove_worktree`, removes its worktree first (refused with
    /// `Conflict` if an active agent is running or it has local changes, unless `force`);
    /// with `delete_branch`, checks that no kept worktree has the branch checked out and
    /// refuses unmerged branches unless `force`, then deletes the local branch after removing
    /// the task. A branch whose worktree is removed and that has no commits of its own goes
    /// too: it would only stop the task from being created again. Reports whether the branch
    /// was deleted. Emits `worktree.removed` (if
    /// removed) and `task.deleted`.
    pub async fn delete(
        &self,
        id: TaskId,
        remove_worktree: bool,
        force: bool,
        delete_branch: bool,
    ) -> CoreResult<DeletedTask> {
        let _guard = self.write_lock.lock().await;
        let task = self.get(id).await?;
        let project = if remove_worktree || delete_branch {
            Some(self.project(task.project).await?)
        } else {
            None
        };
        if let Some(project) = &project {
            if delete_branch {
                self.ensure_branch_deletable(&project.root, &task, remove_worktree, force)
                    .await?;
            }
            if remove_worktree {
                self.remove_worktree_dir(&project.root, &task.worktree, force)
                    .await?;
            }
        }
        if !self.tasks.delete_task(id).await? {
            return Err(CoreError::NotFound {
                what: format!("task {id}"),
            });
        }
        if remove_worktree {
            self.emit(
                EventKind::WorktreeRemoved,
                &task,
                json!({ "task": task.id, "path": task.worktree }),
            )
            .await?;
        }
        self.emit(
            EventKind::TaskDeleted,
            &task,
            json!({ "task": task.id, "slug": task.slug }),
        )
        .await?;
        let (branch_deleted, branch_error) = match (&project, delete_branch) {
            (Some(project), true) => match self
                .vcs
                .delete_branch_checked(&project.root, &task.branch, force)
                .await
            {
                Ok(()) => (true, None),
                Err(e) => (false, Some(e.to_string())),
            },
            // Best effort: nobody asked for it, so a failure only keeps the branch.
            (Some(project), false) if remove_worktree => {
                let own = self.vcs.has_own_commits(&project.root, &task.branch);
                let gone = matches!(own.await, Ok(false))
                    && self
                        .vcs
                        .delete_branch(&project.root, &task.branch)
                        .await
                        .is_ok();
                (gone, None)
            }
            _ => (false, None),
        };
        Ok(DeletedTask {
            task,
            branch_deleted,
            branch_error,
        })
    }

    async fn ensure_branch_deletable(
        &self,
        project_root: &Path,
        task: &Task,
        remove_worktree: bool,
        force: bool,
    ) -> CoreResult<()> {
        let wt_canon = crate::services::worktrees::canonical(&task.worktree);
        for entry in self.vcs.list_worktrees(project_root).await? {
            if entry.branch.as_deref() == Some(task.branch.as_str())
                && (!remove_worktree
                    || crate::services::worktrees::canonical(&entry.path) != wt_canon)
            {
                return Err(CoreError::Port(
                    PortError::new(
                        PortErrorKind::Conflict,
                        format!(
                            "branch {} is checked out in {}",
                            task.branch,
                            entry.path.display()
                        ),
                    )
                    .with_hint("check out another branch there, or omit --delete-branch"),
                ));
            }
        }
        if !force
            && !self
                .vcs
                .is_branch_merged(project_root, &task.branch)
                .await?
        {
            return Err(CoreError::Port(
                PortError::new(
                    PortErrorKind::Conflict,
                    format!("branch {} has unmerged commits", task.branch),
                )
                .with_hint("merge it first, or pass --force to delete the unmerged branch"),
            ));
        }
        Ok(())
    }

    async fn remove_worktree_dir(
        &self,
        project_root: &Path,
        worktree: &Path,
        force: bool,
    ) -> CoreResult<()> {
        if !force {
            if let Some(processes) = &self.processes {
                let wt_canon = crate::services::worktrees::canonical(worktree);
                let active = processes
                    .agents()
                    .await?
                    .into_iter()
                    .filter(|a| {
                        a.is_active_agent()
                            && crate::services::worktrees::canonical(&a.cwd).starts_with(&wt_canon)
                    })
                    .count();
                if active > 0 {
                    let noun = if active == 1 {
                        "agent session is"
                    } else {
                        "agent sessions are"
                    };
                    return Err(CoreError::Port(
                        PortError::new(
                            PortErrorKind::Conflict,
                            format!("{active} active {noun} running in {}", worktree.display()),
                        )
                        .with_hint(
                            "close the session first, or pass --force to remove the worktree anyway",
                        ),
                    ));
                }
            }
            if self.vcs.is_dirty(worktree).await.unwrap_or(false) {
                return Err(CoreError::Port(
                    PortError::new(
                        PortErrorKind::Conflict,
                        format!("worktree {} has local changes", worktree.display()),
                    )
                    .with_hint("commit or stash the changes, or pass --force to discard them"),
                ));
            }
        }
        // A worktree directory that is already gone from disk has nothing to lose, and git
        // refuses non-forced `git worktree remove` when the directory does not exist.
        let force = force || !worktree.exists();
        crate::services::worktrees::remove_worktree_and_empty_parent(
            &*self.vcs,
            &self.worktree_root,
            project_root,
            worktree,
            force,
        )
        .await?;
        Ok(())
    }

    /// Sets the task's priority and emits `task.updated` (also for a finished task: it only
    /// orders lists). Unchanged when it already has `priority`.
    pub async fn set_priority(&self, id: TaskId, priority: TaskPriority) -> CoreResult<Task> {
        let _guard = self.write_lock.lock().await;
        let mut task = self.get(id).await?;
        if task.priority == priority {
            return Ok(task);
        }
        let from = task.priority;
        task.priority = priority;
        task.updated_at = self.clock.now();
        if !self.tasks.update_task(&task).await? {
            return Err(CoreError::NotFound {
                what: format!("task {id}"),
            });
        }
        self.emit(
            EventKind::TaskUpdated,
            &task,
            json!({ "task": task.id, "priority": { "from": from, "to": priority } }),
        )
        .await?;
        Ok(task)
    }

    /// Moves the task to `to` and emits `task.updated`. Unchanged when it already is `to`;
    /// `InvalidTransition` when the move isn't allowed (see [`TaskStatus::can_move_to`]).
    /// Abandoning goes through [`Self::abandon`], which can also remove the worktree.
    pub async fn set_status(&self, id: TaskId, to: TaskStatus) -> CoreResult<Task> {
        if to == TaskStatus::Abandoned {
            return Err(CoreError::Invalid {
                message: "a task is abandoned with `vett task abandon`".to_string(),
                hint: Some("it can also remove the task's worktree".to_string()),
            });
        }
        let _guard = self.write_lock.lock().await;
        let task = self.get(id).await?;
        if task.status == to {
            return Ok(task);
        }
        self.move_task(task, to, None).await
    }

    /// Moves tasks along from their pull requests: to `in_review` while one is open and to
    /// `done` once it merged. A task's pull request is the one it recorded (`vett pr
    /// create`), or else one whose head is the task's branch, which is then recorded. A
    /// closed, unmerged pull request moves nothing. A task without a pull request moves to
    /// `done` when its branch, committed to since the task began, is contained in the
    /// project's default branch (merged without a pull request). Abandoned tasks are read
    /// too, but only ever move to `done`. Only projects with unfinished or abandoned tasks
    /// are read, `project` alone when given; one that fails is skipped with a warning.
    pub async fn sync_prs(&self, project: Option<ProjectId>) -> CoreResult<SyncReport> {
        let mut report = SyncReport::default();
        let open: Vec<Task> = self
            .tasks
            .list_tasks(project)
            .await?
            .into_iter()
            .filter(|t| t.status != TaskStatus::Done)
            .collect();
        let mut projects: Vec<ProjectId> = open.iter().map(|t| t.project).collect();
        projects.sort_unstable_by_key(|p| p.0);
        projects.dedup();
        for id in projects {
            let project = self.project(id).await?;
            if project.repo.is_none() {
                continue;
            }
            let prs = match self.project_prs(&project).await {
                Ok(prs) => prs,
                Err(e) => {
                    report.warnings.push(format!(
                        "{}: could not list pull requests: {e}",
                        project.name
                    ));
                    continue;
                }
            };
            let cached: Vec<CachedPr> = prs
                .iter()
                .map(|p| CachedPr {
                    project: project.id,
                    number: p.number,
                    // A fork's branch is none of ours: cached without a name, so only
                    // its number finds it.
                    head_ref: if p.cross_repository {
                        String::new()
                    } else {
                        p.head_ref.clone()
                    },
                    state: p.state,
                    updated_at: p.updated_at,
                })
                .collect();
            if let Err(e) = self.tasks.upsert_cached_prs(project.id, &cached).await {
                report.warnings.push(format!(
                    "{}: could not cache pull requests: {e}",
                    project.name
                ));
            }
            for task in open.iter().filter(|t| t.project == id) {
                let Some(pr) = task_pr(task, &prs) else {
                    if let Some(synced) = self.sync_merged_branch(&project, task).await? {
                        report.moved.push(synced);
                    }
                    continue;
                };
                let to = match pr.state {
                    ItemState::Merged => TaskStatus::Done,
                    ItemState::Open => TaskStatus::InReview,
                    ItemState::Closed => continue,
                };
                let _guard = self.write_lock.lock().await;
                // Read again: it may have moved since the list.
                let task = self.get(task.id).await?;
                let from = task.status;
                let task = if from.can_move_to(to) {
                    self.move_task(task, to, Some(pr.number)).await?
                } else if !from.is_terminal() && task.pr_number != Some(pr.number) {
                    self.record_pr(task, pr.number).await?
                } else {
                    continue;
                };
                if task.status != from {
                    report.moved.push(Synced {
                        task,
                        from,
                        pr: Some(pr.number),
                    });
                }
            }
        }
        Ok(report)
    }

    /// Moves `task` (without a pull request) to `done` when its branch merged into the
    /// project's default branch. A branch that cannot be read is left alone.
    async fn sync_merged_branch(
        &self,
        project: &Project,
        task: &Task,
    ) -> CoreResult<Option<Synced>> {
        let Some(repo) = &project.repo else {
            return Ok(None);
        };
        if task.pr_number.is_some() || !task.status.can_move_to(TaskStatus::Done) {
            return Ok(None);
        }
        let merged = self
            .vcs
            .merged_since(
                &project.root,
                repo,
                &project.default_branch,
                &task.branch,
                task.created_at,
            )
            .await
            .unwrap_or(false);
        if !merged {
            return Ok(None);
        }
        let _guard = self.write_lock.lock().await;
        let task = self.get(task.id).await?;
        let from = task.status;
        if task.pr_number.is_some() || !from.can_move_to(TaskStatus::Done) {
            return Ok(None);
        }
        let task = self.move_task(task, TaskStatus::Done, None).await?;
        Ok(Some(Synced {
            task,
            from,
            pr: None,
        }))
    }

    /// Open pull requests first, then closed ones, each newest first.
    pub(crate) async fn project_prs(
        &self,
        project: &Project,
    ) -> Result<Vec<PullRequest>, PortError> {
        let Some(repo) = &project.repo else {
            return Ok(Vec::new());
        };
        let mut prs = Vec::new();
        for state in [StateFilter::Open, StateFilter::Closed] {
            let query = ListQuery {
                state,
                mine: false,
                limit: SYNC_PR_LIMIT,
            };
            prs.extend(self.forge.list_prs(repo, &query).await?);
        }
        Ok(prs)
    }

    /// Moves `task` (already checked) to `to`, recording `pr` on it, and emits
    /// `task.updated`. The caller holds the write lock.
    pub(crate) async fn move_task(
        &self,
        mut task: Task,
        to: TaskStatus,
        pr: Option<u64>,
    ) -> CoreResult<Task> {
        let from = task.status;
        task.move_to(to, self.clock.now())?;
        if pr.is_some() {
            task.pr_number = pr;
        }
        self.save(&task).await?;
        let mut payload = json!({ "task": task.id, "from": from, "to": to });
        if let Some(pr) = pr {
            payload["pr"] = json!(pr);
        }
        self.emit(EventKind::TaskUpdated, &task, payload).await?;
        Ok(task)
    }

    /// Moves `task` to `done` (recording `pr` if given) when it still can, returning the
    /// updated task if it moved.
    pub async fn settle_done(&self, id: TaskId, pr: Option<u64>) -> CoreResult<Option<Task>> {
        let _guard = self.write_lock.lock().await;
        let task = self.get(id).await?;
        if !task.status.can_move_to(TaskStatus::Done) {
            return Ok(None);
        }
        let task = self.move_task(task, TaskStatus::Done, pr).await?;
        Ok(Some(task))
    }

    /// Records `pr` as the task's pull request without moving it.
    async fn record_pr(&self, mut task: Task, pr: u64) -> CoreResult<Task> {
        task.pr_number = Some(pr);
        task.updated_at = self.clock.now();
        self.save(&task).await?;
        self.emit(
            EventKind::TaskUpdated,
            &task,
            json!({ "task": task.id, "pr": pr }),
        )
        .await?;
        Ok(task)
    }

    async fn save(&self, task: &Task) -> CoreResult<()> {
        if self.tasks.update_task(task).await? {
            Ok(())
        } else {
            Err(CoreError::NotFound {
                what: format!("task {}", task.id),
            })
        }
    }

    /// Records that an interactive session was launched for the task: emits `task.launched`.
    /// An abandoned task is refused with `Invalid`.
    pub async fn record_launch(&self, id: TaskId, launch: Launch) -> CoreResult<Task> {
        let task = self.get(id).await?;
        if task.status == TaskStatus::Abandoned {
            return Err(CoreError::Invalid {
                message: format!("task `{}` is abandoned", task.slug),
                hint: Some("create a new task with `vett task new`".to_string()),
            });
        }
        let mut payload = json!({
            "task": task.id,
            "slug": task.slug,
            "mode": launch.mode,
            "effort": launch.effort,
            "terminal": launch.terminal,
        });
        if let Some(launcher) = launch.launcher {
            payload["launcher"] = json!(launcher);
        }
        self.emit(EventKind::TaskLaunched, &task, payload).await?;
        Ok(task)
    }

    async fn project(&self, id: ProjectId) -> CoreResult<Project> {
        self.store
            .get_project(id)
            .await?
            .ok_or_else(|| CoreError::NotFound {
                what: format!("project {id}"),
            })
    }

    async fn emit(
        &self,
        kind: EventKind,
        task: &Task,
        payload: serde_json::Value,
    ) -> CoreResult<()> {
        self.events
            .emit(NewEvent {
                kind,
                project: Some(task.project),
                payload,
            })
            .await?;
        Ok(())
    }
}

/// The task's pull request among `prs` (open ones first): the one it recorded, or else the
/// first whose head is its branch.
/// The ref a review checkout of PR `number` keeps at the head it was checked out at.
#[must_use]
pub fn review_head_ref(number: u64) -> String {
    format!("refs/vett/pr/{number}/head")
}

fn task_pr<'a>(task: &Task, prs: &'a [PullRequest]) -> Option<&'a PullRequest> {
    if let Some(number) = task.pr_number
        && let Some(pr) = prs.iter().find(|p| p.number == number)
    {
        return Some(pr);
    }
    prs.iter().find(|p| {
        !p.cross_repository && p.head_ref == task.branch && may_be_of(task, p.state, p.updated_at)
    })
}

/// Whether a pull request found by branch name alone can be `task`'s: one finished before
/// the task existed belongs to an earlier use of the name.
pub(crate) fn may_be_of(task: &Task, state: ItemState, updated_at: Timestamp) -> bool {
    state == ItemState::Open || updated_at >= task.created_at
}

fn expand_tilde(raw: &str) -> CoreResult<PathBuf> {
    if raw == "~" || raw.starts_with("~/") {
        let home = std::env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .ok_or_else(|| CoreError::Invalid {
                message: "cannot expand `~` in `worktree.dir`: HOME is not set".to_string(),
                hint: Some("set an absolute path for `worktree.dir`".to_string()),
            })?;
        let rest = raw.strip_prefix("~/").unwrap_or("");
        return Ok(if rest.is_empty() {
            PathBuf::from(home)
        } else {
            PathBuf::from(home).join(rest)
        });
    }
    Ok(PathBuf::from(raw))
}

/// Canonicalizes `path`, or its deepest existing ancestor with the missing tail reattached.
fn canonical_ancestor(path: &Path) -> PathBuf {
    if let Ok(canon) = std::fs::canonicalize(path) {
        return canon;
    }
    let mut missing: Vec<std::ffi::OsString> = Vec::new();
    let mut cur = path;
    while let Some(parent) = cur.parent() {
        if let Some(name) = cur.file_name() {
            missing.push(name.to_os_string());
        }
        if let Ok(mut base) = std::fs::canonicalize(parent) {
            for part in missing.into_iter().rev() {
                base.push(part);
            }
            return base;
        }
        cur = parent;
    }
    path.to_path_buf()
}

/// Pull request `pr`'s head is not its branch in the project's repository.
fn fork(pr: &Adopted) -> CoreError {
    CoreError::Invalid {
        message: format!(
            "the head of pull request #{} is not branch {} of this repository",
            pr.number, pr.head_ref
        ),
        hint: Some(
            "a pull request from a fork cannot be pushed to from here; if the branch just \
             moved, try again"
                .to_string(),
        ),
    }
}
