mod authoring;
mod builds;
mod costs;
mod events;
mod forge;
mod issue_graph;
mod launch;
mod milestones;
mod projects;
mod reviews;
mod selection;
mod settings;
mod setup;
mod system;
mod tasks;
mod worktrees;

use std::path::Path;

use axum::Router;
use axum::http::{Method, Uri};
use axum::routing::{delete, get, post, put};
use vett_api::{ErrorBody, ErrorCode, ScopeParam, routes};
use vett_core::project::Project;
use vett_core::services::forge_query::Scope;

use crate::error::ApiError;
use crate::state::AppState;

#[allow(clippy::too_many_lines)] // one line per route
pub fn app(state: AppState) -> Router {
    Router::new()
        .route(routes::HEALTH, get(system::health))
        .route(routes::STATUS, get(system::status))
        .route(routes::GITHUB_LIMITS, get(system::github_limits))
        .route(routes::SHUTDOWN, post(system::shutdown))
        .route(
            routes::PROJECTS,
            get(projects::list).post(projects::register),
        )
        .route(routes::PROJECT, delete(projects::remove))
        .route(routes::REVIEW_GUIDES, get(reviews::guides))
        .route(
            routes::REVIEW_GUIDE,
            put(reviews::set_guide).delete(reviews::forget_guide),
        )
        .route(routes::NOTIFY_TEST, post(system::notify_test))
        .route(routes::UPDATE_CHECK, post(system::update_check))
        .route(routes::UPDATE_INSTALLED, post(system::update_installed))
        .route(routes::COSTS, get(costs::report))
        .route(routes::COSTS_SUMMARY, get(costs::summary))
        .route(routes::SETTINGS, get(settings::list))
        .route(routes::SETTING, put(settings::set).delete(settings::unset))
        .route(routes::PROJECT_SELECTION, get(selection::catalog))
        .route(routes::PROJECT_SELECTION_RESOLVE, post(selection::resolve))
        .route(routes::PROJECT_PROFILE, get(selection::profile))
        .route(
            routes::PROJECT_DEFAULT,
            put(selection::set_project_default).delete(selection::forget_project_default),
        )
        .route(
            routes::USER_DEFAULT,
            put(selection::set_user_default).delete(selection::forget_user_default),
        )
        .route(routes::FORGE_PRS, get(forge::prs))
        .route(routes::FORGE_PRS_STREAM, get(forge::prs_stream))
        .route(routes::FORGE_ISSUES, get(forge::issues))
        .route(routes::FORGE_ISSUE_GRAPH, get(issue_graph::graph))
        .route(routes::FORGE_ISSUE_PLAN, get(issue_graph::plan))
        .route(routes::FORGE_MILESTONES, get(forge::milestones))
        .route(routes::FORGE_MILESTONE_ITEMS, get(forge::milestone_items))
        .route(routes::FORGE_PROJECT_VIEWS, get(forge::project_views))
        .route(
            routes::FORGE_PROJECT_VIEW_ITEMS,
            get(forge::project_view_items),
        )
        .route(
            routes::FORGE_LABELS,
            get(forge::labels).post(forge::create_label),
        )
        .route(routes::FORGE_ITEM_MILESTONE, post(forge::set_milestone))
        .route(routes::FORGE_PR_DRAFT, post(forge::set_pr_draft))
        .route(routes::FORGE_PR_MERGE, post(forge::merge_pr))
        .route(routes::FORGE_ITEM_LABELS, post(forge::edit_labels))
        .route(routes::FORGE_ITEM_PARENT, post(forge::set_parent))
        .route(routes::FORGE_ITEM_BLOCKED_BY, post(forge::set_blocked_by))
        .route(routes::FORGE_ITEM_COMMENT, post(forge::comment))
        .route(routes::FORGE_ITEM_ASSIGNEES, post(forge::add_assignees))
        .route(routes::FORGE_ITEM_STATUS, post(forge::set_status))
        .merge(worktrees::routes())
        .merge(milestones::routes())
        .route(routes::IDENTITY, post(setup::identity))
        .route(routes::EVENTS, get(events::stream))
        .route(routes::TASKS, get(tasks::list).post(tasks::create))
        .route(routes::TASKS_SUGGEST_BASE, post(tasks::suggest_base))
        .route(routes::TASK, get(tasks::show).delete(tasks::delete))
        .route(routes::TASK_ABANDON, post(tasks::abandon))
        .route(routes::TASK_PRIORITY, put(tasks::set_priority))
        .route(routes::TASK_STATUS, put(tasks::set_status))
        .route(routes::TASKS_SYNC_PRS, post(tasks::sync_prs))
        .route(routes::TASK_LAUNCHED, post(tasks::launched))
        .route(routes::TASK_LAUNCH_PLAN, post(tasks::launch_plan))
        .route(routes::TASK_LAUNCH, post(launch::launch))
        .route(routes::SESSIONS, get(launch::list))
        .route(routes::SESSION, get(launch::show))
        .route(routes::SESSION_LOG, get(launch::log))
        .route(routes::TASK_PR_DRAFT, post(authoring::pr_draft))
        .route(routes::TASK_PR, post(authoring::create_pr))
        .route(routes::ISSUES_DRAFT, post(authoring::issue_draft))
        .route(routes::ISSUES, post(authoring::create_issue))
        .route(routes::PROJECT_BOARD, get(authoring::board))
        .route(routes::BUILDS, get(builds::list).post(builds::submit))
        .route(routes::BUILD, get(builds::show))
        .route(routes::BUILD_CANCEL, post(builds::cancel))
        .route(routes::BUILD_LOG, get(builds::log))
        .route(routes::BUILD_FETCH, post(builds::fetch))
        .route(routes::REVIEWS, get(reviews::list))
        .route(routes::REVIEW_REQUESTS, get(reviews::requests))
        .route(
            routes::REVIEW_REQUESTS_STREAM,
            get(reviews::requests_stream),
        )
        .route(routes::REVIEWS_START, post(reviews::start))
        .route(routes::REVIEW, get(reviews::show).delete(reviews::delete))
        .route(routes::REVIEW_DRAFT, put(reviews::edit_draft))
        .route(routes::REVIEW_POST, post(reviews::post))
        .route(routes::REVIEW_CANCEL, post(reviews::cancel))
        .route(routes::REVIEW_LOG, get(reviews::log))
        .fallback(not_found)
        .method_not_allowed_fallback(method_not_allowed)
        .layer(axum::middleware::map_response(add_version_header))
        .with_state(state)
}

async fn method_not_allowed(method: Method, uri: Uri) -> ApiError {
    ApiError::usage(format!("method {method} not allowed for {}", uri.path()))
}

async fn not_found(method: Method, uri: Uri) -> ApiError {
    ApiError::not_found(format!("no such endpoint: {method} {}", uri.path()))
}

/// For `scope=current`, a git checkout vett cannot use as a project (no GitHub `origin`, a
/// bare repository, a submodule) means "not inside a project" (exit 3), not a usage error.
/// `project add` reports the same conditions as `invalid`.
pub(crate) fn not_a_project(e: ApiError) -> ApiError {
    if e.0.code != ErrorCode::Invalid {
        return e;
    }
    ApiError(ErrorBody {
        code: ErrorCode::NotFound,
        message: format!("{}, so it is not a vett project", e.0.message),
        hint: e.0.hint,
    })
}

/// `scope=current` needs `cwd`; it registers the project on first use.
/// `scope=all` with a `cwd` inside an unregistered repo registers it too, best effort,
/// so the very first `vett list prs` inside a repo shows that repo.
pub(crate) async fn resolve_scope(
    s: &AppState,
    scope: ScopeParam,
    cwd: Option<&str>,
) -> Result<Scope, ApiError> {
    match scope {
        ScopeParam::Current => {
            let cwd = cwd.ok_or_else(|| ApiError::usage("`cwd` is required when scope=current"))?;
            match s.projects.resolve_current(Path::new(cwd)).await {
                Ok(project) => Ok(Scope::Project(project)),
                Err(e) => Err(not_a_project(ApiError::from(e))),
            }
        }
        ScopeParam::All => {
            if let Some(cwd) = cwd
                && let Err(e) = s.projects.resolve_current(Path::new(cwd)).await
            {
                tracing::debug!(%e, cwd, "cwd is not a registrable project");
            }
            Ok(Scope::All)
        }
    }
}

/// The projects a `projects` filter names (comma-separated names, ids, roots or `owner/name`
/// slugs), or `None` when it names none. One unknown selector fails the request.
pub(crate) async fn selected_projects(
    s: &AppState,
    projects: Option<&str>,
) -> Result<Option<Vec<Project>>, ApiError> {
    let selectors: Vec<&str> = projects
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .collect();
    if selectors.is_empty() {
        return Ok(None);
    }
    let mut found: Vec<Project> = Vec::with_capacity(selectors.len());
    for selector in selectors {
        let project = reviews::find_project(s, selector).await?;
        if !found.iter().any(|p| p.id == project.id) {
            found.push(project);
        }
    }
    Ok(Some(found))
}

/// The projects of `projects` when it names any, else [`resolve_scope`].
pub(crate) async fn resolve_scope_in(
    s: &AppState,
    scope: ScopeParam,
    cwd: Option<&str>,
    projects: Option<&str>,
) -> Result<Scope, ApiError> {
    match selected_projects(s, projects).await? {
        Some(projects) => Ok(Scope::Projects(projects)),
        None => resolve_scope(s, scope, cwd).await,
    }
}

/// Every response says which vett answered: clients restart a daemon whose
/// answers lack it, taking it for an older build.
pub(crate) async fn add_version_header(
    mut response: axum::response::Response,
) -> axum::response::Response {
    let headers = response.headers_mut();
    headers.insert(
        "x-vett-version",
        axum::http::HeaderValue::from_static(vett_api::VERSION),
    );
    if let Ok(build) = axum::http::HeaderValue::from_str(vett_api::build::fingerprint()) {
        headers.insert(vett_api::build::BUILD_HEADER, build);
    }
    response
}
