use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use trd_api::{HealthDto, StatusDto, VERSION};

use crate::error::ApiError;
use crate::state::AppState;

pub async fn health() -> Json<HealthDto> {
    Json(HealthDto {
        ok: true,
        version: VERSION.to_string(),
        pid: std::process::id(),
    })
}

pub async fn status(State(s): State<AppState>) -> Result<Json<StatusDto>, ApiError> {
    let uptime = s.clock.now().duration_since(s.started_at).as_secs();
    Ok(Json(StatusDto {
        version: VERSION.to_string(),
        pid: std::process::id(),
        started_at: s.started_at.to_string(),
        uptime_secs: u64::try_from(uptime).unwrap_or(0),
        projects: s.projects.list().await?.len(),
        socket: s.paths.socket().display().to_string(),
        builds_running: s.builds.running_count().await,
        builds_queued: s.builds.queued_count().await?,
    }))
}

pub async fn shutdown(State(s): State<AppState>) -> StatusCode {
    s.request_shutdown();
    StatusCode::ACCEPTED
}
