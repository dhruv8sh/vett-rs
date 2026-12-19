//! Milestone primitives: showing, creating, editing, closing, reopening, deleting and rolling
//! milestones, drafting their releases and proposing the next version.
#![allow(
    clippy::unused_async,
    reason = "the primitive contract wants previews as async fns"
)]

use axum::Json;
use axum::extract::State;
use vett_api::{
    CloseMilestoneReq, ClosedMilestoneDto, CreateMilestoneReq, DraftReleaseReq, EditMilestoneReq,
    MilestoneDetailDto, MilestoneDto, MilestoneRefReq, MilestoneRollDto, NextMilestoneDto,
    NextMilestoneParams, ReleaseDto, RollMilestoneReq,
};
use vett_engine::{Cx, PrimError, PrimitiveDef, primitive};

use super::{Coverage, describe, state};
use crate::extract::{ApiJson, ApiQuery};
use crate::routes::milestones as h;

pub const PRIMITIVES: &[PrimitiveDef] = &[
    MILESTONE_SHOW,
    MILESTONE_CREATE,
    MILESTONE_EDIT,
    MILESTONE_CLOSE,
    MILESTONE_REOPEN,
    MILESTONE_DELETE,
    MILESTONE_DRAFT_RELEASE,
    MILESTONE_NEXT,
    MILESTONE_ROLL,
];

pub const COVERAGE: &[(&str, Coverage)] = &[
    ("milestones::show", Coverage::Primitive("milestone.show")),
    (
        "milestones::create",
        Coverage::Primitive("milestone.create"),
    ),
    ("milestones::edit", Coverage::Primitive("milestone.edit")),
    ("milestones::close", Coverage::Primitive("milestone.close")),
    (
        "milestones::reopen",
        Coverage::Primitive("milestone.reopen"),
    ),
    (
        "milestones::delete",
        Coverage::Primitive("milestone.delete"),
    ),
    (
        "milestones::draft_release",
        Coverage::Primitive("milestone.draft_release"),
    ),
    ("milestones::next", Coverage::Primitive("milestone.next")),
    (
        "milestones::roll_items",
        Coverage::Primitive("milestone.roll"),
    ),
];

/// A milestone with its open items and open high-priority count.
#[primitive(ns = "milestone", caps = forge_read, effect = read, boxed)]
async fn milestone_show(cx: &Cx, args: MilestoneRefReq) -> Result<MilestoneDetailDto, PrimError> {
    let Json(out) = h::show(State(state(cx)?), ApiQuery(args)).await?;
    Ok(out)
}

/// Creates a milestone.
#[primitive(ns = "milestone", caps = forge_write, effect = write, preview = create_preview, boxed)]
async fn milestone_create(cx: &Cx, args: CreateMilestoneReq) -> Result<MilestoneDto, PrimError> {
    let Json(out) = h::create(State(state(cx)?), ApiJson(args)).await?;
    Ok(out)
}

async fn create_preview(
    _cx: &Cx,
    args: &CreateMilestoneReq,
) -> Result<serde_json::Value, PrimError> {
    describe("milestone.create", args)
}

/// Changes a milestone's title, description or due date (only the given fields).
#[primitive(ns = "milestone", caps = forge_write, effect = write, preview = edit_preview, boxed)]
async fn milestone_edit(cx: &Cx, args: EditMilestoneReq) -> Result<MilestoneDto, PrimError> {
    let Json(out) = h::edit(State(state(cx)?), ApiJson(args)).await?;
    Ok(out)
}

async fn edit_preview(_cx: &Cx, args: &EditMilestoneReq) -> Result<serde_json::Value, PrimError> {
    describe("milestone.edit", args)
}

/// Closes a milestone, first rolling its open items to `roll_to` when given.
#[primitive(ns = "milestone", caps = forge_write, effect = write, preview = close_preview, boxed)]
async fn milestone_close(
    cx: &Cx,
    args: CloseMilestoneReq,
) -> Result<ClosedMilestoneDto, PrimError> {
    let Json(out) = h::close(State(state(cx)?), ApiJson(args)).await?;
    Ok(out)
}

async fn close_preview(_cx: &Cx, args: &CloseMilestoneReq) -> Result<serde_json::Value, PrimError> {
    describe("milestone.close", args)
}

/// Reopens a closed milestone.
#[primitive(ns = "milestone", caps = forge_write, effect = write, preview = reopen_preview, boxed)]
async fn milestone_reopen(cx: &Cx, args: MilestoneRefReq) -> Result<MilestoneDto, PrimError> {
    let Json(out) = h::reopen(State(state(cx)?), ApiJson(args)).await?;
    Ok(out)
}

async fn reopen_preview(_cx: &Cx, args: &MilestoneRefReq) -> Result<serde_json::Value, PrimError> {
    describe("milestone.reopen", args)
}

/// Deletes a milestone.
#[primitive(ns = "milestone", caps = forge_write, effect = destructive, preview = delete_preview, boxed)]
async fn milestone_delete(cx: &Cx, args: MilestoneRefReq) -> Result<MilestoneDto, PrimError> {
    let Json(out) = h::delete(State(state(cx)?), ApiJson(args)).await?;
    Ok(out)
}

async fn delete_preview(_cx: &Cx, args: &MilestoneRefReq) -> Result<serde_json::Value, PrimError> {
    describe("milestone.delete", args)
}

/// Creates a draft release of a milestone, tagged with its title, with these notes.
#[primitive(ns = "milestone", caps = forge_write, effect = write, preview = draft_release_preview, boxed)]
async fn milestone_draft_release(cx: &Cx, args: DraftReleaseReq) -> Result<ReleaseDto, PrimError> {
    let Json(out) = h::draft_release(State(state(cx)?), ApiJson(args)).await?;
    Ok(out)
}

async fn draft_release_preview(
    _cx: &Cx,
    args: &DraftReleaseReq,
) -> Result<serde_json::Value, PrimError> {
    describe("milestone.draft_release", args)
}

/// Proposes the next version milestone of a repository for a bump.
#[primitive(ns = "milestone", caps = forge_read, effect = read, boxed)]
async fn milestone_next(cx: &Cx, args: NextMilestoneParams) -> Result<NextMilestoneDto, PrimError> {
    let Json(out) = h::next(State(state(cx)?), ApiQuery(args)).await?;
    Ok(out)
}

/// Moves the open items of milestone `from` to the open milestone `to`.
#[primitive(ns = "milestone", caps = forge_write, effect = write, preview = roll_preview, boxed)]
async fn milestone_roll(cx: &Cx, args: RollMilestoneReq) -> Result<MilestoneRollDto, PrimError> {
    let Json(out) = h::roll_items(State(state(cx)?), ApiJson(args)).await?;
    Ok(out)
}

/// The roll request with `dry_run` set: lists what would move, moving nothing.
fn roll_dry_run(args: &RollMilestoneReq) -> RollMilestoneReq {
    RollMilestoneReq {
        dry_run: true,
        ..args.clone()
    }
}

async fn roll_preview(cx: &Cx, args: &RollMilestoneReq) -> Result<MilestoneRollDto, PrimError> {
    let Json(out) = h::roll_items(State(state(cx)?), ApiJson(roll_dry_run(args))).await?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roll_preview_is_a_dry_run() {
        let a = RollMilestoneReq {
            repo: "o/n".into(),
            from: "v1".into(),
            to: "v2".into(),
            only: Some(vec![4]),
            dry_run: false,
        };
        let d = roll_dry_run(&a);
        assert!(d.dry_run);
        assert_eq!(
            RollMilestoneReq {
                dry_run: false,
                ..d
            },
            a
        );
    }
}
