use std::collections::HashMap;
use std::path::Path;

use axum::Json;
use axum::extract::{Path as UrlPath, State};
use vett_api::{
    AbandonTaskReq, CreateTaskReq, DeleteTaskQuery, DeletedTaskDto, SetPriorityReq,
    SetTaskStatusReq, SuggestBaseDto, SuggestBaseReq, TaskDto, TaskLaunchPlanDto, TaskLaunchReq,
    TaskLaunchedReq, TaskMovedDto, TaskQuery, TaskSyncDto,
};
use vett_core::ids::ProjectId;
use vett_core::project::{ParseSlugError, Project, RepoSlug};
use vett_core::selection::{ContextItem, ContextOrigin, WorkKind};
use vett_core::services::tasks::{Launch, NewTask};
use vett_core::settings::{AgentClass, ProfileOverride};
use vett_core::task::{Task, TaskKind};

use super::not_a_project;
use crate::convert;
use crate::error::ApiError;
use crate::extract::{ApiJson, ApiQuery};
use crate::state::AppState;

pub async fn list(
    State(s): State<AppState>,
    ApiQuery(q): ApiQuery<TaskQuery>,
) -> Result<Json<Vec<TaskDto>>, ApiError> {
    let project = project_filter(&s, q.project.as_deref()).await?;
    let tasks = s.tasks.list(project).await?;
    dtos(&s, &tasks).await.map(Json)
}

pub async fn create(
    State(s): State<AppState>,
    ApiJson(req): ApiJson<CreateTaskReq>,
) -> Result<Json<TaskDto>, ApiError> {
    let project = target_project(&s, req.project.as_deref(), req.cwd.as_deref()).await?;
    let kind = match req.kind.as_deref() {
        None => TaskKind::default(),
        Some(k) => TaskKind::parse(k).ok_or_else(|| {
            ApiError::invalid(format!(
                "unknown task kind `{k}`; use dev, review, triage or custom"
            ))
        })?,
    };
    let priority = req
        .priority
        .as_deref()
        .map(convert::priority)
        .transpose()?
        .unwrap_or_default();
    let task = s
        .tasks
        .create(NewTask {
            project: project.id,
            name: req.name,
            kind,
            base: req.base,
            owned_paths: req.owned_paths,
            priority,
            issue: req.issue,
            pr: req.pr,
            adopt_pr: req.adopt_pr,
        })
        .await?;
    Ok(Json(convert::task(&task, Some(&project))))
}

/// Asks the agent for a new task's base branch. Creates nothing.
pub async fn suggest_base(
    State(s): State<AppState>,
    ApiJson(req): ApiJson<SuggestBaseReq>,
) -> Result<Json<SuggestBaseDto>, ApiError> {
    let project = target_project(&s, req.project.as_deref(), req.cwd.as_deref()).await?;
    let issue = match req.issue {
        Some(i) if i.repo.is_empty() => Some((project.require_repo()?.clone(), i.number)),
        Some(i) => {
            let repo: RepoSlug = i
                .repo
                .parse()
                .map_err(|e: ParseSlugError| ApiError::invalid(format!("issue repository: {e}")))?;
            Some((repo, i.number))
        }
        None => None,
    };
    // The project's helper profile with this request's overrides, checked first.
    let over = ProfileOverride {
        agent: req.agent,
        model: req.model,
        effort: req.effort,
    };
    let profile = s
        .settings
        .profile(Some(project.id), AgentClass::Helper)
        .await?
        .with(AgentClass::Helper, &over)
        .map_err(ApiError::invalid)?;
    // Before gathering anything: without an agent there is nothing to ask.
    let advisor = s.agent.advisor()?;
    s.costs.gate(Some(project.id), req.force_over_cap).await?;
    let reference = issue.as_ref().map_or_else(
        || format!("base:{}", project.name),
        |(repo, n)| format!("base:{repo}#{n}"),
    );
    let advisor = vett_core::services::costs::MeteredAdvisor {
        inner: advisor,
        costs: s.costs.clone(),
        project: Some(project.id),
        reference,
    };
    let _busy = s.keep_awake.helper_call();
    let (_, ctx) = s.base.context(project.id, issue).await?;
    let suggestion = s.base.suggest(&advisor, &ctx, &profile).await?;
    Ok(Json(SuggestBaseDto {
        base: suggestion.base,
        reason: suggestion.reason,
        default_branch: ctx.default_branch,
    }))
}

/// `project` (a selector), else the project containing `cwd`.
pub(crate) async fn target_project(
    s: &AppState,
    project: Option<&str>,
    cwd: Option<&str>,
) -> Result<Project, ApiError> {
    match (project, cwd) {
        (Some(selector), _) => super::reviews::find_project(s, selector).await,
        (None, Some(cwd)) => s
            .projects
            .resolve_current(Path::new(cwd))
            .await
            .map_err(|e| not_a_project(ApiError::from(e))),
        (None, None) => Err(ApiError::usage(
            "pass `project`, or a `cwd` inside a registered repository",
        )),
    }
}

pub async fn show(
    State(s): State<AppState>,
    UrlPath(key): UrlPath<String>,
    ApiQuery(q): ApiQuery<TaskQuery>,
) -> Result<Json<TaskDto>, ApiError> {
    let project = project_filter(&s, q.project.as_deref()).await?;
    let task = s.tasks.resolve(project, &key).await?;
    one(&s, &task).await.map(Json)
}

pub async fn abandon(
    State(s): State<AppState>,
    UrlPath(key): UrlPath<String>,
    ApiQuery(q): ApiQuery<TaskQuery>,
    ApiJson(req): ApiJson<AbandonTaskReq>,
) -> Result<Json<TaskDto>, ApiError> {
    let project = project_filter(&s, q.project.as_deref()).await?;
    let task = s.tasks.resolve(project, &key).await?;
    let task = s
        .tasks
        .abandon(task.id, req.remove_worktree, req.force)
        .await?;
    one(&s, &task).await.map(Json)
}

/// `DELETE /v1/tasks/{key}`.
pub async fn delete(
    State(s): State<AppState>,
    UrlPath(key): UrlPath<String>,
    ApiQuery(q): ApiQuery<DeleteTaskQuery>,
) -> Result<Json<DeletedTaskDto>, ApiError> {
    let project = project_filter(&s, q.project.as_deref()).await?;
    let task = s.tasks.resolve(project, &key).await?;
    let gone = s
        .tasks
        .delete(task.id, q.remove_worktree, q.force, q.delete_branch)
        .await?;
    let dto = one(&s, &gone.task).await?;
    Ok(Json(DeletedTaskDto {
        task: dto,
        branch_deleted: gone.branch_deleted,
        branch_error: gone.branch_error,
    }))
}

/// `PUT /v1/tasks/{key}/priority`.
pub async fn set_priority(
    State(s): State<AppState>,
    UrlPath(key): UrlPath<String>,
    ApiQuery(q): ApiQuery<TaskQuery>,
    ApiJson(req): ApiJson<SetPriorityReq>,
) -> Result<Json<TaskDto>, ApiError> {
    let priority = convert::priority(&req.priority)?;
    let project = project_filter(&s, q.project.as_deref()).await?;
    let task = s.tasks.resolve(project, &key).await?;
    let task = s.tasks.set_priority(task.id, priority).await?;
    one(&s, &task).await.map(Json)
}

/// `PUT /v1/tasks/{key}/status`.
pub async fn set_status(
    State(s): State<AppState>,
    UrlPath(key): UrlPath<String>,
    ApiQuery(q): ApiQuery<TaskQuery>,
    ApiJson(req): ApiJson<SetTaskStatusReq>,
) -> Result<Json<TaskDto>, ApiError> {
    let status = convert::task_status(&req.status)?;
    let project = project_filter(&s, q.project.as_deref()).await?;
    let task = s.tasks.resolve(project, &key).await?;
    let task = s.tasks.set_status(task.id, status).await?;
    one(&s, &task).await.map(Json)
}

/// `POST /v1/tasks/sync-prs`: every project's tasks, or `project`'s.
pub async fn sync_prs(
    State(s): State<AppState>,
    ApiQuery(q): ApiQuery<TaskQuery>,
) -> Result<Json<TaskSyncDto>, ApiError> {
    let project = project_filter(&s, q.project.as_deref()).await?;
    let report = s.tasks.sync_prs(project).await?;
    s.evaluate_worktrees().await;
    let tasks: Vec<Task> = report.moved.iter().map(|m| m.task.clone()).collect();
    let dtos = dtos(&s, &tasks).await?;
    let moved = report
        .moved
        .iter()
        .zip(dtos)
        .map(|(m, task)| TaskMovedDto {
            task,
            from: m.from.as_str().to_string(),
            pr: m.pr,
        })
        .collect();
    Ok(Json(TaskSyncDto {
        moved,
        warnings: report.warnings,
    }))
}

/// Records a launched Claude Code session (`task.launched`); the client opened the window.
pub async fn launched(
    State(s): State<AppState>,
    UrlPath(key): UrlPath<String>,
    ApiQuery(q): ApiQuery<TaskQuery>,
    ApiJson(req): ApiJson<TaskLaunchedReq>,
) -> Result<Json<TaskDto>, ApiError> {
    let project = project_filter(&s, q.project.as_deref()).await?;
    let task = s.tasks.resolve(project, &key).await?;
    let task = s
        .tasks
        .record_launch(
            task.id,
            Launch {
                mode: req.mode,
                effort: req.effort,
                terminal: req.terminal,
                launcher: req.launcher,
            },
        )
        .await?;
    one(&s, &task).await.map(Json)
}

/// Resolves what a task's session runs as (`WorkKind::Task`): the persona and context files
/// are read from the project's clone and checked, the model, effort and mode are the
/// selection's. The prompt's `@` mentions come first in the context and are not read here.
/// Nothing is recorded.
pub async fn launch_plan(
    State(s): State<AppState>,
    UrlPath(key): UrlPath<String>,
    ApiQuery(q): ApiQuery<TaskQuery>,
    ApiJson(req): ApiJson<TaskLaunchReq>,
) -> Result<Json<TaskLaunchPlanDto>, ApiError> {
    let project = project_filter(&s, q.project.as_deref()).await?;
    let task = s.tasks.resolve(project, &key).await?;
    plan_for(&s, &task, req).await.map(Json)
}

/// [`launch_plan`] for a resolved task; also what `POST /v1/tasks/{key}/launch` runs with.
pub(crate) async fn plan_for(
    s: &AppState,
    task: &Task,
    req: TaskLaunchReq,
) -> Result<TaskLaunchPlanDto, ApiError> {
    let request = convert::selection_request(req.selection)?;
    let selection = s
        .selection
        .resolve(task.project, WorkKind::Task, &request)
        .await?
        .with_mentions(&req.mentions);
    // The mentions are in the prompt, which Claude Code reads from the worktree.
    let mut files = selection.clone();
    files.context.retain(|item| {
        !matches!(
            item,
            ContextItem::File {
                origin: ContextOrigin::Mention,
                ..
            }
        )
    });
    let prepared = s.selection.load(task.project, files).await?;
    let selection = prepared.selection;
    // A launch goes on without the issue: the session can still read it itself.
    let mut warnings = Vec::new();
    let issue = match s.tasks.issue_context(task).await {
        Ok(text) => text,
        Err(e) => {
            warnings.push(format!(
                "issue #{} not added to the prompt: {e}",
                task.issue.unwrap_or_default()
            ));
            None
        }
    };
    let project_root = Some(
        s.projects
            .find(&task.project.to_string())
            .await?
            .root
            .display()
            .to_string(),
    );
    Ok(TaskLaunchPlanDto {
        profile: selection.profile.map(|(name, _)| name.to_string()),
        mode: selection
            .permission_mode
            .unwrap_or_else(|| "default".to_string()),
        effort: selection.effort,
        model: selection.model,
        persona: prepared.persona_text,
        context: prepared.context_files.into_iter().map(|g| g.path).collect(),
        issue,
        warnings,
        project_root,
    })
}

pub(crate) async fn project_filter(
    s: &AppState,
    selector: Option<&str>,
) -> Result<Option<ProjectId>, ApiError> {
    match selector {
        Some(sel) => Ok(Some(s.projects.find(sel).await?.id)),
        None => Ok(None),
    }
}

pub(crate) async fn one(s: &AppState, task: &Task) -> Result<TaskDto, ApiError> {
    Ok(dtos(s, std::slice::from_ref(task)).await?.remove(0))
}

async fn dtos(s: &AppState, tasks: &[Task]) -> Result<Vec<TaskDto>, ApiError> {
    let projects: HashMap<ProjectId, Project> = s
        .projects
        .list()
        .await?
        .into_iter()
        .map(|p| (p.id, p))
        .collect();
    Ok(tasks
        .iter()
        .map(|t| convert::task(t, projects.get(&t.project)))
        .collect())
}
