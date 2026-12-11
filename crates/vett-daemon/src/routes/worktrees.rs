use axum::extract::State;
use axum::routing::{get, post};
use axum::{Json, Router};
use vett_api::{
    DiskUsageDto, GcReportDto, GcReq, ListDto, PruneReportDto, PruneReq, ScopeParams, WorktreeDto,
    WorktreeMapDto, WorktreeMapParams,
};

use super::{resolve_scope, resolve_scope_in};
use crate::convert;
use crate::error::ApiError;
use crate::extract::{ApiJson, ApiQuery};
use crate::state::AppState;

/// `/v1/worktrees...`.
pub fn routes() -> Router<AppState> {
    Router::new()
        .route(vett_api::routes::WORKTREES, get(list))
        .route(vett_api::routes::WORKTREES_MAP, get(map))
        .route(vett_api::routes::WORKTREES_PRUNE, post(prune))
        .route(vett_api::routes::WORKTREES_GC, post(gc))
        .route(vett_api::routes::WORKTREES_DU, get(du))
        .route(vett_api::routes::BRANCHES_PRUNE, post(prune_branches))
}

pub async fn list(
    State(s): State<AppState>,
    ApiQuery(p): ApiQuery<ScopeParams>,
) -> Result<Json<ListDto<WorktreeDto>>, ApiError> {
    let scope = resolve_scope_in(&s, p.scope, p.cwd.as_deref(), p.projects.as_deref()).await?;
    Ok(Json(convert::listing(
        s.worktrees.list(scope).await?,
        convert::worktree,
    )))
}

pub async fn map(
    State(s): State<AppState>,
    ApiQuery(p): ApiQuery<WorktreeMapParams>,
) -> Result<Json<WorktreeMapDto>, ApiError> {
    let scope = resolve_scope_in(&s, p.scope, p.cwd.as_deref(), p.projects.as_deref()).await?;
    Ok(Json(convert::worktree_map(
        s.worktrees.map_with(scope, p.quick).await?,
        p.quick,
    )))
}

pub async fn du(
    State(s): State<AppState>,
    ApiQuery(p): ApiQuery<ScopeParams>,
) -> Result<Json<ListDto<DiskUsageDto>>, ApiError> {
    let scope = resolve_scope_in(&s, p.scope, p.cwd.as_deref(), p.projects.as_deref()).await?;
    Ok(Json(convert::listing(
        s.worktrees.disk_usage(scope).await?,
        convert::disk_usage,
    )))
}

pub async fn gc(
    State(s): State<AppState>,
    ApiJson(req): ApiJson<GcReq>,
) -> Result<Json<GcReportDto>, ApiError> {
    let scope = resolve_scope(&s, req.scope, req.cwd.as_deref()).await?;
    let only: Option<Vec<std::path::PathBuf>> = req
        .only
        .map(|o| o.into_iter().map(std::path::PathBuf::from).collect());
    let report = s
        .worktrees
        .gc(
            scope,
            &s.settings,
            s.clock.now(),
            req.dry_run,
            only.as_deref(),
        )
        .await?;
    Ok(Json(convert::gc_report(report)))
}

pub async fn prune(
    State(s): State<AppState>,
    ApiJson(req): ApiJson<PruneReq>,
) -> Result<Json<PruneReportDto>, ApiError> {
    let scope = resolve_scope(&s, req.scope, req.cwd.as_deref()).await?;
    let only: Option<Vec<std::path::PathBuf>> = req
        .only
        .map(|o| o.into_iter().map(std::path::PathBuf::from).collect());
    let report = s
        .worktrees
        .prune_with(
            scope,
            vett_core::services::worktrees::PruneOpts {
                force: req.force,
                dry_run: req.dry_run,
                suggested: req.suggested,
                delete_branch: req.delete_branch,
                only: only.as_deref(),
            },
        )
        .await?;
    Ok(Json(convert::prune_report(report)))
}

/// `POST /v1/branches/prune`.
pub async fn prune_branches(
    State(s): State<AppState>,
    ApiJson(req): ApiJson<vett_api::BranchPruneReq>,
) -> Result<Json<vett_api::BranchPruneReportDto>, ApiError> {
    let scope = resolve_scope(&s, req.scope, req.cwd.as_deref()).await?;
    let opts = vett_core::services::branches::BranchPruneOpts {
        all: req.all,
        force: req.force,
        dry_run: req.dry_run,
        only: req
            .only
            .map(|o| o.into_iter().map(|b| (b.project, b.branch)).collect()),
        cwd: req.cwd.map(std::path::PathBuf::from),
    };
    let report = s.tasks.prune_branches(scope, &*s.processes, &opts).await?;
    Ok(Json(convert::branch_prune_report(report)))
}
