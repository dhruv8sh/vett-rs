//! GitHub Actions of the registered repositories: recent runs, a run's jobs, the end of a
//! job's log, and running failed jobs again. What was read is reused for a short while, as
//! every read costs one REST call and several frontends may ask for the same.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use futures::future::join_all;

use crate::Timestamp;
use crate::ci::{Job, LogEnd, WorkflowRun, log_end, shorten};
use crate::error::{CoreError, CoreResult, PortError};
use crate::ports::{Clock, Forge, Store};
use crate::project::RepoSlug;
use crate::services::forge_query::{Listing, RepoWarning, Scope, scope_projects};

/// How long fetched runs and jobs are reused, in seconds.
pub const CACHE_SECS: i64 = 20;
/// The most bytes of a log that can be asked for.
pub const MAX_LOG: usize = 64 * 1024;
/// How many logs are remembered. A finished job's log never changes.
const LOGS: usize = 32;

/// One repository's runs as last read. After a failure they are the ones read before it.
#[derive(Clone)]
struct CachedRuns {
    at: Timestamp,
    limit: u32,
    runs: Vec<WorkflowRun>,
    error: Option<PortError>,
}

#[derive(Default)]
struct Cache {
    runs: HashMap<RepoSlug, CachedRuns>,
    jobs: HashMap<(RepoSlug, u64), (Timestamp, Vec<Job>)>,
    /// Oldest first.
    logs: VecDeque<((RepoSlug, u64), LogEnd)>,
}

pub struct CiService {
    store: Arc<dyn Store>,
    forge: Arc<dyn Forge>,
    clock: Arc<dyn Clock>,
    cache: Mutex<Cache>,
}

impl CiService {
    pub fn new(store: Arc<dyn Store>, forge: Arc<dyn Forge>, clock: Arc<dyn Clock>) -> Self {
        Self {
            store,
            forge,
            clock,
            cache: Mutex::default(),
        }
    }

    fn cache(&self) -> MutexGuard<'_, Cache> {
        self.cache.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn fresh(&self, at: Timestamp) -> bool {
        self.clock.now().as_second() - at.as_second() < CACHE_SECS
    }

    /// The newest runs of every repository in scope, at most `limit` of each, newest first.
    /// A repository that cannot be read adds a warning and keeps the runs read before.
    /// `refresh` reads again what was read a moment ago.
    pub async fn runs(
        &self,
        scope: Scope,
        limit: u32,
        refresh: bool,
    ) -> CoreResult<Listing<WorkflowRun>> {
        let mut seen = HashSet::new();
        let repos: Vec<RepoSlug> = scope_projects(&*self.store, scope)
            .await?
            .into_iter()
            .filter_map(|p| p.repo)
            .filter(|r| seen.insert(r.clone()))
            .collect();
        let read = join_all(repos.iter().map(|r| self.repo_runs(r, limit, refresh))).await;
        let mut listing = Listing::empty();
        for (repo, found) in repos.iter().zip(read) {
            let take = usize::try_from(limit).unwrap_or(usize::MAX);
            listing.items.extend(found.runs.into_iter().take(take));
            if let Some(error) = found.error {
                listing.warnings.push(RepoWarning {
                    repo: repo.clone(),
                    error,
                    board: false,
                });
            }
        }
        if listing.items.is_empty() {
            listing = listing.fail_if_all_failed(repos.len())?;
        }
        listing
            .items
            .sort_by_key(|r| std::cmp::Reverse((r.created_at, r.id)));
        Ok(listing)
    }

    async fn repo_runs(&self, repo: &RepoSlug, limit: u32, refresh: bool) -> CachedRuns {
        let before = self.cache().runs.get(repo).cloned();
        if let Some(c) = &before
            && !refresh
            && c.limit >= limit
            && self.fresh(c.at)
        {
            return c.clone();
        }
        let read = self.forge.workflow_runs(repo, limit).await;
        let at = self.clock.now();
        let now = match read {
            Ok(runs) => CachedRuns {
                at,
                limit,
                runs,
                error: None,
            },
            Err(error) => CachedRuns {
                at,
                limit,
                runs: before.map(|c| c.runs).unwrap_or_default(),
                error: Some(error),
            },
        };
        self.cache().runs.insert(repo.clone(), now.clone());
        now
    }

    /// The jobs of the latest attempt of run `run`, with their steps.
    pub async fn jobs(&self, repo: &RepoSlug, run: u64, refresh: bool) -> CoreResult<Vec<Job>> {
        self.registered(repo).await?;
        let key = (repo.clone(), run);
        if !refresh
            && let Some((at, jobs)) = self.cache().jobs.get(&key)
            && self.fresh(*at)
        {
            return Ok(jobs.clone());
        }
        let jobs = self.forge.run_jobs(repo, run).await?;
        let now = self.clock.now();
        let mut cache = self.cache();
        cache.jobs.retain(|_, (at, _)| self.fresh(*at));
        cache.jobs.insert(key, (now, jobs.clone()));
        Ok(jobs)
    }

    /// The end of finished job `job`'s log in at most `max` bytes (see [`log_end`]).
    pub async fn log(&self, repo: &RepoSlug, job: u64, max: usize) -> CoreResult<LogEnd> {
        self.registered(repo).await?;
        let key = (repo.clone(), job);
        if let Some((_, log)) = self.cache().logs.iter().find(|(k, _)| *k == key) {
            return Ok(shorten(log, max));
        }
        let log = log_end(&self.forge.job_log(repo, job).await?, MAX_LOG);
        let mut cache = self.cache();
        if cache.logs.len() >= LOGS {
            cache.logs.pop_front();
        }
        cache.logs.push_back((key, log.clone()));
        Ok(shorten(&log, max))
    }

    /// Runs the failed jobs of run `run` again.
    pub async fn rerun_failed(&self, repo: &RepoSlug, run: u64) -> CoreResult<()> {
        self.registered(repo).await?;
        self.forge.rerun_failed_jobs(repo, run).await?;
        let mut cache = self.cache();
        cache.runs.remove(repo);
        cache.jobs.remove(&(repo.clone(), run));
        Ok(())
    }

    /// vett only touches repositories it was given.
    async fn registered(&self, repo: &RepoSlug) -> CoreResult<()> {
        let projects = self.store.list_projects().await?;
        if projects.iter().any(|p| p.repo.as_ref() == Some(repo)) {
            return Ok(());
        }
        Err(CoreError::NotFound {
            what: format!("a project for {repo}"),
        })
    }
}
