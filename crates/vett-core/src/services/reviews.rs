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
use jiff::SignedDuration;
use serde_json::json;

use crate::Timestamp;
use crate::error::{CoreError, CoreResult, PortError, PortErrorKind};
use crate::event::{EventKind, NewEvent};
use crate::ids::{ProjectId, ReviewId};
use crate::ports::{Clock, Forge, IdGen, ReviewAgent, ReviewStore, SelectionFiles, Store, Vcs};
use crate::project::Project;
use crate::review::{
    Effort, FetchedPr, GuideCandidate, GuideChoice, GuideSelection, MAX_GUIDE_BYTES, PostComment,
    PostReview, ReviewDraft, ReviewGuide, ReviewOutcome, ReviewRequest, ReviewRun, ReviewSpec,
    ReviewState, StartedReview, strip_frontmatter,
};
use crate::services::boards::{BoardPrefs, Boards};
use crate::services::costs::CostService;
use crate::services::events::EventLog;
use crate::services::forge_query::{Listing, RepoWarning};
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
}

/// The review context files the default selection uses when nothing is stored.
const REVIEW_CONTEXT: &str = "review";
/// Default most inline comments a draft keeps.
const MAX_COMMENTS: i64 = 30;

/// Which review guide each project of a start uses: `projects` overrides `default`. The
/// default selection uses the project's `context.review` files. A
/// `Path` selection is resolved against every project it applies to; one whose guide cannot
/// be read fails the whole start before anything is queued.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GuidePlan {
    pub default: GuideSelection,
    pub projects: HashMap<ProjectId, GuideSelection>,
}

impl GuidePlan {
    /// The same selection for every project.
    pub fn all(selection: GuideSelection) -> Self {
        Self {
            default: selection,
            projects: HashMap::new(),
        }
    }

    pub fn for_project(&self, project: ProjectId) -> &GuideSelection {
        self.projects.get(&project).unwrap_or(&self.default)
    }
}

/// A project's review guides: those found in its clone and the remembered choice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuideInfo {
    pub project: Project,
    pub candidates: Vec<GuideCandidate>,
    pub remembered: Option<GuideChoice>,
}

/// What one `pump` round did.
///
/// Every future in `started` must be polled to completion (spawned): it fetches the PR, runs
/// the agent and records the outcome. Dropping one leaves the review `running` and its slot
/// leaked.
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
        }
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
        let projects = if let Some(id) = project {
            vec![self.project(id).await?]
        } else {
            let mut all = self.projects.list_projects().await?;
            all.sort_by(|a, b| a.name.cmp(&b.name));
            let mut seen = HashSet::new();
            all.retain(|p| seen.insert(p.repo.clone()));
            all
        };
        let results = join_all(projects.iter().map(|p| self.forge.review_requests(&p.repo))).await;
        let mut listing = Listing::empty();
        for (project, result) in projects.iter().zip(results) {
            match result {
                Ok(requests) => listing
                    .items
                    .extend(requests.into_iter().map(|r| (project.clone(), r))),
                Err(error) => listing.warnings.push(RepoWarning {
                    repo: project.repo.clone(),
                    error,
                    board: false,
                }),
            }
        }
        let mut listing = listing.fail_if_all_failed(projects.len())?;
        let warnings = self
            .boards
            .annotate(
                &mut listing.items,
                |(_, r)| (&r.repo, r.number),
                |(_, r)| &mut r.board_status,
            )
            .await;
        listing.warnings.extend(warnings);
        listing.items.sort_by(|(_, a), (_, b)| {
            (a.updated_at, &a.repo.to_string(), a.number).cmp(&(
                b.updated_at,
                &b.repo.to_string(),
                b.number,
            ))
        });
        Ok(listing)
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
                let requests = self.forge.review_requests(&project.repo).await?;
                slot.insert((project, requests));
            }
            let (project, requests) = &cache[&project_id];
            let request = match requests.iter().find(|r| r.number == number) {
                Some(request) => request.clone(),
                // Not (or no longer) awaiting your review, e.g. already reviewed.
                None => match self.forge.pull_info(&project.repo, number).await {
                    Ok(request) => request,
                    Err(e) if e.kind == PortErrorKind::NotFound => {
                        return Err(CoreError::NotFound {
                            what: format!("pull request #{number} in {}", project.repo),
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
        self.enqueue(
            targets,
            &start.profile,
            &start.guides,
            priority,
            start.force_over_cap,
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
        )
        .await
    }

    /// The guide of every project among `targets`, read now.
    async fn resolve_guides(
        &self,
        targets: &[&(Project, ReviewRequest)],
        plan: &GuidePlan,
    ) -> CoreResult<HashMap<ProjectId, Option<ReviewGuide>>> {
        let mut guides = HashMap::new();
        for (project, _) in targets.iter().copied() {
            if let Entry::Vacant(slot) = guides.entry(project.id) {
                let guide = self
                    .guide_for(project, plan.for_project(project.id))
                    .await?;
                slot.insert(guide);
            }
        }
        Ok(guides)
    }

    /// The guide `selection` names for `project`, read from its clone.
    async fn guide_for(
        &self,
        project: &Project,
        selection: &GuideSelection,
    ) -> CoreResult<Option<ReviewGuide>> {
        match selection {
            GuideSelection::None => Ok(None),
            GuideSelection::Path(path) => self.read_guide(project, path).await.map(Some),
            GuideSelection::Default => {
                let (files, source) = self
                    .settings
                    .context_files(project.id, REVIEW_CONTEXT)
                    .await?;
                match self.read_context(project, &files).await {
                    Err(CoreError::Port(mut e)) => {
                        let scope = if source == Source::Project {
                            project.name.as_str()
                        } else {
                            "every project (set globally)"
                        };
                        let remembered = format!(
                            "it is the remembered guide of {scope} (context.review): fix the \
                             file, or change it \
                             with `vett config set context.review` or `vett review guide set \
                             <path>`, or `vett review guide forget`"
                        );
                        e.hint = Some(match e.hint.take() {
                            Some(hint) => format!("{hint}; {remembered}"),
                            None => remembered,
                        });
                        Err(e.into())
                    }
                    other => other,
                }
            }
        }
    }

    /// The review context files `paths` of `project`, read now: one file as it is, several
    /// joined (each without its frontmatter, under a heading naming it), at most
    /// [`MAX_GUIDE_BYTES`] together. `None` without files.
    async fn read_context(
        &self,
        project: &Project,
        paths: &[String],
    ) -> CoreResult<Option<ReviewGuide>> {
        match paths {
            [] => Ok(None),
            [one] => self.read_guide(project, one).await.map(Some),
            many => {
                let mut names = Vec::with_capacity(many.len());
                let mut parts = Vec::with_capacity(many.len());
                for path in many {
                    let guide = self.read_guide(project, path).await?;
                    parts.push(format!(
                        "### {}\n\n{}",
                        guide.path,
                        strip_frontmatter(&guide.content).trim_end()
                    ));
                    names.push(guide.path);
                }
                let content = parts.join("\n\n");
                if content.len() as u64 > MAX_GUIDE_BYTES {
                    return Err(PortError::new(
                        PortErrorKind::Invalid,
                        format!(
                            "review guide of {}: the review context files are {} bytes \
                             together; at most {} KiB are given to the agent",
                            project.name,
                            content.len(),
                            MAX_GUIDE_BYTES / 1024
                        ),
                    )
                    .with_hint("list fewer or smaller files in context.review")
                    .into());
                }
                Ok(Some(ReviewGuide {
                    path: names.join(", "),
                    content,
                }))
            }
        }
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

    /// The review guides found in `project`'s clone, and its remembered choice.
    pub async fn guides(&self, project: ProjectId) -> CoreResult<GuideInfo> {
        let project = self.project(project).await?;
        let candidates = self.guides.candidates(&project.root).await?;
        let (files, source) = self
            .settings
            .context_files(project.id, REVIEW_CONTEXT)
            .await?;
        let remembered = match (source, files.into_iter().next()) {
            (Source::System, _) => None,
            (_, Some(first)) => Some(GuideChoice::Always(first)),
            (_, None) => Some(GuideChoice::Never),
        };
        Ok(GuideInfo {
            project,
            candidates,
            remembered,
        })
    }

    /// Remembers `choice` for `project`. An `Always` path must name a readable guide in the
    /// project's clone; it is stored relative to the project root.
    pub async fn remember_guide(
        &self,
        project: ProjectId,
        choice: GuideChoice,
    ) -> CoreResult<GuideInfo> {
        let found = self.project(project).await?;
        let files = match choice {
            GuideChoice::Always(path) => vec![self.read_guide(&found, &path).await?.path],
            GuideChoice::Never => Vec::new(),
        };
        self.settings
            .set(
                Scope::Project(project),
                &format!("context.{REVIEW_CONTEXT}"),
                serde_json::Value::from(files),
            )
            .await?;
        self.guides(project).await
    }

    /// Forgets `project`'s remembered choice: the next start asks again.
    pub async fn forget_guide(&self, project: ProjectId) -> CoreResult<GuideInfo> {
        self.project(project).await?;
        self.settings
            .unset(
                Scope::Project(project),
                &format!("context.{REVIEW_CONTEXT}"),
            )
            .await?;
        self.guides(project).await
    }

    /// Queues `targets`, deduplicated against active runs. Guides are read only for the
    /// projects of runs that will be queued; one that cannot be read fails the start before
    /// anything is queued.
    /// The effort and model of `project`'s review profile with `over` applied.
    async fn review_profile(
        &self,
        project: ProjectId,
        over: &ProfileOverride,
    ) -> CoreResult<(Effort, Option<String>)> {
        let invalid = |message: String| CoreError::Invalid {
            message,
            hint: None,
        };
        let profile = self
            .settings
            .profile(Some(project), AgentClass::Review)
            .await?
            .with(AgentClass::Review, over)
            .map_err(invalid)?;
        let effort = match profile.effort.as_deref() {
            Some(e) => e.parse::<Effort>().map_err(|e| invalid(e.to_string()))?,
            None => Effort::default(),
        };
        Ok((effort, profile.model))
    }

    async fn enqueue(
        &self,
        targets: Vec<(Project, ReviewRequest)>,
        over: &ProfileOverride,
        plan: &GuidePlan,
        priority: TaskPriority,
        force_over_cap: bool,
    ) -> CoreResult<Vec<ReviewRun>> {
        // Each project's profile, with the start's overrides; checked before anything is
        // queued.
        let mut profiles: HashMap<ProjectId, (Effort, Option<String>)> = HashMap::new();
        for (project, _) in &targets {
            if let Entry::Vacant(slot) = profiles.entry(project.id) {
                slot.insert(self.review_profile(project.id, over).await?);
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
        let guides = self.resolve_guides(&fresh, plan).await?;
        let mut out = Vec::with_capacity(targets.len());
        let total = targets.len();
        for (project, request) in targets {
            if let Some(existing) = is_active(&active, &request).map(|i| &active[i]) {
                out.push(existing.clone());
                continue;
            }
            let (effort, model) = profiles[&project.id].clone();
            let run = ReviewRun {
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
                guide: guides.get(&project.id).cloned().flatten(),
                model,
                priority,
                cost_micros: None,
                force_over_cap,
            };
            let queued = async {
                self.store.insert_review(&run).await?;
                self.emit(EventKind::ReviewQueued, &run, None).await
            }
            .await;
            if let Err(e) = queued {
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
        let error = loop {
            if self.is_closed() || running.len() >= self.max_running {
                break None;
            }
            match self.admit_one(&mut running).await {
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
    ) -> CoreResult<Option<BoxFuture<'static, CoreResult<()>>>> {
        let queued = self
            .store
            .list_reviews(&[ReviewState::Queued], QUEUE_WINDOW)
            .await?;
        // Past the daily cost cap only forced runs start; the others wait (until midnight
        // or a higher cap).
        let mut held: HashSet<ProjectId> = HashSet::new();
        if let Some(costs) = &self.costs {
            let mut checked = HashSet::new();
            for r in queued.iter().filter(|r| !r.force_over_cap) {
                if checked.insert(r.project) && costs.gate(Some(r.project), false).await.is_err() {
                    held.insert(r.project);
                }
            }
        }
        // A row whose `running` write failed may still say queued; never start it twice.
        let Some(mut run) = crate::review::next_queued(&queued, |r| {
            running.contains_key(&r.id) || (!r.force_over_cap && held.contains(&r.project))
        })
        .cloned() else {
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
        running.insert(started.id, Slot::default());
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
        let spec = ReviewSpec {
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
            guide: run.guide.as_ref().map(|g| ReviewGuide {
                path: g.path.clone(),
                content: strip_frontmatter(&g.content).to_string(),
            }),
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
        }
        Ok(run)
    }

    /// Marks every `running` row this service does not drive `failed` with reason `daemon
    /// restarted` and removes its worktree (best effort); queued rows stay queued. Call once
    /// at startup, before `pump`.
    pub async fn recover(&self) -> CoreResult<usize> {
        let running = self.running.lock().await;
        let now = self.clock.now();
        let mut count = 0;
        loop {
            let leftover: Vec<ReviewRun> = self
                .store
                .list_reviews(&[ReviewState::Running], QUEUE_WINDOW)
                .await?
                .into_iter()
                .filter(|r| !running.contains_key(&r.id))
                .collect();
            if leftover.is_empty() {
                return Ok(count);
            }
            for mut run in leftover {
                run.fail(now, "daemon restarted".to_string())?;
                self.record(EventKind::ReviewFailed, &run).await?;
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
                count += 1;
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
        let url = self
            .forge
            .post_review(&run.repo, run.number, &review)
            .await?;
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
