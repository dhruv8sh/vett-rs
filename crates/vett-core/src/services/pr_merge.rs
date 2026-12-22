//! Merging a pull request (`vett pr merge`) after checking it and the issue dependency
//! graph, and settling the tasks it belongs to.
//!
//! Before merging, every pull request of the batch (the one asked for, plus with `stack` the
//! pull requests below it) is checked: the usual gates (draft, conflicts, checks, reviews,
//! review threads), its stack base, and the issues it closes (their blockers must be closed,
//! merged, or merging in this batch; open sub-issues only warn). Any `blocked` check refuses
//! the merge unless `force`.

use std::collections::BTreeSet;

use serde::Serialize;
use serde_json::json;

use crate::error::{CoreError, CoreResult};
use crate::event::{EventKind, NewEvent};
use crate::forge::{
    CachedPr, CiConclusion, IssueLinks, IssueRef, ItemState, MergeMethod, MergeState, PrMergeInfo,
    ReviewDecision,
};
use crate::ids::ProjectId;
use crate::project::{Project, RepoSlug};
use crate::services::tasks::TaskService;
use crate::settings::Scope;
use crate::task::Task;

/// The longest stack `stack` walks down.
const MAX_STACK: usize = 20;

/// How many times to ask for mergeability after a retarget before giving up on it.
const MERGEABLE_TRIES: u32 = 10;

/// How to merge.
#[derive(Debug, Clone, Copy, Default)]
pub struct MergeOpts {
    /// `None`: the `pr.merge_method` setting, else the first the repository allows of
    /// merge commit, squash, rebase.
    pub method: Option<MergeMethod>,
    /// Merge although checks are `blocked`.
    pub force: bool,
    /// Only check and report; merge nothing.
    pub dry_run: bool,
    /// Also merge the pull requests below it in its stack, bottom-up, retargeting each
    /// onto the branch the one below merged into.
    pub stack: bool,
}

/// How a check came out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckStatus {
    Ok,
    Warn,
    /// Refuses the merge unless forced.
    Blocked,
}

impl CheckStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Warn => "warn",
            Self::Blocked => "blocked",
        }
    }
}

/// One check of one pull request of the batch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MergeCheck {
    /// The pull request it is about.
    pub pr: u64,
    /// What was checked: `draft`, `conflicts`, `checks`, `reviews`, `threads`, `stack`,
    /// `issue #N`, `sub-issues #N`.
    pub name: String,
    pub status: CheckStatus,
    pub detail: String,
    pub url: Option<String>,
}

/// One pull request merged (or found merged already).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MergedPr {
    pub number: u64,
    /// How it was merged; `None` when it already was.
    pub method: Option<MergeMethod>,
    pub head_ref: String,
    /// The branch it was retargeted onto before merging, in a stack.
    pub retargeted: Option<String>,
    /// The task it belongs to, as it is now.
    pub task: Option<Task>,
    /// The task moved to `done` just now.
    pub settled: bool,
}

/// What [`TaskService::merge_pr`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeReport {
    pub repo: RepoSlug,
    /// The pull request asked for.
    pub number: u64,
    /// Its head branch.
    pub head_ref: String,
    /// Every check, bottom of the stack first.
    pub checks: Vec<MergeCheck>,
    /// Merged, bottom-up; the last is `number`. Empty on a dry run.
    pub merged: Vec<MergedPr>,
    /// Open issues no longer blocked once the issues the batch closes are closed.
    pub unblocked: Vec<IssueRef>,
    /// Merged although some check was `blocked`.
    pub forced: bool,
    pub dry_run: bool,
}

impl MergeReport {
    /// The pull request asked for, once merged.
    pub fn target(&self) -> Option<&MergedPr> {
        self.merged.last().filter(|m| m.number == self.number)
    }

    pub fn blocked(&self) -> impl Iterator<Item = &MergeCheck> {
        self.checks
            .iter()
            .filter(|c| c.status == CheckStatus::Blocked)
    }
}

impl TaskService {
    /// Checks pull request `number` of `repo` (a registered project's repository) and the
    /// issues it closes, merges it (with `opts.stack`, after the pull requests below it),
    /// moves each one's task to `done` and emits `pr.merged`. Refused (`Refused`, naming
    /// every `blocked` check) unless `opts.force`; with `opts.dry_run` nothing is merged and
    /// the report says what would happen. A pull request merged already is not merged
    /// again, but its task is still settled.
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
        let target = self.forge.pr_merge_info(repo, number).await?;
        if target.state == ItemState::Closed {
            return Err(CoreError::Invalid {
                message: format!("{repo}#{number} is closed"),
                hint: Some("reopen it on GitHub to merge it".into()),
            });
        }
        let head_ref = target.head_ref.clone();
        let batch = if opts.stack && target.state == ItemState::Open {
            self.stack_below(repo, target).await?
        } else {
            vec![target]
        };
        let tasks = self.tasks.list_tasks(Some(project.id)).await?;
        let numbers: BTreeSet<u64> = batch.iter().map(|i| i.number).collect();

        let mut checks = Vec::new();
        let mut closing: Vec<IssueLinks> = Vec::new();
        for info in batch.iter().filter(|i| i.state == ItemState::Open) {
            checks.extend(gates(info));
            checks.push(self.stack_check(repo, info, &numbers).await?);
            let mut issues = info.closing_issues.clone();
            if let Some(n) = task_for(&tasks, info).and_then(|t| t.issue)
                && !issues.contains(&n)
            {
                issues.push(n);
            }
            for n in issues {
                let links = self.forge.issue_links(repo, n).await?;
                checks.extend(issue_checks(repo, info.number, &links, &numbers));
                closing.push(links);
            }
        }
        let unblocked = unblocked(&closing);
        let blocked: Vec<&MergeCheck> = checks
            .iter()
            .filter(|c| c.status == CheckStatus::Blocked)
            .collect();
        let forced = !blocked.is_empty();
        if forced && !opts.force && !opts.dry_run {
            let why = blocked
                .iter()
                .map(|c| format!("#{} {}: {}", c.pr, c.name, c.detail))
                .collect::<Vec<_>>()
                .join("; ");
            return Err(CoreError::Refused {
                message: format!("not merging {repo}#{number}: {why}"),
                hint: Some(
                    "fix that first (`vett pr merge --dry-run` shows every check), or pass \
                     --force to merge anyway"
                        .into(),
                ),
            });
        }
        let mut report = MergeReport {
            repo: repo.clone(),
            number,
            head_ref,
            checks,
            merged: Vec::new(),
            unblocked,
            forced: forced && !opts.dry_run,
            dry_run: opts.dry_run,
        };
        if opts.dry_run {
            return Ok(report);
        }

        let wanted = match opts.method {
            Some(m) => Some(m),
            None => self.configured_method(project.id).await?,
        };
        let mut onto: Option<String> = None;
        for info in batch {
            let merged = self
                .merge_one(&project, repo, info, wanted, onto.take(), &report)
                .await?;
            onto = Some(merged.1);
            report.merged.push(merged.0);
        }
        Ok(report)
    }

    /// Merges one pull request of the batch, after retargeting it onto `onto` (the branch
    /// the one below it merged into). Answers it and the branch it merged into.
    async fn merge_one(
        &self,
        project: &Project,
        repo: &RepoSlug,
        mut info: PrMergeInfo,
        wanted: Option<MergeMethod>,
        onto: Option<String>,
        report: &MergeReport,
    ) -> CoreResult<(MergedPr, String)> {
        let number = info.number;
        let mut retargeted = None;
        let method = if info.state == ItemState::Merged {
            None
        } else {
            if let Some(base) = onto.filter(|b| *b != info.base_ref) {
                // What was checked is the head listed before the retarget: a newer one
                // has passed none of the checks, forced or not.
                let checked = std::mem::take(&mut info.head_sha);
                info = self.retarget(repo, number, &base, report).await?;
                if info.head_sha != checked {
                    return Err(CoreError::Refused {
                        message: format!(
                            "{repo}#{number} got new commits after it was checked; merged so \
                             far: {}",
                            merged_list(report)
                        ),
                        hint: Some("look at them, then run `vett pr merge` again".into()),
                    });
                }
                retargeted = Some(base);
            }
            let method = choose_method(&info.methods, wanted, repo)?;
            self.forge
                .merge_pr(repo, number, method, &info.head_sha)
                .await?;
            Some(method)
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
        let (task, settled) = match task_for(&tasks, &info).cloned() {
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
            if report.forced {
                // The record of the override: which checks it went past.
                let overridden: Vec<String> = report
                    .blocked()
                    .filter(|c| c.pr == number)
                    .map(|c| format!("{}: {}", c.name, c.detail))
                    .collect();
                payload["forced"] = json!(overridden);
            }
            if number == report.number && !report.unblocked.is_empty() {
                payload["unblocked"] = json!(
                    report
                        .unblocked
                        .iter()
                        .map(|i| i.number)
                        .collect::<Vec<_>>()
                );
            }
            self.events
                .emit(NewEvent {
                    kind: EventKind::PrMerged,
                    project: Some(project.id),
                    payload,
                })
                .await?;
        }
        let base = info.base_ref.clone();
        Ok((
            MergedPr {
                number,
                method,
                head_ref: info.head_ref,
                retargeted,
                task,
                settled,
            },
            base,
        ))
    }

    /// Retargets pull request `number` onto `base` and answers its merge info once GitHub
    /// has worked out whether it still merges cleanly. Refused while that is unknown or it
    /// conflicts, unless the batch is forced.
    async fn retarget(
        &self,
        repo: &RepoSlug,
        number: u64,
        base: &str,
        report: &MergeReport,
    ) -> CoreResult<PrMergeInfo> {
        self.forge.set_pr_base(repo, number, base).await?;
        let info = self.settled_merge_info(repo, number).await?;
        if report.forced {
            return Ok(info);
        }
        let (why, hint) = match info.mergeable {
            MergeState::Mergeable => return Ok(info),
            MergeState::Unknown => (
                format!(
                    "GitHub has not worked out whether {repo}#{number} merges cleanly into {base}"
                ),
                "run `vett pr merge` again in a moment to merge the rest",
            ),
            MergeState::Conflicting => (
                format!("{repo}#{number} conflicts with {base}"),
                "resolve the conflicts, then merge the rest",
            ),
        };
        Err(CoreError::Refused {
            message: format!(
                "{why} after retargeting; merged so far: {}",
                merged_list(report)
            ),
            hint: Some(hint.into()),
        })
    }

    /// Pull request `number`'s merge info once GitHub has worked out its mergeability
    /// (computed in the background after a base change), asking up to
    /// [`MERGEABLE_TRIES`] times; still `Unknown` after that when it never did.
    async fn settled_merge_info(&self, repo: &RepoSlug, number: u64) -> CoreResult<PrMergeInfo> {
        let mut info = self.forge.pr_merge_info(repo, number).await?;
        for _ in 1..MERGEABLE_TRIES {
            if info.mergeable != MergeState::Unknown {
                break;
            }
            if let Some(wait) = &self.mergeable_wait {
                wait().await;
            }
            info = self.forge.pr_merge_info(repo, number).await?;
        }
        Ok(info)
    }

    /// `top` and the open pull requests below it (each one whose head is the base of the
    /// one above), bottom first.
    async fn stack_below(&self, repo: &RepoSlug, top: PrMergeInfo) -> CoreResult<Vec<PrMergeInfo>> {
        let mut stack = vec![top];
        while let Some(below) = self
            .forge
            .pr_for_head(repo, &stack[stack.len() - 1].base_ref)
            .await?
        {
            if stack.iter().any(|i| i.number == below.number) {
                break;
            }
            if stack.len() == MAX_STACK {
                return Err(CoreError::Invalid {
                    message: format!(
                        "the stack below {repo}#{} is over {MAX_STACK} deep",
                        stack[0].number
                    ),
                    hint: Some("merge the bottom of it first".into()),
                });
            }
            stack.push(self.forge.pr_merge_info(repo, below.number).await?);
        }
        stack.reverse();
        Ok(stack)
    }

    /// `blocked` while the pull request's base is the head of an open pull request that is
    /// not merging in this batch.
    async fn stack_check(
        &self,
        repo: &RepoSlug,
        info: &PrMergeInfo,
        batch: &BTreeSet<u64>,
    ) -> CoreResult<MergeCheck> {
        let check = |status, detail: String, url| MergeCheck {
            pr: info.number,
            name: "stack".into(),
            status,
            detail,
            url,
        };
        Ok(match self.forge.pr_for_head(repo, &info.base_ref).await? {
            None => check(
                CheckStatus::Ok,
                format!("merges into {}", info.base_ref),
                None,
            ),
            Some(base) if batch.contains(&base.number) => check(
                CheckStatus::Ok,
                format!("its base #{} merges first", base.number),
                Some(base.url),
            ),
            Some(base) => check(
                CheckStatus::Blocked,
                format!(
                    "its base {} is #{}, still open: merge that first, or pass --stack",
                    info.base_ref, base.number
                ),
                Some(base.url),
            ),
        })
    }

    /// The `pr.merge_method` setting, when set.
    async fn configured_method(&self, project: ProjectId) -> CoreResult<Option<MergeMethod>> {
        let Some(settings) = &self.settings else {
            return Ok(None);
        };
        let value = settings
            .get(Scope::Project(project), "pr.merge_method")
            .await?
            .value;
        Ok(value.as_str().and_then(MergeMethod::parse))
    }
}

/// The task pull request `info` belongs to: the one recording it, else one on its branch
/// recording none.
fn task_for<'a>(tasks: &'a [Task], info: &PrMergeInfo) -> Option<&'a Task> {
    tasks
        .iter()
        .find(|t| t.pr_number == Some(info.number))
        .or_else(|| {
            tasks
                .iter()
                .find(|t| t.pr_number.is_none() && t.branch == info.head_ref)
        })
}

fn merged_list(report: &MergeReport) -> String {
    if report.merged.is_empty() {
        return "none".into();
    }
    report
        .merged
        .iter()
        .map(|m| format!("#{}", m.number))
        .collect::<Vec<_>>()
        .join(", ")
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

/// The usual gates: draft, conflicts, checks, reviews, review threads.
pub fn gates(info: &PrMergeInfo) -> Vec<MergeCheck> {
    let check = |name: &str, blocked: bool, detail: String| MergeCheck {
        pr: info.number,
        name: name.into(),
        status: if blocked {
            CheckStatus::Blocked
        } else {
            CheckStatus::Ok
        },
        detail,
        url: None,
    };
    let named = |state: CiConclusion| {
        info.checks
            .iter()
            .filter(|c| c.state == state)
            .map(|c| c.name.as_str())
            .collect::<Vec<_>>()
    };
    let failing = named(CiConclusion::Failure);
    let pending = named(CiConclusion::Pending);
    let ci = if !failing.is_empty() {
        check(
            "checks",
            true,
            format!("checks failing: {}", failing.join(", ")),
        )
    } else if !pending.is_empty() {
        check(
            "checks",
            true,
            format!("checks pending: {}", pending.join(", ")),
        )
    } else {
        check("checks", false, format!("{} green", info.checks.len()))
    };
    let reviews = match info.review_decision {
        Some(ReviewDecision::ChangesRequested) => {
            check("reviews", true, "changes requested".into())
        }
        Some(ReviewDecision::ReviewRequired) => {
            check("reviews", true, "required approvals not met".into())
        }
        Some(ReviewDecision::Approved) => check("reviews", false, "approved".into()),
        None => check("reviews", false, "none required".into()),
    };
    let threads = info.unresolved_threads;
    vec![
        if info.is_draft {
            check("draft", true, "it is a draft".into())
        } else {
            check("draft", false, "ready for review".into())
        },
        match info.mergeable {
            MergeState::Conflicting => check("conflicts", true, "it has merge conflicts".into()),
            MergeState::Mergeable => check("conflicts", false, "mergeable".into()),
            MergeState::Unknown => MergeCheck {
                status: CheckStatus::Warn,
                ..check(
                    "conflicts",
                    false,
                    "GitHub has not worked out mergeability yet".into(),
                )
            },
        },
        ci,
        reviews,
        check(
            "threads",
            threads > 0,
            if threads > 0 {
                format!("{threads} unresolved review thread(s)")
            } else {
                "all resolved".into()
            },
        ),
    ]
}

/// The checks of issue `links` that pull request `pr` closes: its blockers must be closed,
/// have a merged pull request, or have one in `batch`; open sub-issues warn.
pub fn issue_checks(
    repo: &RepoSlug,
    pr: u64,
    links: &IssueLinks,
    batch: &BTreeSet<u64>,
) -> Vec<MergeCheck> {
    let n = links.issue.number;
    let open: Vec<String> = links
        .blocked_by
        .iter()
        .filter(|b| {
            b.issue.state == ItemState::Open
                && !b.prs.iter().any(|(num, state)| {
                    *state == ItemState::Merged || (b.issue.repo == *repo && batch.contains(num))
                })
        })
        .map(|b| issue_name(repo, &b.issue))
        .collect();
    let mut checks = vec![MergeCheck {
        pr,
        name: format!("issue #{n}"),
        status: if open.is_empty() {
            CheckStatus::Ok
        } else {
            CheckStatus::Blocked
        },
        detail: if open.is_empty() {
            match links.blocked_by.len() {
                0 => "not blocked".into(),
                k => format!("its {k} blocker(s) are closed or merging"),
            }
        } else {
            format!("blocked by open {}", open.join(", "))
        },
        url: Some(links.issue.url.clone()),
    }];
    let subs: Vec<String> = links
        .sub_issues
        .iter()
        .filter(|s| s.state == ItemState::Open)
        .map(|s| issue_name(repo, s))
        .collect();
    if !subs.is_empty() {
        checks.push(MergeCheck {
            pr,
            name: format!("sub-issues #{n}"),
            status: CheckStatus::Warn,
            detail: format!("still open: {}", subs.join(", ")),
            url: Some(links.issue.url.clone()),
        });
    }
    checks
}

/// `#N`, or `owner/repo#N` for another repository's issue.
fn issue_name(repo: &RepoSlug, issue: &IssueRef) -> String {
    if issue.repo == *repo {
        format!("#{}", issue.number)
    } else {
        format!("{}#{}", issue.repo, issue.number)
    }
}

/// The open issues blocked by `closing` that nothing else blocks once those close.
pub fn unblocked(closing: &[IssueLinks]) -> Vec<IssueRef> {
    let closed: Vec<(&RepoSlug, u64)> = closing
        .iter()
        .map(|l| (&l.issue.repo, l.issue.number))
        .collect();
    let mut found: Vec<IssueRef> = Vec::new();
    for dep in closing.iter().flat_map(|l| &l.blocking) {
        let free = dep.issue.state == ItemState::Open
            && dep
                .blocked_by
                .iter()
                .all(|b| b.state != ItemState::Open || closed.contains(&(&b.repo, b.number)));
        if free
            && !found
                .iter()
                .any(|f| f.repo == dep.issue.repo && f.number == dep.issue.number)
        {
            found.push(dep.issue.clone());
        }
    }
    found
}
