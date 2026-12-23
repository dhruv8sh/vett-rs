use axum::extract::{Path, State};
use axum::routing::{get, put as put_route};
use axum::{Json, Router};
use vett_api::{FocusGroupDto, PutFocusGroupReq, routes};
use vett_core::services::focus_groups::FocusGroup;

use crate::error::ApiError;
use crate::extract::ApiJson;
use crate::state::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(routes::FOCUS_GROUPS, get(list))
        .route(routes::FOCUS_GROUP, put_route(put).delete(remove))
}

fn dto(g: FocusGroup) -> FocusGroupDto {
    FocusGroupDto {
        id: g.id,
        name: g.name,
        projects: g.projects,
    }
}

pub async fn list(State(s): State<AppState>) -> Result<Json<Vec<FocusGroupDto>>, ApiError> {
    let all = s.focus_groups.list().await?;
    Ok(Json(all.into_iter().map(dto).collect()))
}

pub async fn put(
    State(s): State<AppState>,
    Path(name): Path<String>,
    ApiJson(req): ApiJson<PutFocusGroupReq>,
) -> Result<Json<FocusGroupDto>, ApiError> {
    let to = req.rename_to.as_deref();
    Ok(Json(dto(s
        .focus_groups
        .put(&name, req.projects, to)
        .await?)))
}

pub async fn remove(
    State(s): State<AppState>,
    Path(name): Path<String>,
) -> Result<Json<FocusGroupDto>, ApiError> {
    Ok(Json(dto(s.focus_groups.delete(&name).await?)))
}
