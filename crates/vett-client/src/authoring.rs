//! Typed calls for opening pull requests and creating issues.

use std::time::Duration;

use hyper::Method;
use serde::Serialize;
use serde::de::DeserializeOwned;
use vett_api::{
    BoardDto, CreateIssueReq, CreatePrReq, IssueCreatedDto, IssueDraftDto, IssueDraftReq,
    PrCreatedDto, PrDraftDto, PrDraftReq, TaskQuery, routes,
};

use crate::{Client, ClientError};

/// How long drafting may take: longer than the daemon's limit on the agent (300 s), so the
/// client does not give up first.
pub const DRAFT_TIMEOUT: Duration = Duration::from_secs(330);
/// How long creating may take: a push and `gh` calls (120 s each at most) and the rest.
pub const CREATE_TIMEOUT: Duration = Duration::from_secs(330);

impl Client {
    pub(crate) async fn post_within<B: Serialize, T: DeserializeOwned>(
        &self,
        limit: Duration,
        path: &str,
        project: Option<&str>,
        body: &B,
    ) -> Result<T, ClientError> {
        let qs = serde_urlencoded::to_string(TaskQuery {
            project: project.map(str::to_string),
        })
        .map_err(|e| ClientError::Protocol(e.to_string()))?;
        let full = if qs.is_empty() {
            path.to_string()
        } else {
            format!("{path}?{qs}")
        };
        let bytes = serde_json::to_vec(body).map_err(|e| ClientError::Protocol(e.to_string()))?;
        let limit = self.response_timeout.max(limit);
        self.call_within(limit, Method::POST, &full, Some(bytes))
            .await
    }

    /// `POST /v1/tasks/{key}/pr/draft`: checks the branch and drafts its pull request.
    pub async fn pr_draft(
        &self,
        task: &str,
        project: Option<&str>,
        req: &PrDraftReq,
    ) -> Result<PrDraftDto, ClientError> {
        self.post_within(DRAFT_TIMEOUT, &routes::task_pr_draft(task), project, req)
            .await
    }

    /// `POST /v1/tasks/{key}/pr`: pushes the branch and opens the pull request.
    pub async fn create_pr(
        &self,
        task: &str,
        project: Option<&str>,
        req: &CreatePrReq,
    ) -> Result<PrCreatedDto, ClientError> {
        self.post_within(CREATE_TIMEOUT, &routes::task_pr(task), project, req)
            .await
    }

    /// `POST /v1/issues/draft`.
    pub async fn issue_draft(&self, req: &IssueDraftReq) -> Result<IssueDraftDto, ClientError> {
        self.post_within(DRAFT_TIMEOUT, routes::ISSUES_DRAFT, None, req)
            .await
    }

    /// `POST /v1/issues`.
    pub async fn create_issue(&self, req: &CreateIssueReq) -> Result<IssueCreatedDto, ClientError> {
        self.post_within(CREATE_TIMEOUT, routes::ISSUES, None, req)
            .await
    }

    /// `GET /v1/projects/{selector}/board`.
    pub async fn board(&self, project: &str) -> Result<BoardDto, ClientError> {
        self.get(&routes::project_board(project)).await
    }
}
