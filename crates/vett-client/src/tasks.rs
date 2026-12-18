//! Typed calls for tasks (`/v1/tasks...`).

use std::time::Duration;

use hyper::Method;
use vett_api::{
    CreateTaskReq, ProjectDto, RegisterProjectReq, SuggestBaseDto, SuggestBaseReq, TaskDto,
    TaskQuery, routes,
};

use crate::{Client, ClientError};

/// How long a base suggestion may take: longer than the daemon's limit on the agent (120 s),
/// so the client does not give up first.
pub const SUGGEST_BASE_TIMEOUT: Duration = Duration::from_secs(150);

impl Client {
    /// `GET /v1/projects`: all registered projects.
    pub async fn projects(&self) -> Result<Vec<ProjectDto>, ClientError> {
        self.get(routes::PROJECTS).await
    }

    /// `POST /v1/projects`: registers the repository at `path`.
    pub async fn register_project(&self, path: &str) -> Result<ProjectDto, ClientError> {
        self.post(
            routes::PROJECTS,
            &RegisterProjectReq {
                path: path.to_string(),
            },
        )
        .await
    }

    /// `GET /v1/tasks`: lists tasks (all or filtered to `project`).
    pub async fn tasks(&self, project: Option<&str>) -> Result<Vec<TaskDto>, ClientError> {
        self.get_query(
            routes::TASKS,
            &TaskQuery {
                project: project.map(str::to_string),
            },
        )
        .await
    }

    /// `POST /v1/tasks`: creates a new task (and its branch/worktree).
    pub async fn create_task(&self, req: &CreateTaskReq) -> Result<TaskDto, ClientError> {
        self.post(routes::TASKS, req).await
    }

    /// `POST /v1/tasks/suggest-base`: the agent's pick of a new task's base branch.
    pub async fn suggest_base(&self, req: &SuggestBaseReq) -> Result<SuggestBaseDto, ClientError> {
        let bytes = serde_json::to_vec(req).map_err(|e| ClientError::Protocol(e.to_string()))?;
        let limit = self.response_timeout.max(SUGGEST_BASE_TIMEOUT);
        self.call_within(limit, Method::POST, routes::TASKS_SUGGEST_BASE, Some(bytes))
            .await
    }
}
