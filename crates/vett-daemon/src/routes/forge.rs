use std::convert::Infallible;

use axum::extract::{Path, State};
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures::Stream;
use futures::StreamExt;
use vett_api::{
    BoardViewsDto, CiJobsDto, CiJobsParams, CiLogDto, CiLogParams, CiRerunReq, CiRunsParams,
    CreateLabelReq, EditLabelsReq, ForgeItemDto, ForgeMetaParams, IssueCommentDto, IssueDto,
    IssueShowDto, IssueShowParams, ItemUpdateDto, LabelDto, ListDto, ListParams, MilestoneDto,
    MilestoneItemsParams, PullRequestDto, SetBlockedByReq, SetDraftReq, SetMilestoneReq,
    SetParentReq, SetStatusReq, StateParam, StreamFrameDto, ViewItemsDto, ViewItemsParams,
    WorkflowRunDto, routes,
};
use vett_core::forge::{LabelEdit, ListQuery, NewLabel, StateFilter};
use vett_core::project::{Project, RepoSlug};
use vett_core::services::forge_query::Scope;

use super::reviews::find_project;
use super::{not_a_project, resolve_scope, resolve_scope_in, selected_projects};
use crate::convert;
use crate::error::ApiError;
use crate::extract::{ApiJson, ApiQuery};
use crate::state::AppState;

fn query(p: &ListParams) -> ListQuery {
    ListQuery {
        state: match p.state {
            StateParam::Open => StateFilter::Open,
            StateParam::Closed => StateFilter::Closed,
        },
        mine: p.mine,
        limit: p.limit.clamp(1, 500),
    }
}

async fn prs_scope(s: &AppState, p: &ListParams) -> Result<Scope, ApiError> {
    if let Some(projects) = selected_projects(s, p.projects.as_deref()).await? {
        return Ok(Scope::Projects(projects));
    }
    match resolve_scope(s, p.scope, p.cwd.as_deref()).await? {
        Scope::Project(project) => {
            project
                .require_repo()
                .map_err(|e| not_a_project(ApiError::from(e)))?;
            Ok(Scope::Project(project))
        }
        other => Ok(other),
    }
}

pub async fn prs(
    State(s): State<AppState>,
    ApiQuery(p): ApiQuery<ListParams>,
) -> Result<Json<ListDto<PullRequestDto>>, ApiError> {
    let scope = prs_scope(&s, &p).await?;
    let listing = s
        .forge_query
        .list_prs_page(scope, query(&p), p.offset)
        .await?;
    Ok(Json(convert::listing(listing, convert::pr)))
}

/// `GET /v1/forge/prs/stream`: streams pull request batches per repository over SSE as
/// each repository completes.
pub async fn prs_stream(
    State(s): State<AppState>,
    ApiQuery(p): ApiQuery<ListParams>,
) -> Result<Sse<impl Stream<Item = Result<SseEvent, Infallible>>>, ApiError> {
    let scope = prs_scope(&s, &p).await?;
    let q = query(&p);
    let inner = s.forge_query.stream_prs(scope, q).await?;
    let out = futures::stream::unfold(
        (inner, false, false),
        move |(mut stream, mut has_more, done)| async move {
            if done {
                return None;
            }
            if let Some(batch) = stream.next().await {
                has_more |= batch.truncated;
                let frame = StreamFrameDto::Batch {
                    repo: batch.repo.to_string(),
                    items: batch.items.into_iter().map(convert::pr).collect(),
                    warnings: batch.warnings.into_iter().map(convert::warning).collect(),
                };
                let ev = SseEvent::default()
                    .event("batch")
                    .json_data(frame)
                    .expect("StreamFrameDto serializes");
                Some((Ok(ev), (stream, has_more, false)))
            } else {
                let frame: StreamFrameDto<PullRequestDto> = StreamFrameDto::Done { has_more };
                let ev = SseEvent::default()
                    .event("done")
                    .json_data(frame)
                    .expect("StreamFrameDto serializes");
                Some((Ok(ev), (stream, has_more, true)))
            }
        },
    );
    Ok(Sse::new(out).keep_alive(KeepAlive::default()))
}

pub async fn issues(
    State(s): State<AppState>,
    ApiQuery(p): ApiQuery<ListParams>,
) -> Result<Json<ListDto<IssueDto>>, ApiError> {
    let scope = resolve_scope_in(&s, p.scope, p.cwd.as_deref(), p.projects.as_deref()).await?;
    let listing = s.forge_query.list_issues(scope, query(&p)).await?;
    Ok(Json(convert::listing(listing, convert::issue)))
}

/// `GET /v1/forge/issues/show?repo=&number=`: one issue with its description and comments.
pub async fn issue(
    State(s): State<AppState>,
    ApiQuery(p): ApiQuery<IssueShowParams>,
) -> Result<Json<IssueShowDto>, ApiError> {
    let (issue, comments) = s.forge_meta.issue(&parse_repo(&p.repo)?, p.number).await?;
    Ok(Json(IssueShowDto {
        issue: convert::forge_item(issue),
        comments: comments
            .into_iter()
            .map(|c| IssueCommentDto {
                author: c.author,
                body: c.body,
            })
            .collect(),
    }))
}

/// The scope of a milestones or labels query: `repo`, else `project`, else `projects`, else
/// `scope`/`cwd`.
async fn meta_scope(s: &AppState, p: &ForgeMetaParams) -> Result<Scope, ApiError> {
    match (&p.repo, &p.project) {
        (Some(_), Some(_)) => Err(ApiError::usage("give `repo` or `project`, not both")),
        (Some(repo), None) => Ok(Scope::Project(registered(s, &parse_repo(repo)?).await?)),
        (None, Some(selector)) => Ok(Scope::Project(find_project(s, selector).await?)),
        (None, None) => resolve_scope_in(s, p.scope, p.cwd.as_deref(), p.projects.as_deref()).await,
    }
}

fn parse_repo(repo: &str) -> Result<RepoSlug, ApiError> {
    repo.parse()
        .map_err(|e: vett_core::project::ParseSlugError| ApiError::usage(e.to_string()))
}

/// The first (by name) registered project of `repo`.
async fn registered(s: &AppState, repo: &RepoSlug) -> Result<Project, ApiError> {
    s.projects
        .list()
        .await?
        .into_iter()
        .find(|p| p.repo.as_ref() == Some(repo))
        .ok_or_else(|| ApiError::not_found(format!("no registered project for {repo}")))
}

/// `GET /v1/forge/milestones`: every milestone (open and closed) of the repos in scope.
pub async fn milestones(
    State(s): State<AppState>,
    ApiQuery(p): ApiQuery<ForgeMetaParams>,
) -> Result<Json<ListDto<MilestoneDto>>, ApiError> {
    let scope = meta_scope(&s, &p).await?;
    let listing = s.forge_meta.list_milestones(scope).await?;
    let counts = s.forge_meta.open_high_priority(&listing.items).await;
    Ok(Json(convert::listing(listing, |m| {
        let count = counts.get(&(m.repo.clone(), m.number)).copied();
        MilestoneDto {
            open_high_priority: count,
            ..convert::milestone(m)
        }
    })))
}

/// `GET /v1/forge/labels`: every label of the repos in scope.
pub async fn labels(
    State(s): State<AppState>,
    ApiQuery(p): ApiQuery<ForgeMetaParams>,
) -> Result<Json<ListDto<LabelDto>>, ApiError> {
    let scope = meta_scope(&s, &p).await?;
    let listing = s.forge_meta.list_labels(scope).await?;
    Ok(Json(convert::listing(listing, convert::label)))
}

/// `GET /v1/forge/milestones/items?repo=&number=`: the milestone's issues (each with its linked PRs).
pub async fn milestone_items(
    State(s): State<AppState>,
    ApiQuery(p): ApiQuery<MilestoneItemsParams>,
) -> Result<Json<ListDto<ForgeItemDto>>, ApiError> {
    let repo = parse_repo(&p.repo)?;
    let listing = s.forge_meta.milestone_items(&repo, p.number).await?;
    Ok(Json(convert::listing(listing, convert::forge_item)))
}

/// `GET /v1/forge/project-views`: each repository's boards with their table views.
pub async fn project_views(
    State(s): State<AppState>,
    ApiQuery(p): ApiQuery<ForgeMetaParams>,
) -> Result<Json<ListDto<BoardViewsDto>>, ApiError> {
    let scope = meta_scope(&s, &p).await?;
    let listing = s.project_views.views(scope).await?;
    Ok(Json(convert::listing(listing, convert::board_views)))
}

/// `GET /v1/forge/project-views/items?repo=&board=&view=&refresh=`: the view's issues.
pub async fn project_view_items(
    State(s): State<AppState>,
    ApiQuery(p): ApiQuery<ViewItemsParams>,
) -> Result<Json<ViewItemsDto>, ApiError> {
    let repo = parse_repo(&p.repo)?;
    let v = s
        .project_views
        .view_items(&repo, p.board, p.view, p.refresh)
        .await?;
    Ok(Json(ViewItemsDto {
        items: v.items.into_iter().map(convert::view_item).collect(),
    }))
}

/// The routes of GitHub Actions and project views.
pub fn routes() -> Router<AppState> {
    Router::new()
        .route(routes::FORGE_PROJECT_VIEWS, get(project_views))
        .route(routes::FORGE_PROJECT_VIEW_ITEMS, get(project_view_items))
        .route(routes::FORGE_CI_RUNS, get(ci_runs))
        .route(routes::FORGE_CI_JOBS, get(ci_jobs))
        .route(routes::FORGE_CI_LOG, get(ci_log))
        .route(routes::FORGE_CI_RERUN, post(ci_rerun_failed))
}

/// `GET /v1/forge/ci/runs`: the newest workflow runs of the repos in scope, newest first.
pub async fn ci_runs(
    State(s): State<AppState>,
    ApiQuery(p): ApiQuery<CiRunsParams>,
) -> Result<Json<ListDto<WorkflowRunDto>>, ApiError> {
    let repos = ForgeMetaParams {
        scope: p.scope,
        cwd: p.cwd,
        project: p.project,
        repo: p.repo,
        projects: p.projects,
    };
    let scope = meta_scope(&s, &repos).await?;
    let listing = s.ci.runs(scope, p.limit.clamp(1, 100), p.refresh).await?;
    Ok(Json(convert::listing(listing, convert::workflow_run)))
}

/// `GET /v1/forge/ci/jobs?repo=&run=&refresh=`: a run's jobs with their steps.
pub async fn ci_jobs(
    State(s): State<AppState>,
    ApiQuery(p): ApiQuery<CiJobsParams>,
) -> Result<Json<CiJobsDto>, ApiError> {
    let jobs = s.ci.jobs(&parse_repo(&p.repo)?, p.run, p.refresh).await?;
    Ok(Json(CiJobsDto {
        items: jobs.into_iter().map(convert::ci_job).collect(),
    }))
}

/// How much of a log is answered unless the request says.
const DEFAULT_LOG: u32 = 16 * 1024;

/// `GET /v1/forge/ci/log?repo=&job=&max=`: the end of a finished job's log.
pub async fn ci_log(
    State(s): State<AppState>,
    ApiQuery(p): ApiQuery<CiLogParams>,
) -> Result<Json<CiLogDto>, ApiError> {
    let max = usize::try_from(p.max.unwrap_or(DEFAULT_LOG))
        .unwrap_or(usize::MAX)
        .min(vett_core::services::ci::MAX_LOG);
    let log = s.ci.log(&parse_repo(&p.repo)?, p.job, max).await?;
    Ok(Json(CiLogDto {
        text: log.text,
        truncated: log.truncated,
    }))
}

/// `POST /v1/forge/ci/rerun`: runs a run's failed jobs again.
pub async fn ci_rerun_failed(
    State(s): State<AppState>,
    ApiJson(req): ApiJson<CiRerunReq>,
) -> Result<Json<CiRerunReq>, ApiError> {
    s.ci.rerun_failed(&parse_repo(&req.repo)?, req.run).await?;
    Ok(Json(req))
}

/// `POST /v1/forge/items/{owner}/{name}/{number}/milestone`.
pub async fn set_milestone(
    State(s): State<AppState>,
    Path((owner, name, number)): Path<(String, String, u64)>,
    ApiJson(req): ApiJson<SetMilestoneReq>,
) -> Result<Json<ItemUpdateDto>, ApiError> {
    let repo = RepoSlug::new(owner, name);
    let update = s
        .forge_meta
        .set_milestone(
            &repo,
            convert::item_kind_from(req.kind),
            number,
            req.milestone,
        )
        .await?;
    s.forge_query.invalidate_graph(&repo);
    Ok(Json(convert::item_update(update)))
}

/// `POST /v1/forge/prs/{owner}/{name}/{number}/draft`.
pub async fn set_pr_draft(
    State(s): State<AppState>,
    Path((owner, name, number)): Path<(String, String, u64)>,
    ApiJson(req): ApiJson<SetDraftReq>,
) -> Result<Json<ItemUpdateDto>, ApiError> {
    let repo = RepoSlug::new(owner, name);
    let update = s.forge_meta.set_pr_draft(&repo, number, req.draft).await?;
    s.forge_query.invalidate_graph(&repo);
    Ok(Json(convert::item_update(update)))
}

/// `POST /v1/forge/prs/{owner}/{name}/{number}/merge`: merges the pull request and moves
/// its task to `done`.
pub async fn merge_pr(
    State(s): State<AppState>,
    Path((owner, name, number)): Path<(String, String, u64)>,
    ApiJson(req): ApiJson<vett_api::MergePrReq>,
) -> Result<Json<vett_api::MergedPrDto>, ApiError> {
    let repo = RepoSlug::new(owner, name);
    let method = match req.method.as_deref() {
        None => None,
        Some(m) => Some(vett_core::forge::MergeMethod::parse(m).ok_or_else(|| {
            ApiError::usage(format!(
                "unknown merge method `{m}`: use merge, squash or rebase"
            ))
        })?),
    };
    let report = s
        .tasks
        .merge_pr(
            &repo,
            number,
            vett_core::services::pr_merge::MergeOpts {
                method,
                force: req.force,
                dry_run: req.dry_run,
                stack: req.stack,
            },
        )
        .await?;
    let mut tasks_dto = Vec::new();
    for m in &report.merged {
        let dto = match &m.task {
            Some(t) => {
                let project = s.projects.find(&t.project.to_string()).await.ok();
                Some(convert::task(t, project.as_ref()))
            }
            None => None,
        };
        tasks_dto.push(dto);
    }
    let mut stack: Vec<vett_api::StackMergeDto> = report
        .merged
        .iter()
        .zip(tasks_dto)
        .map(|(m, task)| vett_api::StackMergeDto {
            number: m.number,
            method: m.method.map(|x| x.as_str().to_string()),
            head_ref: m.head_ref.clone(),
            retargeted: m.retargeted.clone(),
            task,
            settled: m.settled,
        })
        .collect();
    let target = stack.pop_if(|m| m.number == report.number);
    Ok(Json(vett_api::MergedPrDto {
        repo: report.repo.to_string(),
        number: report.number,
        method: target.as_ref().and_then(|t| t.method.clone()),
        already_merged: target.as_ref().is_some_and(|t| t.method.is_none()),
        head_ref: report.head_ref.clone(),
        settled: target.as_ref().is_some_and(|t| t.settled),
        retargeted: target.as_ref().and_then(|t| t.retargeted.clone()),
        task: target.and_then(|t| t.task),
        checks: report
            .checks
            .iter()
            .map(|c| vett_api::MergeCheckDto {
                pr: c.pr,
                name: c.name.clone(),
                status: c.status.as_str().to_string(),
                detail: c.detail.clone(),
                url: c.url.clone(),
            })
            .collect(),
        stack,
        unblocked: report
            .unblocked
            .iter()
            .map(|i| vett_api::UnblockedIssueDto {
                repo: i.repo.to_string(),
                number: i.number,
                title: i.title.clone(),
                url: i.url.clone(),
            })
            .collect(),
        forced: report.forced,
        dry_run: report.dry_run,
    }))
}

/// `POST /v1/forge/items/{owner}/{name}/{number}/labels`.
pub async fn edit_labels(
    State(s): State<AppState>,
    Path((owner, name, number)): Path<(String, String, u64)>,
    ApiJson(req): ApiJson<EditLabelsReq>,
) -> Result<Json<ItemUpdateDto>, ApiError> {
    let repo = RepoSlug::new(owner, name);
    let edit = LabelEdit {
        add: req.add,
        remove: req.remove,
    };
    let update = s
        .forge_meta
        .edit_labels(&repo, convert::item_kind_from(req.kind), number, edit)
        .await?;
    s.forge_query.invalidate_graph(&repo);
    Ok(Json(convert::item_update(update)))
}

/// `POST /v1/forge/labels`: creates a label in a registered project's repository.
pub async fn create_label(
    State(s): State<AppState>,
    ApiJson(req): ApiJson<CreateLabelReq>,
) -> Result<Json<LabelDto>, ApiError> {
    let repo = parse_repo(&req.repo)?;
    let label = s
        .forge_meta
        .create_label(
            &repo,
            NewLabel {
                name: req.name,
                color: req.color,
                description: req.description,
            },
        )
        .await?;
    Ok(Json(convert::label(label)))
}

/// `POST /v1/forge/items/{owner}/{name}/{number}/parent`.
pub async fn set_parent(
    State(s): State<AppState>,
    Path((owner, name, number)): Path<(String, String, u64)>,
    ApiJson(req): ApiJson<SetParentReq>,
) -> Result<Json<ItemUpdateDto>, ApiError> {
    let repo = RepoSlug::new(owner, name);
    let update = s.forge_meta.set_parent(&repo, number, req.parent).await?;
    s.forge_query.invalidate_graph(&repo);
    Ok(Json(convert::item_update(update)))
}

/// `POST /v1/forge/items/{owner}/{name}/{number}/blocked-by`.
pub async fn set_blocked_by(
    State(s): State<AppState>,
    Path((owner, name, number)): Path<(String, String, u64)>,
    ApiJson(req): ApiJson<SetBlockedByReq>,
) -> Result<Json<ItemUpdateDto>, ApiError> {
    let repo = RepoSlug::new(owner, name);
    let update = s
        .forge_meta
        .set_blocked_by(&repo, number, req.by, req.blocked)
        .await?;
    s.forge_query.invalidate_graph(&repo);
    Ok(Json(convert::item_update(update)))
}

/// `POST /v1/forge/items/{owner}/{name}/{number}/assignees`.
pub async fn add_assignees(
    State(s): State<AppState>,
    Path((owner, name, number)): Path<(String, String, u64)>,
    ApiJson(req): ApiJson<vett_api::AddAssigneesReq>,
) -> Result<Json<ItemUpdateDto>, ApiError> {
    let repo = RepoSlug::new(owner, name);
    let update = s.forge_meta.add_assignees(&repo, number, req.add).await?;
    s.forge_query.invalidate_graph(&repo);
    Ok(Json(convert::item_update(update)))
}

/// `POST /v1/forge/items/{owner}/{name}/{number}/comment`.
pub async fn comment(
    State(s): State<AppState>,
    Path((owner, name, number)): Path<(String, String, u64)>,
    ApiJson(req): ApiJson<vett_api::CommentReq>,
) -> Result<Json<vett_api::CommentDto>, ApiError> {
    let repo = RepoSlug::new(owner, name);
    let url = s.forge_meta.comment(&repo, number, &req.body).await?;
    Ok(Json(vett_api::CommentDto { url }))
}

/// `POST /v1/forge/items/{owner}/{name}/{number}/status`.
pub async fn set_status(
    State(s): State<AppState>,
    Path((owner, name, number)): Path<(String, String, u64)>,
    ApiJson(req): ApiJson<SetStatusReq>,
) -> Result<Json<ItemUpdateDto>, ApiError> {
    let repo = RepoSlug::new(owner, name);
    let update = s
        .forge_meta
        .set_board_status(
            &repo,
            convert::item_kind_from(req.kind),
            number,
            &req.status,
        )
        .await?;
    s.forge_query.invalidate_graph(&repo);
    Ok(Json(convert::item_update(update)))
}
