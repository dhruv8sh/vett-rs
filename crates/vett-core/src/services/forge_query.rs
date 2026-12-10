use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use futures::future::join_all;
use futures::stream::{self, BoxStream, FuturesUnordered, StreamExt};

use crate::Timestamp;
use crate::error::{CoreError, CoreResult, PortError};
use crate::forge::{Issue, ListQuery, PullRequest};
use crate::issue_graph::{GraphIssue, IssueGraph};
use crate::ports::{Forge, Store};
use crate::project::{Project, RepoSlug};
use crate::services::boards::{BoardPrefs, Boards};

#[derive(Debug, Clone)]
pub enum Scope {
    All,
    Project(Project),
    Projects(Vec<Project>),
}

/// One repository's results emitted as soon as that repository completes.
#[derive(Debug, Clone, PartialEq)]
pub struct RepoBatch<T> {
    pub repo: RepoSlug,
    pub items: Vec<T>,
    pub warnings: Vec<RepoWarning>,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoWarning {
    pub repo: RepoSlug,
    pub error: PortError,
    /// Only an annotation (the board Status, or your PRs' unresolved review threads) could
    /// not be fetched: the items are there, without it.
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
        Scope::Projects(mut projects) => {
            projects.sort_by(|a, b| a.name.cmp(&b.name));
            projects
        }
    })
}

pub struct ForgeQueryService {
    store: Arc<dyn Store>,
    forge: Arc<dyn Forge>,
    boards: Boards,
    graph_cache: std::sync::Mutex<HashMap<RepoSlug, CachedGraph>>,
}

/// One repository's issues with their links, as last fetched.
struct CachedGraph {
    at: std::time::Instant,
    closed: bool,
    issues: Vec<GraphIssue>,
}

/// How long a repository's fetched issue graph is reused.
pub const GRAPH_TTL: std::time::Duration = std::time::Duration::from_secs(120);

const WAVE_CAPS: &[u32] = &[20, 100];

fn initial_wave_cap(max_limit: u32) -> u32 {
    WAVE_CAPS[0].min(max_limit.max(1))
}

fn next_wave_cap(current: u32, max_limit: u32) -> Option<u32> {
    if current >= max_limit {
        return None;
    }
    let next = WAVE_CAPS
        .iter()
        .copied()
        .find(|&cap| cap > current && cap < max_limit)
        .unwrap_or(max_limit);
    Some(next)
}

/// Streams each source starting with a fast small wave ([`initial_wave_cap`]) so results appear
/// immediately, then automatically re-fetches larger waves only for truncated sources until every
/// source completes or hits `max_limit`.
pub(crate) fn stream_in_waves<S, T, F, Fut>(
    sources: Vec<S>,
    max_limit: u32,
    fetch_one: F,
) -> BoxStream<'static, RepoBatch<T>>
where
    S: Clone + Send + 'static,
    T: Send + 'static,
    F: Fn(S, u32) -> Fut + Clone + Send + Sync + 'static,
    Fut: std::future::Future<Output = (RepoBatch<T>, bool)> + Send + 'static,
{
    let start_cap = initial_wave_cap(max_limit);
    let make_fut = move |source: S, cap: u32| {
        let fetch = fetch_one.clone();
        async move {
            let (batch, more) = fetch(source.clone(), cap).await;
            (source, cap, more, batch)
        }
    };
    let futs: FuturesUnordered<_> = sources
        .into_iter()
        .map(|source| make_fut(source, start_cap))
        .collect();
    stream::unfold(futs, move |mut pending| {
        let make_fut = make_fut.clone();
        async move {
            let (source, cap, more, mut batch) = pending.next().await?;
            if more {
                if let Some(next_cap) = next_wave_cap(cap, max_limit) {
                    batch.truncated = false;
                    pending.push(make_fut(source, next_cap));
                } else {
                    batch.truncated = true;
                }
            }
            Some((batch, pending))
        }
    })
    .boxed()
}

impl ForgeQueryService {
    pub fn new(store: Arc<dyn Store>, forge: Arc<dyn Forge>) -> Self {
        let boards = Boards::new(forge.clone(), BoardPrefs::new());
        Self {
            store,
            forge,
            boards,
            graph_cache: std::sync::Mutex::default(),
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
        self.list_prs_page(scope, query, 0).await
    }

    pub async fn list_prs_page(
        &self,
        scope: Scope,
        query: ListQuery,
        offset: u32,
    ) -> CoreResult<Listing<PullRequest>> {
        let repos = self.repos(scope).await?;
        let fetch_query = ListQuery {
            limit: query.limit.saturating_add(offset),
            ..query
        };
        let results = join_all(repos.iter().map(|r| self.forge.list_prs(r, &fetch_query))).await;
        let mut listing = merge_page(&repos, results, query.limit, offset, |p: &PullRequest| {
            p.updated_at
        })?;
        let warnings = self
            .boards
            .annotate(
                &mut listing.items,
                |p| (&p.repo, p.number),
                |p| &mut p.board_status,
            )
            .await;
        listing.warnings.extend(warnings);
        if query.mine {
            let warnings = annotate_threads(&*self.forge, &mut listing.items).await;
            listing.warnings.extend(warnings);
        }
        Ok(listing)
    }

    /// Streams pull requests per repository in fast incremental waves (`20 -> 100 -> limit`),
    /// emitting each repository as soon as it finishes until every repository is complete.
    pub async fn stream_prs(
        &self,
        scope: Scope,
        query: ListQuery,
    ) -> CoreResult<BoxStream<'static, RepoBatch<PullRequest>>> {
        let repos = self.repos(scope).await?;
        let max_limit = query.limit.max(1);
        let forge = self.forge.clone();
        let boards = self.boards.clone();
        let board_cache = Arc::new(std::sync::Mutex::new(std::collections::HashMap::new()));
        Ok(stream_in_waves(repos, max_limit, move |repo, cap| {
            let forge = forge.clone();
            let boards = boards.clone();
            let board_cache = board_cache.clone();
            let per_repo_query = ListQuery {
                limit: cap.saturating_add(1),
                ..query
            };
            let take = cap as usize;
            async move {
                match forge.list_prs(&repo, &per_repo_query).await {
                    Ok(mut items) => {
                        let more = items.len() > take;
                        items.truncate(take);
                        let mut warnings = boards
                            .annotate_cached(
                                &mut items,
                                &board_cache,
                                |p| (&p.repo, p.number),
                                |p| &mut p.board_status,
                            )
                            .await;
                        if query.mine {
                            warnings.extend(annotate_threads(&*forge, &mut items).await);
                        }
                        (
                            RepoBatch {
                                repo,
                                items,
                                warnings,
                                truncated: false,
                            },
                            more,
                        )
                    }
                    Err(error) => (
                        RepoBatch {
                            repo: repo.clone(),
                            items: Vec::new(),
                            warnings: vec![RepoWarning {
                                repo,
                                error,
                                board: false,
                            }],
                            truncated: false,
                        },
                        false,
                    ),
                }
            }
        }))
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

    /// The issue graph of every repository in scope: open issues (all with `closed`), their
    /// board Status, and stubs of the issues they link to. A repository's fetch is reused
    /// for [`GRAPH_TTL`] unless `refresh`; one that fails adds a warning.
    pub async fn issue_graph(
        &self,
        scope: Scope,
        closed: bool,
        refresh: bool,
    ) -> CoreResult<(IssueGraph, Vec<RepoWarning>)> {
        let repos = self.repos(scope).await?;
        let results = join_all(repos.iter().map(|r| self.repo_graph(r, closed, refresh))).await;
        let mut issues = Vec::new();
        let mut warnings = Vec::new();
        for (repo, result) in repos.iter().zip(results) {
            match result {
                Ok(found) => issues.extend(found),
                Err(error) => warnings.push(RepoWarning {
                    repo: repo.clone(),
                    error,
                    board: false,
                }),
            }
        }
        if !repos.is_empty() && warnings.len() == repos.len() {
            return Err(CoreError::Port(warnings.swap_remove(0).error));
        }
        Ok((IssueGraph::new(issues), warnings))
    }

    /// Forgets the cached issue graph of `repo` (after its issues' links change).
    pub fn invalidate_graph(&self, repo: &RepoSlug) {
        self.graph_cache
            .lock()
            .expect("graph cache poisoned")
            .remove(repo);
    }

    async fn repo_graph(
        &self,
        repo: &RepoSlug,
        closed: bool,
        refresh: bool,
    ) -> Result<Vec<GraphIssue>, PortError> {
        if !refresh {
            let cache = self.graph_cache.lock().expect("graph cache poisoned");
            if let Some(hit) = cache.get(repo)
                && (hit.closed || !closed)
                && hit.at.elapsed() < GRAPH_TTL
            {
                return Ok(hit
                    .issues
                    .iter()
                    .filter(|i| closed || i.stub || i.is_open())
                    .cloned()
                    .collect());
            }
        }
        let mut issues = self.forge.issue_graph(repo, closed).await?;
        // Board Status matters for open issues only; a missing board is not an error here.
        let (mut open, rest): (Vec<GraphIssue>, Vec<GraphIssue>) =
            issues.drain(..).partition(|i| !i.stub && i.is_open());
        let _ = self
            .boards
            .annotate(
                &mut open,
                |i| (&i.key.repo, i.key.number),
                |i| &mut i.board_status,
            )
            .await;
        open.extend(rest);
        self.graph_cache
            .lock()
            .expect("graph cache poisoned")
            .insert(
                repo.clone(),
                CachedGraph {
                    at: std::time::Instant::now(),
                    closed,
                    issues: open.clone(),
                },
            );
        Ok(open)
    }

    /// Distinct repositories in scope: two clones of one GitHub repo are queried once.
    /// Local-only projects without a GitHub remote are skipped.
    async fn repos(&self, scope: Scope) -> CoreResult<Vec<RepoSlug>> {
        let mut seen = HashSet::new();
        Ok(scope_projects(&*self.store, scope)
            .await?
            .into_iter()
            .filter_map(|p| p.repo)
            .filter(|r| seen.insert(r.clone()))
            .collect())
    }
}

/// Sets `unresolved_threads` on every pull request, one forge call per repository
/// (concurrently). A repository whose threads cannot be fetched leaves its pull requests at
/// `None` and adds a warning.
async fn annotate_threads(forge: &dyn Forge, items: &mut [PullRequest]) -> Vec<RepoWarning> {
    let mut by_repo: Vec<(RepoSlug, Vec<u64>)> = Vec::new();
    for pr in items.iter() {
        match by_repo.iter_mut().find(|(r, _)| *r == pr.repo) {
            Some((_, numbers)) => numbers.push(pr.number),
            None => by_repo.push((pr.repo.clone(), vec![pr.number])),
        }
    }
    let results = join_all(
        by_repo
            .iter()
            .map(|(repo, numbers)| forge.unresolved_threads(repo, numbers)),
    )
    .await;
    let mut found: HashMap<(RepoSlug, u64), u32> = HashMap::new();
    let mut warnings = Vec::new();
    for ((repo, _), result) in by_repo.into_iter().zip(results) {
        match result {
            Ok(counts) => found.extend(counts.into_iter().map(|(n, c)| ((repo.clone(), n), c))),
            Err(error) => warnings.push(RepoWarning {
                error: PortError {
                    message: format!("review threads unavailable: {}", error.message),
                    ..error
                },
                repo,
                board: true,
            }),
        }
    }
    for pr in items.iter_mut() {
        pr.unresolved_threads = found.get(&(pr.repo.clone(), pr.number)).copied();
    }
    warnings
}

/// Merges per-repo results: newest first by `key`, skipped by `offset` and truncated to `limit`.
fn merge<T>(
    repos: &[RepoSlug],
    results: Vec<Result<Vec<T>, PortError>>,
    limit: u32,
    key: impl Fn(&T) -> Timestamp,
) -> CoreResult<Listing<T>> {
    merge_page(repos, results, limit, 0, key)
}

fn merge_page<T>(
    repos: &[RepoSlug],
    results: Vec<Result<Vec<T>, PortError>>,
    limit: u32,
    offset: u32,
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
    let skip = usize::try_from(offset).unwrap_or(usize::MAX);
    let take = usize::try_from(limit).unwrap_or(usize::MAX);
    if skip > 0 {
        if skip >= listing.items.len() {
            listing.items.clear();
        } else {
            listing.items.drain(..skip);
        }
    }
    listing.items.truncate(take);
    Ok(listing)
}
