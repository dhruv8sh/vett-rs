//! Forge primitives: pull requests, issues, workflow runs, labels, milestones listings, project boards and
//! the issue graph. Each calls the REST handler with extractors built from its arguments.
#![allow(
    clippy::unused_async,
    reason = "the primitive contract wants previews as async fns"
)]

use axum::Json;
use axum::extract::{Path, State};
use vett_api::{
    AddAssigneesReq, BoardViewsDto, CiJobsDto, CiJobsParams, CiLogDto, CiLogParams, CiRerunReq,
    CiRunsParams, CommentDto, CommentReq, CreateLabelReq, EditLabelsReq, ForgeItemDto,
    ForgeMetaParams, IssueDto, IssueGraphDto, IssueGraphParams, IssuePlanDto, IssueShowDto,
    IssueShowParams, ItemUpdateDto, LabelDto, ListDto, ListParams, MergePrReq, MergedPrDto,
    MilestoneDto, MilestoneItemsParams, PullRequestDto, SetBlockedByReq, SetDraftReq,
    SetMilestoneReq, SetParentReq, SetStatusReq, ViewItemsDto, ViewItemsParams, WorkflowRunDto,
};
use vett_engine::{Cx, PrimError, PrimitiveDef, primitive};

use super::{Coverage, describe, state};
use crate::extract::{ApiJson, ApiQuery};
use crate::routes::forge as h;
use crate::routes::issue_graph as g;

pub const PRIMITIVES: &[PrimitiveDef] = &[
    PR_LIST,
    ISSUE_LIST,
    ISSUE_GET,
    MILESTONE_LIST,
    LABEL_LIST,
    MILESTONE_ITEMS,
    BOARD_VIEWS,
    BOARD_VIEW_ITEMS,
    CI_RUNS,
    CI_JOBS,
    CI_LOG,
    CI_RERUN_FAILED,
    FORGE_SET_MILESTONE,
    PR_SET_DRAFT,
    PR_MERGE,
    FORGE_EDIT_LABELS,
    LABEL_CREATE,
    ISSUE_SET_PARENT,
    ISSUE_SET_BLOCKED_BY,
    FORGE_ADD_ASSIGNEES,
    FORGE_COMMENT,
    FORGE_SET_STATUS,
    ISSUE_GRAPH,
    ISSUE_PLAN,
];

pub const COVERAGE: &[(&str, Coverage)] = &[
    ("forge::prs", Coverage::Primitive("pr.list")),
    (
        "forge::prs_stream",
        Coverage::No("streams reach packages as protocol events"),
    ),
    ("forge::issues", Coverage::Primitive("issue.list")),
    ("forge::issue", Coverage::Primitive("issue.get")),
    ("forge::milestones", Coverage::Primitive("milestone.list")),
    ("forge::labels", Coverage::Primitive("label.list")),
    (
        "forge::milestone_items",
        Coverage::Primitive("milestone.items"),
    ),
    ("forge::project_views", Coverage::Primitive("board.views")),
    (
        "forge::project_view_items",
        Coverage::Primitive("board.view_items"),
    ),
    ("forge::ci_runs", Coverage::Primitive("ci.runs")),
    ("forge::ci_jobs", Coverage::Primitive("ci.jobs")),
    ("forge::ci_log", Coverage::Primitive("ci.log")),
    (
        "forge::ci_rerun_failed",
        Coverage::Primitive("ci.rerun_failed"),
    ),
    (
        "forge::set_milestone",
        Coverage::Primitive("forge.set_milestone"),
    ),
    ("forge::set_pr_draft", Coverage::Primitive("pr.set_draft")),
    ("forge::merge_pr", Coverage::Primitive("pr.merge")),
    (
        "forge::edit_labels",
        Coverage::Primitive("forge.edit_labels"),
    ),
    ("forge::create_label", Coverage::Primitive("label.create")),
    ("forge::set_parent", Coverage::Primitive("issue.set_parent")),
    (
        "forge::set_blocked_by",
        Coverage::Primitive("issue.set_blocked_by"),
    ),
    (
        "forge::add_assignees",
        Coverage::Primitive("forge.add_assignees"),
    ),
    ("forge::comment", Coverage::Primitive("forge.comment")),
    ("forge::set_status", Coverage::Primitive("forge.set_status")),
    ("issue_graph::graph", Coverage::Primitive("issue.graph")),
    ("issue_graph::plan", Coverage::Primitive("issue.plan")),
];

/// An issue or pull request `number` of `repo` (`owner/name`), with the request's fields.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ItemArgs<B> {
    /// `owner/name`.
    pub repo: String,
    pub number: u64,
    #[serde(flatten)]
    pub body: B,
}

/// The path parameters of the item routes: owner, name, number.
type ItemPath = Path<(String, String, u64)>;

impl<B: Clone> ItemArgs<B> {
    /// The handler's path parameters and body.
    fn split(&self) -> Result<(ItemPath, ApiJson<B>), PrimError> {
        let (owner, name) = self
            .repo
            .split_once('/')
            .filter(|(o, n)| !o.is_empty() && !n.is_empty() && !n.contains('/'))
            .ok_or_else(|| {
                PrimError::invalid_args(format!("repo `{}` is not `owner/name`", self.repo))
            })?;
        Ok((
            Path((owner.to_string(), name.to_string(), self.number)),
            ApiJson(self.body.clone()),
        ))
    }
}

/// Open or closed pull requests of the projects in scope.
#[primitive(ns = "pr", caps = forge_read, effect = read, boxed)]
async fn pr_list(cx: &Cx, args: ListParams) -> Result<ListDto<PullRequestDto>, PrimError> {
    let Json(out) = h::prs(State(state(cx)?), ApiQuery(args)).await?;
    Ok(out)
}

/// Open or closed issues of the projects in scope.
#[primitive(ns = "issue", caps = forge_read, effect = read, boxed)]
async fn issue_list(cx: &Cx, args: ListParams) -> Result<ListDto<IssueDto>, PrimError> {
    let Json(out) = h::issues(State(state(cx)?), ApiQuery(args)).await?;
    Ok(out)
}

/// One issue with its description and comments.
#[primitive(ns = "issue", caps = forge_read, effect = read, boxed)]
async fn issue_get(cx: &Cx, args: IssueShowParams) -> Result<IssueShowDto, PrimError> {
    let Json(out) = h::issue(State(state(cx)?), ApiQuery(args)).await?;
    Ok(out)
}

/// Milestones of the repositories in scope, with their open high-priority counts.
#[primitive(ns = "milestone", caps = forge_read, effect = read, boxed)]
async fn milestone_list(
    cx: &Cx,
    args: ForgeMetaParams,
) -> Result<ListDto<MilestoneDto>, PrimError> {
    let Json(out) = h::milestones(State(state(cx)?), ApiQuery(args)).await?;
    Ok(out)
}

/// Labels of the repositories in scope.
#[primitive(ns = "label", caps = forge_read, effect = read, boxed)]
async fn label_list(cx: &Cx, args: ForgeMetaParams) -> Result<ListDto<LabelDto>, PrimError> {
    let Json(out) = h::labels(State(state(cx)?), ApiQuery(args)).await?;
    Ok(out)
}

/// Issues and pull requests of one milestone.
#[primitive(ns = "milestone", caps = forge_read, effect = read, boxed)]
async fn milestone_items(
    cx: &Cx,
    args: MilestoneItemsParams,
) -> Result<ListDto<ForgeItemDto>, PrimError> {
    let Json(out) = h::milestone_items(State(state(cx)?), ApiQuery(args)).await?;
    Ok(out)
}

/// Project boards of the repositories in scope, with their views.
#[primitive(ns = "board", caps = forge_read, effect = read, boxed)]
async fn board_views(cx: &Cx, args: ForgeMetaParams) -> Result<ListDto<BoardViewsDto>, PrimError> {
    let Json(out) = h::project_views(State(state(cx)?), ApiQuery(args)).await?;
    Ok(out)
}

/// The items of one view of a project board.
#[primitive(ns = "board", caps = forge_read, effect = read, boxed)]
async fn board_view_items(cx: &Cx, args: ViewItemsParams) -> Result<ViewItemsDto, PrimError> {
    let Json(out) = h::project_view_items(State(state(cx)?), ApiQuery(args)).await?;
    Ok(out)
}

/// The newest GitHub Actions runs of the repositories in scope.
#[primitive(ns = "ci", caps = forge_read, effect = read, boxed)]
async fn ci_runs(cx: &Cx, args: CiRunsParams) -> Result<ListDto<WorkflowRunDto>, PrimError> {
    let Json(out) = h::ci_runs(State(state(cx)?), ApiQuery(args)).await?;
    Ok(out)
}

/// The jobs of a workflow run, with their steps.
#[primitive(ns = "ci", caps = forge_read, effect = read, boxed)]
async fn ci_jobs(cx: &Cx, args: CiJobsParams) -> Result<CiJobsDto, PrimError> {
    let Json(out) = h::ci_jobs(State(state(cx)?), ApiQuery(args)).await?;
    Ok(out)
}

/// The end of a finished job's log, as plain text.
#[primitive(ns = "ci", caps = forge_read, effect = read, boxed)]
async fn ci_log(cx: &Cx, args: CiLogParams) -> Result<CiLogDto, PrimError> {
    let Json(out) = h::ci_log(State(state(cx)?), ApiQuery(args)).await?;
    Ok(out)
}

/// Runs the failed jobs of a workflow run again.
#[primitive(ns = "ci", caps = forge_write, effect = write, preview = rerun_failed_preview, boxed)]
async fn ci_rerun_failed(cx: &Cx, args: CiRerunReq) -> Result<CiRerunReq, PrimError> {
    let Json(out) = h::ci_rerun_failed(State(state(cx)?), ApiJson(args)).await?;
    Ok(out)
}

async fn rerun_failed_preview(_cx: &Cx, args: &CiRerunReq) -> Result<serde_json::Value, PrimError> {
    describe("ci.rerun_failed", args)
}

/// Puts an issue or pull request in a milestone, or takes it out (`milestone = nil`).
#[primitive(ns = "forge", caps = forge_write, effect = write, preview = set_milestone_preview, boxed)]
async fn forge_set_milestone(
    cx: &Cx,
    args: ItemArgs<SetMilestoneReq>,
) -> Result<ItemUpdateDto, PrimError> {
    let (path, body) = args.split()?;
    let Json(out) = h::set_milestone(State(state(cx)?), path, body).await?;
    Ok(out)
}

async fn set_milestone_preview(
    _cx: &Cx,
    args: &ItemArgs<SetMilestoneReq>,
) -> Result<serde_json::Value, PrimError> {
    describe("forge.set_milestone", args)
}

/// Marks a pull request a draft (`draft = true`) or ready for review.
#[primitive(ns = "pr", caps = forge_write, effect = write, preview = set_draft_preview, boxed)]
async fn pr_set_draft(cx: &Cx, args: ItemArgs<SetDraftReq>) -> Result<ItemUpdateDto, PrimError> {
    let (path, body) = args.split()?;
    let Json(out) = h::set_pr_draft(State(state(cx)?), path, body).await?;
    Ok(out)
}

async fn set_draft_preview(
    _cx: &Cx,
    args: &ItemArgs<SetDraftReq>,
) -> Result<serde_json::Value, PrimError> {
    describe("pr.set_draft", args)
}

/// Merges a pull request (and its stack, with `stack`) and moves its task to `done`.
#[primitive(ns = "pr", caps = forge_write | store_write, effect = destructive, preview = merge_preview, boxed)]
async fn pr_merge(cx: &Cx, args: ItemArgs<MergePrReq>) -> Result<MergedPrDto, PrimError> {
    let (path, body) = args.split()?;
    let Json(out) = h::merge_pr(State(state(cx)?), path, body).await?;
    Ok(out)
}

/// The merge request with `dry_run` set: checks and reports, merges nothing.
fn merge_dry_run(args: &ItemArgs<MergePrReq>) -> ItemArgs<MergePrReq> {
    ItemArgs {
        body: MergePrReq {
            dry_run: true,
            ..args.body.clone()
        },
        ..args.clone()
    }
}

async fn merge_preview(cx: &Cx, args: &ItemArgs<MergePrReq>) -> Result<MergedPrDto, PrimError> {
    let (path, body) = merge_dry_run(args).split()?;
    let Json(out) = h::merge_pr(State(state(cx)?), path, body).await?;
    Ok(out)
}

/// Adds and removes existing labels on an issue or pull request.
#[primitive(ns = "forge", caps = forge_write, effect = write, preview = edit_labels_preview, boxed)]
async fn forge_edit_labels(
    cx: &Cx,
    args: ItemArgs<EditLabelsReq>,
) -> Result<ItemUpdateDto, PrimError> {
    let (path, body) = args.split()?;
    let Json(out) = h::edit_labels(State(state(cx)?), path, body).await?;
    Ok(out)
}

async fn edit_labels_preview(
    _cx: &Cx,
    args: &ItemArgs<EditLabelsReq>,
) -> Result<serde_json::Value, PrimError> {
    describe("forge.edit_labels", args)
}

/// Creates a label in a repository.
#[primitive(ns = "label", caps = forge_write, effect = write, preview = create_label_preview, boxed)]
async fn label_create(cx: &Cx, args: CreateLabelReq) -> Result<LabelDto, PrimError> {
    let Json(out) = h::create_label(State(state(cx)?), ApiJson(args)).await?;
    Ok(out)
}

async fn create_label_preview(
    _cx: &Cx,
    args: &CreateLabelReq,
) -> Result<serde_json::Value, PrimError> {
    describe("label.create", args)
}

/// Makes an issue a sub-issue of `parent`, or of none (`parent = nil`).
#[primitive(ns = "issue", caps = forge_write, effect = write, preview = set_parent_preview, boxed)]
async fn issue_set_parent(
    cx: &Cx,
    args: ItemArgs<SetParentReq>,
) -> Result<ItemUpdateDto, PrimError> {
    let (path, body) = args.split()?;
    let Json(out) = h::set_parent(State(state(cx)?), path, body).await?;
    Ok(out)
}

async fn set_parent_preview(
    _cx: &Cx,
    args: &ItemArgs<SetParentReq>,
) -> Result<serde_json::Value, PrimError> {
    describe("issue.set_parent", args)
}

/// Marks an issue blocked by issue `by` (`blocked = true`), or no longer.
#[primitive(ns = "issue", caps = forge_write, effect = write, preview = set_blocked_by_preview, boxed)]
async fn issue_set_blocked_by(
    cx: &Cx,
    args: ItemArgs<SetBlockedByReq>,
) -> Result<ItemUpdateDto, PrimError> {
    let (path, body) = args.split()?;
    let Json(out) = h::set_blocked_by(State(state(cx)?), path, body).await?;
    Ok(out)
}

async fn set_blocked_by_preview(
    _cx: &Cx,
    args: &ItemArgs<SetBlockedByReq>,
) -> Result<serde_json::Value, PrimError> {
    describe("issue.set_blocked_by", args)
}

/// Adds assignees (logins) to an issue or pull request.
#[primitive(ns = "forge", caps = forge_write, effect = write, preview = add_assignees_preview, boxed)]
async fn forge_add_assignees(
    cx: &Cx,
    args: ItemArgs<AddAssigneesReq>,
) -> Result<ItemUpdateDto, PrimError> {
    let (path, body) = args.split()?;
    let Json(out) = h::add_assignees(State(state(cx)?), path, body).await?;
    Ok(out)
}

async fn add_assignees_preview(
    _cx: &Cx,
    args: &ItemArgs<AddAssigneesReq>,
) -> Result<serde_json::Value, PrimError> {
    describe("forge.add_assignees", args)
}

/// Posts a comment on an issue or pull request.
#[primitive(ns = "forge", caps = forge_write, effect = destructive, preview = comment_preview, boxed)]
async fn forge_comment(cx: &Cx, args: ItemArgs<CommentReq>) -> Result<CommentDto, PrimError> {
    let (path, body) = args.split()?;
    let Json(out) = h::comment(State(state(cx)?), path, body).await?;
    Ok(out)
}

async fn comment_preview(
    _cx: &Cx,
    args: &ItemArgs<CommentReq>,
) -> Result<serde_json::Value, PrimError> {
    describe("forge.comment", args)
}

/// Sets the Status of an issue or pull request on the repository's configured board.
#[primitive(ns = "forge", caps = forge_write, effect = write, preview = set_status_preview, boxed)]
async fn forge_set_status(
    cx: &Cx,
    args: ItemArgs<SetStatusReq>,
) -> Result<ItemUpdateDto, PrimError> {
    let (path, body) = args.split()?;
    let Json(out) = h::set_status(State(state(cx)?), path, body).await?;
    Ok(out)
}

async fn set_status_preview(
    _cx: &Cx,
    args: &ItemArgs<SetStatusReq>,
) -> Result<serde_json::Value, PrimError> {
    describe("forge.set_status", args)
}

/// The issue dependency graph of the repositories in scope, filtered.
#[primitive(ns = "issue", caps = forge_read, effect = read, boxed)]
async fn issue_graph(cx: &Cx, args: IssueGraphParams) -> Result<IssueGraphDto, PrimError> {
    let Json(out) = g::graph(State(state(cx)?), ApiQuery(args)).await?;
    Ok(out)
}

/// A work plan over the issue graph: what each developer can take on, in order.
#[primitive(ns = "issue", caps = forge_read, effect = read, boxed)]
async fn issue_plan(cx: &Cx, args: IssueGraphParams) -> Result<IssuePlanDto, PrimError> {
    let Json(out) = g::plan(State(state(cx)?), ApiQuery(args)).await?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn item_args_flatten_the_body() {
        let a: ItemArgs<SetDraftReq> =
            serde_json::from_value(serde_json::json!({"repo": "o/n", "number": 7, "draft": true}))
                .unwrap();
        assert_eq!(
            a,
            ItemArgs {
                repo: "o/n".into(),
                number: 7,
                body: SetDraftReq { draft: true },
            }
        );
        assert_eq!(
            serde_json::to_value(&a).unwrap(),
            serde_json::json!({"repo": "o/n", "number": 7, "draft": true})
        );
    }

    #[test]
    fn split_builds_path_and_body() {
        let a = ItemArgs {
            repo: "o/n".into(),
            number: 3,
            body: SetParentReq { parent: Some(1) },
        };
        let (Path(p), ApiJson(b)) = a.split().unwrap();
        assert_eq!(p, ("o".to_string(), "n".to_string(), 3));
        assert_eq!(b, SetParentReq { parent: Some(1) });
        for bad in ["on", "/n", "o/", "o/n/x"] {
            let a = ItemArgs {
                repo: bad.into(),
                ..a.clone()
            };
            assert!(a.split().is_err(), "{bad} accepted");
        }
    }

    #[test]
    fn merge_preview_is_a_dry_run() {
        let a = ItemArgs {
            repo: "o/n".into(),
            number: 1,
            body: MergePrReq {
                method: Some("squash".into()),
                stack: true,
                ..MergePrReq::default()
            },
        };
        let d = merge_dry_run(&a);
        assert!(d.body.dry_run);
        assert_eq!(d.body.method.as_deref(), Some("squash"));
        assert!(d.body.stack);
        assert_eq!((d.repo.as_str(), d.number), ("o/n", 1));
    }
}
