//! Agent cost totals and the daily cap.

use axum::Json;
use axum::extract::State;
use vett_api::{
    CostCapDto, CostDayDto, CostParams, CostReportDto, CostRowDto, CostSummaryDto,
    CostSummaryParams,
};
use vett_core::cost::{self, CostGroup, CostRow};
use vett_core::ids::ProjectId;
use vett_core::services::costs::{CapStatus, only};

use super::reviews::find_project;
use crate::error::ApiError;
use crate::extract::ApiQuery;
use crate::state::AppState;

fn row(r: &CostRow) -> CostRowDto {
    CostRowDto {
        key: r.key.clone(),
        calls: r.calls,
        cost_usd: cost::usd(r.cost_micros),
        input_tokens: r.input_tokens,
        output_tokens: r.output_tokens,
        cache_read_tokens: r.cache_read_tokens,
        cache_write_tokens: r.cache_write_tokens,
    }
}

fn cap(c: &CapStatus) -> CostCapDto {
    CostCapDto {
        cap_usd: c.cap_micros.map(cost::usd),
        spent_usd: cost::usd(c.spent_micros),
        level: c.level.as_str().to_string(),
        scope: if c.project_cap { "project" } else { "global" }.to_string(),
    }
}

/// The ids of `projects` (comma-separated) when it names any, else of `project`; empty: all.
async fn project_ids(
    s: &AppState,
    project: Option<&str>,
    projects: Option<&str>,
) -> Result<Vec<ProjectId>, ApiError> {
    if let Some(found) = super::selected_projects(s, projects).await? {
        return Ok(found.into_iter().map(|p| p.id).collect());
    }
    Ok(match project {
        Some(selector) => vec![find_project(s, selector).await?.id],
        None => Vec::new(),
    })
}

/// `GET /v1/costs`.
pub async fn report(
    State(s): State<AppState>,
    ApiQuery(q): ApiQuery<CostParams>,
) -> Result<Json<CostReportDto>, ApiError> {
    let projects = project_ids(&s, q.project.as_deref(), q.projects.as_deref()).await?;
    let by = match q.by.as_deref() {
        None => CostGroup::Action,
        Some(b) => CostGroup::parse(b).ok_or_else(|| {
            ApiError::usage(format!(
                "`{b}` is not one of {}",
                vett_api::COST_GROUPS.join(", ")
            ))
        })?,
    };
    let since = s.costs.since(q.since.as_deref().unwrap_or("today"))?;
    let report = s.costs.report(since, &projects, by).await?;
    let status = s.costs.status(only(&projects)).await?;
    Ok(Json(CostReportDto {
        since: report.since.to_string(),
        by: by.as_str().to_string(),
        rows: report.rows.iter().map(row).collect(),
        total: row(&report.total),
        cap: cap(&status),
        note: cost::UNTRACKED_NOTE.to_string(),
    }))
}

/// `GET /v1/costs/summary`.
pub async fn summary(
    State(s): State<AppState>,
    ApiQuery(q): ApiQuery<CostSummaryParams>,
) -> Result<Json<CostSummaryDto>, ApiError> {
    let projects = project_ids(&s, q.project.as_deref(), q.projects.as_deref()).await?;
    let sum = s.costs.summary(&projects).await?;
    Ok(Json(CostSummaryDto {
        today: sum.today.iter().map(row).collect(),
        today_total: row(&sum.today_total),
        week: sum.week.iter().map(row).collect(),
        week_total: row(&sum.week_total),
        daily: sum
            .daily
            .iter()
            .map(|(day, micros)| CostDayDto {
                day: day.clone(),
                cost_usd: cost::usd(*micros),
            })
            .collect(),
        cap: cap(&sum.cap),
        note: cost::UNTRACKED_NOTE.to_string(),
    }))
}
