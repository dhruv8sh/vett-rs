use std::future::Future;
use std::ops::Deref;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use tokio::sync::{broadcast, watch};
use vett_core::Timestamp;
use vett_core::error::PortError;
use vett_core::event::Event;
use vett_core::ports::{
    BuildRunner, BuildStore, CheckRunner, Clock, CostStore, Forge, IdGen, Notifier, Processes,
    ReleaseSource, RemoteBuildRunner, ReviewStore, SleepInhibitor, StateStore, StepRunner, Store,
    SystemLoad, TaskStore, Vcs, WorkflowStore,
};
use vett_core::services::authoring::AuthoringService;
use vett_core::services::base::BaseService;
use vett_core::services::boards::BoardPrefs;
use vett_core::services::builds::{BuildService, Pumped, RemoteHost};
use vett_core::services::ci::CiService;
use vett_core::services::costs::CostService;
use vett_core::services::events::EventLog;
use vett_core::services::focus_groups::FocusGroupService;
use vett_core::services::forge_meta::ForgeMetaService;
use vett_core::services::forge_query::ForgeQueryService;
use vett_core::services::milestones::MilestoneService;
use vett_core::services::notify::NotifyService;
use vett_core::services::power::KeepAwakeService;
use vett_core::services::project_views::ProjectViewsService;
use vett_core::services::projects::ProjectService;
use vett_core::services::reviews::{self, ReviewPaths, ReviewService};
use vett_core::services::selection::SelectionService;
use vett_core::services::settings::SettingsService;
use vett_core::services::tasks::TaskService;
use vett_core::services::update::{Checked, UpdateService};
use vett_core::services::workflows::{self, WorkflowService};
use vett_core::services::worktrees::WorktreeService;
use vett_paths::Paths;

use crate::agent::{AgentLocator, LocatedAgent};
use crate::bus::BroadcastPublisher;
use crate::config::Config;

/// How often the daemon moves tasks along from their pull requests, unless
/// `github.poll.task_sync_secs` says otherwise.
pub const TASK_SYNC_INTERVAL: Duration = Duration::from_secs(5 * 60);
/// How often the daemon applies the worktree cleanup policy (`worktree.gc.*`).
pub const WORKTREE_GC_INTERVAL: Duration = Duration::from_secs(60 * 60);
/// How often the daemon evaluates offline worktree removal suggestions.
pub const WORKTREE_EVAL_INTERVAL: Duration = Duration::from_secs(5 * 60);
/// How long after starting the daemon first evaluates them (and warms the git status cache).
const WORKTREE_EVAL_FIRST: Duration = Duration::from_secs(3);
/// How long after starting the daemon first applies it, so startup stays quick.
const WORKTREE_GC_FIRST: Duration = Duration::from_secs(5 * 60);
/// How often the daemon looks whether a release check is due (`updates.check_hours`).
const UPDATE_TICK: Duration = Duration::from_secs(15 * 60);
/// How often it looks again while an automatic install waits for the work to end.
const UPDATE_WAIT_TICK: Duration = Duration::from_secs(60);
/// How long after starting the daemon first checks for a release, so startup stays quick.
const UPDATE_FIRST: Duration = Duration::from_secs(10);
/// How often a pending restart looks whether the work has ended.
const RESTART_TICK: Duration = Duration::from_secs(2);

pub struct Ports {
    pub store: Arc<dyn Store>,
    pub tasks: Arc<dyn TaskStore>,
    pub builds: Arc<dyn BuildStore>,
    pub reviews: Arc<dyn ReviewStore>,
    /// Looked up at every review start; reviews fail as `dependency_missing` without one.
    pub agent: Arc<dyn AgentLocator>,
    pub runner: Arc<dyn BuildRunner>,
    pub load: Arc<dyn SystemLoad>,
    pub forge: Arc<dyn Forge>,
    pub vcs: Arc<dyn Vcs>,
    pub clock: Arc<dyn Clock>,
    pub ids: Arc<dyn IdGen>,
    /// Keeps the machine awake per `power.keep_awake`.
    pub inhibitor: Arc<dyn SleepInhibitor>,
    /// The Claude Code sessions running on the machine.
    pub processes: Arc<dyn Processes>,
    /// Desktop notifications per `notifications.*`.
    pub notifier: Arc<dyn Notifier>,
    /// What the daemon remembers across restarts (seen review requests, ...).
    pub state: Arc<dyn StateStore>,
    /// What every agent call cost.
    pub costs: Arc<dyn CostStore>,
    /// Makes the runner of each configured `[remote.NAME]`.
    pub remotes: RemoteFactory,
    /// vett's release tags, for `updates.*`.
    pub releases: Arc<dyn ReleaseSource>,
    /// Saved workflows and their runs.
    pub workflows: Arc<dyn WorkflowStore>,
    /// Runs the steps of workflows; `None`: as sessions of this daemon.
    pub steps: Option<Arc<dyn StepRunner>>,
}

/// Makes a remote build runner from its name and `[remote.NAME]` settings.
pub type RemoteFactory = Arc<
    dyn Fn(&str, &crate::config::RemoteConfig) -> Result<Arc<dyn RemoteBuildRunner>, PortError>
        + Send
        + Sync,
>;

pub struct Inner {
    pub projects: ProjectService,
    pub focus_groups: FocusGroupService,
    pub forge_query: ForgeQueryService,
    pub forge_meta: ForgeMetaService,
    pub ci: Arc<CiService>,
    pub milestones: MilestoneService,
    pub project_views: ProjectViewsService,
    pub worktrees: WorktreeService,
    pub tasks: Arc<TaskService>,
    pub base: BaseService,
    pub authoring: AuthoringService,
    pub builds: Arc<BuildService>,
    pub reviews: Arc<ReviewService>,
    pub selection: Arc<SelectionService>,
    pub settings: Arc<SettingsService>,
    pub keep_awake: Arc<KeepAwakeService>,
    pub notify: Arc<NotifyService>,
    pub update: Arc<UpdateService>,
    pub costs: Arc<CostService>,
    pub workflows: Arc<WorkflowService>,
    pub agent: Arc<dyn AgentLocator>,
    /// Desktop notifications, for packages (`notify.send`).
    pub notifier: Arc<dyn vett_core::ports::Notifier>,
    /// The packages and tab models, once started (`crate::packages`).
    pub packages: std::sync::OnceLock<Arc<crate::packages::PackageRuntime>>,
    /// The package executables, when they are the package host (`crate::executables`).
    pub executables: std::sync::OnceLock<Arc<crate::executables::ExecutableHost>>,
    pub events: Arc<EventLog>,
    pub bus: broadcast::Sender<Event>,
    last_seq: Arc<AtomicU64>,
    pub forge: Arc<dyn Forge>,
    pub clock: Arc<dyn Clock>,
    /// The agent sessions running on the machine.
    pub processes: Arc<dyn Processes>,
    pub config: RwLock<Config>,
    pub paths: Paths,
    pub started_at: Timestamp,
    pub shutdown: watch::Sender<bool>,
    /// The interactive agent sessions, which run here whoever launched them.
    pub sessions: Arc<vett_session::host::Host>,
    /// What `start_builds` and `start_reviews` recovered from a previous daemon.
    recovered: std::sync::Mutex<vett_api::RecoveredDto>,
    /// Serializes offline worktree suggestion evaluation across triggers.
    worktree_eval_lock: tokio::sync::Mutex<()>,
    /// An evaluation requested by an event is waiting to run.
    worktree_eval_pending: std::sync::atomic::AtomicBool,
    /// The binary was updated: restart once idle.
    restart_pending: std::sync::atomic::AtomicBool,
    /// The daemon is stopping to restart on the updated binary.
    restarting: std::sync::atomic::AtomicBool,
    /// Restarts run the updated binary's `vett daemon restart` (off in tests, where the
    /// binary is a test harness: the daemon then only stops).
    self_restart: std::sync::atomic::AtomicBool,
    /// This daemon's binary, recorded at start: after an update it names the new one.
    pub exe: Option<std::path::PathBuf>,
}

#[derive(Clone)]
pub struct AppState(Arc<Inner>);

/// A handle to the daemon state that does not keep it alive: what a package host holds,
/// so the state, the host and the host's services never form a cycle.
#[derive(Clone)]
pub struct WeakState(std::sync::Weak<Inner>);

impl WeakState {
    pub fn upgrade(&self) -> Option<AppState> {
        self.0.upgrade().map(AppState)
    }
}

impl AppState {
    pub fn downgrade(&self) -> WeakState {
        WeakState(Arc::downgrade(&self.0))
    }
}

impl Deref for AppState {
    type Target = Inner;
    fn deref(&self) -> &Inner {
        &self.0
    }
}

/// Where reviews work and log, created. git reports canonical paths: review worktrees go
/// under the canonical directory.
fn review_paths(paths: &Paths) -> ReviewPaths {
    let work_dir = paths.data_dir.join("reviews");
    let _ = std::fs::create_dir_all(&work_dir);
    let work_dir = std::fs::canonicalize(&work_dir).unwrap_or(work_dir);
    let log_dir = paths.log_dir().join("reviews");
    let _ = std::fs::create_dir_all(&log_dir);
    ReviewPaths { work_dir, log_dir }
}

/// The settings, with `config.toml`'s global layer.
fn settings_service(
    ports: &Ports,
    guides: Arc<crate::selection_fs::FsSelection>,
    config: &Config,
) -> anyhow::Result<Arc<SettingsService>> {
    Ok(Arc::new(
        SettingsService::new(ports.store.clone(), guides)
            .with_config(&config.settings_layer())
            .map_err(|e| crate::config::ConfigError(format!("invalid config file: {e}")))?,
    ))
}

fn selection_service(
    ports: &Ports,
    guides: &Arc<crate::selection_fs::FsSelection>,
    settings: &Arc<SettingsService>,
) -> Arc<SelectionService> {
    Arc::new(SelectionService::new(
        guides.clone(),
        settings.clone(),
        ports.store.clone(),
    ))
}

fn authoring_service(
    ports: &Ports,
    guides: Arc<crate::selection_fs::FsSelection>,
    settings: &Arc<SettingsService>,
    events: &Arc<EventLog>,
    boards: &BoardPrefs,
) -> AuthoringService {
    AuthoringService::new(
        ports.store.clone(),
        ports.tasks.clone(),
        ports.forge.clone(),
        ports.vcs.clone(),
        guides,
        settings.clone(),
        ports.clock.clone(),
        events.clone(),
    )
    .with_board_prefs(boards.clone())
}

fn milestone_service(
    ports: &Ports,
    events: &Arc<EventLog>,
    settings: &Arc<SettingsService>,
) -> MilestoneService {
    MilestoneService::new(
        ports.store.clone(),
        ports.forge.clone(),
        events.clone(),
        settings.clone(),
    )
}

fn keep_awake_service(
    ports: &Ports,
    settings: &Arc<SettingsService>,
    events: &Arc<EventLog>,
) -> Arc<KeepAwakeService> {
    Arc::new(KeepAwakeService::new(
        ports.inhibitor.clone(),
        settings.clone(),
        ports.clock.clone(),
        events.clone(),
        vett_core::power::RELEASE_DEBOUNCE,
    ))
}

/// The services over the forge's issues, pull requests, milestones, labels and projects.
fn forge_services(
    ports: &Ports,
    events: &Arc<EventLog>,
    boards: &BoardPrefs,
    config: &Config,
) -> Result<(ForgeQueryService, ForgeMetaService, ProjectViewsService), crate::config::ConfigError>
{
    let forge_query = ForgeQueryService::new(ports.store.clone(), ports.forge.clone())
        .with_board_prefs(boards.clone());
    let forge_meta =
        ForgeMetaService::new(ports.store.clone(), ports.forge.clone(), events.clone())
            .with_board_prefs(boards.clone());
    let project_views = ProjectViewsService::new(
        ports.store.clone(),
        ports.forge.clone(),
        ports.clock.clone(),
    )
    .with_board_prefs(boards.clone())
    .with_priority_fields(config.priority_fields()?);
    Ok((forge_query, forge_meta, project_views))
}

fn ci_service(ports: &Ports) -> CiService {
    CiService::new(
        ports.store.clone(),
        ports.forge.clone(),
        ports.clock.clone(),
    )
}

/// The runner and limits of each configured `[remote.NAME]`.
/// The build queue, with the configured limits and remote hosts.
fn build_service(
    ports: &Ports,
    paths: &Paths,
    config: &Config,
    events: &Arc<EventLog>,
) -> anyhow::Result<Arc<BuildService>> {
    let limits = config.builds.limits(ports.load.snapshot().cpus)?;
    let remotes = remote_hosts(ports, config)?;
    Ok(Arc::new(
        BuildService::new(
            ports.builds.clone(),
            ports.runner.clone(),
            ports.load.clone(),
            ports.clock.clone(),
            ports.ids.clone(),
            events.clone(),
            paths.log_dir().join("builds"),
            limits,
        )
        .with_remotes(remotes),
    ))
}

fn remote_hosts(
    ports: &Ports,
    config: &Config,
) -> anyhow::Result<std::collections::HashMap<String, RemoteHost>> {
    config.check_remotes()?;
    let mut remotes = std::collections::HashMap::new();
    for (name, remote) in &config.remote {
        let runner = (ports.remotes)(name, remote)
            .map_err(|e| anyhow::anyhow!("remote `{name}`: {}", e.message))?;
        remotes.insert(
            name.clone(),
            RemoteHost {
                runner,
                max_concurrent: remote.max_concurrent,
                fallback_local: remote.fallback_local,
            },
        );
    }
    Ok(remotes)
}

/// The event bus, the newest published sequence number, and the log that publishes on it.
fn event_log(ports: &Ports) -> (broadcast::Sender<Event>, Arc<AtomicU64>, Arc<EventLog>) {
    let (bus, _) = broadcast::channel(1024);
    let last_seq = Arc::new(AtomicU64::new(0));
    let publisher = Arc::new(BroadcastPublisher {
        tx: bus.clone(),
        last_seq: last_seq.clone(),
    });
    let events = Arc::new(EventLog::new(
        ports.store.clone(),
        ports.clock.clone(),
        publisher,
    ));
    (bus, last_seq, events)
}

/// The managed worktrees' directory, created and canonical: git reports canonical paths, so
/// worktrees are compared and created under the canonical root.
fn worktree_root(paths: &Paths) -> std::path::PathBuf {
    let root = paths.managed_worktrees();
    let _ = std::fs::create_dir_all(&root);
    std::fs::canonicalize(&root).unwrap_or(root)
}

fn task_service(
    ports: &Ports,
    settings: &Arc<SettingsService>,
    managed_root: std::path::PathBuf,
    events: &Arc<EventLog>,
) -> TaskService {
    TaskService::new(
        ports.store.clone(),
        ports.tasks.clone(),
        ports.vcs.clone(),
        ports.forge.clone(),
        ports.clock.clone(),
        ports.ids.clone(),
        events.clone(),
        managed_root,
    )
    .with_settings(settings.clone())
    .with_processes(ports.processes.clone())
    .with_mergeable_wait(std::sync::Arc::new(|| {
        Box::pin(tokio::time::sleep(std::time::Duration::from_secs(2)))
    }))
}

fn worktree_service(
    ports: &Ports,
    paths: &Paths,
    managed_root: std::path::PathBuf,
    events: &Arc<EventLog>,
) -> WorktreeService {
    WorktreeService::new(
        ports.store.clone(),
        ports.tasks.clone(),
        ports.vcs.clone(),
        ports.processes.clone(),
        managed_root,
        review_paths(paths).work_dir,
    )
    .with_disk(Arc::new(crate::disk::BlockingDisk))
    .with_events(ports.clock.clone(), events.clone())
}

/// Costs are counted per local day, in the daemon's time zone.
fn cost_service(
    ports: &Ports,
    settings: &Arc<SettingsService>,
    events: &Arc<EventLog>,
) -> Arc<CostService> {
    Arc::new(CostService::new(
        ports.costs.clone(),
        ports.store.clone(),
        ports.state.clone(),
        settings.clone(),
        ports.clock.clone(),
        events.clone(),
        jiff::tz::TimeZone::system(),
    ))
}

fn notify_service(
    ports: &Ports,
    settings: &Arc<SettingsService>,
    events: &Arc<EventLog>,
) -> Arc<NotifyService> {
    Arc::new(NotifyService::new(
        ports.notifier.clone(),
        settings.clone(),
        ports.state.clone(),
        ports.clock.clone(),
        events.clone(),
    ))
}

fn update_service(
    ports: &Ports,
    settings: &Arc<SettingsService>,
    events: &Arc<EventLog>,
) -> anyhow::Result<Arc<UpdateService>> {
    Ok(Arc::new(UpdateService::new(
        ports.releases.clone(),
        settings.clone(),
        ports.state.clone(),
        ports.clock.clone(),
        events.clone(),
        semver::Version::parse(vett_api::VERSION)?,
    )))
}

fn project_service(ports: &Ports, events: &Arc<EventLog>) -> ProjectService {
    ProjectService::new(
        ports.store.clone(),
        ports.vcs.clone(),
        ports.clock.clone(),
        ports.ids.clone(),
        events.clone(),
    )
}

fn focus_group_service(ports: &Ports, events: &Arc<EventLog>) -> FocusGroupService {
    FocusGroupService::new(
        ports.state.clone(),
        ports.store.clone(),
        ports.ids.clone(),
        events.clone(),
    )
}

fn review_service(
    ports: &Ports,
    paths: &Paths,
    config: &Config,
    guides: Arc<crate::selection_fs::FsSelection>,
    settings: &Arc<SettingsService>,
    costs: &Arc<CostService>,
    events: &Arc<EventLog>,
) -> anyhow::Result<Arc<ReviewService>> {
    let reviews = ReviewService::new(
        ports.reviews.clone(),
        ports.store.clone(),
        guides,
        ports.forge.clone(),
        ports.vcs.clone(),
        Arc::new(LocatedAgent(ports.agent.clone())),
        ports.clock.clone(),
        ports.ids.clone(),
        events.clone(),
        review_paths(paths),
        config.agents.max_review(),
    )
    .with_board_prefs(config.board_prefs()?)
    .with_settings(settings.clone())
    .with_costs(costs.clone())
    .with_limits(vett_core::services::reviews::AgentLimits(
        config.agents.limits.clone(),
    ));
    Ok(Arc::new(reviews))
}

/// What runs the agents and the commands of workflows.
fn workflow_runners(
    ports: &Ports,
    paths: &Paths,
    sessions: &Arc<vett_session::host::Host>,
    builds: &Arc<BuildService>,
) -> (Arc<dyn StepRunner>, Arc<dyn CheckRunner>) {
    let steps = ports.steps.clone().unwrap_or_else(|| {
        let steps = crate::steps::SessionSteps {
            host: sessions.clone(),
            agents: ports.agent.clone(),
            vett: std::env::current_exe().ok(),
            dir: paths.data_dir.join("workflow-steps"),
        };
        steps.clean();
        Arc::new(steps)
    });
    // Runners given from outside run no program of vett.
    let vett = std::env::current_exe().ok();
    let vett = vett.filter(|_| ports.steps.is_none());
    let views = vett.map(|vett| crate::steps::Views {
        host: sessions.clone(),
        vett,
        dir: paths.data_dir.join("workflow-steps"),
    });
    let checks = crate::steps::QueuedChecks {
        views,
        builds: builds.clone(),
        beside: crate::steps::Beside::new(ports.runner.clone(), paths.log_dir().join("builds")),
        logs: paths.log_dir().join("builds"),
    };
    (steps, Arc::new(checks))
}

impl AppState {
    /// Fails when the config's `[builds]` limits are invalid.
    pub fn new(ports: Ports, paths: Paths, config: Config) -> anyhow::Result<Self> {
        let (bus, last_seq, events) = event_log(&ports);
        let projects = project_service(&ports, &events);
        let focus_groups = focus_group_service(&ports, &events);
        let boards = config.board_prefs()?;
        let (forge_query, forge_meta, project_views) =
            forge_services(&ports, &events, &boards, &config)?;
        let guides = Arc::new(crate::selection_fs::FsSelection::new(
            [paths.data_dir.clone()],
            vett_paths::user_selection_dirs(&paths)?,
        ));
        let settings = settings_service(&ports, guides.clone(), &config)?;
        let worktree_root = worktree_root(&paths);
        let tasks = Arc::new(task_service(
            &ports,
            &settings,
            worktree_root.clone(),
            &events,
        ));
        let worktrees = worktree_service(&ports, &paths, worktree_root, &events)
            .with_task_lock(tasks.write_lock());

        let base = BaseService::new(ports.store.clone(), ports.forge.clone(), ports.vcs.clone());

        let builds = build_service(&ports, &paths, &config, &events)?;
        let costs = cost_service(&ports, &settings, &events);
        let authoring = authoring_service(&ports, guides.clone(), &settings, &events, &boards);
        let selection = selection_service(&ports, &guides, &settings);
        let reviews = review_service(&ports, &paths, &config, guides, &settings, &costs, &events)?;

        let keep_awake = keep_awake_service(&ports, &settings, &events);
        let notify = notify_service(&ports, &settings, &events);
        let update = update_service(&ports, &settings, &events)?;

        let sessions = vett_session::host::Host::new(std::env::current_exe().ok());
        let ci = Arc::new(ci_service(&ports));
        let (steps, checks) = workflow_runners(&ports, &paths, &sessions, &builds);
        let workflows = WorkflowService::new(workflows::Deps {
            store: ports.workflows.clone(),
            projects: ports.store.clone(),
            tasks: tasks.clone(),
            steps,
            checks,
            ci: ci.clone(),
            forge: ports.forge.clone(),
            vcs: ports.vcs.clone(),
            settings: settings.clone(),
            selection: selection.clone(),
            costs: costs.clone(),
            events: events.clone(),
            clock: ports.clock.clone(),
            ids: ports.ids.clone(),
        });

        let (shutdown, _) = watch::channel(false);
        Ok(Self(Arc::new(Inner {
            projects,
            focus_groups,
            forge_query,
            forge_meta,
            ci,
            milestones: milestone_service(&ports, &events, &settings),
            project_views,
            worktrees,
            tasks,
            base,
            authoring,
            builds,
            reviews,
            selection,
            settings,
            keep_awake,
            notify,
            update,
            costs,
            workflows,
            agent: ports.agent,
            notifier: ports.notifier.clone(),
            packages: std::sync::OnceLock::new(),
            executables: std::sync::OnceLock::new(),
            events,
            bus,
            last_seq,
            forge: ports.forge,
            started_at: ports.clock.now(),
            clock: ports.clock,
            processes: ports.processes,
            config: RwLock::new(config),
            paths,
            shutdown,
            sessions,
            recovered: std::sync::Mutex::default(),
            worktree_eval_lock: tokio::sync::Mutex::new(()),
            worktree_eval_pending: std::sync::atomic::AtomicBool::new(false),
            restart_pending: std::sync::atomic::AtomicBool::new(false),
            restarting: std::sync::atomic::AtomicBool::new(false),
            self_restart: std::sync::atomic::AtomicBool::new(false),
            exe: std::env::current_exe().ok(),
        })))
    }

    /// The newest event published by this daemon (its own `daemon.started` at the latest).
    pub fn last_seq(&self) -> u64 {
        self.last_seq.load(Ordering::SeqCst)
    }

    pub fn is_shutting_down(&self) -> bool {
        *self.shutdown.borrow()
    }

    pub fn request_shutdown(&self) {
        self.shutdown.send_replace(true);
    }

    /// Resolves once shutdown has been requested (immediately if it already was).
    pub fn shutdown_requested(&self) -> impl Future<Output = ()> + Send + 'static + use<> {
        let mut rx = self.shutdown.subscribe();
        async move {
            let _ = rx.wait_for(|stopping| *stopping).await;
        }
    }

    /// Starts every build the queue admits now (in the background); each started build, when
    /// it ends, pumps again. Starts nothing once the daemon is stopping.
    pub fn pump_builds(&self) {
        if self.is_shutting_down() {
            return;
        }
        let state = self.clone();
        tokio::spawn(async move {
            let Pumped { started, error } = state.builds.pump().await;
            if let Some(e) = error {
                // The 1 s ticker retries.
                tracing::warn!(%e, "build queue pump failed");
            }
            for done in started {
                let state = state.clone();
                // Polled to completion: the runner applies cancels while it is polled, and it
                // frees the build's slot when it resolves.
                tokio::spawn(async move {
                    if let Err(e) = done.await {
                        tracing::error!(%e, "could not record how a build ended");
                    }
                    state.pump_builds();
                });
            }
        });
    }

    /// What this daemon recovered at startup from a previous one.
    pub fn recovered(&self) -> vett_api::RecoveredDto {
        self.recovered.lock().expect("recovered poisoned").clone()
    }

    /// Cancels builds a previous daemon left queued or running, then re-checks the queue every
    /// second (load changes even when no build ends). Returns how many builds were cancelled.
    pub async fn start_builds(&self) -> anyhow::Result<usize> {
        let leftover = self.builds.recover().await?;
        let count = leftover.cancelled.len();
        {
            let mut recovered = self.recovered.lock().expect("recovered poisoned");
            recovered.builds_cancelled = count;
            recovered.builds_cancelled_ids =
                leftover.cancelled.iter().map(ToString::to_string).collect();
            recovered.builds_stopped = leftover.stopped;
        }
        let state = self.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(1));
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            let stopping = state.shutdown_requested();
            tokio::pin!(stopping);
            loop {
                tokio::select! {
                    () = &mut stopping => break,
                    _ = tick.tick() => state.pump_builds(),
                }
            }
        });
        Ok(count)
    }

    /// Starts every review the queue admits now (in the background); each started review,
    /// when it ends, pumps again. Starts nothing once the daemon is stopping.
    pub fn pump_reviews(&self) {
        if self.is_shutting_down() {
            return;
        }
        let state = self.clone();
        tokio::spawn(async move {
            let reviews::Pumped { started, error } = state.reviews.pump().await;
            if let Some(e) = error {
                // The ticker retries.
                tracing::warn!(%e, "review queue pump failed");
            }
            for done in started {
                let state = state.clone();
                // Polled to completion: it records the outcome and frees the review's slot.
                tokio::spawn(async move {
                    if let Err(e) = done.await {
                        tracing::error!(%e, "could not record how a review ended");
                    }
                    state.pump_reviews();
                });
            }
        });
    }

    /// Recovers reviews a previous daemon left running (see `ReviewService::recover`;
    /// queued ones stay queued), starts what the queue admits, then re-checks the queue
    /// every 5 s so a failed pump is retried.
    pub async fn start_reviews(&self) -> anyhow::Result<reviews::Recovered> {
        let leftover = self.reviews.recover().await?;
        {
            let mut recovered = self.recovered.lock().expect("recovered poisoned");
            recovered.reviews_requeued = leftover.requeued;
            recovered.reviews_failed = leftover.failed;
            recovered.agents_stopped = leftover.agents_stopped;
        }
        self.pump_reviews();
        let state = self.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(5));
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            let stopping = state.shutdown_requested();
            tokio::pin!(stopping);
            loop {
                tokio::select! {
                    () = &mut stopping => break,
                    _ = tick.tick() => state.pump_reviews(),
                }
            }
        });
        Ok(leftover)
    }

    /// Runs what a workflow started, and what that starts, to the end.
    pub fn run_workflow(&self, jobs: Vec<workflows::Next>) {
        for workflows::Next(job) in jobs {
            let state = self.clone();
            tokio::spawn(async move { state.run_workflow(job.await) });
        }
    }

    /// What a previous daemon left running waits for a person.
    pub async fn start_workflows(&self) -> anyhow::Result<()> {
        let interrupted = self.workflows.recover().await?;
        if interrupted > 0 {
            tracing::info!(interrupted, "workflow runs wait after the restart");
        }
        Ok(())
    }

    /// Stops builds and reviews together: both get the same `builds.stop_grace_secs`. The
    /// machine is kept awake until they ended.
    pub async fn stop_work(&self) {
        tokio::join!(self.stop_builds(), self.stop_reviews());
        self.keep_awake.release().await;
    }

    /// The work that keeps the machine awake under `while_busy` (helper calls are counted
    /// by the service).
    pub async fn busy(&self) -> vett_core::power::Busy {
        vett_core::power::Busy {
            reviews_running: self.reviews.running_count().await,
            reviews_queued: self.reviews.queued_count().await.unwrap_or(0),
            builds_running: self.builds.running_count().await,
            builds_queued: self.builds.queued_count().await.unwrap_or(0),
            helpers: 0,
            agents: 0,
        }
    }

    /// All the work that must end before the daemon restarts on an updated binary: queued
    /// and running reviews and builds, agent helper calls and agent sessions.
    pub async fn work(&self) -> vett_core::power::Busy {
        let mut busy = self.busy().await;
        busy.helpers = self.keep_awake.helper_count();
        busy.agents = self.sessions.at_work().len();
        busy
    }

    /// Whether the binary was updated and the daemon waits to restart on it.
    pub fn restart_pending(&self) -> bool {
        self.restart_pending.load(Ordering::SeqCst)
    }

    /// Whether the daemon is stopping to restart on the updated binary.
    pub fn restarting(&self) -> bool {
        self.restarting.load(Ordering::SeqCst)
    }

    /// Restarts the daemon on the updated binary once no work is left (see [`Self::work`]).
    /// `None` when it restarts now, else what it waits for.
    pub async fn restart_when_idle(&self) -> Option<String> {
        let waiting = self.work().await.reason();
        if self.restart_pending.swap(true, Ordering::SeqCst) {
            return waiting;
        }
        if let Some(reason) = &waiting {
            tracing::info!(%reason, "vett was updated: restarting once idle");
        } else {
            tracing::info!("vett was updated: restarting");
        }
        let state = self.clone();
        tokio::spawn(async move {
            let stopping = state.shutdown_requested();
            tokio::pin!(stopping);
            loop {
                if state.work().await.total() == 0 {
                    state.restart_now().await;
                    break;
                }
                tokio::select! {
                    () = &mut stopping => break,
                    () = tokio::time::sleep(RESTART_TICK) => {}
                }
            }
        });
        waiting
    }

    /// Lets restarts run the updated binary (see [`Self::restart_now`]).
    pub fn enable_self_restart(&self) {
        self.self_restart.store(true, Ordering::SeqCst);
    }

    /// Restarts on the updated binary: its own `vett daemon restart` checks first that it
    /// can start here (config, database schema) and only then stops this daemon and starts
    /// itself, so a binary that cannot take over (an older one, after a rollback across a
    /// schema change) leaves this daemon running.
    async fn restart_now(&self) {
        self.restarting.store(true, Ordering::SeqCst);
        let exe = match &self.exe {
            Some(exe) if self.self_restart.load(Ordering::SeqCst) => exe.clone(),
            _ => {
                self.request_shutdown();
                return;
            }
        };
        tracing::info!(exe = %exe.display(), "restarting on the updated vett");
        let out = tokio::process::Command::new(&exe)
            .args(["daemon", "restart"])
            .stdin(std::process::Stdio::null())
            .output()
            .await;
        // On success this daemon was stopped (it is shutting down by now).
        let reason = match out {
            Ok(out) if out.status.success() => return,
            Ok(out) => String::from_utf8_lossy(&out.stderr).trim().to_string(),
            Err(e) => e.to_string(),
        };
        self.restarting.store(false, Ordering::SeqCst);
        self.restart_pending.store(false, Ordering::SeqCst);
        tracing::warn!(
            exe = %exe.display(),
            %reason,
            "the updated vett cannot take over; this daemon keeps running"
        );
    }

    /// Checks for new vett releases [`UPDATE_FIRST`] after starting and then whenever
    /// `updates.check_hours` passed (while `updates.check` is on), and under
    /// `updates.auto = install` starts `vett update` once nothing is running.
    pub fn start_updates(&self) {
        let state = self.clone();
        tokio::spawn(async move {
            let stopping = state.shutdown_requested();
            tokio::pin!(stopping);
            let mut wait = UPDATE_FIRST;
            loop {
                tokio::select! {
                    () = &mut stopping => break,
                    () = tokio::time::sleep(wait) => {}
                }
                wait = state.update_tick().await;
            }
        });
    }

    /// One round of [`Self::start_updates`]; returns how long to wait for the next.
    async fn update_tick(&self) -> Duration {
        match self.update.due().await {
            Ok(true) => match self.update.check(false).await {
                Ok(Checked::Available { info, .. }) => {
                    tracing::info!(latest = %info.latest, "a new vett release is available");
                }
                Ok(_) => {}
                Err(e) => tracing::info!(%e, "checking for a new vett release failed"),
            },
            Ok(false) => {}
            Err(e) => tracing::debug!(%e, "reading the release check state failed"),
        }
        let pending = self.update.auto().await == vett_core::update::AutoMode::Install
            && !self.restart_pending()
            && matches!(self.update.available().await, Ok(Some(_)));
        if !pending {
            return UPDATE_TICK;
        }
        if self.work().await.total() > 0 {
            return UPDATE_WAIT_TICK;
        }
        match self.update.take_auto_install().await {
            Ok(Some(info)) => self.spawn_auto_update(&info.tag),
            Ok(None) => {}
            Err(e) => tracing::warn!(%e, "starting the automatic update failed"),
        }
        UPDATE_TICK
    }

    /// Runs `vett update --auto --to <tag>` from this daemon's binary, its output in the
    /// daemon's log directory (`update.log`).
    fn spawn_auto_update(&self, tag: &str) {
        let Some(exe) = self.exe.clone() else {
            tracing::warn!("cannot update automatically: this daemon's binary is unknown");
            return;
        };
        let log = self.paths.log_dir().join("update.log");
        let out = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log);
        let Ok(out) = out else {
            tracing::warn!(log = %log.display(), "cannot update automatically: cannot open the log");
            return;
        };
        let err = match out.try_clone() {
            Ok(err) => err,
            Err(e) => {
                tracing::warn!(%e, "cannot update automatically");
                return;
            }
        };
        tracing::info!(%tag, log = %log.display(), "updating vett automatically");
        let child = tokio::process::Command::new(&exe)
            .args(["update", "--auto", "--to", tag])
            .stdin(std::process::Stdio::null())
            .stdout(out)
            .stderr(err)
            .spawn();
        match child {
            Ok(mut child) => {
                tokio::spawn(async move {
                    match child.wait().await {
                        Ok(status) if status.success() => {}
                        Ok(status) => {
                            tracing::warn!(%status, "the automatic update failed; see update.log");
                        }
                        Err(e) => tracing::warn!(%e, "the automatic update failed"),
                    }
                });
            }
            Err(e) => tracing::warn!(%e, exe = %exe.display(), "cannot start the automatic update"),
        }
    }

    /// Re-evaluates the sleep inhibitor now.
    pub async fn tick_keep_awake(&self) {
        let busy = self.busy().await;
        if let Err(e) = self.keep_awake.tick(busy).await {
            tracing::warn!(%e, "keeping the machine awake failed");
        }
    }

    /// Re-evaluates the sleep inhibitor every second until shutdown starts (the work then
    /// keeps it until `stop_work` releases it).
    pub fn start_keep_awake(&self) {
        let state = self.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(1));
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            let stopping = state.shutdown_requested();
            tokio::pin!(stopping);
            loop {
                tokio::select! {
                    () = &mut stopping => break,
                    _ = tick.tick() => state.tick_keep_awake().await,
                }
            }
        });
    }

    /// Moves tasks along from their pull requests (see `TaskService::sync_prs`) now and every
    /// [`TASK_SYNC_INTERVAL`], until shutdown starts.
    /// The GitHub budget settings (`github.max_calls_per_hour`, `github.floor_pct`).
    pub async fn budget_policy(&self) -> vett_core::ratelimit::BudgetPolicy {
        let max = self
            .settings
            .int(None, vett_core::settings::GITHUB_MAX_CALLS)
            .await
            .unwrap_or(0);
        let floor = self
            .settings
            .int(None, vett_core::settings::GITHUB_FLOOR_PCT)
            .await
            .unwrap_or(10);
        vett_core::ratelimit::policy_from(max, floor)
    }

    /// How long background GitHub polling waits after a run meant to repeat every `base`:
    /// slowed as the budget of the API reads go through runs low, paused until it resets
    /// below `github.floor_pct`. Also hands the forge the current policy.
    pub async fn github_poll_delay(&self, base: Duration) -> Duration {
        use vett_core::ratelimit::{poll_delay, read_api};
        let policy = self.budget_policy().await;
        self.forge.set_budget_policy(policy);
        let Ok(limits) = self.forge.rate_limits(false).await else {
            return base;
        };
        let now = self.clock.now();
        poll_delay(
            base,
            read_api(&limits, &policy, now),
            Some(&limits),
            &policy,
            now,
        )
    }

    pub fn start_task_sync(&self) {
        let state = self.clone();
        tokio::spawn(async move {
            let stopping = state.shutdown_requested();
            tokio::pin!(stopping);
            loop {
                match state.tasks.sync_prs(None).await {
                    Ok(report) => {
                        for moved in &report.moved {
                            tracing::info!(
                                task = %moved.task.slug,
                                from = %moved.from,
                                to = %moved.task.status,
                                pr = moved.pr,
                                "task moved by its pull request"
                            );
                        }
                        for warning in &report.warnings {
                            tracing::debug!(%warning, "task sync");
                        }
                    }
                    Err(e) => tracing::debug!(%e, "syncing tasks with pull requests failed"),
                }
                let base = state
                    .settings
                    .int(None, vett_core::settings::GITHUB_TASK_SYNC_SECS)
                    .await
                    .ok()
                    .and_then(|s| u64::try_from(s).ok())
                    .map_or(TASK_SYNC_INTERVAL, Duration::from_secs);
                let wait = state.github_poll_delay(base).await;
                if wait > base {
                    tracing::info!(secs = wait.as_secs(), "GitHub budget low: task sync slowed");
                }
                tokio::select! {
                    () = &mut stopping => break,
                    () = tokio::time::sleep(wait) => {}
                }
            }
        });
    }

    /// Applies each project's worktree cleanup policy [`WORKTREE_GC_FIRST`] after starting
    /// and then every [`WORKTREE_GC_INTERVAL`], until shutdown starts. Projects whose policy
    /// is off (the default) are left alone.
    pub fn start_worktree_gc(&self) {
        let state = self.clone();
        tokio::spawn(async move {
            let stopping = state.shutdown_requested();
            tokio::pin!(stopping);
            let mut wait = WORKTREE_GC_FIRST;
            loop {
                tokio::select! {
                    () = &mut stopping => break,
                    () = tokio::time::sleep(wait) => {}
                }
                wait = WORKTREE_GC_INTERVAL;
                state.run_worktree_gc().await;
            }
        });
    }

    /// Periodically evaluates offline worktree removal suggestions independently of GitHub
    /// rate-limit backoff.
    pub fn start_worktree_eval(&self) {
        let state = self.clone();
        tokio::spawn(async move {
            let stopping = state.shutdown_requested();
            tokio::pin!(stopping);
            // The first run comes soon after startup: it also warms the git status cache, so
            // the first worktree map a client asks for does not pay for it.
            let mut wait = WORKTREE_EVAL_FIRST;
            let mut warm = true;
            loop {
                tokio::select! {
                    () = &mut stopping => break,
                    () = tokio::time::sleep(wait) => {}
                }
                if std::mem::take(&mut warm)
                    && let Err(e) = state
                        .worktrees
                        .map(vett_core::services::forge_query::Scope::All)
                        .await
                {
                    tracing::debug!(%e, "warming the worktree status cache failed");
                }
                state.evaluate_worktrees().await;
                wait = WORKTREE_EVAL_INTERVAL;
            }
        });
    }

    /// Runs [`Self::evaluate_worktrees`] soon. Requests made while one is already waiting
    /// share it, so a burst of events costs one evaluation.
    pub fn request_worktree_eval(&self) {
        if self
            .worktree_eval_pending
            .swap(true, std::sync::atomic::Ordering::AcqRel)
        {
            return;
        }
        let state = self.clone();
        tokio::spawn(async move {
            let _guard = state.worktree_eval_lock.lock().await;
            state
                .worktree_eval_pending
                .store(false, std::sync::atomic::Ordering::Release);
            state.evaluate_worktrees_locked().await;
        });
    }

    /// Re-evaluates offline worktree removal suggestions: auto-removes merged worktrees when
    /// `worktree.auto_remove_merged` is enabled, and notifies for newly removable worktrees
    /// when `notifications.worktree_removable` is enabled.
    pub async fn evaluate_worktrees(&self) {
        let _guard = self.worktree_eval_lock.lock().await;
        self.evaluate_worktrees_locked().await;
    }

    async fn evaluate_worktrees_locked(&self) {
        match self.worktrees.auto_remove_merged(&self.settings).await {
            Ok(report) => {
                for path in &report.removed {
                    tracing::info!(path = %path.display(), "auto-removed merged worktree");
                }
                for (path, e) in &report.failed {
                    tracing::warn!(path = %path.display(), %e, "auto-remove merged worktree failed");
                }
            }
            Err(e) => tracing::debug!(%e, "auto-remove merged worktrees failed"),
        }
        if let Err(e) = self.notify.poll_removable_worktrees(&self.worktrees).await {
            tracing::debug!(%e, "polling removable worktrees failed");
        }
    }

    async fn run_worktree_gc(&self) {
        let scope = vett_core::services::forge_query::Scope::All;
        let report = match self
            .worktrees
            .gc(scope, &self.settings, self.clock.now(), false, None)
            .await
        {
            Ok(report) => report,
            Err(e) => {
                tracing::debug!(%e, "worktree cleanup failed");
                return;
            }
        };
        for a in &report.actions {
            tracing::info!(
                path = %a.path.display(),
                action = a.action.as_str(),
                bytes = a.bytes,
                reason = %a.reason,
                "worktree cleanup"
            );
        }
        for k in &report.kept {
            tracing::debug!(path = %k.path.display(), reason = %k.reason, "worktree cleanup kept");
        }
        for (path, e) in &report.failed {
            tracing::warn!(path = %path.display(), %e, "worktree cleanup failed");
        }
    }

    /// Turns events into desktop notifications (sending coalesced ones when due) and polls
    /// for new review requests every `notifications.poll_secs`, until shutdown starts.
    pub fn start_notifications(&self) {
        let state = self.clone();
        let mut rx = self.bus.subscribe();
        tokio::spawn(async move {
            let stopping = state.shutdown_requested();
            tokio::pin!(stopping);
            loop {
                let flush_in = state.notify.due().map(|at| {
                    let left = at.duration_since(state.clock.now());
                    Duration::try_from(left).unwrap_or(Duration::ZERO)
                });
                let flush = async {
                    match flush_in {
                        Some(d) => tokio::time::sleep(d).await,
                        None => std::future::pending().await,
                    }
                };
                tokio::select! {
                    () = &mut stopping => break,
                    () = flush => {
                        state.notify.flush();
                    }
                    got = rx.recv() => match got {
                        Ok(event) => {
                            state.notify.on_event(&event).await;
                            if event.kind == vett_core::event::EventKind::TaskUpdated
                                && event.payload.get("to").and_then(|v| v.as_str()) == Some("done")
                                && event.payload.get("by").and_then(|v| v.as_str())
                                    != Some(vett_core::services::worktrees::WORKTREE_CLEANUP)
                            {
                                state.request_worktree_eval();
                            }
                        }
                        Err(broadcast::error::RecvError::Lagged(n)) => {
                            tracing::warn!(n, "notifications skipped lagging events");
                        }
                        Err(broadcast::error::RecvError::Closed) => break,
                    },
                }
            }
        });
        let state = self.clone();
        tokio::spawn(async move {
            let stopping = state.shutdown_requested();
            tokio::pin!(stopping);
            loop {
                if let Err(e) = state.notify.poll_requests(&state.reviews).await {
                    tracing::debug!(%e, "polling review requests failed");
                }
                let wait = state
                    .github_poll_delay(Duration::from_secs(state.notify.poll_secs().await))
                    .await;
                tokio::select! {
                    () = &mut stopping => break,
                    () = tokio::time::sleep(wait) => {}
                }
            }
        });
    }

    /// Like [`Self::stop_builds`] for reviews: closes the review queue and cancels queued
    /// reviews (drafts are kept), lets running ones finish for up to
    /// `builds.stop_grace_secs`, then cancels them and waits for their ends to be recorded.
    pub async fn stop_reviews(&self) {
        if let Err(e) = self.reviews.shutdown().await {
            tracing::warn!(%e, "cancelling queued reviews failed");
        }
        if self.wait_for_running_reviews(self.stop_grace()).await {
            return;
        }
        match self
            .reviews
            .cancel_running("daemon stopped".to_string())
            .await
        {
            Ok(n) => tracing::info!(n, "cancelled reviews still running at shutdown"),
            Err(e) => tracing::warn!(%e, "cancelling running reviews failed"),
        }
        if !self
            .wait_for_running_reviews(crate::agent::KILL_GRACE + Duration::from_secs(2))
            .await
        {
            tracing::warn!("reviews were still running when the daemon stopped");
        }
    }

    fn stop_grace(&self) -> Duration {
        self.config
            .read()
            .map_or(Duration::from_secs(30), |c| c.builds.stop_grace())
    }

    /// Whether every running review's end was recorded within `limit`.
    async fn wait_for_running_reviews(&self, limit: Duration) -> bool {
        let now = tokio::time::Instant::now();
        let deadline = now
            .checked_add(limit)
            .unwrap_or_else(|| now + Duration::from_secs(86_400));
        loop {
            if self.reviews.running_count().await == 0 {
                return true;
            }
            if tokio::time::Instant::now() >= deadline {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// Spec §6.1: closes the queue (later submissions are refused, nothing new starts) and
    /// cancels queued builds; lets running builds finish for up to `builds.stop_grace_secs`,
    /// then cancels them and waits up to `KILL_GRACE + 2 s` for their ends to be recorded.
    pub async fn stop_builds(&self) {
        if let Err(e) = self.builds.shutdown().await {
            tracing::warn!(%e, "cancelling queued builds failed");
        }
        if self.wait_for_running_builds(self.stop_grace()).await {
            return;
        }
        match self
            .builds
            .cancel_running("daemon stopped".to_string())
            .await
        {
            Ok(n) => tracing::info!(n, "cancelled builds still running at shutdown"),
            Err(e) => tracing::warn!(%e, "cancelling running builds failed"),
        }
        if !self
            .wait_for_running_builds(vett_build::KILL_GRACE + Duration::from_secs(2))
            .await
        {
            tracing::warn!("builds were still running when the daemon stopped");
        }
    }

    /// Whether every running build's end was recorded within `limit`.
    async fn wait_for_running_builds(&self, limit: Duration) -> bool {
        // A limit too large to add (config caps it, but never panic) waits a day at most.
        let now = tokio::time::Instant::now();
        let deadline = now
            .checked_add(limit)
            .unwrap_or_else(|| now + Duration::from_secs(86_400));
        loop {
            if self.builds.running_count().await == 0 {
                return true;
            }
            if tokio::time::Instant::now() >= deadline {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
}
