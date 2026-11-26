use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};

pub const HEALTH: &str = "/v1/health";
pub const STATUS: &str = "/v1/status";
pub const SHUTDOWN: &str = "/v1/daemon/shutdown";
pub const PROJECTS: &str = "/v1/projects";
/// axum route pattern; build concrete paths with [`project`].
pub const PROJECT: &str = "/v1/projects/{selector}";
pub const FORGE_PRS: &str = "/v1/forge/prs";
pub const FORGE_ISSUES: &str = "/v1/forge/issues";
pub const WORKTREES: &str = "/v1/worktrees";
pub const EVENTS: &str = "/v1/events";
/// SSE event name of the frame the daemon sends just before it ends event streams on
/// shutdown. A stream that ends without it should be resumed.
pub const SHUTDOWN_EVENT: &str = "shutdown";
pub const IDENTITY: &str = "/v1/setup/identity";

pub fn project(selector: &str) -> String {
    format!(
        "/v1/projects/{}",
        utf8_percent_encode(selector, NON_ALPHANUMERIC)
    )
}

pub const TASKS: &str = "/v1/tasks";
/// axum route pattern; build concrete paths with [`task`].
pub const TASK: &str = "/v1/tasks/{key}";
/// axum route pattern; build concrete paths with [`task_abandon`].
pub const TASK_ABANDON: &str = "/v1/tasks/{key}/abandon";

pub fn task(key: &str) -> String {
    format!("/v1/tasks/{}", utf8_percent_encode(key, NON_ALPHANUMERIC))
}

pub fn task_abandon(key: &str) -> String {
    format!("{}/abandon", task(key))
}
