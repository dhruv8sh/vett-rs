//! Tasks going through workflows: how they are doing, and what a person answers them.

use axum::Json;
use axum::extract::{Path, State};
use vett_api::TaskQuery;
use vett_api::workflow::{RunActionReq, RunProgressDto, WorkflowRunDto};
use vett_engine::{Cx, PrimError, PrimitiveDef, primitive};

use super::builds::RunKeyWith;
use super::{Coverage, describe, state};
use crate::extract::{ApiJson, ApiQuery};
use crate::routes::workflows as h;

pub const PRIMITIVES: &[PrimitiveDef] = &[WORKFLOW_PROGRESS, WORKFLOW_ACT];

pub const COVERAGE: &[(&str, Coverage)] = &[
    (
        "workflows::progress",
        Coverage::Primitive("workflow.progress"),
    ),
    ("workflows::act", Coverage::Primitive("workflow.act")),
];

/// How the newest workflow run of each task is doing, now.
#[primitive(ns = "workflow", caps = store_read, effect = read)]
async fn workflow_progress(cx: &Cx, args: TaskQuery) -> Result<Vec<RunProgressDto>, PrimError> {
    let Json(out) = h::progress(State(state(cx)?), ApiQuery(args)).await?;
    Ok(out)
}

/// Approves or cancels a run, or answers a step of it.
///
/// What follows starts agents and runs commands.
#[primitive(ns = "workflow", caps = store_write | agent | build, effect = external, preview = act_preview, boxed)]
async fn workflow_act(
    cx: &Cx,
    args: RunKeyWith<RunActionReq>,
) -> Result<WorkflowRunDto, PrimError> {
    let Json(out) = h::act(State(state(cx)?), Path(args.key), ApiJson(args.body)).await?;
    Ok(out)
}

#[allow(clippy::unused_async, reason = "previews are async by contract")]
async fn act_preview(
    _cx: &Cx,
    args: &RunKeyWith<RunActionReq>,
) -> Result<serde_json::Value, PrimError> {
    describe("workflow.act", args)
}
