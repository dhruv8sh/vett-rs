use std::path::{Path, PathBuf};
use std::sync::Arc;

use futures::future::join_all;

use crate::Timestamp;
use crate::agent::AgentProcess;
use crate::error::{CoreResult, PortError};
use crate::ids::ProjectId;
use crate::ports::{Disk, Processes, Store, TaskStore, Vcs};
use crate::project::RepoSlug;
use crate::services::disk::{self, Sizes};
use crate::services::forge_query::{Listing, RepoWarning, Scope, scope_projects};
use crate::services::settings::SettingsService;
use crate::task::Task;
use crate::vcs::WorktreeEntry;

/// Setting: remove worktrees of done or abandoned tasks after this many days (0: never).
pub const GC_REMOVE_AFTER_DAYS: &str = "worktree.gc.remove_after_days";
/// Setting: delete the build output of idle task worktrees after this many days (0: never).
pub const GC_CLEAN_BUILD_AFTER_DAYS: &str = "worktree.gc.clean_build_after_days";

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

/// A worktree of a registered project with its state and the sessions running in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeRow {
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
}

#[derive(Debug, Clone, PartialEq)]
pub struct WorktreeMap {
    pub rows: Listing<WorktreeRow>,
    /// Why `agents` is unknown in every row.
    pub agents_error: Option<PortError>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PruneReport {
    pub removed: Vec<PathBuf>,
    pub skipped: Vec<(PathBuf, String)>,
    pub failed: Vec<(PathBuf, PortError)>,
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
        let scan = self.scan(scope).await?;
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
        let only: Option<Vec<PathBuf>> = only.map(|o| o.iter().map(|p| canonical(p)).collect());
        let scan = self.scan(scope).await?;
        let paths: Vec<PathBuf> = scan
            .rows
            .items
            .iter()
            .map(|r| canonical(&r.entry.path))
            .collect();
        let mut report = PruneReport::default();
        for (i, row) in scan.rows.items.iter().enumerate() {
            let path = row.entry.path.clone();
            if row.kind == WorktreeKind::Main {
                continue;
            }
            if let Some(only) = &only
                && !only.contains(&paths[i])
            {
                continue;
            }
            match &row.agents {
                None => {
                    report.skipped.push((path, "agent scan failed".to_string()));
                    continue;
                }
                Some(agents) if agents.iter().any(AgentProcess::is_active_agent) => continue,
                Some(_) => {}
            }
            if let Some(task) = &scan.tasks[i]
                && !task.status.is_terminal()
            {
                report
                    .skipped
                    .push((path, format!("active task {}", task.slug)));
                continue;
            }
            if row.dirty == Some(true) && !force {
                report.skipped.push((path, "local changes".to_string()));
                continue;
            }
            if dry_run {
                report.removed.push(path);
                continue;
            }
            // Just before removing: a session may have started since the scan.
            let Ok(agents) = self.processes.agents().await else {
                report.skipped.push((path, "agent scan failed".to_string()));
                continue;
            };
            let busy = agents
                .iter()
                .filter(|a| a.is_active_agent())
                .any(|a| owner(&paths, &canonical(&a.cwd)) == Some(i));
            if busy {
                report.skipped.push((path, "agent running".to_string()));
                continue;
            }
            // A missing directory has nothing to lose; a dirty one was allowed by `force`.
            let force = force || row.missing;
            match self.remove(&scan.roots[i], &path, force).await {
                Ok(()) => report.removed.push(path),
                Err(e) => report.failed.push((path, e)),
            }
        }
        Ok(report)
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

    async fn scan(&self, scope: Scope) -> CoreResult<Scan> {
        let projects = scope_projects(&*self.store, scope).await?;
        let results = join_all(projects.iter().map(|p| self.vcs.list_worktrees(&p.root))).await;
        let mut rows = Vec::new();
        let mut roots = Vec::new();
        let mut owners = Vec::new();
        let mut row_tasks = Vec::new();
        let mut warnings = Vec::new();
        for (project, result) in projects.iter().zip(results) {
            let entries = match result {
                Ok(entries) => entries,
                Err(error) => {
                    warnings.push(RepoWarning {
                        repo: project
                            .repo
                            .clone()
                            .unwrap_or_else(|| RepoSlug::local(&project.name)),
                        error,
                        board: false,
                    });
                    continue;
                }
            };
            let tasks = self.tasks.list_tasks(Some(project.id)).await?;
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
                } else if entry_canon.starts_with(&self.review_root) {
                    WorktreeKind::Review
                } else {
                    WorktreeKind::Other
                };
                roots.push(project.root.clone());
                owners.push(project.id);
                row_tasks.push(if kind == WorktreeKind::Main {
                    None
                } else {
                    task.cloned()
                });
                rows.push(WorktreeRow {
                    project: project.name.clone(),
                    repo: project.repo.clone(),
                    missing: !entry.path.exists(),
                    entry,
                    kind,
                    dirty: None,
                    agents: None,
                });
            }
            for task in tasks.iter().filter(|t| !t.status.is_terminal()) {
                let wt_canon = canonical(&task.worktree);
                if !seen_paths.contains(&wt_canon) {
                    seen_paths.push(wt_canon);
                    roots.push(project.root.clone());
                    owners.push(project.id);
                    row_tasks.push(Some(task.clone()));
                    rows.push(WorktreeRow {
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
                    });
                }
            }
        }
        populate_dirty(&*self.vcs, &mut rows).await;
        let agents_error = populate_agents(&*self.processes, &mut rows).await;
        let listing = Listing {
            items: rows,
            warnings,
        }
        .fail_if_all_failed(projects.len())?;
        Ok(Scan {
            rows: listing,
            roots,
            projects: owners,
            tasks: row_tasks,
            agents_error,
        })
    }
}

async fn populate_dirty(vcs: &dyn Vcs, rows: &mut [WorktreeRow]) {
    let dirty = join_all(rows.iter().map(|r| async {
        if r.missing {
            None
        } else {
            vcs.is_dirty(&r.entry.path).await.ok()
        }
    }))
    .await;
    for (row, d) in rows.iter_mut().zip(dirty) {
        row.dirty = d;
    }
}

async fn populate_agents(processes: &dyn Processes, rows: &mut [WorktreeRow]) -> Option<PortError> {
    match processes.agents().await {
        Ok(agents) => {
            let paths: Vec<PathBuf> = rows.iter().map(|r| canonical(&r.entry.path)).collect();
            for row in &mut *rows {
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

struct Scan {
    rows: Listing<WorktreeRow>,
    /// The project root of each row.
    roots: Vec<PathBuf>,
    /// The project of each row.
    projects: Vec<ProjectId>,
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
