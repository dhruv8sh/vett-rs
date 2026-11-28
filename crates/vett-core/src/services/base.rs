//! Suggesting the base branch of a new task: gathers what the forge and the repository know,
//! asks an agent, and checks its answer. Creates nothing.

use std::sync::Arc;

use crate::base::{self, BaseContext, BaseSuggestion, MAX_BRANCHES};
use crate::error::{CoreError, CoreResult};
use crate::forge::{ListQuery, StateFilter};
use crate::ids::ProjectId;
use crate::ports::{BaseAdvisor, Forge, Store, Vcs};
use crate::project::{Project, RepoSlug};
use crate::settings::AgentProfile;

/// How many open pull requests are looked at for the milestone's bases.
const PR_LIMIT: u32 = 200;

pub struct BaseService {
    store: Arc<dyn Store>,
    forge: Arc<dyn Forge>,
    vcs: Arc<dyn Vcs>,
}

impl BaseService {
    pub fn new(store: Arc<dyn Store>, forge: Arc<dyn Forge>, vcs: Arc<dyn Vcs>) -> Self {
        Self { store, forge, vcs }
    }

    /// The context for a task of `project`, started from `issue` if given. The issue must
    /// exist; its milestone's linked and open pull requests are best effort (left out when
    /// the forge fails).
    pub async fn context(
        &self,
        project: ProjectId,
        issue: Option<(RepoSlug, u64)>,
    ) -> CoreResult<(Project, BaseContext)> {
        let project =
            self.store
                .get_project(project)
                .await?
                .ok_or_else(|| CoreError::NotFound {
                    what: format!("project {project}"),
                })?;
        let branches = self
            .vcs
            .remote_branches(&project.root, MAX_BRANCHES)
            .await?;
        let Some((repo, number)) = issue else {
            let ctx = base::build_context(None, &[], &[], &project.default_branch, branches);
            return Ok((project, ctx));
        };
        let item = self.forge.issue(&repo, number).await?;
        let mut linked = Vec::new();
        let mut prs = Vec::new();
        if let Some(title) = item.milestone.as_deref() {
            let milestone = self
                .forge
                .list_milestones(&repo)
                .await
                .ok()
                .and_then(|ms| ms.into_iter().find(|m| m.title == title));
            if let Some(m) = milestone
                && let Ok(mut map) = self.forge.milestone_linked_prs(&repo, m.number).await
            {
                linked = map.remove(&number).unwrap_or_default();
            }
            let query = ListQuery {
                state: StateFilter::Open,
                mine: false,
                limit: PR_LIMIT,
            };
            prs = self.forge.list_prs(&repo, &query).await.unwrap_or_default();
        }
        let ctx = base::build_context(
            Some(&item),
            &linked,
            &prs,
            &project.default_branch,
            branches,
        );
        Ok((project, ctx))
    }

    /// Asks `advisor` (running as `profile`) and checks its pick against `ctx` (see
    /// `base::validate`).
    pub async fn suggest(
        &self,
        advisor: &dyn BaseAdvisor,
        ctx: &BaseContext,
        profile: &AgentProfile,
    ) -> CoreResult<BaseSuggestion> {
        let raw = advisor.suggest_base(ctx, profile).await?.value;
        Ok(base::validate(ctx, raw))
    }
}
