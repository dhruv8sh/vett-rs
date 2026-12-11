//! Merging a pull request (`vett pr merge`) and settling the task it belongs to.

use serde_json::json;

use crate::error::{CoreError, CoreResult};
use crate::event::{EventKind, NewEvent};
use crate::forge::{CachedPr, CiConclusion, ItemState, MergeMethod, MergeState, PrMergeInfo};
use crate::project::RepoSlug;
use crate::services::tasks::TaskService;
use crate::task::Task;

/// How to merge.
#[derive(Debug, Clone, Copy, Default)]
pub struct MergeOpts {
    /// `None`: the first the repository allows of merge commit, squash, rebase.
    pub method: Option<MergeMethod>,
    /// Merge although it is a draft, conflicting, or its checks fail or are pending.
    pub force: bool,
}

/// What [`TaskService::merge_pr`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeReport {
    pub repo: RepoSlug,
    pub number: u64,
    /// How it was merged; `None` when it already was.
    pub method: Option<MergeMethod>,
    /// The pull request's head branch.
    pub head_ref: String,
    /// The task the pull request belongs to, as it is now.
    pub task: Option<Task>,
    /// The task moved to `done` just now.
    pub settled: bool,
}

impl TaskService {
    /// Merges pull request `number` of `repo` (a registered project's repository), then
    /// moves its task to `done` and emits `pr.merged`. Refused (`Refused`) while it is a
    /// draft, conflicts, or has failing or pending checks, unless `opts.force`. A pull
    /// request merged already is not merged again, but its task is still settled.
    pub async fn merge_pr(
        &self,
        repo: &RepoSlug,
        number: u64,
        opts: MergeOpts,
    ) -> CoreResult<MergeReport> {
        let project = self
            .store
            .list_projects()
            .await?
            .into_iter()
            .find(|p| p.repo.as_ref() == Some(repo))
            .ok_or_else(|| CoreError::NotFound {
                what: format!("a registered project for {repo}"),
            })?;
        let info = self.forge.pr_merge_info(repo, number).await?;
        let method = match info.state {
            ItemState::Merged => None,
            ItemState::Closed => {
                return Err(CoreError::Invalid {
                    message: format!("{repo}#{number} is closed"),
                    hint: Some("reopen it on GitHub to merge it".into()),
                });
            }
            ItemState::Open => {
                let method = choose_method(&info.methods, opts.method, repo)?;
                if !opts.force
                    && let Some(why) = blocker(&info)
                {
                    return Err(CoreError::Refused {
                        message: format!("not merging {repo}#{number}: {why}"),
                        hint: Some("fix that first, or pass --force to merge anyway".into()),
                    });
                }
                self.forge
                    .merge_pr(repo, number, method, &info.head_sha)
                    .await?;
                Some(method)
            }
        };

        // Offline worktree suggestions read the cached state; the next pull request sync
        // records it anyway, so a failure here changes nothing lasting.
        let cached = CachedPr {
            project: project.id,
            number,
            head_ref: info.head_ref.clone(),
            state: ItemState::Merged,
            updated_at: self.clock.now(),
        };
        let _ = self.tasks.upsert_cached_prs(project.id, &[cached]).await;

        let tasks = self.tasks.list_tasks(Some(project.id)).await?;
        let linked = tasks
            .iter()
            .find(|t| t.pr_number == Some(number))
            .or_else(|| {
                tasks
                    .iter()
                    .find(|t| t.pr_number.is_none() && t.branch == info.head_ref)
            })
            .cloned();
        let (task, settled) = match linked {
            Some(t) => match self.settle_done(t.id, Some(number)).await? {
                Some(done) => (Some(done), true),
                None => (Some(self.get(t.id).await?), false),
            },
            None => (None, false),
        };

        if let Some(m) = method {
            let mut payload = json!({
                "repo": repo.to_string(),
                "number": number,
                "method": m.as_str(),
            });
            if let Some(t) = &task {
                payload["task"] = json!(t.id);
                payload["task_slug"] = json!(t.slug);
            }
            self.events
                .emit(NewEvent {
                    kind: EventKind::PrMerged,
                    project: Some(project.id),
                    payload,
                })
                .await?;
        }
        Ok(MergeReport {
            repo: repo.clone(),
            number,
            method,
            head_ref: info.head_ref,
            task,
            settled,
        })
    }
}

/// `wanted` when `allowed`, else the first allowed of merge commit, squash, rebase.
fn choose_method(
    allowed: &[MergeMethod],
    wanted: Option<MergeMethod>,
    repo: &RepoSlug,
) -> CoreResult<MergeMethod> {
    let names = || {
        allowed
            .iter()
            .map(|m| m.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    };
    match wanted {
        Some(m) if allowed.contains(&m) => Ok(m),
        Some(m) => Err(CoreError::Invalid {
            message: format!("{repo} does not allow {} merges", m.as_str()),
            hint: Some(format!("it allows: {}", names())),
        }),
        None => MergeMethod::ALL
            .into_iter()
            .find(|m| allowed.contains(m))
            .ok_or_else(|| CoreError::Invalid {
                message: format!("{repo} allows no merge method"),
                hint: None,
            }),
    }
}

/// Why the pull request should not be merged yet, if anything stops it.
pub fn blocker(info: &PrMergeInfo) -> Option<String> {
    if info.is_draft {
        return Some("it is a draft".into());
    }
    if info.mergeable == MergeState::Conflicting {
        return Some("it has merge conflicts".into());
    }
    let named = |state: CiConclusion| {
        info.checks
            .iter()
            .filter(|c| c.state == state)
            .map(|c| c.name.as_str())
            .collect::<Vec<_>>()
    };
    let failing = named(CiConclusion::Failure);
    if !failing.is_empty() {
        return Some(format!("checks failing: {}", failing.join(", ")));
    }
    let pending = named(CiConclusion::Pending);
    if !pending.is_empty() {
        return Some(format!("checks pending: {}", pending.join(", ")));
    }
    None
}
