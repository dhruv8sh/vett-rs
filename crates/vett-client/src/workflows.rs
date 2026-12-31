//! Typed calls for workflows and their runs.

use std::time::Duration;

use vett_api::workflow::{
    NewRunReq, RunActionReq, RunProgressDto, RunsQuery, SaveWorkflowReq, SuggestReq, SuggestionDto,
    WorkflowDto, WorkflowOptionsDto, WorkflowRunDto,
};
use vett_api::{TaskQuery, routes};

use crate::{Client, ClientError};

/// An agent plans for minutes, and may be asked twice.
const SUGGESTING: Duration = Duration::from_secs(40 * 60);

impl Client {
    pub async fn workflows(&self) -> Result<Vec<WorkflowDto>, ClientError> {
        self.get(routes::WORKFLOWS).await
    }

    pub async fn create_workflow(&self, w: &SaveWorkflowReq) -> Result<WorkflowDto, ClientError> {
        self.post(routes::WORKFLOWS, w).await
    }

    pub async fn save_workflow(
        &self,
        id: &str,
        w: &SaveWorkflowReq,
    ) -> Result<WorkflowDto, ClientError> {
        self.put(&routes::workflow(id), w).await
    }

    /// Answers the one that was deleted.
    pub async fn delete_workflow(&self, id: &str) -> Result<WorkflowDto, ClientError> {
        self.delete(&routes::workflow(id)).await
    }

    /// How the newest run of each task is doing, now.
    pub async fn workflow_progress(&self) -> Result<Vec<RunProgressDto>, ClientError> {
        self.get(routes::WORKFLOW_PROGRESS).await
    }

    /// Answers when the agent is done, which takes minutes. Dropped, it stops the agent.
    pub async fn suggest_workflow(&self, req: &SuggestReq) -> Result<SuggestionDto, ClientError> {
        self.post_within(SUGGESTING, routes::WORKFLOW_SUGGESTIONS, None, req)
            .await
    }

    pub async fn workflow_options(
        &self,
        project: Option<String>,
    ) -> Result<WorkflowOptionsDto, ClientError> {
        self.get_query(routes::WORKFLOW_OPTIONS, &TaskQuery { project })
            .await
    }

    pub async fn workflow_runs(&self, q: &RunsQuery) -> Result<Vec<WorkflowRunDto>, ClientError> {
        self.get_query(routes::WORKFLOW_RUNS, q).await
    }

    pub async fn workflow_run(&self, id: &str) -> Result<WorkflowRunDto, ClientError> {
        self.get(&routes::workflow_run(id)).await
    }

    /// Answers at once, also when an agent is to suggest the graph.
    pub async fn new_workflow_run(
        &self,
        task: &str,
        project: Option<String>,
        req: &NewRunReq,
    ) -> Result<WorkflowRunDto, ClientError> {
        let query = TaskQuery { project };
        self.post_query(&routes::task_workflow_runs(task), &query, req)
            .await
    }

    pub async fn act_on_workflow_run(
        &self,
        id: &str,
        action: &RunActionReq,
    ) -> Result<WorkflowRunDto, ClientError> {
        self.post(&routes::workflow_run(id), action).await
    }
}
