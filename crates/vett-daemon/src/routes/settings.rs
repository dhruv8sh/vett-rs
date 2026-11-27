//! `/v1/settings`: every setting resolved for a scope, and setting or unsetting one.

use axum::Json;
use axum::extract::{Path as UrlPath, State};
use vett_api::{SetSettingReq, SettingDto, SettingsDto, SettingsParams};
use vett_core::settings::Scope;

use super::reviews::find_project;
use crate::convert;
use crate::error::ApiError;
use crate::extract::{ApiJson, ApiQuery};
use crate::state::AppState;

async fn scope(s: &AppState, project: Option<&str>) -> Result<Scope, ApiError> {
    Ok(match project {
        Some(selector) => Scope::Project(find_project(s, selector).await?.id),
        None => Scope::Global,
    })
}

/// `GET /v1/settings[?project=P]`.
pub async fn list(
    State(s): State<AppState>,
    ApiQuery(q): ApiQuery<SettingsParams>,
) -> Result<Json<SettingsDto>, ApiError> {
    let scope = scope(&s, q.project.as_deref()).await?;
    Ok(Json(convert::settings(&s.settings.list(scope).await?)))
}

/// `PUT /v1/settings/{key}[?project=P]`.
pub async fn set(
    State(s): State<AppState>,
    UrlPath(key): UrlPath<String>,
    ApiQuery(q): ApiQuery<SettingsParams>,
    ApiJson(req): ApiJson<SetSettingReq>,
) -> Result<Json<SettingDto>, ApiError> {
    let scope = scope(&s, q.project.as_deref()).await?;
    let resolved = s.settings.set(scope, &key, req.value).await?;
    Ok(Json(convert::setting(&resolved)))
}

/// `DELETE /v1/settings/{key}[?project=P]`.
pub async fn unset(
    State(s): State<AppState>,
    UrlPath(key): UrlPath<String>,
    ApiQuery(q): ApiQuery<SettingsParams>,
) -> Result<Json<SettingDto>, ApiError> {
    let scope = scope(&s, q.project.as_deref()).await?;
    let resolved = s.settings.unset(scope, &key).await?;
    Ok(Json(convert::setting(&resolved)))
}
