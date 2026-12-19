//! Builds: submit, list, follow, cancel and fetch artifacts.

use axum::Json;
use axum::extract::{Path, State};
use serde::{Deserialize, Serialize};
use vett_api::{
    BuildDto, BuildListParams, BuildLogDto, BuildLogParams, CancelBuildReq, FetchBuildDto,
    FetchBuildReq, SubmitBuildReq,
};
use vett_engine::{Cx, LuauType, PrimError, PrimitiveDef, primitive};

use super::{Coverage, describe, state};
use crate::extract::{ApiJson, ApiQuery};
use crate::routes::builds as h;

pub const PRIMITIVES: &[PrimitiveDef] = &[
    BUILD_LIST,
    BUILD_SUBMIT,
    BUILD_GET,
    BUILD_CANCEL,
    BUILD_FETCH,
    BUILD_LOG,
];

pub const COVERAGE: &[(&str, Coverage)] = &[
    ("builds::list", Coverage::Primitive("build.list")),
    ("builds::submit", Coverage::Primitive("build.submit")),
    ("builds::show", Coverage::Primitive("build.get")),
    ("builds::cancel", Coverage::Primitive("build.cancel")),
    ("builds::fetch", Coverage::Primitive("build.fetch")),
    ("builds::log", Coverage::Primitive("build.log")),
];

/// A build or review run, by key.
#[derive(Debug, Clone, Serialize, Deserialize, LuauType)]
pub struct RunKey {
    pub key: String,
}

/// A build or review run by key, with the call's body or query.
#[derive(Debug, Clone, Serialize, Deserialize, LuauType)]
pub struct RunKeyWith<B> {
    pub key: String,
    #[serde(flatten)]
    pub body: B,
}

/// Builds, active ones unless `all`.
#[primitive(ns = "build", caps = store_read, effect = read)]
async fn build_list(cx: &Cx, args: BuildListParams) -> Result<Vec<BuildDto>, PrimError> {
    let Json(out) = h::list(State(state(cx)?), ApiQuery(args)).await?;
    Ok(out)
}

/// Queues a build command in a worktree.
#[primitive(ns = "build", caps = build, effect = external, preview = submit_preview, boxed)]
async fn build_submit(cx: &Cx, args: SubmitBuildReq) -> Result<BuildDto, PrimError> {
    let Json(out) = h::submit(State(state(cx)?), ApiJson(args)).await?;
    Ok(out)
}

#[allow(clippy::unused_async, reason = "previews are async by contract")]
async fn submit_preview(_cx: &Cx, args: &SubmitBuildReq) -> Result<serde_json::Value, PrimError> {
    describe("build.submit", args)
}

/// One build.
#[primitive(ns = "build", caps = store_read, effect = read)]
async fn build_get(cx: &Cx, args: RunKey) -> Result<BuildDto, PrimError> {
    let Json(out) = h::show(State(state(cx)?), Path(args.key)).await?;
    Ok(out)
}

/// Cancels a queued or running build.
#[primitive(ns = "build", caps = build, effect = destructive, preview = cancel_preview)]
async fn build_cancel(cx: &Cx, args: RunKeyWith<CancelBuildReq>) -> Result<BuildDto, PrimError> {
    let Json(out) = h::cancel(State(state(cx)?), Path(args.key), ApiJson(args.body)).await?;
    Ok(out)
}

#[allow(clippy::unused_async, reason = "previews are async by contract")]
async fn cancel_preview(
    _cx: &Cx,
    args: &RunKeyWith<CancelBuildReq>,
) -> Result<serde_json::Value, PrimError> {
    describe("build.cancel", args)
}

/// Copies a finished build's artifacts to a local destination (may overwrite files there).
#[primitive(ns = "build", caps = build | fs_write, effect = destructive, preview = fetch_preview, boxed)]
async fn build_fetch(cx: &Cx, args: RunKeyWith<FetchBuildReq>) -> Result<FetchBuildDto, PrimError> {
    let Json(out) = h::fetch(State(state(cx)?), Path(args.key), ApiJson(args.body)).await?;
    Ok(out)
}

#[allow(clippy::unused_async, reason = "previews are async by contract")]
async fn fetch_preview(
    _cx: &Cx,
    args: &RunKeyWith<FetchBuildReq>,
) -> Result<serde_json::Value, PrimError> {
    describe("build.fetch", args)
}

/// A chunk of a build's log from `offset`, at most `max` bytes (capped by the daemon).
#[primitive(ns = "build", caps = store_read, effect = read)]
async fn build_log(cx: &Cx, args: RunKeyWith<BuildLogParams>) -> Result<BuildLogDto, PrimError> {
    let Json(out) = h::log(State(state(cx)?), Path(args.key), ApiQuery(args.body)).await?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_key_args_are_flat() {
        let a: RunKeyWith<BuildLogParams> =
            serde_json::from_value(serde_json::json!({"key": "b1", "offset": 10})).unwrap();
        assert_eq!(
            (a.key.as_str(), a.body.offset, a.body.max),
            ("b1", 10, None)
        );
        let c: RunKeyWith<CancelBuildReq> =
            serde_json::from_value(serde_json::json!({"key": "b1"})).unwrap();
        assert_eq!(
            serde_json::to_value(&c).unwrap(),
            serde_json::json!({"key": "b1"})
        );
        super::super::tasks::luau_compiles::<RunKey>();
        super::super::tasks::luau_compiles::<RunKeyWith<FetchBuildReq>>();
        super::super::tasks::luau_compiles::<RunKeyWith<BuildLogParams>>();
    }
}
