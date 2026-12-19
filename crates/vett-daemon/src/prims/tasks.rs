//! Tasks: list, create, change status and priority, abandon or delete, and plan launches.

use axum::Json;
use axum::extract::{Path, State};
use serde::{Deserialize, Serialize};
use vett_api::{
    AbandonTaskReq, CreateTaskReq, DeleteTaskQuery, DeletedTaskDto, SetPriorityReq,
    SetTaskStatusReq, SuggestBaseDto, SuggestBaseReq, TaskDto, TaskLaunchPlanDto, TaskLaunchReq,
    TaskLaunchedReq, TaskQuery, TaskSyncDto,
};
use vett_engine::{Cx, LuauType, PrimError, PrimitiveDef, primitive};

use super::{Coverage, describe, state};
use crate::extract::{ApiJson, ApiQuery};
use crate::routes::tasks as h;

pub const PRIMITIVES: &[PrimitiveDef] = &[
    TASK_LIST,
    TASK_CREATE,
    TASK_SUGGEST_BASE,
    TASK_GET,
    TASK_ABANDON,
    TASK_DELETE,
    TASK_SET_PRIORITY,
    TASK_SET_STATUS,
    TASK_SYNC_PRS,
    TASK_RECORD_LAUNCH,
    TASK_LAUNCH_PLAN,
];

pub const COVERAGE: &[(&str, Coverage)] = &[
    ("tasks::list", Coverage::Primitive("task.list")),
    ("tasks::create", Coverage::Primitive("task.create")),
    (
        "tasks::suggest_base",
        Coverage::Primitive("task.suggest_base"),
    ),
    ("tasks::show", Coverage::Primitive("task.get")),
    ("tasks::abandon", Coverage::Primitive("task.abandon")),
    ("tasks::delete", Coverage::Primitive("task.delete")),
    (
        "tasks::set_priority",
        Coverage::Primitive("task.set_priority"),
    ),
    ("tasks::set_status", Coverage::Primitive("task.set_status")),
    ("tasks::sync_prs", Coverage::Primitive("task.sync_prs")),
    ("tasks::launched", Coverage::Primitive("task.record_launch")),
    (
        "tasks::launch_plan",
        Coverage::Primitive("task.launch_plan"),
    ),
];

/// A task by key (id, slug or branch), optionally within one project.
#[derive(Debug, Clone, Serialize, Deserialize, LuauType)]
pub struct TaskKey {
    pub key: String,
    #[serde(flatten)]
    pub query: TaskQuery,
}

/// A task by key, with the call's body.
#[derive(Debug, Clone, Serialize, Deserialize, LuauType)]
pub struct TaskKeyWith<B> {
    pub key: String,
    #[serde(flatten)]
    pub query: TaskQuery,
    #[serde(flatten)]
    pub body: B,
}

/// A task to delete, with the deletion's options.
#[derive(Debug, Clone, Serialize, Deserialize, LuauType)]
pub struct TaskDelete {
    pub key: String,
    #[serde(flatten)]
    pub query: DeleteTaskQuery,
}

/// The tasks of one project, or of every project.
#[primitive(ns = "task", caps = store_read, effect = read)]
async fn task_list(cx: &Cx, args: TaskQuery) -> Result<Vec<TaskDto>, PrimError> {
    let Json(out) = h::list(State(state(cx)?), ApiQuery(args)).await?;
    Ok(out)
}

/// Creates a task in a project.
#[primitive(ns = "task", caps = store_write | forge_read, effect = write, preview = create_preview, boxed)]
async fn task_create(cx: &Cx, args: CreateTaskReq) -> Result<TaskDto, PrimError> {
    let Json(out) = h::create(State(state(cx)?), ApiJson(args)).await?;
    Ok(out)
}

#[allow(clippy::unused_async, reason = "previews are async by contract")]
async fn create_preview(_cx: &Cx, args: &CreateTaskReq) -> Result<serde_json::Value, PrimError> {
    describe("task.create", args)
}

/// Asks the helper agent which branch a new task should start from.
#[primitive(ns = "task", caps = agent | store_read | vcs_read | forge_read, effect = external, preview = suggest_base_preview, boxed)]
async fn task_suggest_base(cx: &Cx, args: SuggestBaseReq) -> Result<SuggestBaseDto, PrimError> {
    let Json(out) = h::suggest_base(State(state(cx)?), ApiJson(args)).await?;
    Ok(out)
}

#[allow(clippy::unused_async, reason = "previews are async by contract")]
async fn suggest_base_preview(
    _cx: &Cx,
    args: &SuggestBaseReq,
) -> Result<serde_json::Value, PrimError> {
    describe("task.suggest_base", args)
}

/// One task.
#[primitive(ns = "task", caps = store_read, effect = read)]
async fn task_get(cx: &Cx, args: TaskKey) -> Result<TaskDto, PrimError> {
    let Json(out) = h::show(State(state(cx)?), Path(args.key), ApiQuery(args.query)).await?;
    Ok(out)
}

/// Abandons a task, optionally removing its worktree.
#[primitive(ns = "task", caps = store_write | vcs_write, effect = destructive, preview = abandon_preview, boxed)]
async fn task_abandon(cx: &Cx, args: TaskKeyWith<AbandonTaskReq>) -> Result<TaskDto, PrimError> {
    let Json(out) = h::abandon(
        State(state(cx)?),
        Path(args.key),
        ApiQuery(args.query),
        ApiJson(args.body),
    )
    .await?;
    Ok(out)
}

#[allow(clippy::unused_async, reason = "previews are async by contract")]
async fn abandon_preview(
    _cx: &Cx,
    args: &TaskKeyWith<AbandonTaskReq>,
) -> Result<serde_json::Value, PrimError> {
    describe("task.abandon", args)
}

/// Deletes a task, optionally with its worktree and branch.
#[primitive(ns = "task", caps = store_write | vcs_write, effect = destructive, preview = delete_preview, boxed)]
async fn task_delete(cx: &Cx, args: TaskDelete) -> Result<DeletedTaskDto, PrimError> {
    let Json(out) = h::delete(State(state(cx)?), Path(args.key), ApiQuery(args.query)).await?;
    Ok(out)
}

#[allow(clippy::unused_async, reason = "previews are async by contract")]
async fn delete_preview(_cx: &Cx, args: &TaskDelete) -> Result<serde_json::Value, PrimError> {
    describe("task.delete", args)
}

/// Sets a task's priority (`urgent`, `high`, `normal` or `low`).
#[primitive(ns = "task", caps = store_write, effect = write, preview = set_priority_preview)]
async fn task_set_priority(
    cx: &Cx,
    args: TaskKeyWith<SetPriorityReq>,
) -> Result<TaskDto, PrimError> {
    let Json(out) = h::set_priority(
        State(state(cx)?),
        Path(args.key),
        ApiQuery(args.query),
        ApiJson(args.body),
    )
    .await?;
    Ok(out)
}

#[allow(clippy::unused_async, reason = "previews are async by contract")]
async fn set_priority_preview(
    _cx: &Cx,
    args: &TaskKeyWith<SetPriorityReq>,
) -> Result<serde_json::Value, PrimError> {
    describe("task.set_priority", args)
}

/// Sets a task's status.
#[primitive(ns = "task", caps = store_write, effect = write, preview = set_status_preview, boxed)]
async fn task_set_status(
    cx: &Cx,
    args: TaskKeyWith<SetTaskStatusReq>,
) -> Result<TaskDto, PrimError> {
    let Json(out) = h::set_status(
        State(state(cx)?),
        Path(args.key),
        ApiQuery(args.query),
        ApiJson(args.body),
    )
    .await?;
    Ok(out)
}

#[allow(clippy::unused_async, reason = "previews are async by contract")]
async fn set_status_preview(
    _cx: &Cx,
    args: &TaskKeyWith<SetTaskStatusReq>,
) -> Result<serde_json::Value, PrimError> {
    describe("task.set_status", args)
}

/// Moves tasks along as their pull requests open, merge or close.
#[primitive(ns = "task", caps = store_write | forge_read, effect = write, preview = sync_prs_preview, boxed)]
async fn task_sync_prs(cx: &Cx, args: TaskQuery) -> Result<TaskSyncDto, PrimError> {
    let Json(out) = h::sync_prs(State(state(cx)?), ApiQuery(args)).await?;
    Ok(out)
}

#[allow(clippy::unused_async, reason = "previews are async by contract")]
async fn sync_prs_preview(_cx: &Cx, args: &TaskQuery) -> Result<serde_json::Value, PrimError> {
    describe("task.sync_prs", args)
}

/// Records that a session was launched for a task.
#[primitive(ns = "task", caps = store_write, effect = write, preview = record_launch_preview)]
async fn task_record_launch(
    cx: &Cx,
    args: TaskKeyWith<TaskLaunchedReq>,
) -> Result<TaskDto, PrimError> {
    let Json(out) = h::launched(
        State(state(cx)?),
        Path(args.key),
        ApiQuery(args.query),
        ApiJson(args.body),
    )
    .await?;
    Ok(out)
}

#[allow(clippy::unused_async, reason = "previews are async by contract")]
async fn record_launch_preview(
    _cx: &Cx,
    args: &TaskKeyWith<TaskLaunchedReq>,
) -> Result<serde_json::Value, PrimError> {
    describe("task.record_launch", args)
}

/// What a task's session would run as: persona, context files, model and mode. Records nothing.
#[primitive(ns = "task", caps = store_read | fs_read | forge_read, effect = read, boxed)]
async fn task_launch_plan(
    cx: &Cx,
    args: TaskKeyWith<TaskLaunchReq>,
) -> Result<TaskLaunchPlanDto, PrimError> {
    let Json(out) = h::launch_plan(
        State(state(cx)?),
        Path(args.key),
        ApiQuery(args.query),
        ApiJson(args.body),
    )
    .await?;
    Ok(out)
}

/// Test helper: `T`'s Luau type compiles.
#[cfg(test)]
pub(crate) fn luau_compiles<T: LuauType>() {
    let t = T::luau_type();
    let lua = vett_engine::__private::mlua::Lua::new();
    let src = format!("type T = {t}\nlocal x: T? = nil\nreturn x");
    lua.load(&src)
        .into_function()
        .unwrap_or_else(|e| panic!("not valid Luau: {t}\n{e}"));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arg_structs_are_flat() {
        let a: TaskKeyWith<SetPriorityReq> = serde_json::from_value(
            serde_json::json!({"key": "t1", "project": "p", "priority": "high"}),
        )
        .unwrap();
        assert_eq!(
            (
                a.key.as_str(),
                a.query.project.as_deref(),
                a.body.priority.as_str()
            ),
            ("t1", Some("p"), "high")
        );
        let d: TaskDelete =
            serde_json::from_value(serde_json::json!({"key": "t1", "force": true})).unwrap();
        assert!(d.query.force && d.query.project.is_none());
        let k: TaskKey = serde_json::from_value(serde_json::json!({"key": "t"})).unwrap();
        assert_eq!(
            serde_json::to_value(&k).unwrap(),
            serde_json::json!({"key": "t"})
        );
    }

    #[test]
    fn arg_types_are_luau() {
        luau_compiles::<TaskKey>();
        luau_compiles::<TaskDelete>();
        luau_compiles::<TaskKeyWith<AbandonTaskReq>>();
        luau_compiles::<TaskKeyWith<TaskLaunchReq>>();
    }

    #[test]
    fn describe_preview_names_the_call() {
        let v = describe(
            "task.delete",
            &TaskKey {
                key: "t".into(),
                query: TaskQuery::default(),
            },
        )
        .unwrap();
        assert_eq!(v["would_call"], "task.delete");
        assert_eq!(v["args"]["key"], "t");
    }
}
