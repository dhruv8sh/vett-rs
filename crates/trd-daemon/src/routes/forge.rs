use axum::Json;
use axum::extract::State;
use trd_api::{IssueDto, ListDto, ListParams, PullRequestDto, StateParam};
use trd_core::forge::{ListQuery, StateFilter};

use super::resolve_scope;
use crate::convert;
use crate::error::ApiError;
use crate::extract::ApiQuery;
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
