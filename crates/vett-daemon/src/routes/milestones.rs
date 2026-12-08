//! `/v1/forge/milestones/...`: creating, editing, closing, reopening, deleting and rolling
//! milestones, and proposing the next version.

use axum::extract::State;
use axum::routing::{get, post};
use axum::{Json, Router};
use vett_api::{
    BumpDto, CloseMilestoneReq, ClosedMilestoneDto, CreateMilestoneReq, EditMilestoneReq,
    MilestoneDetailDto, MilestoneDto, MilestoneRefReq, MilestoneRollDto, NextMilestoneDto,
    NextMilestoneParams, RollMilestoneReq, routes,
};
use vett_core::Timestamp;
use vett_core::forge::{MilestoneEdit, NewMilestone};
use vett_core::milestone::Bump;
use vett_core::project::RepoSlug;
use vett_core::services::milestones::{CloseOptions, Roll};

use crate::convert;
use crate::error::ApiError;
use crate::extract::{ApiJson, ApiQuery};
use crate::state::AppState;

/// `/v1/forge/milestones/...` (listing and items stay with the forge routes).
pub fn routes() -> Router<AppState> {
    Router::new()
        .route(routes::FORGE_MILESTONE_SHOW, get(show))
        .route(routes::FORGE_MILESTONE_CREATE, post(create))
        .route(routes::FORGE_MILESTONE_EDIT, post(edit))
        .route(routes::FORGE_MILESTONE_CLOSE, post(close))
        .route(routes::FORGE_MILESTONE_REOPEN, post(reopen))
        .route(routes::FORGE_MILESTONE_DELETE, post(delete))
        .route(routes::FORGE_MILESTONE_NEXT, get(next))
        .route(routes::FORGE_MILESTONE_ROLL, post(roll_items))
        .route(routes::FORGE_MILESTONE_RELEASE, post(draft_release))
        .route(
            routes::FORGE_MILESTONE_NOTES,
            post(super::authoring::release_notes),
        )
}

fn repo(repo: &str) -> Result<RepoSlug, ApiError> {
    repo.parse()
        .map_err(|e: vett_core::project::ParseSlugError| ApiError::usage(e.to_string()))
}

fn due(due: Option<&str>) -> Result<Option<Timestamp>, ApiError> {
    due.map(|d| {
        d.parse::<Timestamp>()
            .map_err(|e| ApiError::usage(format!("`{d}` is not an RFC 3339 time: {e}")))
    })
    .transpose()
}

fn roll(r: Roll) -> MilestoneRollDto {
    MilestoneRollDto {
        from: convert::milestone(r.from),
        to: convert::milestone(r.to),
        items: r.items.into_iter().map(convert::forge_item).collect(),
        applied: r.applied,
    }
}

/// `GET /v1/forge/milestones/show?repo=&milestone=`.
pub async fn show(
    State(s): State<AppState>,
    ApiQuery(p): ApiQuery<MilestoneRefReq>,
) -> Result<Json<MilestoneDetailDto>, ApiError> {
    let d = s.milestones.show(&repo(&p.repo)?, &p.milestone).await?;
    Ok(Json(MilestoneDetailDto {
        milestone: convert::milestone(d.milestone),
        open_items: d.open_items.into_iter().map(convert::forge_item).collect(),
        open_high_priority: d.open_high_priority,
    }))
}

/// `POST /v1/forge/milestones/create`.
pub async fn create(
    State(s): State<AppState>,
    ApiJson(req): ApiJson<CreateMilestoneReq>,
) -> Result<Json<MilestoneDto>, ApiError> {
    let new = NewMilestone {
        title: req.title,
        description: req.description,
        due_on: due(req.due_on.as_deref())?,
    };
    let m = s.milestones.create(&repo(&req.repo)?, new).await?;
    Ok(Json(convert::milestone(m)))
}

/// `POST /v1/forge/milestones/edit`.
pub async fn edit(
    State(s): State<AppState>,
    ApiJson(req): ApiJson<EditMilestoneReq>,
) -> Result<Json<MilestoneDto>, ApiError> {
    if req.clear_due && req.due_on.is_some() {
        return Err(ApiError::usage("give `due_on` or `clear_due`, not both"));
    }
    let due_on = if req.clear_due {
        Some(None)
    } else {
        due(req.due_on.as_deref())?.map(Some)
    };
    let edit = MilestoneEdit {
        title: req.title,
        description: req.description,
        due_on,
        state: None,
    };
    let m = s
        .milestones
        .edit(&repo(&req.repo)?, &req.milestone, edit)
        .await?;
    Ok(Json(convert::milestone(m)))
}

/// `POST /v1/forge/milestones/close`.
pub async fn close(
    State(s): State<AppState>,
    ApiJson(req): ApiJson<CloseMilestoneReq>,
) -> Result<Json<ClosedMilestoneDto>, ApiError> {
    if req.force && req.roll_to.is_some() {
        return Err(ApiError::usage("give `roll_to` or `force`, not both"));
    }
    let options = CloseOptions {
        roll_to: req.roll_to,
        force: req.force,
    };
    let closed = s
        .milestones
        .close(&repo(&req.repo)?, &req.milestone, options)
        .await?;
    Ok(Json(ClosedMilestoneDto {
        milestone: convert::milestone(closed.milestone),
        rolled: closed.rolled.map(roll),
    }))
}

/// `POST /v1/forge/milestones/reopen`.
pub async fn reopen(
    State(s): State<AppState>,
    ApiJson(req): ApiJson<MilestoneRefReq>,
) -> Result<Json<MilestoneDto>, ApiError> {
    let m = s
        .milestones
        .reopen(&repo(&req.repo)?, &req.milestone)
        .await?;
    Ok(Json(convert::milestone(m)))
}

/// `POST /v1/forge/milestones/delete`: the deleted milestone, as it was.
pub async fn delete(
    State(s): State<AppState>,
    ApiJson(req): ApiJson<MilestoneRefReq>,
) -> Result<Json<MilestoneDto>, ApiError> {
    let m = s
        .milestones
        .delete(&repo(&req.repo)?, &req.milestone)
        .await?;
    Ok(Json(convert::milestone(m)))
}

/// `POST /v1/forge/milestones/release`: a draft release of the milestone with the notes.
pub async fn draft_release(
    State(s): State<AppState>,
    ApiJson(req): ApiJson<vett_api::DraftReleaseReq>,
) -> Result<Json<vett_api::ReleaseDto>, ApiError> {
    let r = s
        .milestones
        .draft_release(&repo(&req.repo)?, &req.milestone, &req.name, &req.body)
        .await?;
    Ok(Json(vett_api::ReleaseDto {
        tag: r.tag,
        url: r.url,
        draft: r.draft,
    }))
}

/// `GET /v1/forge/milestones/next?repo=&bump=`.
pub async fn next(
    State(s): State<AppState>,
    ApiQuery(p): ApiQuery<NextMilestoneParams>,
) -> Result<Json<NextMilestoneDto>, ApiError> {
    let bump = match p.bump {
        BumpDto::Major => Bump::Major,
        BumpDto::Minor => Bump::Minor,
        BumpDto::Patch => Bump::Patch,
    };
    let version = s.milestones.next_version(&repo(&p.repo)?, bump).await?;
    Ok(Json(NextMilestoneDto {
        repo: p.repo,
        version: version.to_string(),
    }))
}

/// `POST /v1/forge/milestones/roll`.
pub async fn roll_items(
    State(s): State<AppState>,
    ApiJson(req): ApiJson<RollMilestoneReq>,
) -> Result<Json<MilestoneRollDto>, ApiError> {
    let r = s
        .milestones
        .roll(&repo(&req.repo)?, &req.from, &req.to, req.only, req.dry_run)
        .await?;
    Ok(Json(roll(r)))
}
