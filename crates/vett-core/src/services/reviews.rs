//! Agent reviews of pull requests: queues review runs, runs at most `max_running` agents at
//! once (each in a detached worktree of the PR head), stores their drafts, and posts edited
//! drafts to the forge.
//!
//! Lifecycle for the daemon, as for builds: `recover` once at startup; `start` + `pump` while
//! serving (spawn every future `pump` returns and call `pump` again when one resolves, and
//! after every `start`); on stop, `shutdown`, wait (with a grace period) for
//! `running_count() == 0`, then `cancel_running`.

use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use futures::FutureExt;
use futures::future::{BoxFuture, join_all};
use futures::stream::BoxStream;
use jiff::SignedDuration;
use serde_json::json;

use crate::Timestamp;
use crate::error::{CoreError, CoreResult, PortError, PortErrorKind};
use crate::event::{EventKind, NewEvent};
use crate::ids::{ProjectId, ReviewId};
use crate::ports::{Clock, Forge, IdGen, ReviewAgent, ReviewStore, SelectionFiles, Store, Vcs};
use crate::project::Project;
use crate::review::{
    Effort, FetchedPr, GuideCandidate, GuideChoice, GuideSelection, PostComment, PostReview,
    ReviewDraft, ReviewGuide, ReviewOutcome, ReviewRequest, ReviewRun, ReviewSpec, ReviewState,
    StartedReview, strip_frontmatter,
};
use crate::selection::{Origin, SelectionRequest, WorkKind};
use crate::services::boards::{BoardPrefs, Boards};
use crate::services::costs::CostService;
use crate::services::events::EventLog;
use crate::services::forge_query::{Listing, RepoBatch, RepoWarning};
use crate::services::selection::{Prepared, SelectionService};
use crate::services::settings::SettingsService;
use crate::settings::{AgentClass, ProfileOverride, Scope, Source};
use crate::task::TaskPriority;

/// More active reviews than this is not a queue any more; `pump` and dedup look at this many.
const QUEUE_WINDOW: u32 = 10_000;
/// `resolve` matches short ids among this many of the newest reviews.
const RESOLVE_WINDOW: u32 = 500;
/// Shortest prefix or suffix `resolve` accepts.
const MIN_KEY: usize = 4;

/// Where review runs keep their files. Paths only; the daemon creates the directories.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewPaths {
    /// Worktrees live at `<work_dir>/<id>/wt`.
    pub work_dir: PathBuf,
    /// Agent logs live at `<log_dir>/<id>.log`.
    pub log_dir: PathBuf,
}

impl ReviewPaths {
    pub fn worktree(&self, id: ReviewId) -> PathBuf {
        self.work_dir.join(id.to_string()).join("wt")
    }

    /// Files handed to the agent live at `<work_dir>/<id>/input`, beside the worktree and
    /// outside it, so nothing in the pull request can redirect where they are written.
    pub fn input(&self, id: ReviewId) -> PathBuf {
        self.work_dir.join(id.to_string()).join("input")
    }

    pub fn log(&self, id: ReviewId) -> PathBuf {
        self.log_dir.join(format!("{id}.log"))
    }
}

/// Pull requests to review, by project and number.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartReview {
    pub items: Vec<(ProjectId, u64)>,
    /// Overrides each project's review profile (`agent.review.*`) for this start.
    pub profile: ProfileOverride,
    pub guides: GuidePlan,
    /// The runs' queue priority; `high` (a person asked for these) when `None`.
    pub priority: Option<TaskPriority>,
    /// Start (and run) them even past the daily cost cap.
    pub force_over_cap: bool,
    /// How many agents each review may split a diff too large for one among (1 when
    /// `None`), at most [`MAX_AGENTS`](crate::review::MAX_AGENTS).
    pub agents: Option<u32>,
}

/// The persona setting the review-guides shim reads and writes.
const REVIEW_PERSONA: &str = "persona.review";
/// Default most inline comments a draft keeps.
const MAX_COMMENTS: i64 = 30;
/// Said by every answer of the review-guides shim.
const GUIDES_DEPRECATED: &str =
    "deprecated: use `vett profile default review` or `vett config set persona.review`";

/// What each project of a start runs with: `request` (the profile, persona, context and
/// flags of the start) is resolved per project, then `projects` overrides `default` for the
/// persona. `Default` leaves the persona to the selection (a profile or the remembered
/// `persona.review`), `Path` makes that file the persona, `None` runs without one. Anything
/// that cannot be read fails the whole start before anything is queued.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GuidePlan {
    pub default: GuideSelection,
    pub projects: HashMap<ProjectId, GuideSelection>,
    pub request: SelectionRequest,
}

impl GuidePlan {
    /// The same persona selection for every project.
    pub fn all(selection: GuideSelection) -> Self {
        Self {
            default: selection,
            ..Self::default()
        }
    }

    pub fn for_project(&self, project: ProjectId) -> &GuideSelection {
        self.projects.get(&project).unwrap_or(&self.default)
    }
}

/// A project's review personas: those found in its clone and the remembered choice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuideInfo {
    pub project: Project,
    pub candidates: Vec<GuideCandidate>,
    pub remembered: Option<GuideChoice>,
    /// Always starts with the deprecation of the review-guides routes.
    pub warnings: Vec<String>,
}

/// What one `pump` round did.
///
/// Every future in `started` must be polled to completion (spawned): it fetches the PR, runs
/// the agent and records the outcome. Dropping one leaves the review `running` and its slot
/// leaked.
/// Most times daemon restarts may interrupt one review before recovery fails it instead of
/// queueing it again.
pub const MAX_INTERRUPTIONS: u32 = 2;

/// What [`ReviewService::recover`] did with the reviews a previous daemon left running.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Recovered {
    /// Queued again: they run from the start.
    pub requeued: usize,
    /// Failed: restarts interrupted them [`MAX_INTERRUPTIONS`] times already.
    pub failed: usize,
    /// Agent processes the previous daemon left running, now stopped.
    pub agents_stopped: usize,
}

#[must_use = "every started future must be spawned"]
pub struct Pumped {
    /// One per review started this round (also returned when `error` is set). Each resolves
    /// once its review ended, its worktree was removed and the slot is free. When the outcome
    /// could not be recorded, the review is marked failed with reason `could not record
    /// outcome: <error>`; `Err` only when that also failed.
    pub started: Vec<BoxFuture<'static, CoreResult<()>>>,
    /// Why starting stopped early. The review it concerned was marked failed (best effort).
    pub error: Option<CoreError>,
}

type Stop = Box<dyn Fn() + Send + Sync>;

/// A review this service is driving.
#[derive(Default)]
struct Slot {
    /// Set once the agent runs.
    stop: Option<Stop>,
    /// Set when a cancel was requested; checked before the agent starts and applied right
    /// after it started.
    cancel: Option<String>,
    /// What the agent call cost, once it ended.
    usage: Option<crate::cost::AgentUsage>,
    /// The review's project, counted against `agent.max_concurrent` of that project.
    project: Option<ProjectId>,
    /// The review's model, counted against `[agents.limits]`.
    model: Option<String>,
    /// The agent the review runs on (`agent.review.agent`), counted against `[agents.limits]`.
    provider: Option<String>,
}

/// The review agent when a project's profile names none.
pub const DEFAULT_PROVIDER: &str = crate::agents::DEFAULT;

/// The setting that limits concurrent agent runs, globally and per project.
pub const MAX_CONCURRENT: &str = "agent.max_concurrent";

/// How many agent runs may use one provider or model at once (`[agents.limits]` in
/// `config.toml`), keyed by provider (`claude`) or model id. Applies across projects.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AgentLimits(pub std::collections::BTreeMap<String, usize>);

impl AgentLimits {
    /// The keys a run on `provider` with `model` counts against: its provider, then its
    /// model.
    fn keys<'a>(provider: &'a str, model: Option<&'a str>) -> impl Iterator<Item = &'a str> {
        std::iter::once(provider).chain(model.filter(move |m| !m.is_empty() && *m != provider))
    }
}

/// A queued review and why it waits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueuedReview {
    pub run: ReviewRun,
    /// The limit holding it, e.g. `project widget: 1 of 1 running (agent.max_concurrent)`;
    /// `None` when no limit does and it waits for its turn.
    pub held_by: Option<String>,
}

/// A project's own `agent.max_concurrent` and the agent its reviews run on.
#[derive(Clone)]
struct ProjectLimits {
    max: Option<usize>,
    provider: String,
}

/// What runs now, counted per limit.
#[derive(Default)]
struct Load {
    total: usize,
    by_project: HashMap<ProjectId, usize>,
    by_key: HashMap<String, usize>,
}

impl Load {
    fn of(running: &HashMap<ReviewId, Slot>) -> Self {
        let mut load = Self {
            total: running.len(),
            ..Self::default()
        };
        for slot in running.values() {
            if let Some(p) = slot.project {
                *load.by_project.entry(p).or_default() += 1;
            }
            let provider = slot.provider.as_deref().unwrap_or(DEFAULT_PROVIDER);
            for key in AgentLimits::keys(provider, slot.model.as_deref()) {
                *load.by_key.entry(key.to_string()).or_default() += 1;
            }
        }
        load
    }
}

pub struct ReviewService {
    store: Arc<dyn ReviewStore>,
    projects: Arc<dyn Store>,
    guides: Arc<dyn SelectionFiles>,
    forge: Arc<dyn Forge>,
    vcs: Arc<dyn Vcs>,
    agent: Arc<dyn ReviewAgent>,
    clock: Arc<dyn Clock>,
    ids: Arc<dyn IdGen>,
    events: Arc<EventLog>,
    paths: ReviewPaths,
    max_running: usize,
    boards: Boards,
    settings: Arc<SettingsService>,
    selection: SelectionService,
    /// The context files each queued review froze at its start. Not stored, so a review
    /// that runs after a daemon restart runs without them.
    frozen: std::sync::Mutex<HashMap<ReviewId, Vec<ReviewGuide>>>,
    /// Records each run's cost and holds the queue at the daily cap (none: no tracking).
    costs: Option<Arc<CostService>>,
    /// Reviews being driven. Held while admitting, cancelling and finishing, so those never
    /// interleave; never held across an agent start or a git command.
    running: futures::lock::Mutex<HashMap<ReviewId, Slot>>,
    /// Held while a draft is edited, posted or discarded. Taken before `running`.
    drafts: futures::lock::Mutex<()>,
    /// One lock per repository root: git operations on one repository never overlap.
    git_locks: std::sync::Mutex<HashMap<PathBuf, Arc<futures::lock::Mutex<()>>>>,
    /// Set by `shutdown`: no new reviews, nothing new starts.
    closed: AtomicBool,
    /// Reviews posted on GitHub whose `posted` state could not be saved, with the review's
    /// URL: never posted again, and saved at the next post, edit or cancel.
    unrecorded: std::sync::Mutex<HashMap<ReviewId, String>>,
    /// Limits per provider and model.
    limits: AgentLimits,
}

impl ReviewService {
    /// `max_running` is at least 1.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        store: Arc<dyn ReviewStore>,
        projects: Arc<dyn Store>,
        guides: Arc<dyn SelectionFiles>,
        forge: Arc<dyn Forge>,
        vcs: Arc<dyn Vcs>,
        agent: Arc<dyn ReviewAgent>,
        clock: Arc<dyn Clock>,
        ids: Arc<dyn IdGen>,
        events: Arc<EventLog>,
        paths: ReviewPaths,
        max_running: usize,
    ) -> Self {
        let boards = Boards::new(forge.clone(), BoardPrefs::new());
        let settings = Arc::new(SettingsService::new(projects.clone(), guides.clone()));
        Self {
            selection: SelectionService::new(guides.clone(), settings.clone(), projects.clone()),
            frozen: std::sync::Mutex::new(HashMap::new()),
            settings,
            costs: None,
            store,
            projects,
            guides,
            forge,
            vcs,
            agent,
            clock,
            ids,
            events,
            paths,
            max_running: max_running.max(1),
            boards,
            running: futures::lock::Mutex::new(HashMap::new()),
            drafts: futures::lock::Mutex::new(()),
            git_locks: std::sync::Mutex::new(HashMap::new()),
            closed: AtomicBool::new(false),
            unrecorded: std::sync::Mutex::new(HashMap::new()),
            limits: AgentLimits::default(),
        }
    }

    /// Limits concurrent runs per provider and model, across projects.
    #[must_use]
    pub fn with_limits(mut self, limits: AgentLimits) -> Self {
        self.limits = limits;
        self
    }

    /// How many reviews may run at once: `max_running`, lowered by a global
    /// `agent.max_concurrent` (0: no lower limit).
    async fn capacity(&self) -> usize {
        match self.settings.int(None, MAX_CONCURRENT).await {
            Ok(n) if n > 0 => self
                .max_running
                .min(usize::try_from(n).unwrap_or(usize::MAX)),
            _ => self.max_running,
        }
    }

    /// `agent.max_concurrent` set on `project` itself (0 or unset: none).
    async fn project_limit(&self, project: ProjectId) -> Option<usize> {
        let r = self
            .settings
            .value(Some(project), MAX_CONCURRENT)
            .await
            .ok()?;
        if r.source != Source::Project {
            return None;
        }
        r.value
            .as_i64()
            .filter(|n| *n > 0)
            .and_then(|n| usize::try_from(n).ok())
    }

    /// `project`'s limit and review agent, read once per `names` cache.
    async fn project_limits(
        &self,
        project: ProjectId,
        names: &mut HashMap<ProjectId, ProjectLimits>,
    ) -> ProjectLimits {
        if let Some(known) = names.get(&project) {
            return known.clone();
        }
        let provider = match self
            .settings
            .profile(Some(project), AgentClass::Review)
            .await
        {
            Ok(p) if !p.agent.is_empty() => p.agent,
            _ => DEFAULT_PROVIDER.to_string(),
        };
        let known = ProjectLimits {
            max: self.project_limit(project).await,
            provider,
        };
        names.insert(project, known.clone());
        known
    }

    /// The limit that keeps `run` from starting under `load`, if any.
    async fn held_by(
        &self,
        run: &ReviewRun,
        load: &Load,
        capacity: usize,
        names: &mut HashMap<ProjectId, ProjectLimits>,
    ) -> Option<String> {
        if load.total >= capacity {
            return Some(format!("all {capacity} agent slots are busy"));
        }
        let ProjectLimits {
            max: limit,
            provider,
        } = self.project_limits(run.project, names).await;
        if let Some(max) = limit {
            let busy = load.by_project.get(&run.project).copied().unwrap_or(0);
            if busy >= max {
                let name = match self.projects.get_project(run.project).await {
                    Ok(Some(p)) => p.name,
                    _ => run.project.to_string(),
                };
                return Some(format!(
                    "project {name}: {busy} of {max} running ({MAX_CONCURRENT})"
                ));
            }
        }
        for key in AgentLimits::keys(&provider, run.model.as_deref()) {
            if let Some(&max) = self.limits.0.get(key) {
                let busy = load.by_key.get(key).copied().unwrap_or(0);
                if busy >= max {
                    return Some(format!("{key}: {busy} of {max} running (agents.limits)"));
                }
            }
        }
        None
    }

    /// The projects past their daily cost cap among `queued` (none without cost tracking).
    async fn over_cap(&self, queued: &[ReviewRun]) -> HashSet<ProjectId> {
        let mut held = HashSet::new();
        if let Some(costs) = &self.costs {
            let mut checked = HashSet::new();
            for r in queued.iter().filter(|r| !r.force_over_cap) {
                if checked.insert(r.project) && costs.gate(Some(r.project), false).await.is_err() {
                    held.insert(r.project);
                }
            }
        }
        held
    }

    /// Queued reviews in the order they would start, each with the limit holding it.
    pub async fn queue(&self) -> CoreResult<Vec<QueuedReview>> {
        let running = self.running.lock().await;
        let mut queued = self
            .store
            .list_reviews(&[ReviewState::Queued], QUEUE_WINDOW)
            .await?;
        queued.retain(|r| r.state == ReviewState::Queued && !running.contains_key(&r.id));
        let load = Load::of(&running);
        let capacity = self.capacity().await;
        let capped = self.over_cap(&queued).await;
        queued.sort_by_key(|r| {
            (
                r.priority.rank(),
                load.by_project.get(&r.project).copied().unwrap_or(0),
                r.queued_at,
                r.id,
            )
        });
        let mut names = HashMap::new();
        let mut out = Vec::with_capacity(queued.len());
        for run in queued {
            let held_by = if !run.force_over_cap && capped.contains(&run.project) {
                Some("daily cost cap (cost.daily_cap_usd)".to_string())
            } else {
                self.held_by(&run, &load, capacity, &mut names).await
            };
            out.push(QueuedReview { run, held_by });
        }
        Ok(out)
    }

    /// Prefers these boards when a review request is on several projects.
    #[must_use]
    pub fn with_board_prefs(mut self, prefs: BoardPrefs) -> Self {
        self.boards = Boards::new(self.forge.clone(), prefs);
        self
    }

    /// Reads profiles, context files and review rules from `settings` (by default: the
    /// project store without `config.toml` values).
    #[must_use]
    pub fn with_settings(mut self, settings: Arc<SettingsService>) -> Self {
        self.selection =
            SelectionService::new(self.guides.clone(), settings.clone(), self.projects.clone());
        self.settings = settings;
        self
    }

    /// Records what each run cost and enforces `cost.daily_cap_usd`.
    #[must_use]
    pub fn with_costs(mut self, costs: Arc<CostService>) -> Self {
        self.costs = Some(costs);
        self
    }

    /// `Refused` when the daily cap of a project among `projects` is reached (unless
    /// `force`).
    async fn gate(&self, projects: Vec<ProjectId>, force: bool) -> CoreResult<()> {
        let Some(costs) = &self.costs else {
            return Ok(());
        };
        let mut seen = HashSet::new();
        for id in projects {
            if seen.insert(id) {
                costs.gate(Some(id), force).await?;
            }
        }
        Ok(())
    }

    pub fn paths(&self) -> &ReviewPaths {
        &self.paths
    }

    /// Open PRs requesting the current user's review, oldest `updated_at` first, across every
    /// registered project (or just `project`). A repository registered twice is asked once,
    /// under the first project by name. A failing repository becomes a warning; `Err` when
    /// every one failed.
    pub async fn requests(
        &self,
        project: Option<ProjectId>,
    ) -> CoreResult<Listing<(Project, ReviewRequest)>> {
        let projects = project.map(|id| vec![id]);
        self.requests_page(projects.as_deref(), None, 0).await
    }

    async fn request_projects(&self, filter: Option<&[ProjectId]>) -> CoreResult<Vec<Project>> {
        let mut projects = match filter {
            Some(ids) => {
                let mut out = Vec::with_capacity(ids.len());
                for &id in ids {
                    let p = self.project(id).await?;
                    if p.repo.is_some() {
                        out.push(p);
                    }
                }
                out
            }
            None => self.projects.list_projects().await?,
        };
        projects.sort_by(|a, b| a.name.cmp(&b.name));
        let mut seen = HashSet::new();
        projects.retain(|p| p.repo.as_ref().is_some_and(|r| seen.insert(r.clone())));
        Ok(projects)
    }

    /// Review requests across `projects` (or all projects when `None`), skipping `offset` and
    /// keeping at most `limit` overall. Without a `limit`, every request each repository
    /// returns is kept (as [`Forge::review_requests`] fetches them).
    pub async fn requests_page(
        &self,
        projects: Option<&[ProjectId]>,
        limit: Option<u32>,
        offset: u32,
    ) -> CoreResult<Listing<(Project, ReviewRequest)>> {
        self.requests_page_inner(projects, limit, offset, true)
            .await
    }

    /// Lightweight review requests without GitHub Projects board GraphQL lookups (for
    /// background notification polling).
    pub async fn requests_without_boards(
        &self,
        projects: Option<&[ProjectId]>,
    ) -> CoreResult<Listing<(Project, ReviewRequest)>> {
        self.requests_page_inner(projects, None, 0, false).await
    }

    async fn requests_page_inner(
        &self,
        projects: Option<&[ProjectId]>,
        limit: Option<u32>,
        offset: u32,
        annotate_boards: bool,
    ) -> CoreResult<Listing<(Project, ReviewRequest)>> {
        let projects = self.request_projects(projects).await?;
        let results = join_all(projects.iter().map(|p| {
            let repo = p.repo.as_ref().expect("filtered to projects with a repo");
            match limit {
                Some(limit) => self
                    .forge
                    .review_requests_limited(repo, limit.saturating_add(offset))
                    .boxed(),
                None => self.forge.review_requests(repo).boxed(),
            }
        }))
        .await;
        let mut listing = Listing::empty();
        for (project, result) in projects.iter().zip(results) {
            match result {
                Ok(requests) => listing
                    .items
                    .extend(requests.into_iter().map(|r| (project.clone(), r))),
                Err(error) => listing.warnings.push(RepoWarning {
                    repo: project
                        .repo
                        .clone()
                        .expect("filtered to projects with a repo"),
                    error,
                    board: false,
                }),
            }
        }
        let mut listing = listing.fail_if_all_failed(projects.len())?;
        listing.items.sort_by(|(_, a), (_, b)| {
            (a.updated_at, &a.repo.to_string(), a.number).cmp(&(
                b.updated_at,
                &b.repo.to_string(),
                b.number,
            ))
        });
        let skip = usize::try_from(offset).unwrap_or(usize::MAX);
        let take = limit.map_or(usize::MAX, |l| usize::try_from(l).unwrap_or(usize::MAX));
        if skip > 0 {
            if skip >= listing.items.len() {
                listing.items.clear();
            } else {
                listing.items.drain(..skip);
            }
        }
        listing.items.truncate(take);
        if annotate_boards {
            let warnings = self
                .boards
                .annotate(
                    &mut listing.items,
                    |(_, r)| (&r.repo, r.number),
                    |(_, r)| &mut r.board_status,
                )
                .await;
            listing.warnings.extend(warnings);
        }
        Ok(listing)
    }

    /// Streams open review requests per repository in fast incremental waves (`20 -> 100 -> limit`),
    /// emitting each repository as soon as it completes until every repository is complete.
    pub async fn stream_requests(
        &self,
        projects: Option<&[ProjectId]>,
        limit: u32,
    ) -> CoreResult<BoxStream<'static, RepoBatch<(Project, ReviewRequest)>>> {
        let projects = self.request_projects(projects).await?;
        let max_limit = limit.max(1);
        let forge = self.forge.clone();
        let boards = self.boards.clone();
        let board_cache = Arc::new(std::sync::Mutex::new(HashMap::new()));
        Ok(super::forge_query::stream_in_waves(
            projects,
            max_limit,
            move |project, cap| {
                let forge = forge.clone();
                let boards = boards.clone();
                let board_cache = board_cache.clone();
                let repo = project
                    .repo
                    .clone()
                    .expect("filtered to projects with a repo");
                let per_repo_limit = cap.saturating_add(1);
                let take = cap as usize;
                async move {
                    match forge.review_requests_limited(&repo, per_repo_limit).await {
                        Ok(mut requests) => {
                            let more = requests.len() > take;
                            requests.truncate(take);
                            let mut items: Vec<(Project, ReviewRequest)> =
                                requests.into_iter().map(|r| (project.clone(), r)).collect();
                            let warnings = boards
                                .annotate_cached(
                                    &mut items,
                                    &board_cache,
                                    |(_, r)| (&r.repo, r.number),
                                    |(_, r)| &mut r.board_status,
                                )
                                .await;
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
            },
        ))
    }

    /// Queues a review of each PR (`NotFound` when it does not exist; it need not be awaiting
    /// the current user's review). A PR whose current head already has a queued, running or
    /// drafted review returns that review instead of a new one (which keeps its own guide).
    /// Emits `review.queued` for each new one. Results are in `items` order. Each project's
    /// guide (see [`GuidePlan`]) is read now and kept with the run; a guide that cannot be
    /// read fails the start before anything is queued.
    pub async fn start(&self, start: StartReview) -> CoreResult<Vec<ReviewRun>> {
        if start.items.is_empty() {
            return Err(CoreError::Invalid {
                message: "no pull requests to review".to_string(),
                hint: Some("name at least one pull request, or start the pending ones".to_string()),
            });
        }
        let mut cache: HashMap<ProjectId, (Project, Vec<ReviewRequest>)> = HashMap::new();
        let mut targets = Vec::with_capacity(start.items.len());
        for (project_id, number) in start.items {
            if let Entry::Vacant(slot) = cache.entry(project_id) {
                let project = self.project(project_id).await?;
                let repo = project.require_repo()?.clone();
                let requests = self.forge.review_requests(&repo).await?;
                slot.insert((project, requests));
            }
            let (project, requests) = &cache[&project_id];
            let repo = project.require_repo()?;
            let request = match requests.iter().find(|r| r.number == number) {
                Some(request) => request.clone(),
                // Not (or no longer) awaiting your review, e.g. already reviewed.
                None => match self.forge.pull_info(repo, number).await {
                    Ok(request) => request,
                    Err(e) if e.kind == PortErrorKind::NotFound => {
                        return Err(CoreError::NotFound {
                            what: format!("pull request #{number} in {repo}"),
                        });
                    }
                    Err(e) => return Err(e.into()),
                },
            };
            targets.push((project.clone(), request));
        }
        self.gate(
            targets.iter().map(|(p, _)| p.id).collect(),
            start.force_over_cap,
        )
        .await?;
        let priority = start.priority.unwrap_or(TaskPriority::High);
        let agents = check_agents(start.agents)?;
        self.enqueue(
            targets,
            &start.profile,
            &start.guides,
            priority,
            start.force_over_cap,
            agents,
        )
        .await
    }

    /// Queues a review of every non-draft PR awaiting the current user's review whose last
    /// update is at least `older_than` ago (all of them when `None`). Deduplicated like
    /// `start`; repositories that fail to list are skipped. Queued at `priority`, `normal`
    /// when `None`.
    pub async fn start_pending(
        &self,
        project: Option<ProjectId>,
        older_than: Option<Duration>,
        profile: &ProfileOverride,
        guides: &GuidePlan,
        priority: Option<TaskPriority>,
        force_over_cap: bool,
    ) -> CoreResult<Vec<ReviewRun>> {
        let listing = self.requests(project).await?;
        let cutoff = older_than.map(|d| {
            SignedDuration::try_from(d)
                .ok()
                .and_then(|d| self.clock.now().checked_sub(d).ok())
                .unwrap_or(Timestamp::MIN)
        });
        let targets: Vec<_> = listing
            .items
            .into_iter()
            .filter(|(_, r)| !r.is_draft && cutoff.is_none_or(|c| r.updated_at <= c))
            .collect();
        if targets.is_empty() {
            return Ok(Vec::new());
        }
        self.gate(targets.iter().map(|(p, _)| p.id).collect(), force_over_cap)
            .await?;
        self.enqueue(
            targets,
            profile,
            guides,
            priority.unwrap_or_default(),
            force_over_cap,
            1,
        )
        .await
    }

    /// Reads a guide from `project`'s clone; errors name the project.
    async fn read_guide(&self, project: &Project, path: &str) -> CoreResult<ReviewGuide> {
        self.guides
            .read(&project.root, path)
            .await
            .map_err(|mut e| {
                e.message = format!("review guide of {}: {}", project.name, e.message);
                e.into()
            })
    }

    /// The personas found in `project`'s clone, and its remembered choice (`persona.review`).
    pub async fn guides(&self, project: ProjectId) -> CoreResult<GuideInfo> {
        self.guide_info(project, Vec::new()).await
    }

    async fn guide_info(
        &self,
        project: ProjectId,
        mut warnings: Vec<String>,
    ) -> CoreResult<GuideInfo> {
        let project = self.project(project).await?;
        let mut candidates: Vec<GuideCandidate> = self
            .guides
            .personas(Some(&project.root))
            .await?
            .into_iter()
            .filter(|p| p.origin == Origin::Project && !p.shadowed)
            .filter_map(|p| {
                let path = p.path.strip_prefix(&project.root).ok()?;
                Some(GuideCandidate {
                    path: path.to_string_lossy().into_owned(),
                    size: p.size,
                })
            })
            .collect();
        candidates.sort_by(|a, b| a.path.cmp(&b.path));
        let persona = self
            .settings
            .value(Some(project.id), REVIEW_PERSONA)
            .await?;
        let remembered = match (persona.source, persona.value.as_str()) {
            (Source::System, _) | (_, None) => None,
            (_, Some("")) => Some(GuideChoice::Never),
            (_, Some(path)) => Some(GuideChoice::Always(path.to_string())),
        };
        warnings.insert(0, GUIDES_DEPRECATED.to_string());
        Ok(GuideInfo {
            project,
            candidates,
            remembered,
            warnings,
        })
    }

    /// Remembers `choice` for `project` as its `persona.review`. An `Always` path must name a
    /// readable file in the project's clone; it is stored relative to the project root.
    /// `Never` stores an empty persona. Setting a persona drops the project's
    /// `profile.review` (the two exclude each other); the answer's warnings say so.
    pub async fn remember_guide(
        &self,
        project: ProjectId,
        choice: GuideChoice,
    ) -> CoreResult<GuideInfo> {
        let found = self.project(project).await?;
        let path = match choice {
            GuideChoice::Always(path) => self.read_guide(&found, &path).await?.path,
            GuideChoice::Never => String::new(),
        };
        let set = self
            .settings
            .set(
                Scope::Project(project),
                REVIEW_PERSONA,
                serde_json::Value::from(path),
            )
            .await?;
        let warnings = set
            .cleared
            .map(|key| format!("{key} was cleared: a persona and a profile exclude each other"))
            .into_iter()
            .collect();
        self.guide_info(project, warnings).await
    }

    /// Forgets `project`'s remembered persona.
    pub async fn forget_guide(&self, project: ProjectId) -> CoreResult<GuideInfo> {
        self.project(project).await?;
        self.settings
            .unset(Scope::Project(project), REVIEW_PERSONA)
            .await?;
        self.guides(project).await
    }

    /// The selection every start of `project` runs with: the start's request, its persona
    /// choice (see [`GuidePlan`]) and its profile overrides, resolved and read now. Errors of
    /// reading a file name the project.
    async fn prepare(
        &self,
        project: &Project,
        over: &ProfileOverride,
        plan: &GuidePlan,
    ) -> CoreResult<Prepared> {
        let mut request = plan.request.clone();
        if over.model.is_some() {
            request.model.clone_from(&over.model);
        }
        if over.effort.is_some() {
            request.effort.clone_from(&over.effort);
        }
        let persona = plan.for_project(project.id);
        if let GuideSelection::Path(path) = persona {
            request.persona = Some(path.clone());
        }
        let mut selection = self
            .selection
            .resolve(project.id, WorkKind::Review, &request)
            .await?;
        if *persona == GuideSelection::None {
            selection.persona = None;
        }
        self.selection
            .load(project.id, selection)
            .await
            .map_err(|e| match e {
                CoreError::Port(mut e) => {
                    e.message = format!("review guide of {}: {}", project.name, e.message);
                    let origin = format!(
                        "it is part of the review selection of {} (a profile, `persona.review` or \
                         `context.review`): fix the file, or change it with `vett profile default \
                         review` or `vett config set persona.review`",
                        project.name
                    );
                    e.hint = Some(match e.hint.take() {
                        Some(hint) => format!("{hint}; {origin}"),
                        None => origin,
                    });
                    e.into()
                }
                other => other,
            })
    }

    /// Checks the start's overrides like the settings they override.
    async fn check_override(&self, project: ProjectId, over: &ProfileOverride) -> CoreResult<()> {
        let profile = self
            .settings
            .profile(Some(project), AgentClass::Review)
            .await?;
        let own = profile.agent.clone();
        let asked =
            profile
                .with(AgentClass::Review, over)
                .map_err(|message| CoreError::Invalid {
                    message,
                    hint: None,
                })?;
        // A queued review does not remember its agent: it runs on the project's.
        if asked.agent != own {
            return Err(CoreError::Invalid {
                message: format!(
                    "this project's reviews run on `{own}`, not `{}`",
                    asked.agent
                ),
                hint: Some("change the project's `agent.review.agent` setting".to_string()),
            });
        }
        Ok(())
    }

    /// The review effort a selection names (`medium` when it names none).
    fn effort_of(selection: &crate::selection::ResolvedSelection) -> CoreResult<Effort> {
        match selection.effort.as_deref().filter(|e| !e.is_empty()) {
            Some(e) => e.parse::<Effort>().map_err(|e| CoreError::Invalid {
                message: e.to_string(),
                hint: None,
            }),
            None => Ok(Effort::default()),
        }
    }

    /// A queued run of `request` that keeps the persona of `chosen` (and its model).
    fn new_run(
        &self,
        project: &Project,
        request: ReviewRequest,
        chosen: &Prepared,
        effort: Effort,
        priority: TaskPriority,
        force_over_cap: bool,
    ) -> ReviewRun {
        ReviewRun {
            id: ReviewId(self.ids.new_uuid()),
            project: project.id,
            repo: request.repo,
            number: request.number,
            title: request.title,
            author: request.author,
            url: request.url,
            base_ref: request.base_ref,
            head_sha: request.head_sha,
            effort,
            state: ReviewState::Queued,
            draft: None,
            reason: None,
            queued_at: self.clock.now(),
            started_at: None,
            finished_at: None,
            posted_at: None,
            guide: chosen.persona_text.as_ref().map(|text| ReviewGuide {
                path: chosen
                    .selection
                    .persona
                    .as_ref()
                    .map(|p| p.path.clone())
                    .unwrap_or_default(),
                content: text.clone(),
            }),
            model: chosen.selection.model.clone().filter(|m| !m.is_empty()),
            priority,
            cost_micros: None,
            force_over_cap,
            agents: 1,
            too_large: None,
            interruptions: 0,
        }
    }

    /// Queues `targets`, deduplicated against active runs. Each fresh run's selection (see
    /// [`GuidePlan`]) is read only for the projects of runs that will be queued; one that
    /// cannot be read fails the start before anything is queued.
    async fn enqueue(
        &self,
        targets: Vec<(Project, ReviewRequest)>,
        over: &ProfileOverride,
        plan: &GuidePlan,
        priority: TaskPriority,
        force_over_cap: bool,
        agents: u32,
    ) -> CoreResult<Vec<ReviewRun>> {
        // The start's overrides are checked against every project before anything is queued.
        let mut checked = HashSet::new();
        for (project, _) in &targets {
            if checked.insert(project.id) {
                self.check_override(project.id, over).await?;
            }
        }
        // Holding the lock orders this against `shutdown` and against concurrent starts.
        let _running = self.running.lock().await;
        if self.is_closed() {
            return Err(stopping());
        }
        let mut active = self
            .store
            .list_reviews(
                &[
                    ReviewState::Queued,
                    ReviewState::Running,
                    ReviewState::Drafted,
                ],
                QUEUE_WINDOW,
            )
            .await?;
        let is_active = |active: &[ReviewRun], request: &ReviewRequest| {
            active.iter().position(|r| {
                r.repo == request.repo
                    && r.number == request.number
                    && r.head_sha == request.head_sha
            })
        };
        let fresh: Vec<_> = targets
            .iter()
            .filter(|(_, request)| is_active(&active, request).is_none())
            .collect();
        let mut prepared: HashMap<ProjectId, (Prepared, Effort)> = HashMap::new();
        for (project, _) in fresh {
            if let Entry::Vacant(slot) = prepared.entry(project.id) {
                let chosen = self.prepare(project, over, plan).await?;
                let effort = Self::effort_of(&chosen.selection)?;
                slot.insert((chosen, effort));
            }
        }
        let mut out = Vec::with_capacity(targets.len());
        let total = targets.len();
        for (project, request) in targets {
            if let Some(existing) = is_active(&active, &request).map(|i| &active[i]) {
                out.push(existing.clone());
                continue;
            }
            let (chosen, effort) = &prepared[&project.id];
            let mut run =
                self.new_run(&project, request, chosen, *effort, priority, force_over_cap);
            run.agents = agents;
            self.frozen
                .lock()
                .expect("frozen context poisoned")
                .insert(run.id, chosen.context_files.clone());
            let queued = async {
                self.store.insert_review(&run).await?;
                self.emit(EventKind::ReviewQueued, &run, None).await
            }
            .await;
            if let Err(e) = queued {
                self.frozen
                    .lock()
                    .expect("frozen context poisoned")
                    .remove(&run.id);
                if out.is_empty() {
                    return Err(e);
                }
                // The earlier ones are queued and will run: say which.
                let ids: Vec<String> = out.iter().map(|r| r.id.to_string()).collect();
                return Err(PortError::internal(format!(
                    "queued {} of {} reviews ({}) before failing: {e}",
                    out.len(),
                    total,
                    ids.join(", ")
                ))
                .into());
            }
            active.push(run.clone());
            out.push(run);
        }
        Ok(out)
    }

    /// Starts queued reviews, most urgent then oldest first, while fewer than `max_running` run. See
    /// [`Pumped`]: each returned future must be spawned. After `shutdown` nothing starts.
    pub async fn pump(self: &Arc<Self>) -> Pumped {
        let mut running = self.running.lock().await;
        let mut started = Vec::new();
        let capacity = self.capacity().await;
        let error = loop {
            if self.is_closed() || running.len() >= capacity {
                break None;
            }
            match self.admit_one(&mut running, capacity).await {
                Ok(Some(future)) => started.push(future),
                Ok(None) => break None,
                Err(e) => break Some(e),
            }
        };
        Pumped { started, error }
    }

    async fn admit_one(
        self: &Arc<Self>,
        running: &mut HashMap<ReviewId, Slot>,
        capacity: usize,
    ) -> CoreResult<Option<BoxFuture<'static, CoreResult<()>>>> {
        let queued = self
            .store
            .list_reviews(&[ReviewState::Queued], QUEUE_WINDOW)
            .await?;
        // Past the daily cost cap only forced runs start; the others wait (until midnight
        // or a higher cap).
        let held = self.over_cap(&queued).await;
        let load = Load::of(running);
        // Runs no limit holds. A row whose `running` write failed may still say queued;
        // never start it twice.
        let mut names = HashMap::new();
        let mut free = Vec::new();
        for r in &queued {
            if r.state != ReviewState::Queued
                || running.contains_key(&r.id)
                || (!r.force_over_cap && held.contains(&r.project))
            {
                continue;
            }
            if self.held_by(r, &load, capacity, &mut names).await.is_none() {
                free.push(r);
            }
        }
        // Most urgent first; among equals the project running the fewest, then the oldest.
        let Some(mut run) = free
            .into_iter()
            .min_by_key(|r| {
                (
                    r.priority.rank(),
                    load.by_project.get(&r.project).copied().unwrap_or(0),
                    r.queued_at,
                    r.id,
                )
            })
            .cloned()
        else {
            return Ok(None);
        };
        let mut started = run.clone();
        started.start(self.clock.now())?;
        if let Err(e) = self.record(EventKind::ReviewStarted, &started).await {
            // Best effort: the start error is what the caller needs to see.
            let _ = self
                .record_failure(&mut run, format!("could not record the start: {e}"))
                .await;
            return Err(e);
        }
        running.insert(
            started.id,
            Slot {
                project: Some(started.project),
                model: started.model.clone(),
                provider: Some(
                    self.project_limits(started.project, &mut names)
                        .await
                        .provider,
                ),
                ..Slot::default()
            },
        );
        Ok(Some(self.drive(started)))
    }

    /// Fetches, checks out, reviews, cleans up, then records the outcome.
    fn drive(self: &Arc<Self>, run: ReviewRun) -> BoxFuture<'static, CoreResult<()>> {
        let this = Arc::clone(self);
        async move {
            let id = run.id;
            let outcome = this.review(run).await;
            this.finish(id, outcome).await
        }
        .boxed()
    }

    async fn review(&self, run: ReviewRun) -> ReviewOutcome {
        let root = match self.projects.get_project(run.project).await {
            Ok(Some(project)) => project.root,
            Ok(None) => {
                return ReviewOutcome::Failed(format!(
                    "project {} is no longer registered",
                    run.project
                ));
            }
            Err(e) => return ReviewOutcome::Failed(format!("could not load the project: {e}")),
        };
        let git = self.git_lock(&root);
        let fetched = {
            let _git = git.lock().await;
            self.vcs
                .fetch_pr(&root, &run.repo, run.id, run.number, &run.base_ref)
                .await
        };
        let outcome = match fetched {
            Ok(fetched) => self.review_fetched(&run, &root, &git, fetched).await,
            Err(e) => ReviewOutcome::Failed(format!("could not fetch the pull request: {e}")),
        };
        // Best effort: leftovers are only disk space, and the outcome matters more.
        let _ = self.vcs.delete_refs(&root, &ref_prefix(run.id)).await;
        let _ = self
            .vcs
            .remove_empty_dir(&self.paths.work_dir.join(run.id.to_string()))
            .await;
        outcome
    }

    fn git_lock(&self, root: &std::path::Path) -> Arc<futures::lock::Mutex<()>> {
        // Project roots come from `Vcs::discover`, which reports them canonical (and one
        // root is registered once), so the root itself is the key.
        let mut locks = self.git_locks.lock().expect("git lock table poisoned");
        Arc::clone(locks.entry(root.to_path_buf()).or_default())
    }

    /// The context files of the review selection of `run`'s project, read again: what a run
    /// queued before a restart needs, as only the files are lost (the persona is stored with
    /// the run). The run's stored model and effort go into the selection.
    async fn reread_context(&self, run: &ReviewRun) -> CoreResult<Vec<ReviewGuide>> {
        let request = SelectionRequest {
            model: run.model.clone(),
            effort: Some(run.effort.to_string()),
            ..SelectionRequest::default()
        };
        let mut selection = self
            .selection
            .resolve(run.project, WorkKind::Review, &request)
            .await?;
        selection.persona = None;
        Ok(self
            .selection
            .load(run.project, selection)
            .await?
            .context_files)
    }

    async fn review_fetched(
        &self,
        run: &ReviewRun,
        root: &std::path::Path,
        git: &futures::lock::Mutex<()>,
        fetched: FetchedPr,
    ) -> ReviewOutcome {
        let FetchedPr { head, base } = fetched;
        if head != run.head_sha
            && let Err(e) = self.update_head(run.id, &head).await
        {
            return ReviewOutcome::Failed(format!("could not record the new head: {e}"));
        }
        if self.cancel_requested(run.id).await {
            return ReviewOutcome::Cancelled;
        }
        let worktree = self.paths.worktree(run.id);
        let added = {
            let _git = git.lock().await;
            self.vcs.add_detached_worktree(root, &worktree, &head).await
        };
        if let Err(e) = added {
            // `git worktree add` cleans up after itself; this removes a half-made one.
            let _ = self.vcs.remove_worktree(root, &worktree, true).await;
            return ReviewOutcome::Failed(format!("could not check out the pull request: {e}"));
        }
        let max_comments = self
            .settings
            .int(Some(run.project), "review.max_comments")
            .await
            .unwrap_or(MAX_COMMENTS);
        let guide = run.guide.as_ref().map(|g| ReviewGuide {
            path: g.path.clone(),
            content: strip_frontmatter(&g.content).to_string(),
        });
        let frozen = self
            .frozen
            .lock()
            .expect("frozen context poisoned")
            .remove(&run.id);
        let context = match frozen {
            Some(context) => context,
            // Queued before a daemon restart: the files were only frozen in memory.
            None => match self.reread_context(run).await {
                Ok(context) => context,
                Err(e) => {
                    let _ = self.vcs.remove_worktree(root, &worktree, true).await;
                    return ReviewOutcome::Failed(format!(
                        "could not read the review context again after a restart: {e}"
                    ));
                }
            },
        };
        // As its limit is counted: the project's own agent, which a start cannot change.
        let limits = self.project_limits(run.project, &mut HashMap::new()).await;
        let spec = ReviewSpec {
            agent: limits.provider,
            model: run.model.clone(),
            max_comments: usize::try_from(max_comments).unwrap_or(1).max(1),
            cwd: worktree.clone(),
            input: self.paths.input(run.id),
            base_rev: base,
            head_rev: head,
            pr_title: run.title.clone(),
            pr_url: run.url.clone(),
            effort: run.effort,
            log: self.paths.log(run.id),
            guide: guide.clone(),
            persona: guide.map(|g| g.content),
            context,
            agents: run.agents,
        };
        let outcome = self.run_agent(run.id, &spec).await;
        // Best effort: a leftover worktree is only disk space, and the outcome matters more.
        let _ = self.vcs.remove_worktree(root, &worktree, true).await;
        outcome
    }

    /// Starts the agent without holding `running`: a start can be slow (the adapter computes
    /// the diff), and status, cancel and other reviews' outcomes must not wait for it. A
    /// cancel that arrives meanwhile is recorded in the slot and applied once the agent has
    /// started.
    async fn run_agent(&self, id: ReviewId, spec: &ReviewSpec) -> ReviewOutcome {
        if self.cancel_requested(id).await {
            return ReviewOutcome::Cancelled;
        }
        let StartedReview {
            cancel,
            done,
            usage,
        } = match self.agent.start(spec).await {
            Ok(started) => started,
            Err(e) => return ReviewOutcome::Failed(format!("could not start the agent: {e}")),
        };
        {
            let mut running = self.running.lock().await;
            let Some(slot) = running.get_mut(&id) else {
                cancel();
                return ReviewOutcome::Failed("the review is no longer tracked".to_string());
            };
            if slot.cancel.is_some() {
                cancel();
            }
            slot.stop = Some(cancel);
        }
        let outcome = done.await;
        let used = usage
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(slot) = self.running.lock().await.get_mut(&id) {
            slot.usage = used;
        }
        outcome
    }

    async fn cancel_requested(&self, id: ReviewId) -> bool {
        self.running
            .lock()
            .await
            .get(&id)
            .is_some_and(|s| s.cancel.is_some())
    }

    async fn update_head(&self, id: ReviewId, head: &str) -> CoreResult<()> {
        let _running = self.running.lock().await;
        let mut run = self.get(id).await?;
        head.clone_into(&mut run.head_sha);
        self.save(&run).await
    }

    async fn finish(&self, id: ReviewId, outcome: ReviewOutcome) -> CoreResult<()> {
        let mut running = self.running.lock().await;
        let (cancel, usage) = running
            .remove(&id)
            .map_or((None, None), |slot| (slot.cancel, slot.usage));
        let mut run = self.get(id).await?;
        if let (Some(costs), Some(usage)) = (&self.costs, &usage) {
            costs
                .record_quietly(
                    Some(run.project),
                    AgentClass::Review,
                    &id.to_string(),
                    Some(usage),
                )
                .await;
        }
        if run.state != ReviewState::Running {
            return Ok(());
        }
        run.cost_micros = usage.as_ref().map(|u| u.cost_micros);
        // A requested cancel wins over a failure it caused (a killed agent, an interrupted
        // fetch): record the reason the user gave.
        let outcome = match (outcome, cancel.is_some()) {
            (ReviewOutcome::Failed(_), true) => ReviewOutcome::Cancelled,
            (outcome, _) => outcome,
        };
        let now = self.clock.now();
        let mut ended = run.clone();
        let kind = match outcome {
            ReviewOutcome::Drafted(draft) => match draft.validate() {
                Ok(()) => {
                    ended.drafted(now, draft)?;
                    EventKind::ReviewDrafted
                }
                Err(e) => {
                    ended.fail(now, format!("the agent returned an invalid draft: {e}"))?;
                    EventKind::ReviewFailed
                }
            },
            ReviewOutcome::Failed(reason) => {
                ended.fail(now, reason)?;
                EventKind::ReviewFailed
            }
            ReviewOutcome::Cancelled => {
                ended.cancel(now, cancel)?;
                EventKind::ReviewCancelled
            }
            ReviewOutcome::TooLarge(too_large) => {
                ended.fail(now, too_large.reason())?;
                ended.too_large = Some(too_large);
                EventKind::ReviewFailed
            }
        };
        if let Err(e) = self.save(&ended).await {
            run.fail(now, format!("could not record outcome: {e}"))?;
            return self.record(EventKind::ReviewFailed, &run).await;
        }
        self.emit(kind, &ended, None).await
    }

    /// Queued or drafted: cancelled now (a drafted review's draft is discarded). Running:
    /// asks the agent to stop (or not to start) and keeps `reason` for the outcome, which
    /// the review's future records. Posted, failed or cancelled: `InvalidTransition`.
    pub async fn cancel(&self, id: ReviewId, reason: String) -> CoreResult<ReviewRun> {
        let _drafts = self.drafts.lock().await;
        if let Some(settled) = self.settle_unrecorded(id).await {
            settled?;
        }
        let mut running = self.running.lock().await;
        let mut run = self.get(id).await?;
        if let (ReviewState::Running, Some(slot)) = (run.state, running.get_mut(&id)) {
            if let Some(stop) = &slot.stop {
                stop();
            }
            slot.cancel = Some(reason.clone());
            run.reason = Some(reason);
            self.save(&run).await?;
        } else {
            run.cancel(self.clock.now(), Some(reason))?;
            self.record(EventKind::ReviewCancelled, &run).await?;
            self.frozen
                .lock()
                .expect("frozen context poisoned")
                .remove(&id);
        }
        Ok(run)
    }

    /// Removes an ended review run from the list: drafted (its draft is discarded, nothing
    /// is posted), posted, failed or cancelled. A queued or running one is a `Conflict`:
    /// cancel it first. Its agent log is the caller's to remove.
    pub async fn delete(&self, id: ReviewId) -> CoreResult<ReviewRun> {
        let _drafts = self.drafts.lock().await;
        if let Some(settled) = self.settle_unrecorded(id).await {
            settled?;
        }
        let running = self.running.lock().await;
        let run = self.get(id).await?;
        if matches!(run.state, ReviewState::Queued | ReviewState::Running)
            || running.contains_key(&id)
        {
            return Err(CoreError::Conflict {
                message: format!(
                    "review {id} is {}; it cannot be deleted",
                    run.state.as_str()
                ),
                hint: Some("cancel it first, then delete it".to_string()),
            });
        }
        if !self.store.delete_review(id).await? {
            return Err(CoreError::NotFound {
                what: format!("review {id}"),
            });
        }
        drop(running);
        self.frozen
            .lock()
            .expect("frozen context poisoned")
            .remove(&id);
        self.emit(EventKind::ReviewDeleted, &run, None).await?;
        Ok(run)
    }

    /// Recovers every `running` row this service does not drive, left by a daemon that
    /// died: stops the agent it left running (best effort), removes its worktree (best
    /// effort), and queues it again, or fails it once restarts interrupted it
    /// [`MAX_INTERRUPTIONS`] times. A recovered review only drafts again: it never posts.
    /// Queued rows stay queued. Call once at startup, before `pump`.
    pub async fn recover(&self) -> CoreResult<Recovered> {
        let running = self.running.lock().await;
        let now = self.clock.now();
        let mut recovered = Recovered::default();
        loop {
            let leftover: Vec<ReviewRun> = self
                .store
                .list_reviews(&[ReviewState::Running], QUEUE_WINDOW)
                .await?
                .into_iter()
                .filter(|r| !running.contains_key(&r.id))
                .collect();
            if leftover.is_empty() {
                return Ok(recovered);
            }
            for mut run in leftover {
                // Before it runs again: two agents must never review into one log. Best
                // effort, like the worktree: the review is recovered either way.
                recovered.agents_stopped +=
                    self.agent.reap(&self.paths.log(run.id)).await.unwrap_or(0);
                if let Ok(Some(project)) = self.projects.get_project(run.project).await {
                    let _ = self
                        .vcs
                        .remove_worktree(&project.root, &self.paths.worktree(run.id), true)
                        .await;
                    let _ = self
                        .vcs
                        .delete_refs(&project.root, &ref_prefix(run.id))
                        .await;
                    let _ = self
                        .vcs
                        .remove_empty_dir(&self.paths.work_dir.join(run.id.to_string()))
                        .await;
                }
                if run.interruptions < MAX_INTERRUPTIONS {
                    run.requeue()?;
                    self.record(EventKind::ReviewQueued, &run).await?;
                    recovered.requeued += 1;
                } else {
                    run.fail(
                        now,
                        format!(
                            "daemon restarts interrupted it {} times; run it again with \
                             `vett review retry`",
                            run.interruptions + 1
                        ),
                    )?;
                    self.record(EventKind::ReviewFailed, &run).await?;
                    recovered.failed += 1;
                }
            }
        }
    }

    /// Closes the queue: later `start`s are refused as unavailable and `pump` starts nothing.
    /// Cancels queued reviews (reason `daemon stopped`); running ones are left alone — see
    /// `cancel_running`. Drafts are kept.
    pub async fn shutdown(&self) -> CoreResult<()> {
        {
            let _running = self.running.lock().await;
            self.closed.store(true, Ordering::SeqCst);
        }
        let queued = self
            .store
            .list_reviews(&[ReviewState::Queued], QUEUE_WINDOW)
            .await?;
        for run in queued {
            match self.cancel(run.id, "daemon stopped".to_string()).await {
                // Ended meanwhile.
                Ok(_) | Err(CoreError::InvalidTransition { .. }) => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    /// Asks every running review to stop, keeping `reason` for its outcome. Returns how many
    /// were asked. Every review is asked even when recording a reason fails; the first such
    /// error is returned.
    pub async fn cancel_running(&self, reason: String) -> CoreResult<usize> {
        let mut running = self.running.lock().await;
        let mut first_error = None;
        for (id, slot) in running.iter_mut() {
            if let Some(stop) = &slot.stop {
                stop();
            }
            slot.cancel = Some(reason.clone());
            if let Err(e) = self.keep_reason(*id, &reason).await {
                first_error.get_or_insert(e);
            }
        }
        match first_error {
            Some(e) => Err(e),
            None => Ok(running.len()),
        }
    }

    async fn keep_reason(&self, id: ReviewId, reason: &str) -> CoreResult<()> {
        let mut run = self.get(id).await?;
        if run.state == ReviewState::Running {
            run.reason = Some(reason.to_string());
            self.save(&run).await?;
        }
        Ok(())
    }

    /// Replaces the draft of a `drafted` review (`InvalidTransition` otherwise; `Invalid`
    /// for a malformed draft).
    pub async fn edit_draft(&self, id: ReviewId, draft: ReviewDraft) -> CoreResult<ReviewRun> {
        draft.validate()?;
        let _drafts = self.drafts.lock().await;
        if let Some(settled) = self.settle_unrecorded(id).await {
            settled?;
        }
        let mut run = self.get(id).await?;
        run.edit_draft(draft)?;
        self.save(&run).await?;
        self.emit(EventKind::ReviewEdited, &run, None).await?;
        Ok(run)
    }

    /// Posts the draft of a `drafted` review: verdict, summary as the body, and only the
    /// included comments, against the reviewed commit. `Conflict` when the PR head moved
    /// since, unless `allow_stale` (or the project's `review.allow_stale_post`). Marks it `posted` and emits `review.posted` (with the
    /// review's `url`). `expected`, when given, must equal the stored draft (checked under
    /// the draft lock) or the post is a `Conflict`: what a client showed is what gets posted.
    pub async fn post(
        &self,
        id: ReviewId,
        allow_stale: bool,
        expected: Option<ReviewDraft>,
    ) -> CoreResult<ReviewRun> {
        let _drafts = self.drafts.lock().await;
        if let Some(settled) = self.settle_unrecorded(id).await {
            return settled;
        }
        let mut run = self.get(id).await?;
        // Refuse anything but a drafted review before talking to the forge.
        run.clone().posted(self.clock.now())?;
        let draft = run.draft.clone().ok_or_else(|| CoreError::Invalid {
            message: format!("review {} has no draft", run.id),
            hint: None,
        })?;
        if let Some(expected) = expected
            && expected != draft
        {
            return Err(CoreError::Conflict {
                message: "the draft changed since it was shown; review it again".to_string(),
                hint: Some(format!("run `vett review show {}`", run.id)),
            });
        }
        draft.validate()?;
        if let Some(why) = draft.missing_summary() {
            return Err(CoreError::Invalid {
                message: format!("GitHub needs a summary to post a review that {why}"),
                hint: Some(
                    "write a summary (or choose the approve verdict), then post again".to_string(),
                ),
            });
        }
        let allow_stale = allow_stale
            || self
                .settings
                .flag(Some(run.project), "review.allow_stale_post")
                .await?;
        let head = self.forge.pr_head(&run.repo, run.number).await?;
        if head != run.head_sha && !allow_stale {
            return Err(CoreError::Conflict {
                message: "PR head moved since the draft; re-run or pass allow_stale".to_string(),
                hint: Some(format!(
                    "the draft reviews {}, the pull request is now at {}",
                    short_sha(&run.head_sha),
                    short_sha(&head)
                )),
            });
        }
        let review = PostReview {
            commit_id: run.head_sha.clone(),
            event: draft.verdict,
            body: draft.summary.clone(),
            comments: draft.included().map(PostComment::from).collect(),
        };
        // A post whose outcome was lost (the daemon died after GitHub took it, before the
        // run was marked posted) is already on GitHub: record that one instead of posting a
        // duplicate under the user's name.
        let found = self
            .forge
            .find_review(&run.repo, run.number, &review)
            .await?;
        let url = match found {
            Some(url) => url,
            None => {
                self.forge
                    .post_review(&run.repo, run.number, &review)
                    .await?
            }
        };
        run.posted(self.clock.now())?;
        // The review is on GitHub now: one retry, then remember it so that it is never posted
        // a second time (until the daemon restarts).
        if let Err(first) = self.save(&run).await
            && let Err(second) = self.save(&run).await
        {
            self.unrecorded
                .lock()
                .expect("unrecorded posts poisoned")
                .insert(run.id, url.clone());
            return Err(already_posted(
                &url,
                &format!("{second}; first attempt: {first}"),
            ));
        }
        self.emit(EventKind::ReviewPosted, &run, Some(&url)).await?;
        Ok(run)
    }

    /// For a review posted on GitHub whose `posted` state could not be saved: tries to save it
    /// again. `None` for any other review; `Some(Ok)` once saved; `Some(Err)` (saying it is
    /// already posted) while saving still fails. Call with the drafts lock held.
    async fn settle_unrecorded(&self, id: ReviewId) -> Option<CoreResult<ReviewRun>> {
        let url = self
            .unrecorded
            .lock()
            .expect("unrecorded posts poisoned")
            .get(&id)
            .cloned()?;
        let settled = async {
            let mut run = self.get(id).await?;
            if run.state == ReviewState::Drafted {
                run.posted(self.clock.now())?;
                self.save(&run).await?;
                self.emit(EventKind::ReviewPosted, &run, Some(&url)).await?;
            }
            CoreResult::Ok(run)
        }
        .await;
        Some(match settled {
            Ok(run) => {
                self.unrecorded
                    .lock()
                    .expect("unrecorded posts poisoned")
                    .remove(&id);
                Ok(run)
            }
            Err(e) => Err(already_posted(&url, &e.to_string())),
        })
    }

    /// Reviews this service is driving whose outcome is not recorded yet.
    pub async fn running_count(&self) -> usize {
        self.running.lock().await.len()
    }

    pub async fn queued_count(&self) -> CoreResult<usize> {
        Ok(self
            .store
            .list_reviews(&[ReviewState::Queued], QUEUE_WINDOW)
            .await?
            .len())
    }

    pub async fn get(&self, id: ReviewId) -> CoreResult<ReviewRun> {
        self.store
            .get_review(id)
            .await?
            .ok_or_else(|| CoreError::NotFound {
                what: format!("review {id}"),
            })
    }

    /// Newest first; every state when `states` is empty.
    pub async fn list(&self, states: &[ReviewState], limit: u32) -> CoreResult<Vec<ReviewRun>> {
        Ok(self.store.list_reviews(states, limit).await?)
    }

    /// Paginated review runs, newest first.
    pub async fn list_page(
        &self,
        states: &[ReviewState],
        project: Option<ProjectId>,
        limit: u32,
        offset: u32,
    ) -> CoreResult<Vec<ReviewRun>> {
        Ok(self
            .store
            .list_reviews_page(states, project, limit, offset)
            .await?)
    }

    /// A full review id, or a unique prefix or suffix (at least four characters) of the
    /// hyphenated id of one of the 500 newest reviews.
    pub async fn resolve(&self, key: &str) -> CoreResult<ReviewRun> {
        if let Ok(id) = key.parse::<ReviewId>() {
            return self.get(id).await;
        }
        if key.len() < MIN_KEY {
            return Err(CoreError::Invalid {
                message: format!("review id `{key}` is too short"),
                hint: Some("use at least 4 characters from the start or end of the id".to_string()),
            });
        }
        let needle = key.to_ascii_lowercase();
        let matches: Vec<ReviewRun> = self
            .store
            .list_reviews(&[], RESOLVE_WINDOW)
            .await?
            .into_iter()
            .filter(|r| {
                let id = r.id.to_string();
                id.starts_with(&needle) || id.ends_with(&needle)
            })
            .collect();
        match matches.len() {
            0 => Err(CoreError::NotFound {
                what: format!("review `{key}`"),
            }),
            1 => Ok(matches.into_iter().next().expect("one match")),
            n => Err(CoreError::Invalid {
                message: format!("{n} reviews match `{key}`"),
                hint: Some("use more characters of the id".to_string()),
            }),
        }
    }

    async fn project(&self, id: ProjectId) -> CoreResult<Project> {
        self.projects
            .get_project(id)
            .await?
            .ok_or_else(|| CoreError::NotFound {
                what: format!("project {id}"),
            })
    }

    fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    async fn record_failure(&self, run: &mut ReviewRun, reason: String) -> CoreResult<()> {
        run.fail(self.clock.now(), reason)?;
        self.record(EventKind::ReviewFailed, run).await
    }

    /// Saves the run's changeable fields, then emits `kind`.
    async fn record(&self, kind: EventKind, run: &ReviewRun) -> CoreResult<()> {
        self.save(run).await?;
        self.emit(kind, run, None).await
    }

    async fn save(&self, run: &ReviewRun) -> CoreResult<()> {
        if self.store.update_review(run).await? {
            Ok(())
        } else {
            Err(CoreError::NotFound {
                what: format!("review {}", run.id),
            })
        }
    }

    /// Payload: `review_id`, `repo`, `number`, `state`, plus `url` when given.
    async fn emit(&self, kind: EventKind, run: &ReviewRun, url: Option<&str>) -> CoreResult<()> {
        let mut payload = json!({
            "review_id": run.id,
            "repo": run.repo.to_string(),
            "number": run.number,
            "state": run.state.as_str(),
            "pr_url": run.url,
            "title": run.title,
        });
        if let Some(draft) = &run.draft {
            payload["verdict"] = json!(draft.verdict.as_str());
            payload["comments"] = json!(draft.comments.iter().filter(|c| c.included).count());
        }
        if let Some(t) = run.too_large {
            payload["too_large"] = json!({
                "diff_bytes": t.diff_bytes,
                "limit_bytes": t.limit_bytes,
                "agents": t.agents,
            });
        }
        if let Some(reason) = &run.reason {
            payload["reason"] = json!(reason);
        }
        if let Some(micros) = run.cost_micros {
            payload["cost_usd"] = json!(crate::cost::usd(micros));
        }
        if let Some(url) = url {
            payload["url"] = json!(url);
        }
        self.events
            .emit(NewEvent {
                kind,
                project: Some(run.project),
                payload,
            })
            .await?;
        Ok(())
    }
}

/// The agents a start may use: 1 when `None`; `Invalid` outside 1..=[`MAX_AGENTS`].
fn check_agents(agents: Option<u32>) -> CoreResult<u32> {
    let max = crate::review::MAX_AGENTS;
    match agents.unwrap_or(1) {
        n @ 1.. if n <= max => Ok(n),
        n => Err(CoreError::Invalid {
            message: format!("{n} agents: a review takes 1 to {max}"),
            hint: None,
        }),
    }
}

/// Refs a review's fetch created live under this prefix.
fn ref_prefix(id: ReviewId) -> String {
    format!("refs/vett/review/{id}/")
}

fn stopping() -> CoreError {
    PortError::new(PortErrorKind::Unavailable, "the daemon is stopping")
        .with_hint("try again once it has restarted")
        .into()
}

/// The error for a review that is on GitHub but not recorded as posted. Clients recognise
/// "already posted" in it.
fn already_posted(url: &str, cause: &str) -> CoreError {
    PortError::internal(format!(
        "the review is already posted on GitHub ({url}) but vett could not record it \
         ({cause}); do not post it again"
    ))
    .into()
}

fn short_sha(sha: &str) -> &str {
    sha.get(..7).unwrap_or(sha)
}
