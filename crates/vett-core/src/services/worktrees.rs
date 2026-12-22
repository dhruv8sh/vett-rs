use std::path::{Path, PathBuf};
use std::sync::Arc;

use futures::future::join_all;

use serde_json::json;

use crate::Timestamp;
use crate::agent::AgentProcess;
use crate::error::{CoreResult, PortError, PortErrorKind};
use crate::event::{EventKind, NewEvent};
use crate::forge::{CachedPr, ItemState};
use crate::ids::ProjectId;
use crate::ports::{Clock, Disk, Processes, Store, TaskStore, Vcs};
use crate::project::RepoSlug;
use crate::services::disk::{self, Sizes};
use crate::services::events::EventLog;
use crate::services::forge_query::{Listing, RepoWarning, Scope, scope_projects};
use crate::services::settings::SettingsService;
use crate::services::tasks::{may_be_of, review_head_ref};
use crate::task::{Task, TaskKind, TaskStatus};
use crate::vcs::{WorktreeEntry, WorktreeGitStatus};

/// Most worktrees whose git state is read at once, so a scan does not start a burst of git
/// processes for every worktree together.
const STATE_CONCURRENCY: usize = 4;

/// Setting: remove worktrees of done or abandoned tasks after this many days (0: never).
pub const GC_REMOVE_AFTER_DAYS: &str = "worktree.gc.remove_after_days";
/// Setting: delete the build output of idle task worktrees after this many days (0: never).
pub const GC_CLEAN_BUILD_AFTER_DAYS: &str = "worktree.gc.clean_build_after_days";
/// `by` of the `task.updated` events worktree cleanup emits when it settles a task as done.
pub const WORKTREE_CLEANUP: &str = "worktree_cleanup";
/// Setting: automatically remove clean, pushed, idle worktrees whose branch or PR is merged.
pub const AUTO_REMOVE_MERGED: &str = "worktree.auto_remove_merged";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeView {
    pub project: String,
    pub entry: WorktreeEntry,
    /// True when vett created this worktree (it lives under vett's data directory).
    pub managed: bool,
}

/// What a worktree is for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorktreeKind {
    /// The project's main checkout.
    Main,
    /// A vett task's worktree, with the task's slug.
    Task(String),
    /// A pull request checkout of a vett review.
    Review,
    Other,
}

/// Offline removal suggestion for a worktree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemovalSuggestion {
    /// Clean, up to date, merged/done, and idle: safe to remove.
    Removable { reason: String, pr: Option<u64> },
    /// Closed unmerged PR or abandoned task (listed separately; not removed by `--suggested`).
    ProbablyDone { reason: String, pr: Option<u64> },
}

impl RemovalSuggestion {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Removable { .. } => "removable",
            Self::ProbablyDone { .. } => "probably_done",
        }
    }

    pub fn reason(&self) -> &str {
        match self {
            Self::Removable { reason, .. } | Self::ProbablyDone { reason, .. } => reason,
        }
    }

    pub fn pr(&self) -> Option<u64> {
        match self {
            Self::Removable { pr, .. } | Self::ProbablyDone { pr, .. } => *pr,
        }
    }

    pub fn is_removable(&self) -> bool {
        matches!(self, Self::Removable { .. })
    }
}

/// A worktree of a registered project with its state and the sessions running in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeRow {
    pub project_id: ProjectId,
    pub project: String,
    pub repo: Option<RepoSlug>,
    pub entry: WorktreeEntry,
    pub kind: WorktreeKind,
    /// `None` when the check failed or the directory is missing.
    pub dirty: Option<bool>,
    /// The directory no longer exists (git still lists it).
    pub missing: bool,
    /// `None` when the process scan failed.
    pub agents: Option<Vec<AgentProcess>>,
    /// Offline git status (unpushed commits and whether merged into default branch).
    pub git_status: Option<WorktreeGitStatus>,
    /// Removal suggestion (`Removable` or `ProbablyDone`).
    pub suggestion: Option<RemovalSuggestion>,
    /// Why the worktree is not suggested as `Removable`.
    pub keep_reason: Option<String>,
    /// The linked task's status.
    pub task_status: Option<TaskStatus>,
    /// The linked pull request (cached locally, or recorded on the task) and its cached state.
    pub pr: Option<(u64, Option<ItemState>)>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct WorktreeMap {
    pub rows: Listing<WorktreeRow>,
    /// Why `agents` is unknown in every row.
    pub agents_error: Option<PortError>,
}

/// Options for [`WorktreeService::prune_with`].
#[derive(Debug, Clone, Default)]
#[allow(clippy::struct_excessive_bools)]
pub struct PruneOpts<'a> {
    pub force: bool,
    pub dry_run: bool,
    /// Only remove worktrees suggested as `Removable`.
    pub suggested: bool,
    /// Also delete the local branch of each removed worktree.
    pub delete_branch: bool,
    pub only: Option<&'a [PathBuf]>,
}

/// Details of one removed (or dry-run would-remove) worktree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrunedWorktree {
    pub path: PathBuf,
    pub branch: Option<String>,
    pub task: Option<String>,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PruneReport {
    pub removed: Vec<PathBuf>,
    pub skipped: Vec<(PathBuf, String)>,
    pub failed: Vec<(PathBuf, PortError)>,
    pub items: Vec<PrunedWorktree>,
    pub branches_deleted: Vec<String>,
    pub tasks_done: Vec<String>,
}

/// A project's cleanup policy; 0 turns a rule off.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct GcPolicy {
    pub remove_after_days: u32,
    pub clean_build_after_days: u32,
}

impl GcPolicy {
    pub fn is_off(self) -> bool {
        self.remove_after_days == 0 && self.clean_build_after_days == 0
    }
}

/// What garbage collection does to a worktree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GcAction {
    /// Remove the worktree (the branch is kept).
    Remove,
    /// Delete only its build output and keep the checkout.
    CleanBuild,
}

impl GcAction {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Remove => "remove",
            Self::CleanBuild => "clean_build",
        }
    }
}

/// One worktree garbage collection acted on (or, in a dry run, would).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GcItem {
    pub project: String,
    pub path: PathBuf,
    pub task: Option<String>,
    pub action: GcAction,
    pub reason: String,
    /// The bytes freed (or that would be): the build output for `CleanBuild`, the whole
    /// directory for `Remove`.
    pub bytes: u64,
}

/// A worktree a rule matched but that was kept, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GcKept {
    pub path: PathBuf,
    pub task: Option<String>,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GcReport {
    pub actions: Vec<GcItem>,
    pub kept: Vec<GcKept>,
    pub failed: Vec<(PathBuf, PortError)>,
}

/// The disk a worktree uses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiskUsageRow {
    pub project: String,
    pub path: PathBuf,
    pub kind: WorktreeKind,
    pub missing: bool,
    pub sizes: Sizes,
}

pub struct WorktreeService {
    store: Arc<dyn Store>,
    tasks: Arc<dyn TaskStore>,
    vcs: Arc<dyn Vcs>,
    processes: Arc<dyn Processes>,
    disk: Arc<dyn Disk>,
    clock: Option<Arc<dyn Clock>>,
    events: Option<Arc<EventLog>>,
    task_write_lock: Arc<futures::lock::Mutex<()>>,
    managed_root: PathBuf,
    review_root: PathBuf,
}

/// The index of the path that is the longest prefix of `cwd`.
fn owner(paths: &[PathBuf], cwd: &Path) -> Option<usize> {
    paths
        .iter()
        .enumerate()
        .filter(|(_, p)| cwd.starts_with(p))
        .max_by_key(|(_, p)| p.components().count())
        .map(|(i, _)| i)
}

/// Whole days from `then` to `now` (0 when `then` is later).
fn age_days(then: Timestamp, now: Timestamp) -> u64 {
    u64::try_from(now.as_second().saturating_sub(then.as_second())).map_or(0, |s| s / 86_400)
}

pub(crate) fn canonical(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

impl WorktreeService {
    /// `managed_root` and `review_root` (where review checkouts live) must be canonical
    /// (symlinks resolved), because git reports canonical paths and the `managed` flag and
    /// the kind are prefix comparisons. The API layer canonicalizes them.
    pub fn new(
        store: Arc<dyn Store>,
        tasks: Arc<dyn TaskStore>,
        vcs: Arc<dyn Vcs>,
        processes: Arc<dyn Processes>,
        managed_root: PathBuf,
        review_root: PathBuf,
    ) -> Self {
        Self {
            store,
            tasks,
            vcs,
            processes,
            disk: Arc::new(disk::InlineDisk),
            clock: None,
            events: None,
            task_write_lock: Arc::new(futures::lock::Mutex::new(())),
            managed_root,
            review_root,
        }
    }

    /// Measures and cleans disk through `disk` instead of blocking in place.
    #[must_use]
    pub fn with_disk(mut self, disk: Arc<dyn Disk>) -> Self {
        self.disk = disk;
        self
    }

    /// Emits `worktree.removed` / `task.updated` events and uses `clock` for task timestamps.
    #[must_use]
    pub fn with_events(mut self, clock: Arc<dyn Clock>, events: Arc<EventLog>) -> Self {
        self.clock = Some(clock);
        self.events = Some(events);
        self
    }

    /// Shares the task write lock with [`crate::services::tasks::TaskService`].
    #[must_use]
    pub fn with_task_lock(mut self, lock: Arc<futures::lock::Mutex<()>>) -> Self {
        self.task_write_lock = lock;
        self
    }

    /// Bare entries are hidden. A failing project becomes a warning.
    pub async fn list(&self, scope: Scope) -> CoreResult<Listing<WorktreeView>> {
        let projects = scope_projects(&*self.store, scope).await?;
        let results = join_all(projects.iter().map(|p| self.vcs.list_worktrees(&p.root))).await;
        let mut listing = Listing::empty();
        for (project, result) in projects.iter().zip(results) {
            match result {
                Ok(entries) => listing
                    .items
                    .extend(
                        entries
                            .into_iter()
                            .filter(|e| !e.bare)
                            .map(|entry| WorktreeView {
                                project: project.name.clone(),
                                managed: entry.path.starts_with(&self.managed_root),
                                entry,
                            }),
                    ),
                Err(error) => listing.warnings.push(RepoWarning {
                    repo: project
                        .repo
                        .clone()
                        .unwrap_or_else(|| RepoSlug::local(&project.name)),
                    error,
                    board: false,
                }),
            }
        }
        listing.fail_if_all_failed(projects.len())
    }
    /// Every worktree of the projects in scope with its state and its agents. A failing
    /// project becomes a warning; a failing process scan leaves `agents` unknown.
    pub async fn map(&self, scope: Scope) -> CoreResult<WorktreeMap> {
        self.map_with(scope, false).await
    }

    /// [`Self::map`]; with `quick`, the slow per-worktree git work (local changes, unpushed
    /// and merged state, removal suggestions) is skipped and those fields stay `None`.
    pub async fn map_with(&self, scope: Scope, quick: bool) -> CoreResult<WorktreeMap> {
        let scan = self.scan_with(scope, quick).await?;
        Ok(WorktreeMap {
            rows: scan.rows,
            agents_error: scan.agents_error,
        })
    }

    /// Removes the idle worktrees of the projects in scope that are not main checkouts.
    /// Dirty ones are skipped unless `force`; ones whose directory is gone are cleaned from
    /// git's list. Branches are kept. With `dry_run` nothing is removed and `removed` lists
    /// what would be. With `only`, worktrees outside that list (the ones a dry run showed and
    /// the user confirmed) are left alone, so nothing unconfirmed is removed.
    pub async fn prune(
        &self,
        scope: Scope,
        force: bool,
        dry_run: bool,
        only: Option<&[PathBuf]>,
    ) -> CoreResult<PruneReport> {
        self.prune_with(
            scope,
            PruneOpts {
                force,
                dry_run,
                suggested: false,
                delete_branch: false,
                only,
            },
        )
        .await
    }

    /// Removes worktrees according to `opts`. When `opts.suggested` is true, only clean,
    /// up-to-date, merged/done, idle worktrees are removed (or listed with `dry_run`),
    /// optionally deleting their local branch (`opts.delete_branch`) and moving any linked
    /// task to `done`.
    pub async fn prune_with(&self, scope: Scope, opts: PruneOpts<'_>) -> CoreResult<PruneReport> {
        let only: Option<Vec<PathBuf>> =
            opts.only.map(|o| o.iter().map(|p| canonical(p)).collect());
        let scan = self.scan(scope).await?;
        let paths: Vec<PathBuf> = scan
            .rows
            .items
            .iter()
            .map(|r| canonical(&r.entry.path))
            .collect();
        let mut report = PruneReport::default();
        for (i, row) in scan.rows.items.iter().enumerate() {
            if row.kind == WorktreeKind::Main {
                continue;
            }
            if let Some(only) = &only
                && !only.contains(&paths[i])
            {
                continue;
            }
            if opts.suggested {
                self.prune_suggested_one(&scan, &paths, i, row, &opts, &mut report)
                    .await?;
            } else {
                self.prune_idle_one(&scan, &paths, i, row, &opts, &mut report)
                    .await;
            }
        }
        Ok(report)
    }

    async fn prune_suggested_one(
        &self,
        scan: &Scan,
        paths: &[PathBuf],
        i: usize,
        row: &WorktreeRow,
        opts: &PruneOpts<'_>,
        report: &mut PruneReport,
    ) -> CoreResult<()> {
        let path = row.entry.path.clone();
        let Some(RemovalSuggestion::Removable { reason, pr: _ }) = &row.suggestion else {
            report.skipped.push((
                path,
                row.keep_reason
                    .clone()
                    .unwrap_or_else(|| "not removable".to_string()),
            ));
            return Ok(());
        };
        if opts.dry_run {
            report.removed.push(path.clone());
            report.items.push(PrunedWorktree {
                path,
                branch: row.entry.branch.clone(),
                task: scan.tasks[i].as_ref().map(|t| t.slug.clone()),
                reason: Some(reason.clone()),
            });
            return Ok(());
        }
        let Some((reason, pr, fresh_task)) = self
            .recheck_suggested(scan, paths, i, row, &path, reason, report)
            .await?
        else {
            return Ok(());
        };
        if let Err(e) = self.remove(&scan.roots[i], &path, false).await {
            report.failed.push((path, e));
            return Ok(());
        }
        self.emit_worktree_removed(scan.projects[i], fresh_task.as_ref().map(|t| t.id), &path)
            .await;
        report.removed.push(path.clone());
        report.items.push(PrunedWorktree {
            path: path.clone(),
            branch: row.entry.branch.clone(),
            task: fresh_task.as_ref().map(|t| t.slug.clone()),
            reason: Some(reason),
        });
        if opts.delete_branch
            && let Some(branch) = &row.entry.branch
            && branch != &scan.default_branches[i]
            && !branch_checked_out_elsewhere(scan, i, branch)
        {
            match self.vcs.delete_branch(&scan.roots[i], branch).await {
                Ok(()) => report.branches_deleted.push(branch.clone()),
                Err(e) => report.failed.push((path.clone(), e)),
            }
        }
        if let Some(task) = &fresh_task
            && let Some(done) = self.settle_task_done(task, pr).await?
        {
            report.tasks_done.push(done.slug);
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn recheck_suggested(
        &self,
        scan: &Scan,
        paths: &[PathBuf],
        i: usize,
        row: &WorktreeRow,
        path: &Path,
        fallback_reason: &str,
        report: &mut PruneReport,
    ) -> CoreResult<Option<(String, Option<u64>, Option<Task>)>> {
        if let Err(why) = self.still_idle(paths, i).await {
            report.skipped.push((path.to_path_buf(), why));
            return Ok(None);
        }
        let Ok(dirty) = self.vcs.is_dirty(path).await else {
            report.skipped.push((
                path.to_path_buf(),
                "cannot check for local changes".to_string(),
            ));
            return Ok(None);
        };
        if dirty {
            report
                .skipped
                .push((path.to_path_buf(), "local changes".to_string()));
            return Ok(None);
        }
        let fresh_task = match &scan.tasks[i] {
            Some(t) => self.tasks.get_task(t.id).await?,
            None => None,
        };
        let since = fresh_task.as_ref().map(|t| t.created_at);
        let Ok(fresh_git) = self
            .vcs
            .worktree_git_status(&scan.roots[i], path, &scan.default_branches[i], since)
            .await
        else {
            report
                .skipped
                .push((path.to_path_buf(), "cannot check git status".to_string()));
            return Ok(None);
        };
        let fresh_prs = self
            .tasks
            .list_cached_prs(Some(scan.projects[i]))
            .await
            .unwrap_or_default();
        let fresh_pr = find_cached_pr(&fresh_prs, fresh_task.as_ref(), row.entry.branch.as_deref());
        let (fresh_sug, fresh_keep) = evaluate_row(
            row.missing,
            &row.kind,
            &row.entry,
            Some(false),
            Some(&[]),
            Some(&fresh_git),
            &scan.default_branches[i],
            fresh_task.as_ref(),
            fresh_pr.as_ref(),
            self.past_review_head(path, fresh_task.as_ref(), fresh_pr.as_ref())
                .await,
        );
        let Some(RemovalSuggestion::Removable { reason, pr }) = fresh_sug else {
            report.skipped.push((
                path.to_path_buf(),
                fresh_keep.unwrap_or_else(|| fallback_reason.to_string()),
            ));
            return Ok(None);
        };
        Ok(Some((reason, pr, fresh_task)))
    }

    async fn prune_idle_one(
        &self,
        scan: &Scan,
        paths: &[PathBuf],
        i: usize,
        row: &WorktreeRow,
        opts: &PruneOpts<'_>,
        report: &mut PruneReport,
    ) {
        let path = row.entry.path.clone();
        match &row.agents {
            None => {
                report.skipped.push((path, "agent scan failed".to_string()));
                return;
            }
            Some(agents) if agents.iter().any(AgentProcess::is_active_agent) => return,
            Some(_) => {}
        }
        if let Some(task) = &scan.tasks[i]
            && !task.status.is_terminal()
        {
            report
                .skipped
                .push((path, format!("active task {}", task.slug)));
            return;
        }
        if row.dirty == Some(true) && !opts.force {
            report.skipped.push((path, "local changes".to_string()));
            return;
        }
        // Not overridden by `force`, which is about uncommitted changes.
        if row.entry.detached {
            match self
                .vcs
                .unreferenced_commits(&scan.roots[i], &row.entry.head)
                .await
            {
                Ok(0) => {}
                Ok(n) => {
                    report
                        .skipped
                        .push((path, format!("{n} commit(s) on no branch")));
                    return;
                }
                Err(_) => {
                    report
                        .skipped
                        .push((path, "cannot check for commits on no branch".to_string()));
                    return;
                }
            }
        }
        if opts.dry_run {
            report.removed.push(path.clone());
            report.items.push(PrunedWorktree {
                path,
                branch: row.entry.branch.clone(),
                task: scan.tasks[i].as_ref().map(|t| t.slug.clone()),
                reason: None,
            });
            return;
        }
        if let Err(why) = self.still_idle(paths, i).await {
            report.skipped.push((path, why));
            return;
        }
        // A missing directory has nothing to lose; a dirty one was allowed by `force`.
        let force = opts.force || row.missing;
        match self.remove(&scan.roots[i], &path, force).await {
            Ok(()) => {
                self.emit_worktree_removed(
                    scan.projects[i],
                    scan.tasks[i].as_ref().map(|t| t.id),
                    &path,
                )
                .await;
                report.removed.push(path.clone());
                report.items.push(PrunedWorktree {
                    path: path.clone(),
                    branch: row.entry.branch.clone(),
                    task: scan.tasks[i].as_ref().map(|t| t.slug.clone()),
                    reason: None,
                });
                if opts.delete_branch
                    && let Some(branch) = &row.entry.branch
                    && branch != &scan.default_branches[i]
                    && !branch_checked_out_elsewhere(scan, i, branch)
                {
                    match self.delete_if_elsewhere(scan, i, row, branch).await {
                        Ok(()) => report.branches_deleted.push(branch.clone()),
                        Err(e) => report.failed.push((path, e)),
                    }
                }
            }
            Err(e) => report.failed.push((path, e)),
        }
    }

    /// Deletes `row`'s `branch` only if none of its commits would be lost with it: the
    /// default branch or a remote has them all, or its work was merged.
    async fn delete_if_elsewhere(
        &self,
        scan: &Scan,
        i: usize,
        row: &WorktreeRow,
        branch: &str,
    ) -> Result<(), PortError> {
        let root = &scan.roots[i];
        let merged = row
            .git_status
            .as_ref()
            .is_some_and(|g| g.merged_into_default);
        if !merged {
            let branches = self
                .vcs
                .local_branches(root, &scan.default_branches[i])
                .await?;
            if let Some(b) = branches.iter().find(|b| b.name == branch)
                && b.ahead > 0
                && b.unpushed > 0
            {
                return Err(PortError::new(
                    PortErrorKind::Conflict,
                    format!("branch {branch} kept: {} unpushed commit(s)", b.unpushed),
                )
                .with_hint("`git branch -D` deletes it with its commits"));
            }
        }
        self.vcs.delete_branch(root, branch).await
    }

    /// Removes suggested (`Removable`) worktrees for projects where `worktree.auto_remove_merged`
    /// is enabled. Branches are kept; linked tasks move to `done`.
    pub async fn auto_remove_merged(&self, settings: &SettingsService) -> CoreResult<PruneReport> {
        let projects = self.store.list_projects().await?;
        let mut enabled_projects = Vec::new();
        for p in projects {
            if settings
                .flag(Some(p.id), AUTO_REMOVE_MERGED)
                .await
                .unwrap_or(false)
            {
                enabled_projects.push(p);
            }
        }
        if enabled_projects.is_empty() {
            return Ok(PruneReport::default());
        }
        self.prune_with(
            Scope::Projects(enabled_projects),
            PruneOpts {
                force: false,
                dry_run: false,
                suggested: true,
                delete_branch: false,
                only: None,
            },
        )
        .await
    }

    async fn emit_worktree_removed(
        &self,
        project: ProjectId,
        task: Option<crate::ids::TaskId>,
        path: &Path,
    ) {
        let Some(events) = &self.events else {
            return;
        };
        let mut payload = json!({ "path": path });
        if let Some(id) = task {
            payload["task"] = json!(id);
        }
        let _ = events
            .emit(NewEvent {
                kind: EventKind::WorktreeRemoved,
                project: Some(project),
                payload,
            })
            .await;
    }

    async fn settle_task_done(&self, task: &Task, pr: Option<u64>) -> CoreResult<Option<Task>> {
        let _guard = self.task_write_lock.lock().await;
        let Some(mut latest) = self.tasks.get_task(task.id).await? else {
            return Ok(None);
        };
        if !latest.status.can_move_to(TaskStatus::Done) {
            return Ok(None);
        }
        let from = latest.status;
        let now = self.clock.as_ref().map_or_else(Timestamp::now, |c| c.now());
        latest.move_to(TaskStatus::Done, now)?;
        if let Some(n) = pr {
            latest.pr_number = Some(n);
        }
        if !self.tasks.update_task(&latest).await? {
            return Ok(None);
        }
        if let Some(events) = &self.events {
            let mut payload = json!({
                "task": latest.id,
                "from": from,
                "to": TaskStatus::Done,
                "by": WORKTREE_CLEANUP,
            });
            if let Some(n) = pr {
                payload["pr"] = json!(n);
            }
            events
                .emit(NewEvent {
                    kind: EventKind::TaskUpdated,
                    project: Some(latest.project),
                    payload,
                })
                .await?;
        }
        Ok(Some(latest))
    }

    /// Removes the worktree and its parent directory under the managed root when left empty.
    async fn remove(&self, root: &Path, path: &Path, force: bool) -> Result<(), PortError> {
        remove_worktree_and_empty_parent(&*self.vcs, &self.managed_root, root, path, force).await
    }

    /// Each project's cleanup policy from its settings.
    async fn policies(
        &self,
        settings: &SettingsService,
        projects: &[ProjectId],
    ) -> CoreResult<Vec<GcPolicy>> {
        let mut cache: Vec<(ProjectId, GcPolicy)> = Vec::new();
        let mut out = Vec::with_capacity(projects.len());
        for id in projects {
            if let Some((_, p)) = cache.iter().find(|(c, _)| c == id) {
                out.push(*p);
                continue;
            }
            let days = |n: i64| u32::try_from(n.max(0)).unwrap_or(u32::MAX);
            let policy = GcPolicy {
                remove_after_days: days(settings.int(Some(*id), GC_REMOVE_AFTER_DAYS).await?),
                clean_build_after_days: days(
                    settings.int(Some(*id), GC_CLEAN_BUILD_AFTER_DAYS).await?,
                ),
            };
            cache.push((*id, policy));
            out.push(policy);
        }
        Ok(out)
    }

    /// Applies each project's cleanup policy (`worktree.gc.*` settings) to the task
    /// worktrees in scope, judging age from the task's last change against `now`:
    ///
    /// - a done or abandoned task's worktree is removed after `remove_after_days`, unless it
    ///   has local changes or commits no remote has (or either cannot be checked);
    /// - otherwise an idle task worktree's build output (`target/` with cargo's
    ///   `CACHEDIR.TAG`) is deleted after `clean_build_after_days`, keeping the checkout.
    ///
    /// A worktree with a running agent is never touched. With `dry_run` nothing changes and
    /// `actions` lists what would. With `only`, worktrees outside it are left alone.
    pub async fn gc(
        &self,
        scope: Scope,
        settings: &SettingsService,
        now: Timestamp,
        dry_run: bool,
        only: Option<&[PathBuf]>,
    ) -> CoreResult<GcReport> {
        let only: Option<Vec<PathBuf>> = only.map(|o| o.iter().map(|p| canonical(p)).collect());
        let scan = self.scan(scope).await?;
        let policies = self.policies(settings, &scan.projects).await?;
        let paths: Vec<PathBuf> = scan
            .rows
            .items
            .iter()
            .map(|r| canonical(&r.entry.path))
            .collect();
        let mut report = GcReport::default();
        for (i, row) in scan.rows.items.iter().enumerate() {
            let (Some(task), policy) = (&scan.tasks[i], policies[i]) else {
                continue;
            };
            if policy.is_off() {
                continue;
            }
            if let Some(only) = &only
                && !only.contains(&paths[i])
            {
                continue;
            }
            let target = GcTarget {
                row,
                task,
                policy,
                root: &scan.roots[i],
                paths: &paths,
                index: i,
            };
            let path = row.entry.path.clone();
            match self.gc_one(&target, now, dry_run).await {
                GcOutcome::Untouched => {}
                GcOutcome::Acted(item) => report.actions.push(item),
                GcOutcome::Kept(reason) => report.kept.push(GcKept {
                    path,
                    task: Some(task.slug.clone()),
                    reason,
                }),
                GcOutcome::Failed(e) => report.failed.push((path, e)),
            }
        }
        Ok(report)
    }

    /// Applies the policy to one task worktree.
    async fn gc_one(&self, t: &GcTarget<'_>, now: Timestamp, dry_run: bool) -> GcOutcome {
        let (row, task, policy) = (t.row, t.task, t.policy);
        let age = age_days(task.updated_at, now);
        let remove_due = policy.remove_after_days > 0
            && task.status.is_terminal()
            && age >= u64::from(policy.remove_after_days);
        let build_dir = if row.missing || remove_due {
            None
        } else {
            self.disk.build_dir(&row.entry.path).await
        };
        let clean_due = policy.clean_build_after_days > 0
            && age >= u64::from(policy.clean_build_after_days)
            && build_dir.is_some();
        if !remove_due && !clean_due {
            return GcOutcome::Untouched;
        }
        match &row.agents {
            None => return GcOutcome::Kept("agent scan failed".into()),
            Some(agents) if agents.iter().any(AgentProcess::is_active_agent) => {
                return GcOutcome::Kept("agent running".into());
            }
            Some(_) => {}
        }
        let path = &row.entry.path;
        let item = |action, reason, bytes| GcItem {
            project: row.project.clone(),
            path: path.clone(),
            task: Some(task.slug.clone()),
            action,
            reason,
            bytes,
        };
        if remove_due {
            let why = format!(
                "task {} {age} day(s) ago (policy: remove after {} days)",
                task.status, policy.remove_after_days
            );
            if let Err(reason) = self.safe_to_remove(row).await {
                return GcOutcome::Kept(format!("{why}; kept: {reason}"));
            }
            let bytes = if row.missing {
                0
            } else {
                self.disk.dir_size(path).await
            };
            let item = item(GcAction::Remove, why, bytes);
            if dry_run {
                return GcOutcome::Acted(item);
            }
            // Check again just before: work may have happened since the scan.
            if let Err(reason) = self.still_idle(t.paths, t.index).await {
                return GcOutcome::Kept(reason);
            }
            if let Err(reason) = self.safe_to_remove(row).await {
                return GcOutcome::Kept(reason);
            }
            return match self.remove(t.root, path, row.missing).await {
                Ok(()) => GcOutcome::Acted(item),
                Err(e) => GcOutcome::Failed(e),
            };
        }
        let Some(build) = build_dir else {
            return GcOutcome::Untouched;
        };
        let bytes = self.disk.dir_size(&build).await;
        let item = item(
            GcAction::CleanBuild,
            format!(
                "idle {age} day(s) (policy: clean build output after {} days)",
                policy.clean_build_after_days
            ),
            bytes,
        );
        if dry_run {
            return GcOutcome::Acted(item);
        }
        if let Err(reason) = self.still_idle(t.paths, t.index).await {
            return GcOutcome::Kept(reason);
        }
        match self.disk.remove_dir_all(&build).await {
            Ok(()) => GcOutcome::Acted(item),
            Err(e) => GcOutcome::Failed(e),
        }
    }

    /// `Err(reason)` when the worktree may hold work: local changes or unpushed commits, or
    /// either cannot be checked. A missing directory holds nothing.
    async fn safe_to_remove(&self, row: &WorktreeRow) -> Result<(), String> {
        if row.missing {
            return Ok(());
        }
        match self.vcs.is_dirty(&row.entry.path).await {
            Ok(false) => {}
            Ok(true) => return Err("local changes".into()),
            Err(_) => return Err("cannot check for local changes".into()),
        }
        match self.vcs.unpushed_commits(&row.entry.path).await {
            Ok(0) => Ok(()),
            Ok(n) => Err(format!("{n} unpushed commit(s)")),
            Err(_) => Err("cannot check for unpushed commits".into()),
        }
    }

    /// `Err(reason)` when an agent started in row `i` since the scan (or the scan fails).
    async fn still_idle(&self, paths: &[PathBuf], i: usize) -> Result<(), String> {
        let agents = self
            .processes
            .agents()
            .await
            .map_err(|_| "agent scan failed".to_string())?;
        let busy = agents
            .iter()
            .filter(|a| a.is_active_agent())
            .any(|a| owner(paths, &canonical(&a.cwd)) == Some(i));
        if busy {
            Err("agent running".into())
        } else {
            Ok(())
        }
    }

    /// How much disk each worktree in scope uses, with its build output. Missing ones are 0.
    pub async fn disk_usage(&self, scope: Scope) -> CoreResult<Listing<DiskUsageRow>> {
        let scan = self.scan(scope).await?;
        let sizes = join_all(scan.rows.items.iter().map(|r| async {
            if r.missing {
                Sizes::default()
            } else {
                self.disk.sizes(&r.entry.path).await
            }
        }))
        .await;
        let items = scan
            .rows
            .items
            .into_iter()
            .zip(sizes)
            .map(|(r, sizes)| DiskUsageRow {
                project: r.project,
                path: r.entry.path,
                kind: r.kind,
                missing: r.missing,
                sizes,
            })
            .collect();
        Ok(Listing {
            items,
            warnings: scan.rows.warnings,
        })
    }

    /// For a review checkout whose PR merged: the commits its worktree at `path` has past
    /// the PR head it was checked out at. `None` otherwise, or when that cannot be told.
    async fn past_review_head(
        &self,
        path: &Path,
        task: Option<&Task>,
        cached_pr: Option<&CachedPr>,
    ) -> Option<u64> {
        let task = task.filter(|t| t.kind == TaskKind::Review)?;
        let pr = cached_pr
            .filter(|p| p.state == ItemState::Merged && Some(p.number) == task.pr_number)?;
        self.vcs
            .commits_past(path, &review_head_ref(pr.number))
            .await
            .ok()
    }

    async fn scan(&self, scope: Scope) -> CoreResult<Scan> {
        self.scan_with(scope, false).await
    }

    async fn scan_with(&self, scope: Scope, quick: bool) -> CoreResult<Scan> {
        let projects = scope_projects(&*self.store, scope).await?;
        let results = join_all(projects.iter().map(|p| self.vcs.list_worktrees(&p.root))).await;
        let mut raw = RawScan::default();
        for (project, result) in projects.iter().zip(results) {
            self.collect_project_rows(project, result, &mut raw).await?;
        }
        if !quick {
            self.populate_row_states(
                &mut raw.rows,
                &raw.roots,
                &raw.default_branches,
                &raw.tasks,
                &raw.prs,
            )
            .await;
        }
        let agents_error = self.attach_agents(&mut raw.rows).await;
        let past = if quick {
            vec![None; raw.rows.len()]
        } else {
            join_bounded(
                raw.rows
                    .iter()
                    .enumerate()
                    .map(|(i, r)| {
                        self.past_review_head(
                            &r.entry.path,
                            raw.tasks[i].as_ref(),
                            raw.prs[i].as_ref(),
                        )
                    })
                    .collect(),
            )
            .await
        };
        for (i, row) in raw.rows.iter_mut().enumerate() {
            let (suggestion, keep_reason) = evaluate_row(
                row.missing,
                &row.kind,
                &row.entry,
                row.dirty,
                row.agents.as_deref(),
                row.git_status.as_ref(),
                &raw.default_branches[i],
                raw.tasks[i].as_ref(),
                raw.prs[i].as_ref(),
                past[i],
            );
            if !quick {
                row.suggestion = suggestion;
                row.keep_reason = keep_reason;
            }
            let task = raw.tasks[i].as_ref();
            row.task_status = task.map(|t| t.status);
            row.pr = match (&raw.prs[i], task.and_then(|t| t.pr_number)) {
                (Some(pr), _) => Some((pr.number, Some(pr.state))),
                (None, Some(n)) => Some((n, None)),
                (None, None) => None,
            };
        }
        let listing = Listing {
            items: raw.rows,
            warnings: raw.warnings,
        }
        .fail_if_all_failed(projects.len())?;
        Ok(Scan {
            rows: listing,
            roots: raw.roots,
            projects: raw.owners,
            default_branches: raw.default_branches,
            tasks: raw.tasks,
            agents_error,
        })
    }

    async fn collect_project_rows(
        &self,
        project: &crate::project::Project,
        result: Result<Vec<WorktreeEntry>, PortError>,
        raw: &mut RawScan,
    ) -> CoreResult<()> {
        let entries = match result {
            Ok(entries) => entries,
            Err(error) => {
                raw.warnings.push(RepoWarning {
                    repo: project
                        .repo
                        .clone()
                        .unwrap_or_else(|| RepoSlug::local(&project.name)),
                    error,
                    board: false,
                });
                return Ok(());
            }
        };
        let tasks = self.tasks.list_tasks(Some(project.id)).await?;
        let cached_prs = self.tasks.list_cached_prs(Some(project.id)).await?;
        let root_canon = canonical(&project.root);
        let mut seen_paths = Vec::new();
        for entry in entries.into_iter().filter(|e| !e.bare) {
            let entry_canon = canonical(&entry.path);
            seen_paths.push(entry_canon.clone());
            let task = tasks.iter().find(|t| canonical(&t.worktree) == entry_canon);
            let kind = if entry_canon == root_canon {
                WorktreeKind::Main
            } else if let Some(t) = task {
                WorktreeKind::Task(t.slug.clone())
            } else if entry_canon.starts_with(&self.review_root)
                || entry.path.starts_with(&self.review_root)
            {
                WorktreeKind::Review
            } else {
                WorktreeKind::Other
            };
            let pr = find_cached_pr(&cached_prs, task, entry.branch.as_deref());
            raw.roots.push(project.root.clone());
            raw.owners.push(project.id);
            raw.default_branches.push(project.default_branch.clone());
            raw.tasks.push(if kind == WorktreeKind::Main {
                None
            } else {
                task.cloned()
            });
            raw.prs
                .push(if kind == WorktreeKind::Main { None } else { pr });
            raw.rows.push(WorktreeRow {
                project_id: project.id,
                project: project.name.clone(),
                repo: project.repo.clone(),
                missing: !entry.path.exists(),
                entry,
                kind,
                dirty: None,
                agents: None,
                git_status: None,
                suggestion: None,
                keep_reason: None,
                task_status: None,
                pr: None,
            });
        }
        for task in tasks.iter().filter(|t| !t.status.is_terminal()) {
            let wt_canon = canonical(&task.worktree);
            if !seen_paths.contains(&wt_canon) {
                seen_paths.push(wt_canon);
                let pr = find_cached_pr(&cached_prs, Some(task), Some(&task.branch));
                raw.roots.push(project.root.clone());
                raw.owners.push(project.id);
                raw.default_branches.push(project.default_branch.clone());
                raw.tasks.push(Some(task.clone()));
                raw.prs.push(pr);
                raw.rows.push(WorktreeRow {
                    project_id: project.id,
                    project: project.name.clone(),
                    repo: project.repo.clone(),
                    missing: !task.worktree.exists(),
                    entry: WorktreeEntry {
                        path: task.worktree.clone(),
                        branch: Some(task.branch.clone()),
                        head: String::new(),
                        detached: false,
                        bare: false,
                    },
                    kind: WorktreeKind::Task(task.slug.clone()),
                    dirty: None,
                    agents: None,
                    git_status: None,
                    suggestion: None,
                    keep_reason: None,
                    task_status: None,
                    pr: None,
                });
            }
        }
        Ok(())
    }

    async fn populate_row_states(
        &self,
        rows: &mut [WorktreeRow],
        roots: &[PathBuf],
        default_branches: &[String],
        row_tasks: &[Option<Task>],
        _row_prs: &[Option<CachedPr>],
    ) {
        let dirty: Vec<Option<bool>> = join_bounded(
            rows.iter()
                .map(|r| async {
                    if r.missing {
                        None
                    } else {
                        self.vcs.is_dirty(&r.entry.path).await.ok()
                    }
                })
                .collect(),
        )
        .await;
        for (row, dirty) in rows.iter_mut().zip(dirty) {
            row.dirty = dirty;
        }
        let git_statuses: Vec<Option<WorktreeGitStatus>> = join_bounded(
            rows.iter()
                .enumerate()
                .map(|(i, r)| {
                    let root = &roots[i];
                    let default_branch = &default_branches[i];
                    let since = row_tasks[i].as_ref().map(|t| t.created_at);
                    async move {
                        if r.missing
                            || r.kind == WorktreeKind::Main
                            || r.kind == WorktreeKind::Review
                            || r.entry.detached
                        {
                            None
                        } else {
                            self.vcs
                                .worktree_git_status(root, &r.entry.path, default_branch, since)
                                .await
                                .ok()
                        }
                    }
                })
                .collect(),
        )
        .await;
        for (row, gs) in rows.iter_mut().zip(git_statuses) {
            row.git_status = gs;
        }
    }

    async fn attach_agents(&self, rows: &mut [WorktreeRow]) -> Option<PortError> {
        match self.processes.agents().await {
            Ok(agents) => {
                let paths: Vec<PathBuf> = rows.iter().map(|r| canonical(&r.entry.path)).collect();
                for row in rows.iter_mut() {
                    row.agents = Some(Vec::new());
                }
                for agent in agents {
                    if let Some(i) = owner(&paths, &canonical(&agent.cwd))
                        && let Some(list) = rows[i].agents.as_mut()
                    {
                        list.push(agent);
                    }
                }
                None
            }
            Err(e) => Some(e),
        }
    }
}
/// Awaits `futures` at most [`STATE_CONCURRENCY`] at a time, keeping their order.
async fn join_bounded<F: std::future::Future>(futures: Vec<F>) -> Vec<F::Output> {
    let mut pending = futures.into_iter();
    let mut out = Vec::new();
    loop {
        let chunk: Vec<F> = pending.by_ref().take(STATE_CONCURRENCY).collect();
        if chunk.is_empty() {
            return out;
        }
        out.extend(join_all(chunk).await);
    }
}

fn find_cached_pr(prs: &[CachedPr], task: Option<&Task>, branch: Option<&str>) -> Option<CachedPr> {
    if let Some(number) = task.and_then(|t| t.pr_number)
        && let Some(pr) = prs.iter().find(|p| p.number == number)
    {
        return Some(pr.clone());
    }
    let branch = branch?;
    prs.iter()
        .find(|p| p.head_ref == branch && task.is_none_or(|t| may_be_of(t, p.state, p.updated_at)))
        .cloned()
}

fn branch_checked_out_elsewhere(scan: &Scan, idx: usize, branch: &str) -> bool {
    let pid = scan.projects[idx];
    scan.rows.items.iter().enumerate().any(|(j, other)| {
        j != idx && scan.projects[j] == pid && other.entry.branch.as_deref() == Some(branch)
    })
}

#[allow(clippy::too_many_arguments)]
fn evaluate_row(
    missing: bool,
    kind: &WorktreeKind,
    entry: &WorktreeEntry,
    dirty: Option<bool>,
    agents: Option<&[AgentProcess]>,
    git_status: Option<&WorktreeGitStatus>,
    default_branch: &str,
    task: Option<&Task>,
    cached_pr: Option<&CachedPr>,
    past_review_head: Option<u64>,
) -> (Option<RemovalSuggestion>, Option<String>) {
    if *kind == WorktreeKind::Main {
        return (None, Some("main checkout".to_string()));
    }
    if missing {
        return (None, Some("directory missing".to_string()));
    }
    if *kind == WorktreeKind::Review {
        return (None, Some("review checkout".to_string()));
    }
    if entry.detached {
        return (None, Some("detached HEAD".to_string()));
    }
    if entry.branch.as_deref() == Some(default_branch) {
        return (None, Some(format!("on default branch {default_branch}")));
    }
    match agents {
        None => return (None, Some("agent scan failed".to_string())),
        Some(list) if list.iter().any(AgentProcess::is_active_agent) => {
            return (None, Some("agent running".to_string()));
        }
        Some(_) => {}
    }
    match dirty {
        None => return (None, Some("cannot check for local changes".to_string())),
        Some(true) => return (None, Some("local changes".to_string())),
        Some(false) => {}
    }
    let Some(gs) = git_status else {
        return (None, Some("cannot check git status".to_string()));
    };
    // A review checkout starts at the PR head, whose commits (a fork's) may be on no remote:
    // once that PR merged only the reviewer's own commits past that head are kept for.
    if gs.has_remotes && gs.unpushed > 0 && !gs.merged_into_default {
        match past_review_head {
            Some(0) => {}
            Some(n) => {
                return (
                    None,
                    Some(format!("{n} unpushed commit(s) past the PR head")),
                );
            }
            None => return (None, Some(format!("{} unpushed commit(s)", gs.unpushed))),
        }
    }
    if !gs.has_remotes && !gs.merged_into_default {
        if let Some(t) = task
            && t.status == TaskStatus::Abandoned
        {
            let reason = "task abandoned".to_string();
            return (
                Some(RemovalSuggestion::ProbablyDone {
                    reason: reason.clone(),
                    pr: t.pr_number,
                }),
                Some(reason),
            );
        }
        return (None, Some(format!("not merged into {default_branch}")));
    }

    evaluate_merged_or_done(gs, default_branch, task, cached_pr)
}

fn evaluate_merged_or_done(
    gs: &WorktreeGitStatus,
    default_branch: &str,
    task: Option<&Task>,
    cached_pr: Option<&CachedPr>,
) -> (Option<RemovalSuggestion>, Option<String>) {
    let pr_num = cached_pr
        .map(|p| p.number)
        .or_else(|| task.and_then(|t| t.pr_number));
    if let Some(pr) = cached_pr
        && pr.state == ItemState::Merged
    {
        return (
            Some(RemovalSuggestion::Removable {
                reason: format!("PR #{} merged", pr.number),
                pr: Some(pr.number),
            }),
            None,
        );
    }
    if gs.merged_into_default {
        return (
            Some(RemovalSuggestion::Removable {
                reason: format!("merged into {default_branch}"),
                pr: pr_num,
            }),
            None,
        );
    }
    if let Some(pr) = cached_pr
        && pr.state == ItemState::Open
    {
        return (None, Some(format!("PR #{} open", pr.number)));
    }
    if let Some(t) = task
        && t.status == TaskStatus::Done
    {
        let reason = match t.pr_number {
            Some(n) => format!("task done (PR #{n})"),
            None => "task done".to_string(),
        };
        return (
            Some(RemovalSuggestion::Removable { reason, pr: pr_num }),
            None,
        );
    }
    if let Some(pr) = cached_pr
        && pr.state == ItemState::Closed
    {
        let reason = format!("PR #{} closed (not merged)", pr.number);
        return (
            Some(RemovalSuggestion::ProbablyDone {
                reason: reason.clone(),
                pr: Some(pr.number),
            }),
            Some(reason),
        );
    }
    if let Some(t) = task
        && t.status == TaskStatus::Abandoned
    {
        let reason = "task abandoned".to_string();
        return (
            Some(RemovalSuggestion::ProbablyDone {
                reason: reason.clone(),
                pr: pr_num,
            }),
            Some(reason),
        );
    }
    let keep = match task {
        Some(t) => format!("not merged (task {})", t.status),
        None => "not merged".to_string(),
    };
    (None, Some(keep))
}

/// One task worktree garbage collection looks at.
struct GcTarget<'a> {
    row: &'a WorktreeRow,
    task: &'a Task,
    policy: GcPolicy,
    /// The project root.
    root: &'a Path,
    /// The canonical paths of every scanned row, and this row's index among them.
    paths: &'a [PathBuf],
    index: usize,
}

enum GcOutcome {
    /// No rule applies.
    Untouched,
    Acted(GcItem),
    Kept(String),
    Failed(PortError),
}

#[derive(Default)]
struct RawScan {
    rows: Vec<WorktreeRow>,
    roots: Vec<PathBuf>,
    owners: Vec<ProjectId>,
    default_branches: Vec<String>,
    tasks: Vec<Option<Task>>,
    prs: Vec<Option<CachedPr>>,
    warnings: Vec<RepoWarning>,
}

struct Scan {
    rows: Listing<WorktreeRow>,
    /// The project root of each row.
    roots: Vec<PathBuf>,
    /// The project of each row.
    projects: Vec<ProjectId>,
    /// The default branch of each row's project.
    default_branches: Vec<String>,
    /// The task each row belongs to.
    tasks: Vec<Option<Task>>,
    agents_error: Option<PortError>,
}

/// Removes `worktree` via `vcs` and cleans up any empty `worktree` directory or empty
/// project subdirectory under `managed_root` (never removing `managed_root` or `project_root`).
pub(crate) async fn remove_worktree_and_empty_parent(
    vcs: &dyn Vcs,
    managed_root: &Path,
    project_root: &Path,
    worktree: &Path,
    force: bool,
) -> Result<(), PortError> {
    vcs.remove_worktree(project_root, worktree, force).await?;
    let _ = vcs.remove_empty_dir(worktree).await;
    if let Some(parent) = worktree.parent()
        && parent != managed_root
        && parent != project_root
        && parent.starts_with(managed_root)
    {
        let _ = vcs.remove_empty_dir(parent).await;
    }
    Ok(())
}
