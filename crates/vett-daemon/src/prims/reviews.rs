//! Reviews: review requests, review runs (start, edit, post, cancel, delete, log) and guides.

use axum::Json;
use axum::extract::{Path, State};
use serde::{Deserialize, Serialize};
use vett_api::{
    CancelReviewReq, GuideChoiceDto, ListDto, PostReviewRequest, ReviewDraftDto, ReviewDto,
    ReviewGuidesDto, ReviewListParams, ReviewLogDto, ReviewLogParams, ReviewRequestDto,
    ReviewRequestsParams, StartReviewsRequest,
};
use vett_engine::{Cx, LuauType, PrimError, PrimitiveDef, primitive};

use super::authoring::ProjectSelector;
use super::builds::{RunKey, RunKeyWith};
use super::{Coverage, describe, state};
use crate::extract::{ApiJson, ApiJsonOrEmpty, ApiQuery};
use crate::routes::reviews as h;

pub const PRIMITIVES: &[PrimitiveDef] = &[
    REVIEW_REQUESTS,
    REVIEW_START,
    REVIEW_GUIDES,
    REVIEW_SET_GUIDE,
    REVIEW_FORGET_GUIDE,
    REVIEW_LIST,
    REVIEW_GET,
    REVIEW_EDIT_DRAFT,
    REVIEW_POST,
    REVIEW_CANCEL,
    REVIEW_DELETE,
    REVIEW_LOG,
];

pub const COVERAGE: &[(&str, Coverage)] = &[
    ("reviews::requests", Coverage::Primitive("review.requests")),
    (
        "reviews::requests_stream",
        Coverage::No("streams reach scripts as protocol events; `review.requests` pages"),
    ),
    ("reviews::start", Coverage::Primitive("review.start")),
    ("reviews::guides", Coverage::Primitive("review.guides")),
    (
        "reviews::set_guide",
        Coverage::Primitive("review.set_guide"),
    ),
    (
        "reviews::forget_guide",
        Coverage::Primitive("review.forget_guide"),
    ),
    ("reviews::list", Coverage::Primitive("review.list")),
    ("reviews::show", Coverage::Primitive("review.get")),
    (
        "reviews::edit_draft",
        Coverage::Primitive("review.edit_draft"),
    ),
    ("reviews::post", Coverage::Primitive("review.post")),
    ("reviews::cancel", Coverage::Primitive("review.cancel")),
    ("reviews::delete", Coverage::Primitive("review.delete")),
    ("reviews::log", Coverage::Primitive("review.log")),
];

/// A project's review-guide choice.
#[derive(Debug, Clone, Serialize, Deserialize, LuauType)]
pub struct GuideChoice {
    pub project: String,
    pub choice: GuideChoiceDto,
}

/// Pull requests waiting for the user's review.
#[primitive(ns = "review", caps = forge_read | store_read, effect = read, boxed)]
async fn review_requests(
    cx: &Cx,
    args: ReviewRequestsParams,
) -> Result<ListDto<ReviewRequestDto>, PrimError> {
    let Json(out) = h::requests(State(state(cx)?), ApiQuery(args)).await?;
    Ok(out)
}

/// Starts review agents on pull requests.
#[primitive(ns = "review", caps = agent | forge_read | store_write, effect = external, preview = start_preview, boxed)]
async fn review_start(cx: &Cx, args: StartReviewsRequest) -> Result<Vec<ReviewDto>, PrimError> {
    let Json(out) = h::start(State(state(cx)?), ApiJson(args)).await?;
    Ok(out)
}

#[allow(clippy::unused_async, reason = "previews are async by contract")]
async fn start_preview(
    _cx: &Cx,
    args: &StartReviewsRequest,
) -> Result<serde_json::Value, PrimError> {
    describe("review.start", args)
}

/// A project's review guides and which one reviews use.
#[primitive(ns = "review", caps = store_read | fs_read, effect = read)]
async fn review_guides(cx: &Cx, args: ProjectSelector) -> Result<ReviewGuidesDto, PrimError> {
    let Json(out) = h::guides(State(state(cx)?), Path(args.project)).await?;
    Ok(out)
}

/// Sets which review guide a project uses (`always` a path, or `never`).
#[primitive(ns = "review", caps = store_write, effect = write, preview = set_guide_preview)]
async fn review_set_guide(cx: &Cx, args: GuideChoice) -> Result<ReviewGuidesDto, PrimError> {
    let Json(out) =
        h::set_guide(State(state(cx)?), Path(args.project), ApiJson(args.choice)).await?;
    Ok(out)
}

#[allow(clippy::unused_async, reason = "previews are async by contract")]
async fn set_guide_preview(_cx: &Cx, args: &GuideChoice) -> Result<serde_json::Value, PrimError> {
    describe("review.set_guide", args)
}

/// Forgets a project's review-guide choice, so the next review asks again.
#[primitive(ns = "review", caps = store_write, effect = write, preview = forget_guide_preview)]
async fn review_forget_guide(cx: &Cx, args: ProjectSelector) -> Result<ReviewGuidesDto, PrimError> {
    let Json(out) = h::forget_guide(State(state(cx)?), Path(args.project)).await?;
    Ok(out)
}

#[allow(clippy::unused_async, reason = "previews are async by contract")]
async fn forget_guide_preview(
    _cx: &Cx,
    args: &ProjectSelector,
) -> Result<serde_json::Value, PrimError> {
    describe("review.forget_guide", args)
}

/// Review runs, filtered by state and project.
#[primitive(ns = "review", caps = store_read, effect = read)]
async fn review_list(cx: &Cx, args: ReviewListParams) -> Result<Vec<ReviewDto>, PrimError> {
    let Json(out) = h::list(State(state(cx)?), ApiQuery(args)).await?;
    Ok(out)
}

/// One review run.
#[primitive(ns = "review", caps = store_read, effect = read)]
async fn review_get(cx: &Cx, args: RunKey) -> Result<ReviewDto, PrimError> {
    let Json(out) = h::show(State(state(cx)?), Path(args.key)).await?;
    Ok(out)
}

/// Replaces a finished review's draft (verdict, summary, comments) before posting.
#[primitive(ns = "review", caps = store_write, effect = write, preview = edit_draft_preview, boxed)]
async fn review_edit_draft(
    cx: &Cx,
    args: RunKeyWith<ReviewDraftDto>,
) -> Result<ReviewDto, PrimError> {
    let Json(out) = h::edit_draft(State(state(cx)?), Path(args.key), ApiJson(args.body)).await?;
    Ok(out)
}

#[allow(clippy::unused_async, reason = "previews are async by contract")]
async fn edit_draft_preview(
    _cx: &Cx,
    args: &RunKeyWith<ReviewDraftDto>,
) -> Result<serde_json::Value, PrimError> {
    describe("review.edit_draft", args)
}

/// Posts a review's draft to its pull request.
#[primitive(ns = "review", caps = forge_write | store_write, effect = destructive, preview = post_preview, boxed)]
async fn review_post(cx: &Cx, args: RunKeyWith<PostReviewRequest>) -> Result<ReviewDto, PrimError> {
    let Json(out) = h::post(State(state(cx)?), Path(args.key), ApiJsonOrEmpty(args.body)).await?;
    Ok(out)
}

#[allow(clippy::unused_async, reason = "previews are async by contract")]
async fn post_preview(
    _cx: &Cx,
    args: &RunKeyWith<PostReviewRequest>,
) -> Result<serde_json::Value, PrimError> {
    describe("review.post", args)
}

/// Cancels a queued or running review.
#[primitive(ns = "review", caps = agent | store_write, effect = destructive, preview = cancel_preview, boxed)]
async fn review_cancel(cx: &Cx, args: RunKeyWith<CancelReviewReq>) -> Result<ReviewDto, PrimError> {
    let Json(out) = h::cancel(State(state(cx)?), Path(args.key), ApiJsonOrEmpty(args.body)).await?;
    Ok(out)
}

#[allow(clippy::unused_async, reason = "previews are async by contract")]
async fn cancel_preview(
    _cx: &Cx,
    args: &RunKeyWith<CancelReviewReq>,
) -> Result<serde_json::Value, PrimError> {
    describe("review.cancel", args)
}

/// Deletes a review run and its files.
#[primitive(ns = "review", caps = store_write, effect = destructive, preview = delete_preview, boxed)]
async fn review_delete(cx: &Cx, args: RunKey) -> Result<ReviewDto, PrimError> {
    let Json(out) = h::delete(State(state(cx)?), Path(args.key)).await?;
    Ok(out)
}

#[allow(clippy::unused_async, reason = "previews are async by contract")]
async fn delete_preview(_cx: &Cx, args: &RunKey) -> Result<serde_json::Value, PrimError> {
    describe("review.delete", args)
}

/// A chunk of a review agent's log from `offset`, at most `max` bytes (capped by the daemon).
#[primitive(ns = "review", caps = store_read, effect = read)]
async fn review_log(cx: &Cx, args: RunKeyWith<ReviewLogParams>) -> Result<ReviewLogDto, PrimError> {
    let Json(out) = h::log(State(state(cx)?), Path(args.key), ApiQuery(args.body)).await?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guide_choice_shape() {
        let g: GuideChoice = serde_json::from_value(serde_json::json!({
            "project": "p", "choice": {"mode": "always", "path": "REVIEW.md"}
        }))
        .unwrap();
        assert!(matches!(g.choice, GuideChoiceDto::Always { ref path } if path == "REVIEW.md"));
        super::super::tasks::luau_compiles::<GuideChoice>();
        super::super::tasks::luau_compiles::<RunKeyWith<ReviewDraftDto>>();
        super::super::tasks::luau_compiles::<RunKeyWith<PostReviewRequest>>();
    }
}
