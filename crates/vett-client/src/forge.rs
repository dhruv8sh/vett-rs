//! Typed calls for GitHub data (`/v1/forge/...`).

use std::pin::Pin;

use futures::Stream;
use vett_api::{
    BoardViewsDto, CiJobsDto, CiJobsParams, CiLogDto, CiLogParams, CiRerunReq, CiRunsParams,
    CreateLabelReq, EditLabelsReq, ForgeItemDto, ForgeMetaParams, IssueDto, IssueShowDto,
    IssueShowParams, ItemKindDto, ItemUpdateDto, LabelDto, ListDto, ListParams, MilestoneDto,
    MilestoneItemsParams, PullRequestDto, SetBlockedByReq, SetDraftReq, SetMilestoneReq,
    SetParentReq, SetStatusReq, StreamFrameDto, ViewItemsDto, ViewItemsParams, WorkflowRunDto,
    routes,
};

use crate::{Client, ClientError};

impl Client {
    /// `GET /v1/forge/prs`.
    pub async fn prs(&self, params: &ListParams) -> Result<ListDto<PullRequestDto>, ClientError> {
        self.get_query(routes::FORGE_PRS, params).await
    }

    /// `GET /v1/forge/prs/stream`: streams per-repo batches as each repository finishes.
    pub async fn prs_stream(
        &self,
        params: &ListParams,
    ) -> Result<
        Pin<Box<dyn Stream<Item = Result<StreamFrameDto<PullRequestDto>, ClientError>> + Send>>,
        ClientError,
    > {
        self.open_json_stream(routes::FORGE_PRS_STREAM, params)
            .await
    }

    /// `GET /v1/forge/issues`.
    pub async fn issues(&self, params: &ListParams) -> Result<ListDto<IssueDto>, ClientError> {
        self.get_query(routes::FORGE_ISSUES, params).await
    }

    /// `POST /v1/forge/items/{owner}/{name}/{number}/comment`: comments `body` on issue or
    /// pull request `number`; the comment's URL.
    pub async fn comment(
        &self,
        repo: &str,
        number: u64,
        body: &str,
    ) -> Result<vett_api::CommentDto, ClientError> {
        self.post(
            &routes::forge_item_comment(repo, number),
            &vett_api::CommentReq {
                body: body.to_string(),
            },
        )
        .await
    }

    /// `POST /v1/forge/items/{owner}/{name}/{number}/assignees`: adds `logins` to issue
    /// `number`'s assignees.
    pub async fn add_assignees(
        &self,
        repo: &str,
        number: u64,
        logins: &[String],
    ) -> Result<ItemUpdateDto, ClientError> {
        self.post(
            &routes::forge_item_assignees(repo, number),
            &vett_api::AddAssigneesReq {
                add: logins.to_vec(),
            },
        )
        .await
    }

    /// `GET /v1/forge/issues/graph`: the filtered issue dependency graph and its views.
    pub async fn issue_graph(
        &self,
        params: &vett_api::IssueGraphParams,
    ) -> Result<vett_api::IssueGraphDto, ClientError> {
        self.get_query(routes::FORGE_ISSUE_GRAPH, params).await
    }

    /// `GET /v1/forge/issues/plan`: the filtered open issues split into waves and lanes.
    pub async fn issue_plan(
        &self,
        params: &vett_api::IssueGraphParams,
    ) -> Result<vett_api::IssuePlanDto, ClientError> {
        self.get_query(routes::FORGE_ISSUE_PLAN, params).await
    }

    /// `GET /v1/forge/milestones`: every milestone (open and closed) of the repos in scope.
    pub async fn milestones(
        &self,
        params: &ForgeMetaParams,
    ) -> Result<ListDto<MilestoneDto>, ClientError> {
        self.get_query(routes::FORGE_MILESTONES, params).await
    }

    /// `GET /v1/forge/milestones/items`: the issues of milestone `number` of `repo` (PRs only as the issues' linked PRs).
    pub async fn milestone_items(
        &self,
        repo: &str,
        number: u64,
    ) -> Result<ListDto<ForgeItemDto>, ClientError> {
        let params = MilestoneItemsParams {
            repo: repo.to_string(),
            number,
        };
        self.get_query(routes::FORGE_MILESTONE_ITEMS, &params).await
    }

    /// `GET /v1/forge/issues/show`: one issue with its description and comments.
    pub async fn issue(&self, params: &IssueShowParams) -> Result<IssueShowDto, ClientError> {
        self.get_query(routes::FORGE_ISSUE_SHOW, params).await
    }

    /// `GET /v1/forge/project-views`: the boards of the repos in scope with their table views.
    pub async fn project_views(
        &self,
        params: &ForgeMetaParams,
    ) -> Result<ListDto<BoardViewsDto>, ClientError> {
        self.get_query(routes::FORGE_PROJECT_VIEWS, params).await
    }

    /// `GET /v1/forge/project-views/items`: the issues of a project view.
    pub async fn project_view_items(
        &self,
        params: &ViewItemsParams,
    ) -> Result<ViewItemsDto, ClientError> {
        self.get_query(routes::FORGE_PROJECT_VIEW_ITEMS, params)
            .await
    }

    /// `GET /v1/forge/ci/runs`: the newest workflow runs of the repos in scope.
    pub async fn ci_runs(
        &self,
        params: &CiRunsParams,
    ) -> Result<ListDto<WorkflowRunDto>, ClientError> {
        self.get_query(routes::FORGE_CI_RUNS, params).await
    }

    /// `GET /v1/forge/ci/jobs`: a run's jobs with their steps.
    pub async fn ci_jobs(&self, params: &CiJobsParams) -> Result<CiJobsDto, ClientError> {
        self.get_query(routes::FORGE_CI_JOBS, params).await
    }

    /// `GET /v1/forge/ci/log`: the end of a finished job's log.
    pub async fn ci_log(&self, params: &CiLogParams) -> Result<CiLogDto, ClientError> {
        self.get_query(routes::FORGE_CI_LOG, params).await
    }

    /// `POST /v1/forge/ci/rerun`: runs a run's failed jobs again.
    pub async fn ci_rerun_failed(&self, req: &CiRerunReq) -> Result<CiRerunReq, ClientError> {
        self.post(routes::FORGE_CI_RERUN, req).await
    }

    /// `GET /v1/forge/labels`: every label of the repos in scope.
    pub async fn labels(&self, params: &ForgeMetaParams) -> Result<ListDto<LabelDto>, ClientError> {
        self.get_query(routes::FORGE_LABELS, params).await
    }

    /// `POST /v1/forge/items/{owner}/{name}/{number}/milestone`: moves the item into the
    /// open milestone titled `milestone`, or out of its milestone (`None`).
    pub async fn set_milestone(
        &self,
        repo: &str,
        kind: ItemKindDto,
        number: u64,
        milestone: Option<&str>,
    ) -> Result<ItemUpdateDto, ClientError> {
        let req = SetMilestoneReq {
            kind,
            milestone: milestone.map(str::to_string),
        };
        self.post(&routes::forge_item_milestone(repo, number), &req)
            .await
    }

    /// `POST /v1/forge/prs/{owner}/{name}/{number}/draft`: marks the pull request a draft
    /// (`true`) or ready for review (`false`).
    pub async fn set_pr_draft(
        &self,
        repo: &str,
        number: u64,
        draft: bool,
    ) -> Result<ItemUpdateDto, ClientError> {
        self.post(
            &routes::forge_pr_draft(repo, number),
            &SetDraftReq { draft },
        )
        .await
    }

    /// `POST /v1/forge/prs/{owner}/{name}/{number}/merge`: merges the pull request and
    /// settles its task.
    pub async fn merge_pr(
        &self,
        repo: &str,
        number: u64,
        req: &vett_api::MergePrReq,
    ) -> Result<vett_api::MergedPrDto, ClientError> {
        self.post(&routes::forge_pr_merge(repo, number), req).await
    }

    /// `POST /v1/forge/items/{owner}/{name}/{number}/labels`: adds and removes existing
    /// labels.
    pub async fn edit_labels(
        &self,
        repo: &str,
        kind: ItemKindDto,
        number: u64,
        add: &[String],
        remove: &[String],
    ) -> Result<ItemUpdateDto, ClientError> {
        let req = EditLabelsReq {
            kind,
            add: add.to_vec(),
            remove: remove.to_vec(),
        };
        self.post(&routes::forge_item_labels(repo, number), &req)
            .await
    }

    /// `POST /v1/forge/labels`: creates a label in `req.repo`.
    pub async fn create_label(&self, req: &CreateLabelReq) -> Result<LabelDto, ClientError> {
        self.post(routes::FORGE_LABELS, req).await
    }

    /// `POST /v1/forge/items/{owner}/{name}/{number}/parent`: makes issue `number` a
    /// sub-issue of issue `parent`, or of none (`None`).
    pub async fn set_parent(
        &self,
        repo: &str,
        number: u64,
        parent: Option<u64>,
    ) -> Result<ItemUpdateDto, ClientError> {
        self.post(
            &routes::forge_item_parent(repo, number),
            &SetParentReq { parent },
        )
        .await
    }

    /// `POST /v1/forge/items/{owner}/{name}/{number}/blocked-by`: marks issue `number` as
    /// blocked by issue `by` (`blocked`), or no longer.
    pub async fn set_blocked_by(
        &self,
        repo: &str,
        number: u64,
        by: u64,
        blocked: bool,
    ) -> Result<ItemUpdateDto, ClientError> {
        self.post(
            &routes::forge_item_blocked_by(repo, number),
            &SetBlockedByReq { by, blocked },
        )
        .await
    }

    /// `POST /v1/forge/items/{owner}/{name}/{number}/status`: sets the item's Status on the
    /// repository's configured board.
    pub async fn set_status(
        &self,
        repo: &str,
        kind: ItemKindDto,
        number: u64,
        status: &str,
    ) -> Result<ItemUpdateDto, ClientError> {
        let req = SetStatusReq {
            kind,
            status: status.to_string(),
        };
        self.post(&routes::forge_item_status(repo, number), &req)
            .await
    }
}
