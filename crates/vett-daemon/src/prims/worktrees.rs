//! Worktrees and local branches. The worked example for the other domains: each primitive
//! calls the REST handler with extractors built from its arguments.

use axum::Json;
use axum::extract::State;
use vett_api::{
    BranchPruneReportDto, BranchPruneReq, DiskUsageDto, GcReportDto, GcReq, ListDto,
    PruneReportDto, PruneReq, ScopeParams, WorktreeDto, WorktreeMapDto, WorktreeMapParams,
};
use vett_engine::{Cx, PrimError, PrimitiveDef, primitive};

use super::{Coverage, state};
use crate::extract::{ApiJson, ApiQuery};
use crate::routes::worktrees as h;

pub const PRIMITIVES: &[PrimitiveDef] = &[
    WORKTREE_LIST,
    WORKTREE_MAP,
    WORKTREE_DISK_USAGE,
    WORKTREE_GC,
    WORKTREE_PRUNE,
    BRANCH_PRUNE,
];

pub const COVERAGE: &[(&str, Coverage)] = &[
    ("worktrees::list", Coverage::Primitive("worktree.list")),
    ("worktrees::map", Coverage::Primitive("worktree.map")),
    ("worktrees::du", Coverage::Primitive("worktree.disk_usage")),
    ("worktrees::gc", Coverage::Primitive("worktree.gc")),
    ("worktrees::prune", Coverage::Primitive("worktree.prune")),
    (
        "worktrees::prune_branches",
        Coverage::Primitive("branch.prune"),
    ),
];

/// The worktrees of the projects in scope.
#[primitive(ns = "worktree", caps = vcs_read, effect = read)]
async fn worktree_list(cx: &Cx, args: ScopeParams) -> Result<ListDto<WorktreeDto>, PrimError> {
    let Json(out) = h::list(State(state(cx)?), ApiQuery(args)).await?;
    Ok(out)
}

/// Each project's worktrees with their branch, task, changes and removal suggestion.
#[primitive(ns = "worktree", caps = vcs_read | store_read, effect = read)]
async fn worktree_map(cx: &Cx, args: WorktreeMapParams) -> Result<WorktreeMapDto, PrimError> {
    let Json(out) = h::map(State(state(cx)?), ApiQuery(args)).await?;
    Ok(out)
}

/// Disk used by each worktree.
#[primitive(ns = "worktree", caps = vcs_read | fs_read, effect = read)]
async fn worktree_disk_usage(
    cx: &Cx,
    args: ScopeParams,
) -> Result<ListDto<DiskUsageDto>, PrimError> {
    let Json(out) = h::du(State(state(cx)?), ApiQuery(args)).await?;
    Ok(out)
}

/// Applies each project's `worktree.gc.*` policy (removes or archives worktrees).
#[primitive(ns = "worktree", caps = vcs_write, effect = destructive, preview = gc_preview)]
async fn worktree_gc(cx: &Cx, args: GcReq) -> Result<GcReportDto, PrimError> {
    let Json(out) = h::gc(State(state(cx)?), ApiJson(args)).await?;
    Ok(out)
}

async fn gc_preview(cx: &Cx, args: &GcReq) -> Result<GcReportDto, PrimError> {
    let req = GcReq {
        dry_run: true,
        ..args.clone()
    };
    let Json(out) = h::gc(State(state(cx)?), ApiJson(req)).await?;
    Ok(out)
}

/// Removes worktrees whose work is done.
#[primitive(ns = "worktree", caps = vcs_write, effect = destructive, preview = prune_preview, boxed)]
async fn worktree_prune(cx: &Cx, args: PruneReq) -> Result<PruneReportDto, PrimError> {
    let Json(out) = h::prune(State(state(cx)?), ApiJson(args)).await?;
    Ok(out)
}

async fn prune_preview(cx: &Cx, args: &PruneReq) -> Result<PruneReportDto, PrimError> {
    let req = PruneReq {
        dry_run: true,
        ..args.clone()
    };
    let Json(out) = h::prune(State(state(cx)?), ApiJson(req)).await?;
    Ok(out)
}

/// Deletes local branches whose work is merged or abandoned.
#[primitive(ns = "branch", caps = vcs_write, effect = destructive, preview = branch_prune_preview, boxed)]
async fn branch_prune(cx: &Cx, args: BranchPruneReq) -> Result<BranchPruneReportDto, PrimError> {
    let Json(out) = h::prune_branches(State(state(cx)?), ApiJson(args)).await?;
    Ok(out)
}

async fn branch_prune_preview(
    cx: &Cx,
    args: &BranchPruneReq,
) -> Result<BranchPruneReportDto, PrimError> {
    let req = BranchPruneReq {
        dry_run: true,
        ..args.clone()
    };
    let Json(out) = h::prune_branches(State(state(cx)?), ApiJson(req)).await?;
    Ok(out)
}
