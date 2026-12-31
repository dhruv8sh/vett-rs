//! Pruning local branches safely (`vett branch prune`) and moving their tasks along.

use std::path::{Path, PathBuf};

use crate::agent::AgentProcess;
use crate::error::{CoreResult, PortError};
use crate::forge::{ItemState, PullRequest};
use crate::ports::Processes;
use crate::project::Project;
use crate::services::forge_query::{Scope, scope_projects};
use crate::services::tasks::{TaskService, may_be_of};
use crate::task::{Task, TaskStatus};
use crate::vcs::{LocalBranch, WorktreeEntry};

/// What [`TaskService::prune_branches`] considers and may do.
#[derive(Debug, Clone, Default)]
pub struct BranchPruneOpts {
    /// Every local branch, not only those of tasks (the default branch is never a candidate).
    pub all: bool,
    /// Also delete branches with unpushed commits and no open pull request, and branches
    /// checked out in a clean worktree without an agent (the worktree is removed first).
    pub force: bool,
    pub dry_run: bool,
    /// Only these `(project, branch)` pairs (the ones a dry run listed and the user
    /// confirmed); the others are left alone.
    pub only: Option<Vec<(String, String)>>,
    /// The caller's directory: the branch checked out there is the current one and is kept.
    pub cwd: Option<PathBuf>,
}

/// A branch deleted (or, in a dry run, that would be).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrunedBranch {
    pub project: String,
    pub branch: String,
    /// Why it is safe to delete.
    pub reason: String,
    /// The worktree removed with it (only with `force`).
    pub worktree: Option<PathBuf>,
    /// The linked task's slug and the status it moved (or would move) to.
    pub task: Option<(String, TaskStatus)>,
}

/// A branch that was kept, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkippedBranch {
    pub project: String,
    pub branch: String,
    pub reason: String,
    /// `force` would delete it.
    pub forcible: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailedBranch {
    pub project: String,
    pub branch: String,
    pub error: PortError,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BranchPruneReport {
    pub deleted: Vec<PrunedBranch>,
    pub skipped: Vec<SkippedBranch>,
    pub failed: Vec<FailedBranch>,
    /// Projects (or their pull requests) that could not be read.
    pub warnings: Vec<String>,
}

/// What to do with one branch.
enum Verdict {
    Delete {
        reason: String,
        worktree: Option<PathBuf>,
        merged_pr: Option<u64>,
    },
    Skip {
        reason: String,
        forcible: bool,
    },
}

/// What a project's branches are judged against.
struct ProjectState<'a> {
    project: &'a Project,
    worktrees: Vec<WorktreeEntry>,
    /// `None` when the process scan failed.
    agents: Option<Vec<AgentProcess>>,
    prs: Vec<PullRequest>,
    tasks: Vec<Task>,
    /// Branches checked out in the main checkout or the caller's directory.
    current: Vec<String>,
}

fn canonical(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Whether an active agent runs in `path` (and in no worktree nested deeper below it).
fn agent_in(worktrees: &[WorktreeEntry], agents: &[AgentProcess], path: &Path) -> bool {
    let paths: Vec<PathBuf> = worktrees.iter().map(|w| canonical(&w.path)).collect();
    let path = canonical(path);
    agents.iter().filter(|a| a.is_active_agent()).any(|a| {
        let cwd = canonical(&a.cwd);
        paths
            .iter()
            .filter(|p| cwd.starts_with(p))
            .max_by_key(|p| p.components().count())
            .is_some_and(|p| *p == path)
    })
}

impl ProjectState<'_> {
    fn task(&self, branch: &str) -> Option<&Task> {
        self.tasks.iter().find(|t| t.branch == branch)
    }

    /// The branch's pull request: its task's recorded one, else one whose head it is.
    fn pr(&self, branch: &str) -> Option<&PullRequest> {
        if let Some(number) = self.task(branch).and_then(|t| t.pr_number)
            && let Some(pr) = self.prs.iter().find(|p| p.number == number)
        {
            return Some(pr);
        }
        let task = self.task(branch);
        self.prs.iter().find(|p| {
            !p.cross_repository
                && p.head_ref == branch
                && task.is_none_or(|t| may_be_of(t, p.state, p.updated_at))
        })
    }

    /// `b`'s merged or closed pull request when `b` has commits that neither the default
    /// branch nor a remote has: only that pull request's head can tell whether it got them.
    fn finished_pr_to_compare(&self, b: &LocalBranch) -> Option<u64> {
        self.pr(&b.name)
            .filter(|p| p.state != ItemState::Open && b.ahead > 0 && b.unpushed > 0)
            .map(|p| p.number)
    }

    /// `pr_head` is the head of [`Self::finished_pr_to_compare`]'s pull request, if known.
    fn judge(&self, b: &LocalBranch, force: bool, pr_head: Option<&str>) -> Verdict {
        let skip = |reason: String, forcible| Verdict::Skip { reason, forcible };
        if self.current.contains(&b.name) {
            return skip("current branch".into(), false);
        }
        let checkout = self
            .worktrees
            .iter()
            .skip(1)
            .find(|w| w.branch.as_deref() == Some(&b.name))
            .map(|w| w.path.clone());
        if let Some(path) = &checkout {
            match &self.agents {
                None => return skip("agent scan failed".into(), false),
                Some(agents) if agent_in(&self.worktrees, agents, path) => {
                    return skip(format!("agent running in {}", path.display()), false);
                }
                Some(_) if !force => {
                    return skip(format!("checked out in {}", path.display()), true);
                }
                Some(_) => {}
            }
        }
        let pr = self.pr(&b.name);
        let delete = |reason: String| Verdict::Delete {
            reason,
            worktree: checkout.clone(),
            merged_pr: pr
                .filter(|p| p.state == ItemState::Merged)
                .map(|p| p.number),
        };
        // Nothing of the branch is only here.
        let kept_elsewhere = b.ahead == 0 || b.unpushed == 0 || pr_head == Some(b.head.as_str());
        let finished = match pr.map(|p| (p.number, p.state)) {
            Some((n, ItemState::Merged)) => Some(format!("PR #{n} merged")),
            Some((n, ItemState::Closed)) => Some(format!("PR #{n} closed")),
            _ => None,
        };
        if kept_elsewhere {
            if let Some(reason) = finished {
                return delete(reason);
            }
            if b.ahead == 0 {
                return delete(format!("no commits beyond {}", self.project.default_branch));
            }
            if b.unpushed == 0 {
                return delete("every commit is on a remote".into());
            }
        }
        let why = match pr {
            Some(p) => {
                let state = match p.state {
                    ItemState::Open => "open",
                    ItemState::Merged => "merged",
                    ItemState::Closed => "closed",
                };
                format!(
                    "{} unpushed commit(s) (PR #{} {state})",
                    b.unpushed, p.number
                )
            }
            None => format!("{} unpushed commit(s), no pull request", b.unpushed),
        };
        // An open pull request's unpushed work is never forced.
        let forcible = pr.is_none_or(|p| p.state != ItemState::Open);
        if force && forcible {
            return delete(format!("forced: {why}"));
        }
        skip(why, forcible)
    }
}

impl TaskService {
    /// Deletes the local branches of tasks, and the `vett/*` ones earlier versions made (every
    /// branch with `all`), of the projects in scope that are safe to delete: their pull request merged or closed, no commits beyond the
    /// default branch, or every commit on a remote. Kept, with the reason: the default and
    /// current branches, a branch checked out in a worktree with an agent, one checked out
    /// elsewhere, one with commits its merged or closed pull request never got and one with
    /// unpushed commits and no pull request (`force` deletes these, removing the worktree
    /// first). A worktree with local changes is kept, forced or not. The linked task moves to `done` when its pull
    /// request merged, else to `abandoned`. With `dry_run` nothing changes.
    pub async fn prune_branches(
        &self,
        scope: Scope,
        processes: &dyn Processes,
        opts: &BranchPruneOpts,
    ) -> CoreResult<BranchPruneReport> {
        let mut report = BranchPruneReport::default();
        let agents = processes.agents().await.ok();
        for project in scope_projects(&*self.store, scope).await? {
            let Some(state) = self
                .project_state(&project, agents.clone(), opts, &mut report)
                .await
            else {
                continue;
            };
            let branches = match self
                .vcs
                .local_branches(&project.root, &project.default_branch)
                .await
            {
                Ok(b) => b,
                Err(e) => {
                    report
                        .warnings
                        .push(format!("{}: could not list branches: {e}", project.name));
                    continue;
                }
            };
            for b in branches {
                let ours =
                    b.name.starts_with("vett/") || state.tasks.iter().any(|t| t.branch == b.name);
                if b.name == project.default_branch || !(opts.all || ours) {
                    continue;
                }
                if let Some(only) = &opts.only
                    && !only.iter().any(|(p, n)| *p == project.name && *n == b.name)
                {
                    continue;
                }
                self.prune_one(&state, &b, processes, opts, &mut report)
                    .await?;
            }
        }
        Ok(report)
    }

    async fn project_state<'a>(
        &self,
        project: &'a Project,
        agents: Option<Vec<AgentProcess>>,
        opts: &BranchPruneOpts,
        report: &mut BranchPruneReport,
    ) -> Option<ProjectState<'a>> {
        let worktrees = match self.vcs.list_worktrees(&project.root).await {
            Ok(w) => w,
            Err(e) => {
                report
                    .warnings
                    .push(format!("{}: could not list worktrees: {e}", project.name));
                return None;
            }
        };
        let prs = match self.project_prs(project).await {
            Ok(prs) => prs,
            Err(e) => {
                report.warnings.push(format!(
                    "{}: could not list pull requests (judged without them): {e}",
                    project.name
                ));
                Vec::new()
            }
        };
        let tasks = match self.tasks.list_tasks(Some(project.id)).await {
            Ok(t) => t,
            Err(e) => {
                report
                    .warnings
                    .push(format!("{}: could not list tasks: {e}", project.name));
                return None;
            }
        };
        let mut current: Vec<String> = worktrees
            .first()
            .and_then(|w| w.branch.clone())
            .into_iter()
            .collect();
        if let Some(cwd) = &opts.cwd {
            let cwd = canonical(cwd);
            if let Some(w) = worktrees
                .iter()
                .filter(|w| cwd.starts_with(canonical(&w.path)))
                .max_by_key(|w| w.path.components().count())
                && let Some(b) = &w.branch
            {
                current.push(b.clone());
            }
        }
        Some(ProjectState {
            project,
            worktrees,
            agents,
            prs,
            tasks,
            current,
        })
    }

    async fn prune_one(
        &self,
        state: &ProjectState<'_>,
        b: &LocalBranch,
        processes: &dyn Processes,
        opts: &BranchPruneOpts,
        report: &mut BranchPruneReport,
    ) -> CoreResult<()> {
        let project = state.project;
        let pr_head = match (&project.repo, state.finished_pr_to_compare(b)) {
            (Some(repo), Some(number)) => self.forge.pr_head(repo, number).await.ok(),
            _ => None,
        };
        let verdict = state.judge(b, opts.force, pr_head.as_deref());
        let (reason, worktree, merged_pr) = match verdict {
            Verdict::Skip { reason, forcible } => {
                report.skipped.push(SkippedBranch {
                    project: project.name.clone(),
                    branch: b.name.clone(),
                    reason,
                    forcible,
                });
                return Ok(());
            }
            Verdict::Delete {
                reason,
                worktree,
                merged_pr,
            } => (reason, worktree, merged_pr),
        };
        // `force` removes a checkout, not the changes in it.
        if let Some(path) = &worktree {
            let why = match self.vcs.is_dirty(path).await {
                Ok(false) => None,
                Ok(true) => Some("local changes in"),
                // A directory already deleted has nothing to lose.
                Err(_) if !path.exists() => None,
                Err(_) => Some("cannot check for local changes in"),
            };
            if let Some(why) = why {
                report.skipped.push(SkippedBranch {
                    project: project.name.clone(),
                    branch: b.name.clone(),
                    reason: format!("{why} {}", path.display()),
                    forcible: false,
                });
                return Ok(());
            }
        }
        let to = if merged_pr.is_some() {
            TaskStatus::Done
        } else {
            TaskStatus::Abandoned
        };
        let task = state
            .task(&b.name)
            .filter(|t| t.status.can_move_to(to))
            .map(|t| (t.slug.clone(), to));
        let mut item = PrunedBranch {
            project: project.name.clone(),
            branch: b.name.clone(),
            reason,
            worktree: worktree.clone(),
            task,
        };
        if opts.dry_run {
            report.deleted.push(item);
            return Ok(());
        }
        let fail = |report: &mut BranchPruneReport, error| {
            report.failed.push(FailedBranch {
                project: project.name.clone(),
                branch: b.name.clone(),
                error,
            });
        };
        if let Some(path) = &worktree {
            // Just before removing: a session may have started since the scan.
            let busy = match processes.agents().await {
                Ok(agents) => agent_in(&state.worktrees, &agents, path),
                Err(_) => true,
            };
            if busy {
                report.skipped.push(SkippedBranch {
                    project: project.name.clone(),
                    branch: b.name.clone(),
                    reason: format!("agent running in {}", path.display()),
                    forcible: false,
                });
                return Ok(());
            }
            if let Err(e) = self.vcs.remove_worktree(&project.root, path, false).await {
                fail(report, e);
                return Ok(());
            }
        }
        if let Err(e) = self.vcs.delete_branch(&project.root, &b.name).await {
            fail(report, e);
            return Ok(());
        }
        item.task = match state.task(&b.name) {
            Some(t) => self.settle_task(t, to, merged_pr).await?,
            None => None,
        };
        report.deleted.push(item);
        Ok(())
    }

    /// Moves the task of a deleted branch to `to` when it still can.
    async fn settle_task(
        &self,
        task: &Task,
        to: TaskStatus,
        pr: Option<u64>,
    ) -> CoreResult<Option<(String, TaskStatus)>> {
        let _guard = self.write_lock.lock().await;
        let task = self.get(task.id).await?;
        if !task.status.can_move_to(to) {
            return Ok(None);
        }
        let task = self.move_task(task, to, pr).await?;
        Ok(Some((task.slug, to)))
    }
}
