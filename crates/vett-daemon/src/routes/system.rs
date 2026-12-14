use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use vett_api::{
    ErrorBody, ErrorCode, GhBudgetDto, GhLimitsDto, HealthDto, KeepAwakeDto, QueuedReviewDto,
    ShutdownParams, StatusDto, VERSION,
};

use vett_core::review::ReviewState;

use crate::error::ApiError;
use crate::extract::ApiQuery;
use crate::state::AppState;

/// Drafted reviews counted by `/v1/status` (more is not a number anyone reads exactly).
const DRAFTED_WINDOW: u32 = 10_000;

pub async fn health() -> Json<HealthDto> {
    Json(HealthDto {
        ok: true,
        version: VERSION.to_string(),
        pid: std::process::id(),
    })
}

pub async fn status(State(s): State<AppState>) -> Result<Json<StatusDto>, ApiError> {
    let awake = s.keep_awake.state().await;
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
        reviews_running: s.reviews.running_count().await,
        reviews_queued: s.reviews.queued_count().await?,
        review_queue: s
            .reviews
            .queue()
            .await?
            .into_iter()
            .map(|q| QueuedReviewDto {
                id: q.run.id.to_string(),
                repo: q.run.repo.to_string(),
                number: q.run.number,
                priority: q.run.priority.as_str().to_string(),
                held_by: q.held_by,
            })
            .collect(),
        reviews_drafted: s
            .reviews
            .list(&[ReviewState::Drafted], DRAFTED_WINDOW)
            .await?
            .len(),
        keep_awake: KeepAwakeDto {
            mode: awake.mode.as_str().to_string(),
            active: awake.active,
            reason: awake.reason,
        },
        remotes: remote_status(&s).await?,
        recovered: s.recovered(),
        github: limits_dto(&s, false).await.ok(),
    }))
}

#[derive(Debug, Default, serde::Deserialize)]
pub struct LimitsParams {
    #[serde(default)]
    pub fresh: bool,
}

pub async fn github_limits(
    State(s): State<AppState>,
    ApiQuery(q): ApiQuery<LimitsParams>,
) -> Result<Json<GhLimitsDto>, ApiError> {
    Ok(Json(limits_dto(&s, q.fresh).await?))
}

async fn limits_dto(s: &AppState, fresh: bool) -> Result<GhLimitsDto, ApiError> {
    use vett_core::ratelimit::{Api, Budget, is_low, read_api};
    let limits = s.forge.rate_limits(fresh).await?;
    let policy = s.budget_policy().await;
    s.forge.set_budget_policy(policy);
    let now = s.clock.now();
    let budget = |api: Api, b: &Budget| GhBudgetDto {
        limit: b.limit,
        remaining: b.remaining,
        used: b.used,
        reset: b.reset.to_string(),
        low: is_low(&limits, api, &policy, now),
    };
    Ok(GhLimitsDto {
        rest: budget(Api::Rest, &limits.rest),
        graphql: budget(Api::Graphql, &limits.graphql),
        reads_via: read_api(&limits, &policy, now).as_str().to_string(),
        fetched_at: limits.fetched_at.to_string(),
    })
}

async fn remote_status(s: &AppState) -> Result<Vec<vett_api::RemoteStatusDto>, ApiError> {
    let max: std::collections::HashMap<String, usize> = s
        .config
        .read()
        .map(|c| {
            c.remote
                .iter()
                .map(|(n, r)| (n.clone(), r.max_concurrent))
                .collect()
        })
        .unwrap_or_default();
    Ok(s.builds
        .host_counts()
        .await?
        .into_iter()
        .map(|(name, running, queued)| vett_api::RemoteStatusDto {
            max_concurrent: max.get(&name).copied().unwrap_or(1),
            name,
            running,
            queued,
        })
        .collect())
}

pub async fn shutdown(
    State(s): State<AppState>,
    ApiQuery(q): ApiQuery<ShutdownParams>,
) -> Result<StatusCode, ApiError> {
    if q.if_idle
        && s.builds.running_count().await
            + s.builds.queued_count().await?
            + s.reviews.running_count().await
            + s.reviews.queued_count().await?
            > 0
    {
        return Err(ApiError(
            ErrorBody::new(
                ErrorCode::Conflict,
                "builds or reviews are queued or running",
            )
            .with_hint("wait for them to finish, or stop the daemon with `vett daemon stop`"),
        ));
    }
    s.request_shutdown();
    Ok(StatusCode::ACCEPTED)
}

pub async fn notify_test(
    State(s): State<AppState>,
) -> Result<Json<vett_api::NotifyTestDto>, ApiError> {
    s.notify.test().await?;
    Ok(Json(vett_api::NotifyTestDto {
        sent: true,
        enabled: s
            .settings
            .flag(None, vett_core::notify::ENABLED_KEY)
            .await?,
    }))
}
