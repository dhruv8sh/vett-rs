//! Typed calls for worktrees (`/v1/worktrees...`).

use vett_api::{PruneReportDto, PruneReq, ScopeParams, WorktreeMapDto, routes};

use crate::{Client, ClientError};

impl Client {
    /// `GET /v1/worktrees/map`: every worktree in scope with the agents running in it.
    pub async fn worktree_map(&self, params: &ScopeParams) -> Result<WorktreeMapDto, ClientError> {
        self.get_query(routes::WORKTREES_MAP, params).await
    }

    /// `POST /v1/worktrees/prune`: removes (or, with `dry_run`, lists) the idle worktrees.
    pub async fn worktree_prune(&self, req: &PruneReq) -> Result<PruneReportDto, ClientError> {
        self.post(routes::WORKTREES_PRUNE, req).await
    }
}
