//! Creating tasks (branch + worktree + row), finding them and abandoning them.

use std::path::PathBuf;
use std::sync::Arc;

use serde_json::json;

use crate::error::{CoreError, CoreResult, PortError};
use crate::event::{EventKind, NewEvent};
use crate::ids::{ProjectId, TaskId};
use crate::ports::{Clock, IdGen, Store, TaskStore, Vcs};
use crate::project::Project;
use crate::services::events::EventLog;
use crate::task::{Task, TaskKind, TaskPriority, TaskStatus, branch_for, slugify};

#[derive(Debug, Clone)]
pub struct NewTask {
    pub project: ProjectId,
    pub name: String,
    pub kind: TaskKind,
    /// Defaults to the project's default branch.
    pub base: Option<String>,
    pub owned_paths: Vec<String>,
    pub priority: TaskPriority,
}

/// What a launched Claude Code session was started with. The prompt is deliberately not
/// part of it: events are visible to every client.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Launch {
    pub mode: String,
    pub effort: Option<String>,
    /// The terminal program that opened the window, e.g. `kitty`.
    pub terminal: String,
}

pub struct TaskService {
    store: Arc<dyn Store>,
    tasks: Arc<dyn TaskStore>,
    vcs: Arc<dyn Vcs>,
    clock: Arc<dyn Clock>,
    ids: Arc<dyn IdGen>,
    events: Arc<EventLog>,
    worktree_root: PathBuf,
    /// Serializes create/abandon so two requests cannot race for one slug.
    write_lock: futures::lock::Mutex<()>,
}

impl TaskService {
    pub fn new(
        store: Arc<dyn Store>,
        tasks: Arc<dyn TaskStore>,
        vcs: Arc<dyn Vcs>,
        clock: Arc<dyn Clock>,
        ids: Arc<dyn IdGen>,
        events: Arc<EventLog>,
        worktree_root: PathBuf,
    ) -> Self {
        Self {
            store,
            tasks,
            vcs,
            clock,
            ids,
            events,
            worktree_root,
            write_lock: futures::lock::Mutex::new(()),
        }
    }

    /// Creates the branch, worktree and row, then emits `worktree.created` and `task.created`.
    ///
    /// A failure before the row is inserted is rolled back completely. An `Err` returned after
    /// the row was inserted (event emission failed) means the task, branch and worktree all
    /// exist; retrying the same name then returns `Conflict`.
    pub async fn create(&self, new: NewTask) -> CoreResult<Task> {
        let project = self.project(new.project).await?;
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
        let task = Task {
            id: TaskId(self.ids.new_uuid()),
            project: project.id,
            name: new.name,
            branch: branch_for(&slug),
            base: new.base.unwrap_or_else(|| project.default_branch.clone()),
            worktree: self.worktree_root.join(&project.name).join(&slug),
            slug,
            kind: new.kind,
            owner: None,
            owned_paths: new.owned_paths,
            status: TaskStatus::Planned,
            pr_number: None,
            priority: new.priority,
            created_at: now,
            updated_at: now,
        };
        self.vcs
            .create_worktree(&project.root, &task.worktree, &task.branch, &task.base)
            .await?;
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

    /// `key` is a task id or a slug. A slug must be unique in `project` (or everywhere).
    pub async fn resolve(&self, project: Option<ProjectId>, key: &str) -> CoreResult<Task> {
        if let Ok(id) = key.parse::<TaskId>() {
            return self.get(id).await;
        }
        let matches: Vec<Task> = self
            .tasks
            .list_tasks(project)
            .await?
            .into_iter()
            .filter(|t| t.slug == key)
            .collect();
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
    /// An already abandoned task with `remove_worktree` only has its worktree removed (no
    /// `task.updated`), so a worktree left behind can be cleaned up later.
    pub async fn abandon(
        &self,
        id: TaskId,
        remove_worktree: bool,
        force: bool,
    ) -> CoreResult<Task> {
        let _guard = self.write_lock.lock().await;
        let mut task = self.get(id).await?;
        let from = task.status;
        let already = from == TaskStatus::Abandoned && remove_worktree;
        if !already {
            task.move_to(TaskStatus::Abandoned, self.clock.now())?;
        }
        if remove_worktree {
            let project = self.project(task.project).await?;
            self.vcs
                .remove_worktree(&project.root, &task.worktree, force)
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

    /// Records that a Claude Code session was launched for the task: emits `task.launched`.
    /// An abandoned task is refused with `Invalid`.
    pub async fn record_launch(&self, id: TaskId, launch: Launch) -> CoreResult<Task> {
        let task = self.get(id).await?;
        if task.status == TaskStatus::Abandoned {
            return Err(CoreError::Invalid {
                message: format!("task `{}` is abandoned", task.slug),
                hint: Some("create a new task with `vett task new`".to_string()),
            });
        }
        self.emit(
            EventKind::TaskLaunched,
            &task,
            json!({
                "task": task.id,
                "slug": task.slug,
                "mode": launch.mode,
                "effort": launch.effort,
                "terminal": launch.terminal,
            }),
        )
        .await?;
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
