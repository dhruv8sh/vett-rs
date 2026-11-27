use std::cmp::Reverse;
use std::collections::HashSet;
use std::sync::Arc;

use futures::future::join_all;

use crate::Timestamp;
use crate::error::{CoreError, CoreResult, PortError};
use crate::forge::{Issue, ListQuery, PullRequest};
use crate::ports::{Forge, Store};
use crate::project::{Project, RepoSlug};
use crate::services::boards::{BoardPrefs, Boards};

#[derive(Debug, Clone)]
pub enum Scope {
    All,
    Project(Project),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoWarning {
    pub repo: RepoSlug,
    pub error: PortError,
    /// Only the board Status could not be fetched: the items are there, without it.
    pub board: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Listing<T> {
    pub items: Vec<T>,
    pub warnings: Vec<RepoWarning>,
}

impl<T> Listing<T> {
    pub(crate) fn empty() -> Self {
        Self {
            items: Vec::new(),
            warnings: Vec::new(),
        }
    }

    /// Fails with the first warning's error when every one of `sources` failed.
    pub(crate) fn fail_if_all_failed(mut self, sources: usize) -> CoreResult<Self> {
        if sources > 0 && self.warnings.len() == sources {
            return Err(CoreError::Port(self.warnings.swap_remove(0).error));
        }
        Ok(self)
    }
}

/// Projects in scope, sorted by name.
pub(crate) async fn scope_projects(store: &dyn Store, scope: Scope) -> CoreResult<Vec<Project>> {
    Ok(match scope {
        Scope::All => {
            let mut projects = store.list_projects().await?;
            projects.sort_by(|a, b| a.name.cmp(&b.name));
            projects
        }
        Scope::Project(project) => vec![project],
    })
}

pub struct ForgeQueryService {
    store: Arc<dyn Store>,
    forge: Arc<dyn Forge>,
    boards: Boards,
}

impl ForgeQueryService {
    pub fn new(store: Arc<dyn Store>, forge: Arc<dyn Forge>) -> Self {
        let boards = Boards::new(forge.clone(), BoardPrefs::new());
        Self {
            store,
            forge,
            boards,
        }
    }

    /// Prefers these boards when an item is on several projects.
    #[must_use]
    pub fn with_board_prefs(mut self, prefs: BoardPrefs) -> Self {
        self.boards = Boards::new(self.forge.clone(), prefs);
        self
    }

    pub async fn list_prs(
        &self,
        scope: Scope,
        query: ListQuery,
    ) -> CoreResult<Listing<PullRequest>> {
        let repos = self.repos(scope).await?;
        let results = join_all(repos.iter().map(|r| self.forge.list_prs(r, &query))).await;
        let mut listing = merge(&repos, results, query.limit, |p: &PullRequest| p.updated_at)?;
        let warnings = self
            .boards
            .annotate(
                &mut listing.items,
                |p| (&p.repo, p.number),
                |p| &mut p.board_status,
            )
            .await;
        listing.warnings.extend(warnings);
        Ok(listing)
    }

    pub async fn list_issues(&self, scope: Scope, query: ListQuery) -> CoreResult<Listing<Issue>> {
        let repos = self.repos(scope).await?;
        let results = join_all(repos.iter().map(|r| self.forge.list_issues(r, &query))).await;
        let mut listing = merge(&repos, results, query.limit, |i: &Issue| i.updated_at)?;
        let warnings = self
            .boards
            .annotate(
                &mut listing.items,
                |i| (&i.repo, i.number),
                |i| &mut i.board_status,
            )
            .await;
        listing.warnings.extend(warnings);
        Ok(listing)
    }

    /// Distinct repositories in scope: two clones of one GitHub repo are queried once.
    async fn repos(&self, scope: Scope) -> CoreResult<Vec<RepoSlug>> {
        let mut seen = HashSet::new();
        Ok(scope_projects(&*self.store, scope)
            .await?
            .into_iter()
            .map(|p| p.repo)
            .filter(|r| seen.insert(r.clone()))
            .collect())
    }
}

/// Merges per-repo results: newest first by `key`, truncated to `limit`.
fn merge<T>(
    repos: &[RepoSlug],
    results: Vec<Result<Vec<T>, PortError>>,
    limit: u32,
    key: impl Fn(&T) -> Timestamp,
) -> CoreResult<Listing<T>> {
    let mut listing = Listing::empty();
    for (repo, result) in repos.iter().zip(results) {
        match result {
            Ok(items) => listing.items.extend(items),
            Err(error) => listing.warnings.push(RepoWarning {
                repo: repo.clone(),
                error,
                board: false,
            }),
        }
    }
    let mut listing = listing.fail_if_all_failed(repos.len())?;
    listing.items.sort_by_key(|item| Reverse(key(item)));
    listing
        .items
        .truncate(usize::try_from(limit).unwrap_or(usize::MAX));
    Ok(listing)
}
