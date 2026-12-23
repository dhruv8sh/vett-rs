use vett_api::{
    AgentDto, BoardViewsDto, EventDto, FailedDto, ForgeItemDto, IssueDto, ItemChangeDto,
    ItemKindDto, ItemStateDto, ItemUpdateDto, LabelDto, LinkedPrDto, ListDto, MilestoneDto,
    MilestoneStateDto, ProjectDto, ProjectViewDto, PruneReportDto, PrunedItemDto, PullRequestDto,
    SkippedDto, ViewItemDto, WarningDto, WorktreeDto, WorktreeMapDto, WorktreeRowDto,
};
use vett_core::event::Event;
use vett_core::forge::{
    ForgeItem, Issue, ItemKind, ItemState, Label, Milestone, MilestoneState, PullRequest,
};
use vett_core::project::Project;
use vett_core::services::forge_meta::{ItemChange, ItemUpdate};
use vett_core::services::forge_query::{Listing, RepoWarning};
use vett_core::services::worktrees::{
    DiskUsageRow, GcReport, PruneReport, WorktreeKind, WorktreeMap, WorktreeRow, WorktreeView,
};

use crate::error::port_code;

pub fn project(p: &Project) -> ProjectDto {
    ProjectDto {
        id: p.id.to_string(),
        name: p.name.clone(),
        root: p.root.display().to_string(),
        repo: p
            .repo
            .as_ref()
            .map_or_else(String::new, ToString::to_string),
        default_branch: p.default_branch.clone(),
        registered_at: p.registered_at.to_string(),
    }
}

fn state(s: ItemState) -> ItemStateDto {
    match s {
        ItemState::Open => ItemStateDto::Open,
        ItemState::Closed => ItemStateDto::Closed,
        ItemState::Merged => ItemStateDto::Merged,
    }
}

pub fn pr(p: PullRequest) -> PullRequestDto {
    PullRequestDto {
        repo: p.repo.to_string(),
        number: p.number,
        title: p.title,
        author: p.author,
        state: state(p.state),
        draft: p.is_draft,
        url: p.url,
        head_ref: p.head_ref,
        cross_repository: p.cross_repository,
        base_ref: p.base_ref,
        milestone: p.milestone,
        labels: p.labels,
        updated_at: p.updated_at.to_string(),
        board_status: board_status(p.board_status),
        review_status: Some(review_status(&p.reviews)),
        mergeable: p.mergeable.as_str().to_string(),
        ci_status: p.ci_status.map(ci_status),
        unresolved_threads: p.unresolved_threads,
    }
}

pub fn ci_status(c: vett_core::forge::CiStatus) -> vett_api::CiStatusDto {
    vett_api::CiStatusDto {
        state: c.state.map(|s| s.as_str().to_string()),
        failed: c
            .failed
            .into_iter()
            .map(|f| vett_api::CiCheckDto {
                name: f.name,
                state: f.state.as_str().to_string(),
                detail: f.detail,
                url: f.url,
            })
            .collect(),
        total: c.total,
        pending: c.pending,
    }
}

pub fn review_status(r: &vett_core::forge::PrReviews) -> vett_api::ReviewStatusDto {
    let summary = r.summary();
    vett_api::ReviewStatusDto {
        status: summary.status.as_str().to_string(),
        comments: summary.comments,
        changes_requested_by: summary.changes_requested_by,
        approved_by: summary.approved_by,
        pending_from: summary.pending_from,
    }
}

pub fn issue(i: Issue) -> IssueDto {
    IssueDto {
        repo: i.repo.to_string(),
        number: i.number,
        title: i.title,
        author: i.author,
        assignees: i.assignees,
        state: state(i.state),
        labels: i.labels,
        milestone: i.milestone,
        url: i.url,
        updated_at: i.updated_at.to_string(),
        board_status: board_status(i.board_status),
        parent: i.parent,
        blocked_by: i.blocked_by,
    }
}

pub fn milestone(m: Milestone) -> MilestoneDto {
    MilestoneDto {
        repo: m.repo.to_string(),
        number: m.number,
        percent_complete: m.percent_complete(),
        title: m.title,
        description: m.description,
        state: match m.state {
            MilestoneState::Open => MilestoneStateDto::Open,
            MilestoneState::Closed => MilestoneStateDto::Closed,
        },
        due_on: m.due_on.map(|t| t.to_string()),
        open_issues: m.open_issues,
        closed_issues: m.closed_issues,
        url: m.url,
        open_high_priority: None,
    }
}

pub fn label(l: Label) -> LabelDto {
    LabelDto {
        repo: l.repo.to_string(),
        name: l.name,
        color: l.color,
        description: l.description,
    }
}

pub fn workflow_run(r: vett_core::ci::WorkflowRun) -> vett_api::WorkflowRunDto {
    vett_api::WorkflowRunDto {
        failed: r.failed(),
        duration_ms: r.duration_ms(),
        repo: r.repo.to_string(),
        id: r.id,
        workflow: r.workflow,
        title: r.title,
        branch: r.branch,
        event: r.event,
        head_sha: r.head_sha,
        status: r.status,
        conclusion: r.conclusion,
        attempt: r.attempt,
        pr: r.pr,
        url: r.url,
        created_at: r.created_at.to_string(),
        started_at: r.started_at.to_string(),
        updated_at: r.updated_at.to_string(),
    }
}

pub fn ci_job(j: vett_core::ci::Job) -> vett_api::CiJobDto {
    vett_api::CiJobDto {
        failed: j.failed(),
        duration_ms: j.duration_ms(),
        id: j.id,
        name: j.name,
        status: j.status,
        conclusion: j.conclusion,
        url: j.url,
        steps: j
            .steps
            .into_iter()
            .map(|s| vett_api::CiStepDto {
                failed: vett_core::ci::is_failure(s.conclusion.as_deref()),
                number: s.number,
                name: s.name,
                status: s.status,
                conclusion: s.conclusion,
            })
            .collect(),
    }
}

pub fn item_kind(k: ItemKind) -> ItemKindDto {
    match k {
        ItemKind::Issue => ItemKindDto::Issue,
        ItemKind::Pr => ItemKindDto::Pr,
    }
}

pub fn item_kind_from(k: ItemKindDto) -> ItemKind {
    match k {
        ItemKindDto::Issue => ItemKind::Issue,
        ItemKindDto::Pr => ItemKind::Pr,
    }
}

pub fn forge_item(i: ForgeItem) -> ForgeItemDto {
    ForgeItemDto {
        repo: i.repo.to_string(),
        kind: item_kind(i.kind),
        number: i.number,
        title: i.title,
        author: i.author,
        state: state(i.state),
        url: i.url,
        milestone: i.milestone,
        labels: i.labels,
        updated_at: i.updated_at.to_string(),
        body: i.body,
        linked_prs: i
            .linked_prs
            .into_iter()
            .map(|p| LinkedPrDto {
                number: p.number,
                title: p.title,
                author: p.author,
                state: state(p.state),
                url: p.url,
                board_status: board_status(p.board_status),
            })
            .collect(),
        board_status: board_status(i.board_status),
        parent: i.parent,
        blocked_by: i.blocked_by,
    }
}

pub fn item_update(u: ItemUpdate) -> ItemUpdateDto {
    ItemUpdateDto {
        repo: u.repo.to_string(),
        kind: item_kind(u.kind),
        number: u.number,
        change: match u.change {
            ItemChange::Milestone(milestone) => ItemChangeDto::Milestone { milestone },
            ItemChange::Draft(draft) => ItemChangeDto::Draft { draft },
            ItemChange::Labels { edit, labels } => ItemChangeDto::Labels {
                add: edit.add,
                remove: edit.remove,
                labels,
            },
            ItemChange::Parent(parent) => ItemChangeDto::Parent { parent },
            ItemChange::BlockedBy { by, blocked } => ItemChangeDto::BlockedBy { by, blocked },
            ItemChange::Assignees(add) => ItemChangeDto::Assignees { add },
            ItemChange::Status { board, status } => ItemChangeDto::Status { board, status },
        },
    }
}

pub fn worktree(v: WorktreeView) -> WorktreeDto {
    WorktreeDto {
        project: v.project,
        path: v.entry.path.display().to_string(),
        branch: v.entry.branch,
        head: v.entry.head,
        detached: v.entry.detached,
        managed: v.managed,
    }
}

pub fn worktree_map(m: WorktreeMap, quick: bool) -> WorktreeMapDto {
    let l = listing(m.rows, worktree_row);
    WorktreeMapDto {
        quick,
        items: l.items,
        warnings: l.warnings,
        agents_error: m.agents_error.map(crate::error::port_body),
    }
}

fn kind(k: WorktreeKind) -> (&'static str, Option<String>) {
    match k {
        WorktreeKind::Main => ("main", None),
        WorktreeKind::Task(slug) => ("task", Some(slug)),
        WorktreeKind::Review => ("review", None),
        WorktreeKind::Other => ("other", None),
    }
}

pub fn disk_usage(r: DiskUsageRow) -> vett_api::DiskUsageDto {
    let (kind, task) = kind(r.kind);
    vett_api::DiskUsageDto {
        project: r.project,
        path: r.path.display().to_string(),
        kind: kind.to_string(),
        task,
        missing: r.missing,
        total_bytes: r.sizes.total,
        build_bytes: r.sizes.build,
    }
}

pub fn gc_report(r: GcReport) -> vett_api::GcReportDto {
    let path = |p: std::path::PathBuf| p.display().to_string();
    vett_api::GcReportDto {
        actions: r
            .actions
            .into_iter()
            .map(|a| vett_api::GcActionDto {
                project: a.project,
                path: path(a.path),
                task: a.task,
                action: a.action.as_str().to_string(),
                reason: a.reason,
                bytes: a.bytes,
            })
            .collect(),
        kept: r
            .kept
            .into_iter()
            .map(|k| SkippedDto {
                path: path(k.path),
                reason: k.reason,
            })
            .collect(),
        failed: r
            .failed
            .into_iter()
            .map(|(p, e)| FailedDto {
                path: path(p),
                error: crate::error::port_body(e),
            })
            .collect(),
    }
}

fn worktree_row(r: WorktreeRow) -> WorktreeRowDto {
    let (kind, task) = kind(r.kind);
    let suggestion = r.suggestion.as_ref().map(|s| s.kind().to_string());
    let suggestion_reason = r
        .suggestion
        .as_ref()
        .map(|s| s.reason().to_string())
        .or(r.keep_reason);
    let pr_number = r
        .suggestion
        .as_ref()
        .and_then(vett_core::services::worktrees::RemovalSuggestion::pr)
        .or(r.pr.map(|(n, _)| n));
    let pr_state =
        r.pr.and_then(|(_, state)| state)
            .map(|s| s.as_str().to_string());
    let task_status = r.task_status.map(|s| s.as_str().to_string());
    let unpushed = r
        .git_status
        .as_ref()
        .filter(|g| g.has_remotes)
        .map(|g| g.unpushed);
    WorktreeRowDto {
        project: r.project,
        path: r.entry.path.display().to_string(),
        branch: r.entry.branch,
        head: r.entry.head,
        detached: r.entry.detached,
        kind: kind.to_string(),
        task,
        dirty: r.dirty,
        missing: r.missing,
        agents: r.agents.map(|a| {
            a.into_iter()
                .map(|a| AgentDto {
                    pid: a.pid,
                    started: a.started.to_string(),
                    vett_task: a.vett_task,
                    launcher: a.launcher,
                    status: a.status,
                })
                .collect()
        }),
        suggestion,
        suggestion_reason,
        pr_number,
        pr_state,
        task_status,
        unpushed,
    }
}

pub fn prune_report(r: PruneReport) -> PruneReportDto {
    let path = |p: std::path::PathBuf| p.display().to_string();
    PruneReportDto {
        removed: r.removed.into_iter().map(path).collect(),
        skipped: r
            .skipped
            .into_iter()
            .map(|(p, reason)| SkippedDto {
                path: path(p),
                reason,
            })
            .collect(),
        failed: r
            .failed
            .into_iter()
            .map(|(p, e)| FailedDto {
                path: path(p),
                error: crate::error::port_body(e),
            })
            .collect(),
        items: r
            .items
            .into_iter()
            .map(|item| PrunedItemDto {
                path: path(item.path),
                branch: item.branch,
                task: item.task,
                reason: item.reason,
            })
            .collect(),
        branches_deleted: r.branches_deleted,
        tasks_done: r.tasks_done,
    }
}

pub fn branch_prune_report(
    r: vett_core::services::branches::BranchPruneReport,
) -> vett_api::BranchPruneReportDto {
    use vett_api::{FailedBranchDto, PrunedBranchDto, SkippedBranchDto};
    vett_api::BranchPruneReportDto {
        deleted: r
            .deleted
            .into_iter()
            .map(|d| PrunedBranchDto {
                project: d.project,
                branch: d.branch,
                reason: d.reason,
                worktree: d.worktree.map(|p| p.display().to_string()),
                task_status: d.task.as_ref().map(|(_, s)| s.to_string()),
                task: d.task.map(|(t, _)| t),
            })
            .collect(),
        skipped: r
            .skipped
            .into_iter()
            .map(|s| SkippedBranchDto {
                project: s.project,
                branch: s.branch,
                reason: s.reason,
                forcible: s.forcible,
            })
            .collect(),
        failed: r
            .failed
            .into_iter()
            .map(|f| FailedBranchDto {
                project: f.project,
                branch: f.branch,
                error: crate::error::port_body(f.error),
            })
            .collect(),
        warnings: r.warnings,
    }
}

pub fn warning(w: RepoWarning) -> WarningDto {
    WarningDto {
        repo: w.repo.to_string(),
        code: port_code(w.error.kind),
        message: w.error.message,
        hint: w.error.hint,
        board: w.board,
    }
}

pub fn board_status(s: Option<vett_core::forge::BoardStatus>) -> Option<vett_api::BoardStatusDto> {
    s.map(|s| vett_api::BoardStatusDto {
        project: s.project,
        name: s.name,
        color: s.color,
    })
}

pub fn board_views(b: vett_core::services::project_views::BoardViews) -> BoardViewsDto {
    BoardViewsDto {
        repo: b.repo.to_string(),
        board: b.board,
        title: b.title,
        views: b
            .views
            .into_iter()
            .map(|v| ProjectViewDto {
                number: v.number,
                name: v.name,
                filter: v.filter,
            })
            .collect(),
    }
}

pub fn view_item(i: vett_core::project_view::ViewItem) -> ViewItemDto {
    ViewItemDto {
        repo: i.repo.to_string(),
        number: i.number,
        title: i.title,
        url: i.url,
        state: state(i.state),
        milestone: i.milestone,
        labels: i.labels,
        who: i.who,
        status: board_status(i.status),
        priority: board_status(i.priority),
        linked_prs: i.linked_prs,
        parent: i.parent,
        blocked_by: i.blocked_by,
    }
}

pub fn listing<T, U>(l: Listing<T>, f: impl Fn(T) -> U) -> ListDto<U> {
    ListDto {
        items: l.items.into_iter().map(f).collect(),
        warnings: l.warnings.into_iter().map(warning).collect(),
    }
}

pub fn event(e: &Event) -> EventDto {
    EventDto {
        seq: e.seq,
        at: e.at.to_string(),
        kind: e.kind.as_str().to_string(),
        project: e.project.map(|p| p.to_string()),
        payload: e.payload.clone(),
    }
}

/// `project`: the task's project, if it still exists.
pub fn task(
    t: &vett_core::task::Task,
    project: Option<&vett_core::project::Project>,
) -> vett_api::TaskDto {
    use vett_core::task::TaskOwner;
    vett_api::TaskDto {
        id: t.id.to_string(),
        project: project.map_or_else(|| "?".to_string(), |p| p.name.clone()),
        project_id: t.project.to_string(),
        repo: project
            .and_then(|p| p.repo.as_ref())
            .map_or_else(String::new, ToString::to_string),
        name: t.name.clone(),
        slug: t.slug.clone(),
        kind: t.kind.as_str().to_string(),
        owner: t.owner.as_ref().map(|o| match o {
            TaskOwner::Human { login } => login.clone(),
            TaskOwner::Agent => "agent".to_string(),
        }),
        branch: t.branch.clone(),
        base: t.base.clone(),
        worktree: t.worktree.display().to_string(),
        owned_paths: t.owned_paths.clone(),
        status: t.status.as_str().to_string(),
        pr_number: t.pr_number,
        issue: t.issue,
        priority: t.priority.as_str().to_string(),
        created_at: t.created_at.to_string(),
        updated_at: t.updated_at.to_string(),
    }
}

pub fn build(
    j: &vett_core::build::BuildJob,
    project: Option<&str>,
    waiting: Option<&str>,
) -> vett_api::BuildDto {
    let id = j.id.to_string();
    vett_api::BuildDto {
        // The end of the id: UUIDv7's leading characters are a timestamp.
        short_id: id[id.len().saturating_sub(8)..].to_string(),
        id,
        project: project.map(str::to_string),
        task: j.task.map(|t| t.to_string()),
        command: j.command.clone(),
        cwd: j.cwd.display().to_string(),
        priority: j.priority.as_str().to_string(),
        state: j.state.as_str().to_string(),
        requested_by: j.requested_by.clone(),
        queued_at: j.queued_at.to_string(),
        started_at: j.started_at.map(|t| t.to_string()),
        finished_at: j.finished_at.map(|t| t.to_string()),
        exit_code: j.exit_code,
        reason: j.reason.clone(),
        log: j.log.display().to_string(),
        waiting: (j.state == vett_core::build::BuildState::Queued)
            .then(|| waiting.map(str::to_string))
            .flatten(),
        target: j.target.to_string(),
        ran_on: j.ran_on().to_string(),
        fallback: j.fallback.clone(),
    }
}

fn short_id(id: &str) -> String {
    // The end of the id: UUIDv7's leading characters are a timestamp.
    id[id.len().saturating_sub(8)..].to_string()
}

pub fn draft(d: &vett_core::review::ReviewDraft) -> vett_api::ReviewDraftDto {
    vett_api::ReviewDraftDto {
        verdict: d.verdict.as_str().to_string(),
        summary: d.summary.clone(),
        comments: d
            .comments
            .iter()
            .map(|c| vett_api::DraftCommentDto {
                path: c.path.clone(),
                line: c.line,
                side: c.side.as_str().to_string(),
                body: c.body.clone(),
                severity: c.severity.as_str().to_string(),
                included: c.included,
            })
            .collect(),
    }
}

/// `Invalid` for an unknown verdict, side or severity (the message lists the valid ones).
pub fn draft_from(
    d: vett_api::ReviewDraftDto,
) -> Result<vett_core::review::ReviewDraft, crate::error::ApiError> {
    use vett_core::review::{DraftComment, ReviewDraft};
    let invalid =
        |e: vett_core::review::ParseNameError| crate::error::ApiError::invalid(e.to_string());
    let comments = d
        .comments
        .into_iter()
        .map(|c| {
            Ok(DraftComment {
                path: c.path,
                line: c.line,
                side: c.side.parse().map_err(invalid)?,
                body: c.body,
                severity: c.severity.parse().map_err(invalid)?,
                included: c.included,
            })
        })
        .collect::<Result<Vec<_>, crate::error::ApiError>>()?;
    Ok(ReviewDraft {
        verdict: d.verdict.parse().map_err(invalid)?,
        summary: d.summary,
        comments,
    })
}

pub fn review(
    r: &vett_core::review::ReviewRun,
    project: &str,
    log: &std::path::Path,
) -> vett_api::ReviewDto {
    let id = r.id.to_string();
    vett_api::ReviewDto {
        short_id: short_id(&id),
        id,
        project: project.to_string(),
        project_id: r.project.to_string(),
        repo: r.repo.to_string(),
        number: r.number,
        title: r.title.clone(),
        author: r.author.clone(),
        url: r.url.clone(),
        base_ref: r.base_ref.clone(),
        head_sha: r.head_sha.clone(),
        effort: r.effort.as_str().to_string(),
        state: r.state.as_str().to_string(),
        reason: r.reason.clone(),
        queued_at: r.queued_at.to_string(),
        started_at: r.started_at.map(|t| t.to_string()),
        finished_at: r.finished_at.map(|t| t.to_string()),
        posted_at: r.posted_at.map(|t| t.to_string()),
        log: log.display().to_string(),
        draft: r.draft.as_ref().map(draft),
        model: r.model.clone(),
        guide: r.guide.as_ref().map(|g| vett_api::ReviewGuideDto {
            path: g.path.clone(),
            size: g.size(),
        }),
        priority: r.priority.as_str().to_string(),
        cost_usd: r.cost_micros.map(vett_core::cost::usd),
        agents: r.agents,
        too_large: r.too_large.map(|t| vett_api::TooLargeDto {
            diff_bytes: t.diff_bytes,
            limit_bytes: t.limit_bytes,
            agents: t.agents,
        }),
        interruptions: r.interruptions,
    }
}

pub fn guide_choice(c: &vett_core::review::GuideChoice) -> vett_api::GuideChoiceDto {
    use vett_core::review::GuideChoice;
    match c {
        GuideChoice::Always(path) => vett_api::GuideChoiceDto::Always { path: path.clone() },
        GuideChoice::Never => vett_api::GuideChoiceDto::Never,
    }
}

pub fn guide_choice_from(c: vett_api::GuideChoiceDto) -> vett_core::review::GuideChoice {
    use vett_core::review::GuideChoice;
    match c {
        vett_api::GuideChoiceDto::Always { path } => GuideChoice::Always(path),
        vett_api::GuideChoiceDto::Never => GuideChoice::Never,
    }
}

pub fn guide_selection(s: vett_api::GuideSelectionDto) -> vett_core::review::GuideSelection {
    use vett_api::GuideSelectionDto;
    use vett_core::review::GuideSelection;
    match s {
        GuideSelectionDto::Default => GuideSelection::Default,
        GuideSelectionDto::None => GuideSelection::None,
        GuideSelectionDto::Path(path) => GuideSelection::Path(path),
    }
}

/// The selection a request body asks for; `Invalid` for a bad profile name or `on_fail`.
pub fn selection_request(
    dto: vett_api::SelectionRequestDto,
) -> Result<vett_core::selection::SelectionRequest, crate::error::ApiError> {
    use vett_core::selection::OnFail;
    let profile = dto
        .profile
        .map(|name| name.parse())
        .transpose()
        .map_err(crate::error::ApiError::invalid)?;
    let on_fail = match dto.on_fail.as_deref() {
        None => None,
        Some("explain") => Some(OnFail::Explain),
        Some("fix") => Some(OnFail::Fix),
        Some("off") => Some(OnFail::Off),
        Some(other) => {
            return Err(crate::error::ApiError::invalid(format!(
                "on_fail `{other}`: expected one of explain, fix, off"
            )));
        }
    };
    Ok(vett_core::selection::SelectionRequest {
        profile,
        persona: dto.persona,
        model: dto.model,
        effort: dto.effort,
        permission_mode: dto.permission_mode,
        context: dto.context,
        no_context_defaults: dto.no_context_defaults,
        on_fail,
    })
}

pub fn guides(info: &vett_core::services::reviews::GuideInfo) -> vett_api::ReviewGuidesDto {
    vett_api::ReviewGuidesDto {
        project: info.project.name.clone(),
        project_id: info.project.id.to_string(),
        candidates: info
            .candidates
            .iter()
            .map(|c| vett_api::GuideCandidateDto {
                path: c.path.clone(),
                size: c.size,
            })
            .collect(),
        remembered: info.remembered.as_ref().map(guide_choice),
        warnings: info.warnings.clone(),
    }
}

pub fn review_request(
    project: &Project,
    r: vett_core::review::ReviewRequest,
    review: Option<&vett_core::review::ReviewRun>,
) -> vett_api::ReviewRequestDto {
    vett_api::ReviewRequestDto {
        project: project.name.clone(),
        project_id: project.id.to_string(),
        repo: r.repo.to_string(),
        number: r.number,
        title: r.title,
        author: r.author,
        url: r.url,
        base_ref: r.base_ref,
        head_ref: r.head_ref,
        head_sha: r.head_sha,
        updated_at: r.updated_at.to_string(),
        is_draft: r.is_draft,
        milestone: r.milestone,
        labels: r.labels,
        board_status: board_status(r.board_status),
        review_status: Some(review_status(&r.reviews)),
        mergeable: r.mergeable.as_str().to_string(),
        ci_status: r.ci_status.map(ci_status),
        review: review.map(|run| {
            let id = run.id.to_string();
            vett_api::ReviewRefDto {
                short_id: short_id(&id),
                id,
                state: run.state.as_str().to_string(),
            }
        }),
    }
}

pub fn setting(r: &vett_core::settings::Resolved) -> vett_api::SettingDto {
    use vett_core::settings::Kind;
    let (choices, min, max) = match r.def.kind {
        Kind::Enum(choices) => (
            choices.iter().map(|c| (*c).to_string()).collect(),
            None,
            None,
        ),
        Kind::Int { min, max } => (Vec::new(), Some(min), Some(max)),
        _ => (Vec::new(), None, None),
    };
    vett_api::SettingDto {
        key: r.def.key.to_string(),
        section: r.def.section.as_str().to_string(),
        kind: r.def.kind.name().to_string(),
        value: r.value.clone(),
        source: r.source.as_str().to_string(),
        from_config: r.from_config,
        inherited: r.inherited.clone(),
        inherited_source: r.inherited_source.as_str().to_string(),
        default: r.def.default.value(),
        default_hint: r.def.default.env_hint().map(str::to_string),
        choices,
        min,
        max,
        description: r.def.description.to_string(),
    }
}

pub fn settings(s: &vett_core::services::settings::ScopeSettings) -> vett_api::SettingsDto {
    vett_api::SettingsDto {
        scope: s
            .project
            .as_ref()
            .map_or_else(|| "global".to_string(), |p| p.name.clone()),
        project_id: s.project.as_ref().map(|p| p.id.to_string()),
        project_root: s.project.as_ref().map(|p| p.root.display().to_string()),
        settings: s.settings.iter().map(setting).collect(),
        problems: s.problems.clone(),
    }
}

/// A task status from the API (one of `vett_api::TASK_STATUSES`).
pub fn task_status(s: &str) -> Result<vett_core::task::TaskStatus, crate::error::ApiError> {
    vett_core::task::TaskStatus::parse(s).ok_or_else(|| {
        crate::error::ApiError::invalid(format!(
            "`{s}` is not a task status (expected one of: {})",
            vett_api::TASK_STATUSES.join(", ")
        ))
    })
}

/// A priority from the API (`urgent`, `high`, `normal` or `low`).
pub fn priority(p: &str) -> Result<vett_core::task::TaskPriority, crate::error::ApiError> {
    p.parse().map_err(crate::error::ApiError::invalid)
}

fn node_status(s: vett_core::issue_graph::NodeStatus) -> vett_api::NodeStatusDto {
    use vett_core::issue_graph::NodeStatus;
    match s {
        NodeStatus::Ready => vett_api::NodeStatusDto::Ready,
        NodeStatus::Blocked => vett_api::NodeStatusDto::Blocked,
        NodeStatus::InProgress => vett_api::NodeStatusDto::InProgress,
        NodeStatus::Epic => vett_api::NodeStatusDto::Epic,
        NodeStatus::Done => vett_api::NodeStatusDto::Done,
    }
}

fn keys(keys: Vec<vett_core::issue_graph::IssueKey>) -> Vec<String> {
    keys.into_iter().map(|k| k.to_string()).collect()
}

pub fn issue_graph(
    r: vett_core::issue_graph::GraphReport,
    warnings: Vec<RepoWarning>,
) -> vett_api::IssueGraphDto {
    let present: std::collections::BTreeSet<String> =
        r.nodes.iter().map(|n| n.issue.key.to_string()).collect();
    vett_api::IssueGraphDto {
        nodes: r
            .nodes
            .into_iter()
            .map(|n| {
                let i = n.issue;
                let size = i.size();
                vett_api::GraphNodeDto {
                    key: i.key.to_string(),
                    repo: i.key.repo.to_string(),
                    number: i.key.number,
                    title: i.title,
                    state: state(i.state),
                    status: node_status(n.status),
                    url: i.url,
                    author: i.author,
                    assignees: i.assignees,
                    labels: i.labels,
                    milestone: i.milestone,
                    board_status: board_status(i.board_status),
                    parent: i
                        .parent
                        .map(|p| p.to_string())
                        .filter(|p| present.contains(p)),
                    blocked_by: keys(i.blocked_by)
                        .into_iter()
                        .filter(|b| present.contains(b))
                        .collect(),
                    closing_prs: i
                        .closing_prs
                        .into_iter()
                        .map(|p| vett_api::GraphPrDto {
                            number: p.number,
                            title: p.title,
                            state: state(p.state),
                            url: p.url,
                        })
                        .collect(),
                    size,
                    context: n.context,
                }
            })
            .collect(),
        ready: keys(r.ready),
        blocked: r
            .blocked
            .into_iter()
            .map(|b| vett_api::BlockedDto {
                key: b.key.to_string(),
                by: keys(b.by),
            })
            .collect(),
        critical_paths: r
            .critical_paths
            .into_iter()
            .map(|c| vett_api::CriticalPathDto {
                milestone: c.milestone,
                path: keys(c.path),
            })
            .collect(),
        cycles: r.cycles.into_iter().map(keys).collect(),
        warnings: warnings.into_iter().map(warning).collect(),
    }
}

pub fn issue_plan(
    graph: &vett_core::issue_graph::IssueGraph,
    p: vett_core::issue_graph::Plan,
    warnings: Vec<RepoWarning>,
) -> vett_api::IssuePlanDto {
    vett_api::IssuePlanDto {
        lanes: p
            .lanes
            .into_iter()
            .map(|l| vett_api::LaneDto {
                name: l.name,
                load: l.load,
            })
            .collect(),
        waves: p.waves,
        items: p
            .items
            .into_iter()
            .map(|i| vett_api::PlanItemDto {
                url: graph.get(&i.key).map(|g| g.url.clone()).unwrap_or_default(),
                key: i.key.to_string(),
                title: i.title,
                status: node_status(i.status),
                wave: i.wave,
                lane: i.lane,
                size: i.size,
                pinned: i.pinned,
                kept: i.kept,
                blocked_by: keys(i.blocked_by),
                waiting_on: keys(i.waiting_on),
            })
            .collect(),
        handoffs: p
            .handoffs
            .into_iter()
            .map(|h| vett_api::HandoffDto {
                from: h.from.to_string(),
                to: h.to.to_string(),
                from_lane: h.from_lane,
                to_lane: h.to_lane,
            })
            .collect(),
        cycles: p.cycles.into_iter().map(keys).collect(),
        warnings: warnings.into_iter().map(warning).collect(),
    }
}
