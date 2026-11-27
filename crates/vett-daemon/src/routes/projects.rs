use std::path::Path;

use axum::Json;
use axum::extract::{Path as UrlPath, State};
use vett_api::{ProjectDto, RegisterProjectReq};

use crate::convert;
use crate::error::ApiError;
use crate::extract::ApiJson;
use crate::state::AppState;

pub async fn list(State(s): State<AppState>) -> Result<Json<Vec<ProjectDto>>, ApiError> {
    Ok(Json(
        s.projects
            .list()
            .await?
            .iter()
            .map(convert::project)
            .collect(),
    ))
}

pub async fn register(
    State(s): State<AppState>,
    ApiJson(req): ApiJson<RegisterProjectReq>,
) -> Result<Json<ProjectDto>, ApiError> {
    let path = Path::new(&req.path);
    if !path.is_absolute() {
        return Err(ApiError::invalid(format!(
            "path must be absolute, got `{}`",
            req.path
        )));
    }
    Ok(Json(convert::project(&s.projects.register(path).await?)))
}

pub async fn remove(
    State(s): State<AppState>,
    UrlPath(selector): UrlPath<String>,
) -> Result<Json<ProjectDto>, ApiError> {
    Ok(Json(convert::project(&s.projects.remove(&selector).await?)))
}
