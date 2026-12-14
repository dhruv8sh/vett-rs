//! Agent sessions the daemon starts itself: `POST /v1/tasks/{key}/launch` (from a paired
//! phone, or any client) and the background sessions it can then list and follow.

use serde::{Deserialize, Serialize};

/// Where a launched session runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LaunchHow {
    /// A terminal window on this computer's desktop, to take over later.
    #[default]
    Window,
    /// No window: `claude -p`, its output in a log the phone can follow.
    Background,
}

impl LaunchHow {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Window => "window",
            Self::Background => "background",
        }
    }
}

/// Body of `POST /v1/tasks/{key}/launch`: the daemon resolves the task's selection (as
/// `launch-plan` does) and starts the session on this computer.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TaskStartReq {
    /// What to ask; may be empty for a window (an interactive session waits for input).
    #[serde(default)]
    pub prompt: String,
    #[serde(default)]
    pub how: LaunchHow,
}

/// What `POST /v1/tasks/{key}/launch` started.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskStartedDto {
    pub how: LaunchHow,
    /// The terminal program for a window.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal: Option<String>,
    /// The background session, to follow with `GET /v1/sessions/{id}/log`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionDto>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

/// A background session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionDto {
    pub id: String,
    /// The task's id and slug.
    pub task_id: String,
    pub task: String,
    pub project: String,
    /// `running`, `finished` or `failed` (did not start, or the daemon stopped meanwhile).
    pub state: String,
    pub started_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    /// Who started it: `local`, or `device:<name>`.
    pub origin: String,
}

impl SessionDto {
    pub fn is_finished(&self) -> bool {
        self.state != "running"
    }
}

/// A slice of a session's log; same semantics as [`crate::BuildLogDto`].
pub type SessionLogDto = crate::BuildLogDto;
/// Query of `GET /v1/sessions/{id}/log`.
pub type SessionLogParams = crate::BuildLogParams;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bare_request_opens_a_window() {
        let req: TaskStartReq = serde_json::from_str("{}").unwrap();
        assert_eq!(req.how, LaunchHow::Window);
        let req: TaskStartReq =
            serde_json::from_str(r#"{"prompt":"go","how":"background"}"#).unwrap();
        assert_eq!(req.how, LaunchHow::Background);
    }
}
