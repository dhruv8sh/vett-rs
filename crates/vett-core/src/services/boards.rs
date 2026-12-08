//! The GitHub Projects board Status of listed issues and pull requests: fetched per
//! repository in one batch, the configured board preferred. A best effort: when it cannot be
//! fetched the items keep their GitHub state and the listing gets a board warning.

use std::collections::HashMap;
use std::sync::Arc;

use futures::future::join_all;

use crate::error::PortError;
use crate::forge::{BoardRef, BoardStatus, pick_board_status};
use crate::ports::Forge;
use crate::project::RepoSlug;
use crate::services::forge_query::RepoWarning;

/// The board to prefer, per repository, when an item is on several projects.
pub type BoardPrefs = HashMap<RepoSlug, BoardRef>;

#[derive(Clone)]
pub struct Boards {
    forge: Arc<dyn Forge>,
    prefs: Arc<BoardPrefs>,
}

impl Boards {
    pub fn new(forge: Arc<dyn Forge>, prefs: BoardPrefs) -> Self {
        Self {
            forge,
            prefs: Arc::new(prefs),
        }
    }

    /// The board Status of each of `numbers` in `repo` (absent: on no board, or none with a
    /// Status). One forge call.
    pub async fn statuses(
        &self,
        repo: &RepoSlug,
        numbers: &[u64],
    ) -> Result<HashMap<u64, BoardStatus>, PortError> {
        if numbers.is_empty() {
            return Ok(HashMap::new());
        }
        let items = self.forge.project_items(repo, numbers).await?;
        let preferred = self.prefs.get(repo);
        Ok(items
            .into_iter()
            .filter_map(|(n, items)| Some((n, pick_board_status(&items, preferred)?)))
            .collect())
    }

    /// Sets `status(item)` on every item from its repository's board, one call per
    /// repository (concurrently). A repository whose statuses cannot be fetched leaves its
    /// items untouched and adds a board warning.
    pub async fn annotate<T>(
        &self,
        items: &mut [T],
        key: impl Fn(&T) -> (&RepoSlug, u64),
        status: impl Fn(&mut T) -> &mut Option<BoardStatus>,
    ) -> Vec<RepoWarning> {
        let mut by_repo: Vec<(RepoSlug, Vec<u64>)> = Vec::new();
        for item in items.iter() {
            let (repo, number) = key(item);
            match by_repo.iter_mut().find(|(r, _)| r == repo) {
                Some((_, numbers)) => numbers.push(number),
                None => by_repo.push((repo.clone(), vec![number])),
            }
        }
        let results = join_all(by_repo.iter().map(|(r, n)| self.statuses(r, n))).await;
        let mut found: HashMap<(RepoSlug, u64), BoardStatus> = HashMap::new();
        let mut warnings = Vec::new();
        for ((repo, _), result) in by_repo.into_iter().zip(results) {
            match result {
                Ok(statuses) => {
                    found.extend(statuses.into_iter().map(|(n, s)| ((repo.clone(), n), s)));
                }
                Err(error) => warnings.push(board_warning(repo, error)),
            }
        }
        for item in items.iter_mut() {
            let (repo, number) = key(item);
            let got = found.remove(&(repo.clone(), number));
            if got.is_some() {
                *status(item) = got;
            }
        }
        warnings
    }

    /// Like [`Self::annotate`], reusing cached board statuses from earlier streaming waves so
    /// Wave 2+ only queries GraphQL for newly discovered PR/issue numbers.
    pub async fn annotate_cached<T>(
        &self,
        items: &mut [T],
        cache: &std::sync::Mutex<HashMap<(RepoSlug, u64), Option<BoardStatus>>>,
        key: impl Fn(&T) -> (&RepoSlug, u64),
        status: impl Fn(&mut T) -> &mut Option<BoardStatus>,
    ) -> Vec<RepoWarning> {
        let mut uncached_keys: Vec<(RepoSlug, Vec<u64>)> = Vec::new();
        {
            let guard = cache.lock().expect("board cache poisoned");
            for item in items.iter_mut() {
                let (repo, number) = key(item);
                let cache_key = (repo.clone(), number);
                if let Some(cached) = guard.get(&cache_key) {
                    if cached.is_some() {
                        status(item).clone_from(cached);
                    }
                } else {
                    match uncached_keys.iter_mut().find(|(r, _)| r == repo) {
                        Some((_, nums)) => {
                            if !nums.contains(&number) {
                                nums.push(number);
                            }
                        }
                        None => uncached_keys.push((repo.clone(), vec![number])),
                    }
                }
            }
        }
        if uncached_keys.is_empty() {
            return Vec::new();
        }
        let results = join_all(uncached_keys.iter().map(|(r, n)| self.statuses(r, n))).await;
        let mut fetched: HashMap<(RepoSlug, u64), BoardStatus> = HashMap::new();
        let mut warnings = Vec::new();
        let mut succeeded_repos = Vec::new();
        for ((repo, numbers), result) in uncached_keys.into_iter().zip(results) {
            match result {
                Ok(statuses) => {
                    for n in numbers {
                        let got = statuses.get(&n).cloned();
                        if let Some(s) = &got {
                            fetched.insert((repo.clone(), n), s.clone());
                        }
                        succeeded_repos.push(((repo.clone(), n), got));
                    }
                }
                Err(error) => warnings.push(board_warning(repo, error)),
            }
        }
        {
            let mut guard = cache.lock().expect("board cache poisoned");
            for (k, v) in succeeded_repos {
                guard.insert(k, v);
            }
        }
        for item in items.iter_mut() {
            let (repo, number) = key(item);
            if let Some(got) = fetched.get(&(repo.clone(), number)) {
                *status(item) = Some(got.clone());
            }
        }
        warnings
    }
}

/// The hint for a board fetch that failed without one (usually a token missing the scope).
pub const SCOPE_HINT: &str =
    "the GitHub token needs the project scope: run `gh auth refresh -s project`";

/// A warning that the board Status of `repo`'s items is missing because of `error`.
pub fn board_warning(repo: RepoSlug, error: PortError) -> RepoWarning {
    let mut error = PortError {
        message: format!("board status unavailable: {}", error.message),
        ..error
    };
    if error.hint.is_none() {
        error.hint = Some(SCOPE_HINT.to_string());
    }
    RepoWarning {
        repo,
        error,
        board: true,
    }
}
