use std::path::PathBuf;
use std::sync::Arc;

use futures::future::join_all;

use crate::error::CoreResult;
use crate::ports::{Store, Vcs};
use crate::services::forge_query::{Listing, RepoWarning, Scope, scope_projects};
use crate::vcs::WorktreeEntry;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeView {
    pub project: String,
    pub entry: WorktreeEntry,
    /// True when vett created this worktree (it lives under vett's data directory).
    pub managed: bool,
}

pub struct WorktreeService {
    store: Arc<dyn Store>,
    vcs: Arc<dyn Vcs>,
    managed_root: PathBuf,
}

impl WorktreeService {
    /// `managed_root` must be canonical (symlinks resolved), because git reports canonical
    /// paths and the `managed` flag is a prefix comparison. The API layer canonicalizes it.
    pub fn new(store: Arc<dyn Store>, vcs: Arc<dyn Vcs>, managed_root: PathBuf) -> Self {
        Self {
            store,
            vcs,
            managed_root,
        }
    }

    /// Bare entries are hidden. A failing project becomes a warning.
    pub async fn list(&self, scope: Scope) -> CoreResult<Listing<WorktreeView>> {
        let projects = scope_projects(&*self.store, scope).await?;
        let results = join_all(projects.iter().map(|p| self.vcs.list_worktrees(&p.root))).await;
        let mut listing = Listing::empty();
        for (project, result) in projects.iter().zip(results) {
            match result {
                Ok(entries) => listing
                    .items
                    .extend(
                        entries
                            .into_iter()
                            .filter(|e| !e.bare)
                            .map(|entry| WorktreeView {
                                project: project.name.clone(),
                                managed: entry.path.starts_with(&self.managed_root),
                                entry,
                            }),
                    ),
                Err(error) => listing.warnings.push(RepoWarning {
                    repo: project.repo.clone(),
                    error,
                    board: false,
                }),
            }
        }
        listing.fail_if_all_failed(projects.len())
    }
}
