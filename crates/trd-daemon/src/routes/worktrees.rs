use axum::Json;
use axum::extract::{Query, State};
use trd_api::{ListDto, ScopeParams, WorktreeDto};

use super::resolve_scope;
use crate::convert;
use crate::error::ApiError;
use crate::state::AppState;

pub async fn list(
    State(s): State<AppState>,
    Query(p): Query<ScopeParams>,
) -> Result<Json<ListDto<WorktreeDto>>, ApiError> {
    let scope = resolve_scope(&s, p.scope, p.cwd.as_deref()).await?;
    Ok(Json(convert::listing(
        s.worktrees.list(scope).await?,
        convert::worktree,
    )))
}
