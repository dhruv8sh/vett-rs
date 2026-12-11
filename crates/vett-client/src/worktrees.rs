//! Typed calls for worktrees (`/v1/worktrees...`).

use vett_api::{
    DiskUsageDto, GcReportDto, GcReq, ListDto, PruneReportDto, PruneReq, ScopeParams,
    WorktreeMapDto, routes,
};

use crate::{Client, ClientError};

impl Client {
    /// `GET /v1/worktrees/map`: every worktree in scope with the agents running in it.
    pub async fn worktree_map(&self, params: &ScopeParams) -> Result<WorktreeMapDto, ClientError> {
        self.get_query(routes::WORKTREES_MAP, params).await
    }

    /// [`Self::worktree_map`] without the slow per-worktree git work: rows, kinds, tasks, pull
    /// requests and agents only (`quick` is set; dirty and suggestion fields are empty).
    pub async fn worktree_map_quick(
        &self,
        params: &ScopeParams,
    ) -> Result<WorktreeMapDto, ClientError> {
        let params = vett_api::WorktreeMapParams {
            scope: params.scope,
            cwd: params.cwd.clone(),
            projects: params.projects.clone(),
            quick: true,
        };
        self.get_query(routes::WORKTREES_MAP, &params).await
    }

    /// `GET /v1/worktrees/du`: the disk each worktree in scope uses.
    pub async fn worktree_du(
        &self,
        params: &ScopeParams,
    ) -> Result<ListDto<DiskUsageDto>, ClientError> {
        self.get_query(routes::WORKTREES_DU, params).await
    }

    /// `POST /v1/worktrees/gc`: applies the cleanup policy (or, with `dry_run`, lists what
    /// it would do).
    pub async fn worktree_gc(&self, req: &GcReq) -> Result<GcReportDto, ClientError> {
        self.post(routes::WORKTREES_GC, req).await
    }

    /// `POST /v1/worktrees/prune`: removes (or, with `dry_run`, lists) the idle worktrees.
    pub async fn worktree_prune(&self, req: &PruneReq) -> Result<PruneReportDto, ClientError> {
        self.post(routes::WORKTREES_PRUNE, req).await
    }

    /// `POST /v1/branches/prune`: deletes (or, with `dry_run`, lists) the local branches
    /// that are safe to delete.
    pub async fn branch_prune(
        &self,
        req: &vett_api::BranchPruneReq,
    ) -> Result<vett_api::BranchPruneReportDto, ClientError> {
        self.post(vett_api::routes::BRANCHES_PRUNE, req).await
    }
}
