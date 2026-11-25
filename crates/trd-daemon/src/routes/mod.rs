mod events;
mod forge;
mod projects;
mod setup;
mod system;
mod worktrees;

use std::path::Path;

use axum::Router;
use axum::http::{Method, Uri};
use axum::routing::{delete, get, post};
use trd_api::{ScopeParam, routes};
use trd_core::services::forge_query::Scope;

use crate::error::ApiError;
use crate::state::AppState;

pub fn app(state: AppState) -> Router {
    Router::new()
        .route(routes::HEALTH, get(system::health))
        .route(routes::STATUS, get(system::status))
        .route(routes::SHUTDOWN, post(system::shutdown))
        .route(
            routes::PROJECTS,
            get(projects::list).post(projects::register),
        )
        .route(routes::PROJECT, delete(projects::remove))
        .route(routes::FORGE_PRS, get(forge::prs))
        .route(routes::FORGE_ISSUES, get(forge::issues))
        .route(routes::WORKTREES, get(worktrees::list))
        .route(routes::IDENTITY, post(setup::identity))
        .route(routes::EVENTS, get(events::stream))
        .fallback(not_found)
        .method_not_allowed_fallback(method_not_allowed)
        .with_state(state)
}

async fn method_not_allowed(method: Method, uri: Uri) -> ApiError {
    ApiError::usage(format!("method {method} not allowed for {}", uri.path()))
}

async fn not_found(method: Method, uri: Uri) -> ApiError {
    ApiError::not_found(format!("no such endpoint: {method} {}", uri.path()))
}

/// `scope=current` needs `cwd`; it registers the project on first use.
/// `scope=all` with a `cwd` inside an unregistered repo registers it too, best effort,
/// so the very first `trd list prs` inside a repo shows that repo.
pub(crate) async fn resolve_scope(
    s: &AppState,
    scope: ScopeParam,
    cwd: Option<&str>,
) -> Result<Scope, ApiError> {
    match scope {
        ScopeParam::Current => {
            let cwd = cwd.ok_or_else(|| ApiError::usage("`cwd` is required when scope=current"))?;
            Ok(Scope::Project(
                s.projects.resolve_current(Path::new(cwd)).await?,
            ))
        }
        ScopeParam::All => {
            if let Some(cwd) = cwd
                && let Err(e) = s.projects.resolve_current(Path::new(cwd)).await
            {
                tracing::debug!(%e, cwd, "cwd is not a registrable project");
            }
            Ok(Scope::All)
        }
    }
}
