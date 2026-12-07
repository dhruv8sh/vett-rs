use std::collections::HashMap;
use std::time::Duration;

use axum::Json;
use axum::extract::{Path as UrlPath, State};
use vett_api::{
    CancelReviewReq, GuideChoiceDto, ListDto, PostReviewRequest, ReviewDraftDto, ReviewDto,
    ReviewGuidesDto, ReviewListParams, ReviewLogDto, ReviewLogParams, ReviewRequestDto,
    ReviewRequestsParams, StartReviewsRequest,
};
use vett_core::error::CoreError;
use vett_core::ids::ProjectId;
use vett_core::project::Project;
use vett_core::review::{ReviewRun, ReviewState};
use vett_core::services::reviews::{GuidePlan, StartReview};
use vett_core::settings::ProfileOverride;

use super::builds::{DEFAULT_CHUNK, MAX_CHUNK, MIN_CHUNK, decode_chunk, read_from};
use crate::convert;
use crate::error::ApiError;
use crate::extract::{ApiJson, ApiJsonOrEmpty, ApiQuery};
use crate::state::AppState;

/// `requests` marks each PR with the newest run of its head among this many newest reviews.
const RECENT_REVIEWS: u32 = 500;

pub async fn requests(
    State(s): State<AppState>,
    ApiQuery(q): ApiQuery<ReviewRequestsParams>,
) -> Result<Json<ListDto<ReviewRequestDto>>, ApiError> {
    let project = match q.project.as_deref() {
        Some(selector) => Some(find_project(&s, selector).await?.id),
        None => None,
    };
    let listing = s.reviews.requests(project).await?;
    // Newest first, so the first match is the newest run of that head.
    let recent = s.reviews.list(&[], RECENT_REVIEWS).await?;
    Ok(Json(convert::listing(listing, |(project, request)| {
        let review = recent.iter().find(|r| {
            r.repo == request.repo && r.number == request.number && r.head_sha == request.head_sha
        });
        convert::review_request(&project, request, review)
    })))
}

pub async fn start(
    State(s): State<AppState>,
    ApiJson(req): ApiJson<StartReviewsRequest>,
) -> Result<Json<Vec<ReviewDto>>, ApiError> {
    let profile = ProfileOverride {
        agent: req.agent.clone(),
        model: req.model.clone(),
        effort: req.effort.clone(),
    };
    if req.pending {
        if !req.prs.is_empty() {
            return Err(ApiError::invalid(
                "name pull requests or ask for the pending ones, not both",
            ));
        }
        if req.agents.is_some() {
            return Err(ApiError::invalid(
                "`agents` only applies to named pull requests, not the pending ones",
            ));
        }
    } else if req.older_than_secs.is_some() || req.project.is_some() {
        return Err(ApiError::invalid(
            "`older_than_secs` and `project` only apply with `pending`",
        ));
    } else if req.prs.is_empty() {
        return Err(ApiError::invalid("no pull requests to review"));
    }
    // A missing agent fails the request rather than every review it would queue.
    s.agent.locate()?;
    let mut guides = GuidePlan::all(convert::guide_selection(req.guide));
    guides.request = convert::selection_request(req.selection)?;
    for (selector, selection) in req.guides {
        let project = find_project(&s, &selector).await?;
        guides
            .projects
            .insert(project.id, convert::guide_selection(selection));
    }
    let priority = req.priority.as_deref().map(convert::priority).transpose()?;
    let runs = if req.pending {
        let project = match req.project.as_deref() {
            Some(selector) => Some(find_project(&s, selector).await?.id),
            None => None,
        };
        s.reviews
            .start_pending(
                project,
                req.older_than_secs.map(Duration::from_secs),
                &profile,
                &guides,
                priority,
                req.force_over_cap,
            )
            .await?
    } else {
        let mut items = Vec::with_capacity(req.prs.len());
        for pr in &req.prs {
            items.push((find_project(&s, &pr.project).await?.id, pr.number));
        }
        s.reviews
            .start(StartReview {
                items,
                profile,
                guides,
                priority,
                force_over_cap: req.force_over_cap,
                agents: req.agents,
            })
            .await?
    };
    s.pump_reviews();
    dtos(&s, &runs).await.map(Json)
}

/// `GET /v1/projects/{selector}/review-guides`.
pub async fn guides(
    State(s): State<AppState>,
    UrlPath(selector): UrlPath<String>,
) -> Result<Json<ReviewGuidesDto>, ApiError> {
    let project = find_project(&s, &selector).await?;
    Ok(Json(convert::guides(&s.reviews.guides(project.id).await?)))
}

/// `PUT /v1/projects/{selector}/review-guide`: an `always` path is validated (it must be a
/// readable guide in the project's clone) and stored relative to the project root.
pub async fn set_guide(
    State(s): State<AppState>,
    UrlPath(selector): UrlPath<String>,
    ApiJson(choice): ApiJson<GuideChoiceDto>,
) -> Result<Json<ReviewGuidesDto>, ApiError> {
    let project = find_project(&s, &selector).await?;
    let info = s
        .reviews
        .remember_guide(project.id, convert::guide_choice_from(choice))
        .await?;
    Ok(Json(convert::guides(&info)))
}

/// `DELETE /v1/projects/{selector}/review-guide`: the next start asks again.
pub async fn forget_guide(
    State(s): State<AppState>,
    UrlPath(selector): UrlPath<String>,
) -> Result<Json<ReviewGuidesDto>, ApiError> {
    let project = find_project(&s, &selector).await?;
    Ok(Json(convert::guides(
        &s.reviews.forget_guide(project.id).await?,
    )))
}

pub async fn list(
    State(s): State<AppState>,
    ApiQuery(q): ApiQuery<ReviewListParams>,
) -> Result<Json<Vec<ReviewDto>>, ApiError> {
    let states = match q.state.as_deref() {
        None => Vec::new(),
        Some(list) => list
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| {
                s.parse::<ReviewState>()
                    .map_err(|e| ApiError::invalid(e.to_string()))
            })
            .collect::<Result<Vec<_>, _>>()?,
    };
    let limit = q.limit.clamp(1, 500);
    let runs = match q.project.as_deref() {
        None => s.reviews.list(&states, limit).await?,
        Some(selector) => {
            let project = find_project(&s, selector).await?.id;
            let mut runs = s.reviews.list(&states, 500).await?;
            runs.retain(|r| r.project == project);
            runs.truncate(limit as usize);
            runs
        }
    };
    dtos(&s, &runs).await.map(Json)
}

pub async fn show(
    State(s): State<AppState>,
    UrlPath(key): UrlPath<String>,
) -> Result<Json<ReviewDto>, ApiError> {
    let run = s.reviews.resolve(&key).await?;
    one(&s, &run).await.map(Json)
}

pub async fn edit_draft(
    State(s): State<AppState>,
    UrlPath(key): UrlPath<String>,
    ApiJson(draft): ApiJson<ReviewDraftDto>,
) -> Result<Json<ReviewDto>, ApiError> {
    let draft = convert::draft_from(draft)?;
    let run = s.reviews.resolve(&key).await?;
    let run = s.reviews.edit_draft(run.id, draft).await?;
    one(&s, &run).await.map(Json)
}

pub async fn post(
    State(s): State<AppState>,
    UrlPath(key): UrlPath<String>,
    ApiJsonOrEmpty(req): ApiJsonOrEmpty<PostReviewRequest>,
) -> Result<Json<ReviewDto>, ApiError> {
    let run = s.reviews.resolve(&key).await?;
    let expected = req.expected_draft.map(convert::draft_from).transpose()?;
    let run = s.reviews.post(run.id, req.allow_stale, expected).await?;
    one(&s, &run).await.map(Json)
}

pub async fn cancel(
    State(s): State<AppState>,
    UrlPath(key): UrlPath<String>,
    ApiJsonOrEmpty(req): ApiJsonOrEmpty<CancelReviewReq>,
) -> Result<Json<ReviewDto>, ApiError> {
    let run = s.reviews.resolve(&key).await?;
    let reason = req.reason.unwrap_or_else(|| "cancelled".to_string());
    let run = s.reviews.cancel(run.id, reason).await?;
    one(&s, &run).await.map(Json)
}

/// Removes an ended review run (drafted, posted, failed or cancelled) and its agent log;
/// answers with the run as it was.
pub async fn delete(
    State(s): State<AppState>,
    UrlPath(key): UrlPath<String>,
) -> Result<Json<ReviewDto>, ApiError> {
    let run = s.reviews.resolve(&key).await?;
    let gone = s.reviews.delete(run.id).await?;
    let dto = one(&s, &gone).await?;
    // Best effort: a missing log is fine.
    let _ = tokio::fs::remove_file(s.reviews.paths().log(gone.id)).await;
    Ok(Json(dto))
}

pub async fn log(
    State(s): State<AppState>,
    UrlPath(key): UrlPath<String>,
    ApiQuery(q): ApiQuery<ReviewLogParams>,
) -> Result<Json<ReviewLogDto>, ApiError> {
    // Read the state before the file: if the agent had finished, everything is on disk.
    let run = s.reviews.resolve(&key).await?;
    let finished = !matches!(run.state, ReviewState::Queued | ReviewState::Running);
    let max = q.max.unwrap_or(DEFAULT_CHUNK).clamp(MIN_CHUNK, MAX_CHUNK);
    let bytes = read_from(&s.reviews.paths().log(run.id), q.offset, max).await?;
    let eof = finished && bytes.len() < max as usize;
    let (data, used) = decode_chunk(&bytes, eof);
    Ok(Json(ReviewLogDto {
        offset: q.offset,
        next_offset: q.offset + used as u64,
        data,
        finished,
        state: run.state.as_str().to_string(),
    }))
}

/// A project by name, id or root path, else by its `owner/repo` slug (matched
/// case-insensitively, like GitHub does). A slug that several projects share is
/// `Invalid`, naming them.
pub(crate) async fn find_project(s: &AppState, selector: &str) -> Result<Project, ApiError> {
    match s.projects.find(selector).await {
        Err(CoreError::NotFound { what }) => {
            let mut matches: Vec<Project> = s
                .projects
                .list()
                .await?
                .into_iter()
                .filter(|p| p.repo.to_string().eq_ignore_ascii_case(selector))
                .collect();
            matches.sort_by(|a, b| a.name.cmp(&b.name));
            match matches.len() {
                0 => Err(CoreError::NotFound { what }.into()),
                1 => Ok(matches.remove(0)),
                _ => {
                    let names: Vec<&str> = matches.iter().map(|p| p.name.as_str()).collect();
                    Err(CoreError::Invalid {
                        message: format!(
                            "{selector} is registered as several projects: {}",
                            names.join(", ")
                        ),
                        hint: Some("name the project instead".to_string()),
                    }
                    .into())
                }
            }
        }
        other => Ok(other?),
    }
}

async fn one(s: &AppState, run: &ReviewRun) -> Result<ReviewDto, ApiError> {
    Ok(dtos(s, std::slice::from_ref(run)).await?.remove(0))
}

async fn dtos(s: &AppState, runs: &[ReviewRun]) -> Result<Vec<ReviewDto>, ApiError> {
    let names: HashMap<ProjectId, String> = s
        .projects
        .list()
        .await?
        .into_iter()
        .map(|p| (p.id, p.name))
        .collect();
    Ok(runs
        .iter()
        .map(|r| {
            // A removed project's reviews keep showing, under its id.
            let project = names
                .get(&r.project)
                .cloned()
                .unwrap_or_else(|| r.project.to_string());
            convert::review(r, &project, &s.reviews.paths().log(r.id))
        })
        .collect())
}
