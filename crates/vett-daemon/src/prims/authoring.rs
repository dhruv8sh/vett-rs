//! Authoring: draft and create pull requests and issues, draft release notes, read boards.
//! Drafts ask the writing agent (and spend tokens), so they count as external; creating
//! publishes to the forge.

use axum::Json;
use axum::extract::{Path, State};
use serde::{Deserialize, Serialize};
use vett_api::{
    BoardDto, CreateIssueReq, CreatePrReq, IssueCreatedDto, IssueDraftDto, IssueDraftReq,
    PrCreatedDto, PrDraftDto, PrDraftReq, ReleaseNotesDto, ReleaseNotesReq,
};
use vett_engine::{Cx, LuauType, PrimError, PrimitiveDef, primitive};

use super::tasks::TaskKeyWith;
use super::{Coverage, describe, state};
use crate::extract::{ApiJson, ApiQuery};
use crate::routes::authoring as h;

pub const PRIMITIVES: &[PrimitiveDef] = &[
    PR_DRAFT,
    PR_CREATE,
    ISSUE_DRAFT,
    RELEASE_DRAFT_NOTES,
    ISSUE_CREATE,
    BOARD_GET,
];

pub const COVERAGE: &[(&str, Coverage)] = &[
    ("authoring::pr_draft", Coverage::Primitive("pr.draft")),
    ("authoring::create_pr", Coverage::Primitive("pr.create")),
    ("authoring::issue_draft", Coverage::Primitive("issue.draft")),
    (
        "authoring::release_notes",
        Coverage::Primitive("release.draft_notes"),
    ),
    (
        "authoring::create_issue",
        Coverage::Primitive("issue.create"),
    ),
    ("authoring::board", Coverage::Primitive("board.get")),
];

/// A project, by name, id, root path or `owner/repo`.
#[derive(Debug, Clone, Serialize, Deserialize, LuauType)]
pub struct ProjectSelector {
    pub project: String,
}

/// Drafts a pull request for a task's branch: title and body, written by the agent unless given.
#[primitive(ns = "pr", name = "draft", caps = agent | store_read | vcs_read | forge_read, effect = external, preview = pr_draft_preview, boxed)]
async fn pr_draft(cx: &Cx, args: TaskKeyWith<PrDraftReq>) -> Result<PrDraftDto, PrimError> {
    let Json(out) = h::pr_draft(
        State(state(cx)?),
        Path(args.key),
        ApiQuery(args.query),
        ApiJson(args.body),
    )
    .await?;
    Ok(out)
}

#[allow(clippy::unused_async, reason = "previews are async by contract")]
async fn pr_draft_preview(
    _cx: &Cx,
    args: &TaskKeyWith<PrDraftReq>,
) -> Result<serde_json::Value, PrimError> {
    describe("pr.draft", args)
}

/// Pushes a task's branch and opens its pull request.
#[primitive(ns = "pr", name = "create", caps = forge_write | vcs_write | store_write, effect = destructive, preview = pr_create_preview, boxed)]
async fn pr_create(cx: &Cx, args: TaskKeyWith<CreatePrReq>) -> Result<PrCreatedDto, PrimError> {
    let Json(out) = h::create_pr(
        State(state(cx)?),
        Path(args.key),
        ApiQuery(args.query),
        ApiJson(args.body),
    )
    .await?;
    Ok(out)
}

/// `pr.draft` would ask the agent (and spend tokens), so the preview only describes the call.
#[allow(clippy::unused_async, reason = "previews are async by contract")]
async fn pr_create_preview(
    _cx: &Cx,
    args: &TaskKeyWith<CreatePrReq>,
) -> Result<serde_json::Value, PrimError> {
    describe("pr.create", args)
}

/// Drafts an issue from a description or a review finding.
#[primitive(ns = "issue", name = "draft", caps = agent | store_read | forge_read, effect = external, preview = issue_draft_preview, boxed)]
async fn issue_draft(cx: &Cx, args: IssueDraftReq) -> Result<IssueDraftDto, PrimError> {
    let Json(out) = h::issue_draft(State(state(cx)?), ApiJson(args)).await?;
    Ok(out)
}

#[allow(clippy::unused_async, reason = "previews are async by contract")]
async fn issue_draft_preview(
    _cx: &Cx,
    args: &IssueDraftReq,
) -> Result<serde_json::Value, PrimError> {
    describe("issue.draft", args)
}

/// Drafts release notes from a milestone's closed issues and merged pull requests.
#[primitive(ns = "release", name = "draft_notes", caps = agent | store_read | forge_read, effect = external, preview = release_notes_preview, boxed)]
async fn release_draft_notes(cx: &Cx, args: ReleaseNotesReq) -> Result<ReleaseNotesDto, PrimError> {
    let Json(out) = h::release_notes(State(state(cx)?), ApiJson(args)).await?;
    Ok(out)
}

#[allow(clippy::unused_async, reason = "previews are async by contract")]
async fn release_notes_preview(
    _cx: &Cx,
    args: &ReleaseNotesReq,
) -> Result<serde_json::Value, PrimError> {
    describe("release.draft_notes", args)
}

/// Opens an issue on the forge.
#[primitive(ns = "issue", name = "create", caps = forge_write | store_write, effect = destructive, preview = issue_create_preview, boxed)]
async fn issue_create(cx: &Cx, args: CreateIssueReq) -> Result<IssueCreatedDto, PrimError> {
    let Json(out) = h::create_issue(State(state(cx)?), ApiJson(args)).await?;
    Ok(out)
}

#[allow(clippy::unused_async, reason = "previews are async by contract")]
async fn issue_create_preview(
    _cx: &Cx,
    args: &CreateIssueReq,
) -> Result<serde_json::Value, PrimError> {
    describe("issue.create", args)
}

/// A project's board: its columns and the issues in them.
#[primitive(ns = "board", name = "get", caps = forge_read | store_read, effect = read, boxed)]
async fn board_get(cx: &Cx, args: ProjectSelector) -> Result<BoardDto, PrimError> {
    let Json(out) = h::board(State(state(cx)?), Path(args.project)).await?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pr_create_args_are_flat() {
        let a: TaskKeyWith<CreatePrReq> =
            serde_json::from_value(serde_json::json!({"key": "t", "title": "Fix", "draft": true}))
                .unwrap();
        assert_eq!((a.key.as_str(), a.body.title.as_str()), ("t", "Fix"));
        assert!(a.body.draft && a.query.project.is_none());
        super::super::tasks::luau_compiles::<TaskKeyWith<CreatePrReq>>();
        super::super::tasks::luau_compiles::<ProjectSelector>();
    }
}
