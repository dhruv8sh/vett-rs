//! GitHub Projects views of the registered repositories: which table views a repository's
//! boards have, and the items of one view: GitHub applies the view's filter, vett sorts.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use futures::future::join_all;

use crate::Timestamp;
use crate::error::{CoreError, CoreResult, PortError};
use crate::forge::{BoardRef, BoardStatus};
use crate::ports::{Clock, Forge, Store};
use crate::project::RepoSlug;
use crate::project_sort::sort_entries;
use crate::project_view::{
    ContentKind, FieldValue, ProjectEntry, ProjectSnapshot, ProjectView, ViewItem, ViewLayout,
};
use crate::services::boards::{BoardPrefs, SCOPE_HINT};
use crate::services::forge_query::{Listing, RepoWarning, Scope, scope_projects};

/// How long a fetched project snapshot is reused, in seconds.
pub const CACHE_SECS: i64 = 30;

/// The field shown as priority when a repository configures none.
const DEFAULT_PRIORITY_FIELD: &str = "Priority";

#[derive(Debug, Clone, PartialEq)]
pub struct BoardViews {
    pub repo: RepoSlug,
    pub board: u64,
    pub title: String,
    pub views: Vec<ProjectView>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ViewItems {
    pub items: Vec<ViewItem>,
}

/// Repository → the single-select field shown as priority.
pub type PriorityFields = HashMap<RepoSlug, String>;

/// (repo, board, view filter) → when fetched, the filtered snapshot.
type Cache = HashMap<(RepoSlug, u64, Option<String>), (Timestamp, Arc<ProjectSnapshot>)>;

#[derive(Clone)]
pub struct ProjectViewsService {
    store: Arc<dyn Store>,
    forge: Arc<dyn Forge>,
    clock: Arc<dyn Clock>,
    prefs: Arc<BoardPrefs>,
    priority: Arc<PriorityFields>,
    cache: Arc<Mutex<Cache>>,
}

impl ProjectViewsService {
    pub fn new(store: Arc<dyn Store>, forge: Arc<dyn Forge>, clock: Arc<dyn Clock>) -> Self {
        Self {
            store,
            forge,
            clock,
            prefs: Arc::new(BoardPrefs::new()),
            priority: Arc::new(PriorityFields::new()),
            cache: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Uses these boards instead of each repository's linked ones.
    #[must_use]
    pub fn with_board_prefs(mut self, prefs: BoardPrefs) -> Self {
        self.prefs = Arc::new(prefs);
        self
    }

    /// Shows these fields as priority (default `Priority`).
    #[must_use]
    pub fn with_priority_fields(mut self, p: PriorityFields) -> Self {
        self.priority = Arc::new(p);
        self
    }

    /// Per repo of `scope`: its configured board, else its linked boards; table views only.
    /// A repo whose views cannot be fetched → a `RepoWarning` with `board: true`.
    pub async fn views(&self, scope: Scope) -> CoreResult<Listing<BoardViews>> {
        let mut seen = HashSet::new();
        let repos: Vec<RepoSlug> = scope_projects(&*self.store, scope)
            .await?
            .into_iter()
            .filter_map(|p| p.repo)
            .filter(|r| seen.insert(r.clone()))
            .collect();
        let results = join_all(repos.iter().map(|r| self.repo_views(r))).await;
        let mut listing = Listing {
            items: Vec::new(),
            warnings: Vec::new(),
        };
        for (items, warnings) in results {
            listing.items.extend(items);
            listing.warnings.extend(warnings);
        }
        Ok(listing)
    }

    /// The boards of `repo` with their table views; one board warning per board (or for
    /// the repo, when its boards cannot be listed) that fails.
    async fn repo_views(&self, repo: &RepoSlug) -> (Vec<BoardViews>, Vec<RepoWarning>) {
        let warning = |mut error: PortError| {
            if error.hint.is_none() {
                error.hint = Some(SCOPE_HINT.to_string());
            }
            RepoWarning {
                repo: repo.clone(),
                error,
                board: true,
            }
        };
        let boards = match self.prefs.get(repo) {
            Some(pref) => self
                .forge
                .board(repo, pref)
                .await
                .map(|info| vec![(info.number, info.title)]),
            None => self.forge.linked_boards(repo).await,
        };
        let boards = match boards {
            Ok(b) => b,
            Err(e) => return (Vec::new(), vec![warning(e)]),
        };
        let mut out = Vec::new();
        let mut warnings = Vec::new();
        for (number, title) in boards {
            match self
                .forge
                .project_views(repo, &BoardRef::Number(number))
                .await
            {
                Ok(views) => out.push(BoardViews {
                    repo: repo.clone(),
                    board: number,
                    title,
                    views: views
                        .into_iter()
                        .filter(|v| v.layout == ViewLayout::Table)
                        .collect(),
                }),
                Err(e) => warnings.push(warning(e)),
            }
        }
        (out, warnings)
    }

    /// The issues of view `view` of project `board`: filtered by GitHub with the view's
    /// filter, sorted here as the view says. `refresh` bypasses the cache (per repo, board
    /// and filter). Cache TTL: 30 s (`CACHE_SECS`).
    pub async fn view_items(
        &self,
        repo: &RepoSlug,
        board: u64,
        view: u64,
        refresh: bool,
    ) -> CoreResult<ViewItems> {
        self.check_registered(repo).await?;
        let board_ref = BoardRef::Number(board);
        let view = self
            .forge
            .project_views(repo, &board_ref)
            .await?
            .into_iter()
            .find(|v| v.number == view)
            .ok_or_else(|| CoreError::NotFound {
                what: format!("view {view} of project {board} of {repo}"),
            })?;
        let filter = view
            .filter
            .as_deref()
            .map(str::trim)
            .filter(|f| !f.is_empty());
        let snapshot = self.snapshot(repo, board, filter, refresh).await?;
        let mut entries: Vec<&ProjectEntry> = snapshot
            .entries
            .iter()
            .filter(|e| e.kind == ContentKind::Issue)
            .collect();
        sort_entries(&mut entries, &view.sort, &snapshot.fields);
        let priority_field = self
            .priority
            .get(repo)
            .map_or(DEFAULT_PRIORITY_FIELD, String::as_str);
        let items = entries
            .into_iter()
            .filter_map(|e| to_row(e, &snapshot.title, priority_field))
            .collect();
        Ok(ViewItems { items })
    }

    async fn snapshot(
        &self,
        repo: &RepoSlug,
        board: u64,
        filter: Option<&str>,
        refresh: bool,
    ) -> CoreResult<Arc<ProjectSnapshot>> {
        let key = (repo.clone(), board, filter.map(str::to_string));
        let now = self.clock.now();
        if !refresh
            && let Some((at, snap)) = self.cache.lock().unwrap().get(&key)
            && now.duration_since(*at).as_secs() < CACHE_SECS
        {
            return Ok(snap.clone());
        }
        let snap = Arc::new(
            self.forge
                .project_snapshot(repo, &BoardRef::Number(board), filter)
                .await?,
        );
        self.cache.lock().unwrap().insert(key, (now, snap.clone()));
        Ok(snap)
    }

    /// vett only touches repositories it was given.
    async fn check_registered(&self, repo: &RepoSlug) -> CoreResult<()> {
        let projects = self.store.list_projects().await?;
        if projects.iter().any(|p| p.repo.as_ref() == Some(repo)) {
            Ok(())
        } else {
            Err(CoreError::NotFound {
                what: format!("a project for {repo}"),
            })
        }
    }
}

fn to_row(e: &ProjectEntry, project: &str, priority_field: &str) -> Option<ViewItem> {
    let select = |name: &str| match e.field(name) {
        Some(FieldValue::SingleSelect { name, color }) => Some(BoardStatus {
            project: project.into(),
            name: name.clone(),
            color: color.clone(),
        }),
        _ => None,
    };
    let who = match e.assignees.as_slice() {
        [] => e.author.clone(),
        [one] => one.clone(),
        [first, rest @ ..] => format!("{first} +{}", rest.len()),
    };
    let repo = e.repo.clone()?;
    let parent = e.parent.as_deref().and_then(|p| {
        let (slug, n) = p.rsplit_once('#')?;
        (slug == repo.to_string()).then(|| n.parse().ok())?
    });
    Some(ViewItem {
        parent,
        blocked_by: e.blocked_by.clone(),
        repo,
        number: e.number,
        title: e.title.clone(),
        url: e.url.clone(),
        state: e.state,
        milestone: e.milestone.clone(),
        labels: e.labels.clone(),
        who,
        status: select("Status"),
        priority: select(priority_field),
        linked_prs: e.linked_prs.iter().map(|p| p.number).collect(),
    })
}
