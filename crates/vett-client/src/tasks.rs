//! Typed calls for tasks (`/v1/tasks...`).

use std::time::Duration;

use hyper::Method;
use vett_api::{SuggestBaseDto, SuggestBaseReq, routes};

use crate::{Client, ClientError};

/// How long a base suggestion may take: longer than the daemon's limit on the agent (120 s),
/// so the client does not give up first.
pub const SUGGEST_BASE_TIMEOUT: Duration = Duration::from_secs(150);

impl Client {
    /// `POST /v1/tasks/suggest-base`: the agent's pick of a new task's base branch.
    pub async fn suggest_base(&self, req: &SuggestBaseReq) -> Result<SuggestBaseDto, ClientError> {
        let bytes = serde_json::to_vec(req).map_err(|e| ClientError::Protocol(e.to_string()))?;
        let limit = self.response_timeout.max(SUGGEST_BASE_TIMEOUT);
        self.call_within(limit, Method::POST, routes::TASKS_SUGGEST_BASE, Some(bytes))
            .await
    }
}
