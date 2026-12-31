//! `/v1/workflows`, `/v1/workflow-runs` and `/v1/workflow-options`: saved workflows, and
//! tasks going through them.

use std::collections::BTreeMap;

use axum::extract::{Path as UrlPath, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Serialize;
use serde::de::DeserializeOwned;
use vett_api::workflow::{
    AgentOptionDto, GraphDto, LiveDto, NewRunReq, NodeKind, NodeState, RunActionReq,
    RunProgressDto, RunsQuery, SaveWorkflowReq, SentBackDto, StepProgressDto, SuggestReq,
    SuggestionDto, WorkflowDto, WorkflowNodeDto, WorkflowOptionsDto, WorkflowRunDto, checks_after,
    levels,
};
use vett_api::{TaskQuery, routes};
use vett_core::services::workflows::{NewRun, Wish};
use vett_core::workflow::schedule::Action;
use vett_core::workflow::{Graph, Workflow, WorkflowRun};

use super::tasks::project_filter;
use crate::error::ApiError;
use crate::extract::{ApiJson, ApiQuery};
use crate::state::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(routes::WORKFLOWS, get(list).post(create))
        .route(routes::WORKFLOW, get(show).put(save).delete(delete))
        .route(routes::WORKFLOW_OPTIONS, get(options))
        .route(routes::WORKFLOW_SUGGESTIONS, post(suggest))
        .route(routes::WORKFLOW_RUNS, get(runs))
        .route(routes::WORKFLOW_PROGRESS, get(progress))
        .route(routes::WORKFLOW_RUN, get(run).post(act))
        .route(routes::TASK_WORKFLOW_RUNS, post(start))
}

/// The graph and the states are the same JSON on both sides; a test holds them to it.
fn same<T: DeserializeOwned>(from: &impl Serialize) -> Result<T, ApiError> {
    let json = serde_json::to_value(from).map_err(|e| ApiError::internal(e.to_string()))?;
    serde_json::from_value(json).map_err(|e| ApiError::invalid(e.to_string()))
}

fn graph(from: &GraphDto) -> Result<Graph, ApiError> {
    same(from)
}

fn workflow(w: &Workflow) -> Result<WorkflowDto, ApiError> {
    same(w)
}

fn run_dto(r: &WorkflowRun) -> Result<WorkflowRunDto, ApiError> {
    Ok(WorkflowRunDto {
        id: r.id.to_string(),
        task: r.task_slug.clone(),
        project: r.project_name.clone(),
        workflow: r.workflow.clone(),
        state: same(&r.state)?,
        graph: same(&r.graph)?,
        nodes: same(&r.nodes)?,
        why: r.why.clone(),
        reason: r.reason.clone(),
        cost_usd: r.cost_usd,
        cost_cap_usd: r.cost_cap_usd,
        held: r.state.approved() && r.hold.is_some(),
        created_at: r.created_at.to_string(),
        updated_at: r.updated_at.to_string(),
    })
}

fn id<T: std::str::FromStr>(what: &str, id: &str) -> Result<T, ApiError> {
    id.parse()
        .map_err(|_| ApiError::not_found(format!("no {what} `{id}`")))
}

async fn list(State(s): State<AppState>) -> Result<Json<Vec<WorkflowDto>>, ApiError> {
    let all = s.workflows.workflows().await?;
    Ok(Json(all.iter().map(workflow).collect::<Result<_, _>>()?))
}

async fn show(
    State(s): State<AppState>,
    UrlPath(key): UrlPath<String>,
) -> Result<Json<WorkflowDto>, ApiError> {
    let found = s.workflows.workflow(id("workflow", &key)?).await?;
    Ok(Json(workflow(&found)?))
}

async fn create(
    State(s): State<AppState>,
    ApiJson(req): ApiJson<SaveWorkflowReq>,
) -> Result<Json<WorkflowDto>, ApiError> {
    let graph = graph(&req.graph)?;
    let saved = s.workflows.save(None, &req.name, req.description, graph);
    Ok(Json(workflow(&saved.await?)?))
}

async fn save(
    State(s): State<AppState>,
    UrlPath(key): UrlPath<String>,
    ApiJson(req): ApiJson<SaveWorkflowReq>,
) -> Result<Json<WorkflowDto>, ApiError> {
    let (id, graph) = (id("workflow", &key)?, graph(&req.graph)?);
    let saved = s
        .workflows
        .save(Some(id), &req.name, req.description, graph);
    Ok(Json(workflow(&saved.await?)?))
}

async fn delete(
    State(s): State<AppState>,
    UrlPath(key): UrlPath<String>,
) -> Result<Json<WorkflowDto>, ApiError> {
    let gone = s.workflows.delete(id("workflow", &key)?).await?;
    Ok(Json(workflow(&gone)?))
}

async fn options(
    State(s): State<AppState>,
    ApiQuery(q): ApiQuery<TaskQuery>,
) -> Result<Json<WorkflowOptionsDto>, ApiError> {
    let project = project_filter(&s, q.project.as_deref()).await?;
    let options = s.workflows.options(project).await?;
    let agent = |a: vett_core::workflow::AgentOption| AgentOptionDto {
        name: a.name,
        title: a.title,
        installed: a.installed,
        models: a.models,
        efforts: a.efforts,
        can_verify: a.can_verify,
    };
    Ok(Json(WorkflowOptionsDto {
        agents: options.agents.into_iter().map(agent).collect(),
        profiles: options.profiles,
    }))
}

async fn runs(
    State(s): State<AppState>,
    ApiQuery(q): ApiQuery<RunsQuery>,
) -> Result<Json<Vec<WorkflowRunDto>>, ApiError> {
    let project = project_filter(&s, q.project.as_deref()).await?;
    let mut runs = s.workflows.runs(project, None).await?;
    if let Some(task) = &q.task {
        // By name too: the runs of a deleted task are still there.
        runs.retain(|r| &r.task_slug == task || &r.task.to_string() == task);
    }
    Ok(Json(runs.iter().map(run_dto).collect::<Result<_, _>>()?))
}

async fn run(
    State(s): State<AppState>,
    UrlPath(key): UrlPath<String>,
) -> Result<Json<WorkflowRunDto>, ApiError> {
    let found = s.workflows.run(id("workflow run", &key)?).await?;
    Ok(Json(run_dto(&found)?))
}

/// How the newest run of each task is doing.
pub async fn progress(
    State(s): State<AppState>,
    ApiQuery(q): ApiQuery<TaskQuery>,
) -> Result<Json<Vec<RunProgressDto>>, ApiError> {
    let project = project_filter(&s, q.project.as_deref()).await?;
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    // Newest first.
    for run in s.workflows.runs(project, None).await? {
        if seen.insert(run.task) {
            let doing = s.workflows.doing(run.id).await;
            let live = doing.into_iter().map(|(node, d)| {
                let (seconds, latest) = (d.seconds, d.latest);
                (node, LiveDto { seconds, latest })
            });
            out.push(progress_of(
                run_dto(&run)?,
                run.task.to_string(),
                live.collect(),
            ));
        }
    }
    Ok(Json(out))
}

/// A command as it is, and a script by its name.
fn in_a_line(n: &WorkflowNodeDto) -> String {
    let command = n.command.as_deref().unwrap_or_default().trim();
    match command.lines().count() {
        0 | 1 => command.to_owned(),
        lines => format!("{} (a script of {lines} lines)", n.title.trim()),
    }
}

fn progress_of(
    run: WorkflowRunDto,
    task_id: String,
    mut live: BTreeMap<String, LiveDto>,
) -> RunProgressDto {
    let title = |id: &String| {
        let node = run.graph.nodes.iter().find(|n| n.id == *id);
        node.map_or_else(|| id.clone(), |n| n.title.clone())
    };
    let mut steps = Vec::new();
    for id in levels(&run.graph).unwrap_or_default().concat() {
        let Some(n) = run.graph.nodes.iter().find(|n| n.id == id) else {
            continue;
        };
        let now = run.nodes.get(&id).cloned().unwrap_or_default();
        steps.push(StepProgressDto {
            title: n.title.clone(),
            kind: n.kind,
            state: now.state,
            reason: now.reason,
            asks: (n.kind == NodeKind::Approval).then(|| n.goal.clone()),
            then: match n.kind {
                NodeKind::Approval => {
                    let after = checks_after(&run.graph, &id).into_iter();
                    after.map(in_a_line).collect()
                }
                _ => Vec::new(),
            },
            live: live.remove(&id),
            by_hand: now.by_hand,
            sent_back: n.redo.as_ref().map(|r| SentBackDto {
                to: title(&r.step),
                rounds: now.rounds,
                times: r.times,
            }),
            id,
        });
    }
    let settled = |s: &&StepProgressDto| matches!(s.state, NodeState::Passed | NodeState::Skipped);
    RunProgressDto {
        done: steps.iter().filter(settled).count(),
        steps,
        live: live.remove(""),
        run: run.id,
        task: run.task,
        task_id,
        project: run.project,
        state: run.state,
        reason: run.reason,
        held: run.held,
        cost_usd: run.cost_usd,
    }
}

pub async fn act(
    State(s): State<AppState>,
    UrlPath(key): UrlPath<String>,
    ApiJson(req): ApiJson<RunActionReq>,
) -> Result<Json<WorkflowRunDto>, ApiError> {
    let action = match req {
        RunActionReq::Edit { graph: new } => Action::Edit(graph(&new)?),
        RunActionReq::Approve {
            graph: new,
            cost_cap_usd,
        } => Action::Approve {
            graph: new.as_ref().map(graph).transpose()?,
            cost_cap_usd,
        },
        RunActionReq::Cancel => Action::Cancel,
        RunActionReq::PassNode { node } => Action::Pass(node),
        RunActionReq::RetryNode { node, note } => Action::Retry { node, note },
        RunActionReq::SkipNode { node } => Action::Skip(node),
    };
    let (run, jobs) = s.workflows.act(id("workflow run", &key)?, action).await?;
    s.run_workflow(jobs);
    Ok(Json(run_dto(&run)?))
}

/// `POST /v1/tasks/{key}/workflow-runs`.
async fn start(
    State(s): State<AppState>,
    UrlPath(key): UrlPath<String>,
    ApiQuery(q): ApiQuery<TaskQuery>,
    ApiJson(req): ApiJson<NewRunReq>,
) -> Result<Json<WorkflowRunDto>, ApiError> {
    let project = project_filter(&s, q.project.as_deref()).await?;
    let task = s.tasks.resolve(project, &key).await?;
    let from = req.workflow.as_deref().map(|w| id("workflow", w));
    let new = NewRun {
        workflow: from.transpose()?,
        graph: req.graph.as_ref().map(graph).transpose()?,
        wish: req.wish,
    };
    let (run, jobs) = s.workflows.create(&task, new).await?;
    s.run_workflow(jobs);
    Ok(Json(run_dto(&run)?))
}

/// Answers once the agent is done. When the client goes away this is dropped, `waits` with it,
/// and the agent is stopped; its end is still awaited, on a task of its own.
async fn suggest(
    State(s): State<AppState>,
    ApiJson(req): ApiJson<SuggestReq>,
) -> Result<Json<SuggestionDto>, ApiError> {
    let project = project_filter(&s, req.project.as_deref()).await?;
    let task = match &req.task {
        Some(key) => Some(s.tasks.resolve(project, key).await?),
        None => None,
    };
    let wish = Wish {
        project,
        task,
        prompt: req.prompt,
        now: req.graph.as_ref().map(graph).transpose()?,
        earlier: req.earlier,
    };
    let (waits, gone) = tokio::sync::oneshot::channel::<()>();
    let gone = Box::pin(async move {
        let _ = gone.await;
    });
    let workflows = s.workflows.clone();
    let work = tokio::spawn(async move { workflows.suggest(wish, gone).await });
    let done = work.await;
    drop(waits);
    let found = done.map_err(|e| ApiError::internal(e.to_string()))??;
    Ok(Json(SuggestionDto {
        name: found.plan.name,
        why: found.plan.why,
        graph: same(&found.plan.graph)?,
        cost_usd: found.cost_usd,
    }))
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use vett_core::workflow as core;

    use super::*;

    /// All fields of a node, so that one added on one side only is noticed.
    #[test]
    fn both_sides_speak_the_same_json_and_find_the_same_wrong() {
        let by = json!({"agent": "a", "model": "m", "effort": "e", "profile": "p", "why": "w"});
        let nodes = json!([
            {"id": "a", "title": "A", "kind": "agent", "goal": "g", "needs": [], "run_by": by,
             "verify_by": by, "writes": true, "paths": ["src/**"], "done_when": ["d"],
             "at": [1.0, 2.0]},
            {"id": "c", "title": "C", "kind": "check", "goal": "", "needs": ["a"],
             "command": "make", "waits": true, "writes": false, "redo": {"step": "a", "times": 9}},
            {"id": "p", "title": "", "kind": "approval", "goal": "", "needs": ["x", "p"],
             "writes": false, "redo": {"step": "c", "times": 1}},
        ]);
        let dto: GraphDto = serde_json::from_value(json!({ "nodes": nodes })).unwrap();
        let ours = graph(&dto).unwrap();
        assert_eq!(same::<GraphDto>(&ours).unwrap(), dto);
        assert_eq!(
            serde_json::to_value(&ours).unwrap(),
            json!({ "nodes": nodes })
        );
        let wrong = core::validate(&ours);
        assert_eq!(wrong.len(), 6);
        assert_eq!(wrong, vett_api::workflow::validate(&dto));
        assert_eq!(core::MAX_NODES, vett_api::workflow::MAX_NODES);
        assert_eq!(core::MAX_ROUNDS, vett_api::workflow::MAX_ROUNDS);
        assert_eq!(
            vett_core::event::EventKind::WorkflowRunChanged.as_str(),
            vett_api::workflow::RUN_CHANGED
        );
        for state in [
            "pending",
            "running",
            "verifying",
            "waiting",
            "passed",
            "failed",
            "skipped",
        ] {
            let ours: core::NodeState = serde_json::from_value(json!(state)).unwrap();
            same::<vett_api::workflow::NodeState>(&ours).unwrap();
        }
        for state in [
            "planning",
            "draft",
            "running",
            "waiting",
            "done",
            "failed",
            "cancelled",
        ] {
            let ours: core::RunState = serde_json::from_value(json!(state)).unwrap();
            assert_eq!(ours.as_str(), state);
            same::<vett_api::workflow::RunState>(&ours).unwrap();
        }
    }
}
