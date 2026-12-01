use axum::Json;
use axum::extract::{Path, State};
use vett_api::{
    EditLabelsReq, ForgeItemDto, ForgeMetaParams, IssueDto, ItemUpdateDto, LabelDto, ListDto,
    ListParams, MilestoneDto, MilestoneItemsParams, PullRequestDto, SetDraftReq, SetMilestoneReq,
    StateParam,
};
use vett_core::forge::{LabelEdit, ListQuery, StateFilter};
use vett_core::project::{Project, RepoSlug};
use vett_core::services::forge_query::Scope;

use super::resolve_scope;
use super::reviews::find_project;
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

pub async fn prs(
    State(s): State<AppState>,
    ApiQuery(p): ApiQuery<ListParams>,
) -> Result<Json<ListDto<PullRequestDto>>, ApiError> {
    let scope = resolve_scope(&s, p.scope, p.cwd.as_deref()).await?;
    let listing = s.forge_query.list_prs(scope, query(&p)).await?;
    Ok(Json(convert::listing(listing, convert::pr)))
}

pub async fn issues(
    State(s): State<AppState>,
    ApiQuery(p): ApiQuery<ListParams>,
) -> Result<Json<ListDto<IssueDto>>, ApiError> {
    let scope = resolve_scope(&s, p.scope, p.cwd.as_deref()).await?;
    let listing = s.forge_query.list_issues(scope, query(&p)).await?;
    Ok(Json(convert::listing(listing, convert::issue)))
}

/// The scope of a milestones or labels query: `repo`, else `project`, else `scope`/`cwd`.
async fn meta_scope(s: &AppState, p: &ForgeMetaParams) -> Result<Scope, ApiError> {
    match (&p.repo, &p.project) {
        (Some(_), Some(_)) => Err(ApiError::usage("give `repo` or `project`, not both")),
        (Some(repo), None) => Ok(Scope::Project(registered(s, &parse_repo(repo)?).await?)),
        (None, Some(selector)) => Ok(Scope::Project(find_project(s, selector).await?)),
        (None, None) => resolve_scope(s, p.scope, p.cwd.as_deref()).await,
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
        .find(|p| &p.repo == repo)
        .ok_or_else(|| ApiError::not_found(format!("no registered project for {repo}")))
}

/// `GET /v1/forge/milestones`: every milestone (open and closed) of the repos in scope.
pub async fn milestones(
    State(s): State<AppState>,
    ApiQuery(p): ApiQuery<ForgeMetaParams>,
) -> Result<Json<ListDto<MilestoneDto>>, ApiError> {
    let scope = meta_scope(&s, &p).await?;
    let listing = s.forge_meta.list_milestones(scope).await?;
    Ok(Json(convert::listing(listing, convert::milestone)))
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
    Ok(Json(convert::item_update(update)))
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
    Ok(Json(convert::item_update(update)))
}
