use std::path::{Path, PathBuf};
use std::sync::Arc;

use futures::future::join_all;

use crate::agent::AgentProcess;
use crate::error::{CoreResult, PortError};
use crate::ports::{Processes, Store, TaskStore, Vcs};
use crate::project::RepoSlug;
use crate::services::forge_query::{Listing, RepoWarning, Scope, scope_projects};
use crate::vcs::WorktreeEntry;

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

pub struct WorktreeService {
    store: Arc<dyn Store>,
    tasks: Arc<dyn TaskStore>,
    vcs: Arc<dyn Vcs>,
    processes: Arc<dyn Processes>,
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

fn canonical(path: &Path) -> PathBuf {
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
            managed_root,
            review_root,
        }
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
            match self.vcs.remove_worktree(&scan.roots[i], &path, force).await {
                Ok(()) => {
                    if let Some(parent) = path.parent()
                        && parent != self.managed_root
                        && parent.starts_with(&self.managed_root)
                    {
                        let _ = self.vcs.remove_empty_dir(parent).await;
                    }
                    report.removed.push(path);
                }
                Err(e) => report.failed.push((path, e)),
            }
        }
        Ok(report)
    }

    async fn scan(&self, scope: Scope) -> CoreResult<Scan> {
        let projects = scope_projects(&*self.store, scope).await?;
        let results = join_all(projects.iter().map(|p| self.vcs.list_worktrees(&p.root))).await;
        let mut rows = Vec::new();
        let mut roots = Vec::new();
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
            for entry in entries.into_iter().filter(|e| !e.bare) {
                let kind = if entry.path == project.root {
                    WorktreeKind::Main
                } else if let Some(t) = tasks.iter().find(|t| t.worktree == entry.path) {
                    WorktreeKind::Task(t.slug.clone())
                } else if entry.path.starts_with(&self.review_root) {
                    WorktreeKind::Review
                } else {
                    WorktreeKind::Other
                };
                roots.push(project.root.clone());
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
        }
        let dirty = join_all(rows.iter().map(|r| async {
            if r.missing {
                None
            } else {
                self.vcs.is_dirty(&r.entry.path).await.ok()
            }
        }))
        .await;
        for (row, dirty) in rows.iter_mut().zip(dirty) {
            row.dirty = dirty;
        }
        let agents_error = match self.processes.agents().await {
            Ok(agents) => {
                let paths: Vec<PathBuf> = rows.iter().map(|r| canonical(&r.entry.path)).collect();
                for row in &mut rows {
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
        };
        let listing = Listing {
            items: rows,
            warnings,
        }
        .fail_if_all_failed(projects.len())?;
        Ok(Scan {
            rows: listing,
            roots,
            agents_error,
        })
    }
}

struct Scan {
    rows: Listing<WorktreeRow>,
    /// The project root of each row.
    roots: Vec<PathBuf>,
    agents_error: Option<PortError>,
}
