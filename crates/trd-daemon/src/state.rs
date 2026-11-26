use std::future::Future;
use std::ops::Deref;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use tokio::sync::{broadcast, watch};
use trd_core::Timestamp;
use trd_core::event::Event;
use trd_core::ports::{
    BuildRunner, BuildStore, Clock, Forge, IdGen, Store, SystemLoad, TaskStore, Vcs,
};
use trd_core::services::builds::{BuildService, Pumped};
use trd_core::services::events::EventLog;
use trd_core::services::forge_query::ForgeQueryService;
use trd_core::services::projects::ProjectService;
use trd_core::services::tasks::TaskService;
use trd_core::services::worktrees::WorktreeService;
use trd_paths::Paths;

use crate::bus::BroadcastPublisher;
use crate::config::Config;

pub struct Ports {
    pub store: Arc<dyn Store>,
    pub tasks: Arc<dyn TaskStore>,
    pub builds: Arc<dyn BuildStore>,
    pub runner: Arc<dyn BuildRunner>,
    pub load: Arc<dyn SystemLoad>,
    pub forge: Arc<dyn Forge>,
    pub vcs: Arc<dyn Vcs>,
    pub clock: Arc<dyn Clock>,
    pub ids: Arc<dyn IdGen>,
}

pub struct Inner {
    pub projects: ProjectService,
    pub forge_query: ForgeQueryService,
    pub worktrees: WorktreeService,
    pub tasks: TaskService,
    pub builds: Arc<BuildService>,
    pub events: Arc<EventLog>,
    pub bus: broadcast::Sender<Event>,
    last_seq: Arc<AtomicU64>,
    pub forge: Arc<dyn Forge>,
    pub clock: Arc<dyn Clock>,
    pub config: RwLock<Config>,
    pub paths: Paths,
    pub started_at: Timestamp,
    pub shutdown: watch::Sender<bool>,
}

#[derive(Clone)]
pub struct AppState(Arc<Inner>);

impl Deref for AppState {
    type Target = Inner;
    fn deref(&self) -> &Inner {
        &self.0
    }
}

impl AppState {
    /// Fails when the config's `[builds]` limits are invalid.
    pub fn new(ports: Ports, paths: Paths, config: Config) -> anyhow::Result<Self> {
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
        let projects = ProjectService::new(
            ports.store.clone(),
            ports.vcs.clone(),
            ports.clock.clone(),
            ports.ids.clone(),
            events.clone(),
        );
        let forge_query = ForgeQueryService::new(ports.store.clone(), ports.forge.clone());
        // git reports canonical paths; compare and create under the canonical root.
        let worktree_root = paths.managed_worktrees();
        let _ = std::fs::create_dir_all(&worktree_root);
        let worktree_root = std::fs::canonicalize(&worktree_root).unwrap_or(worktree_root);
        let worktrees = WorktreeService::new(
            ports.store.clone(),
            ports.vcs.clone(),
            worktree_root.clone(),
        );
        let tasks = TaskService::new(
            ports.store.clone(),
            ports.tasks.clone(),
            ports.vcs.clone(),
            ports.clock.clone(),
            ports.ids.clone(),
            events.clone(),
            worktree_root,
        );

        let limits = config.builds.limits(ports.load.snapshot().cpus)?;
        let builds = Arc::new(BuildService::new(
            ports.builds.clone(),
            ports.runner.clone(),
            ports.load.clone(),
            ports.clock.clone(),
            ports.ids.clone(),
            events.clone(),
            paths.log_dir().join("builds"),
            limits,
        ));

        let (shutdown, _) = watch::channel(false);
        Ok(Self(Arc::new(Inner {
            projects,
            forge_query,
            worktrees,
            tasks,
            builds,
            events,
            bus,
            last_seq,
            forge: ports.forge,
            started_at: ports.clock.now(),
            clock: ports.clock,
            config: RwLock::new(config),
            paths,
            shutdown,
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

    /// Cancels builds a previous daemon left queued or running, then re-checks the queue every
    /// second (load changes even when no build ends). Returns how many builds were cancelled.
    pub async fn start_builds(&self) -> anyhow::Result<usize> {
        let leftover = self.builds.recover().await?;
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
        Ok(leftover)
    }

    /// Spec §6.1: closes the queue (later submissions are refused, nothing new starts) and
    /// cancels queued builds; lets running builds finish for up to `builds.stop_grace_secs`,
    /// then cancels them and waits up to `KILL_GRACE + 2 s` for their ends to be recorded.
    pub async fn stop_builds(&self) {
        if let Err(e) = self.builds.shutdown().await {
            tracing::warn!(%e, "cancelling queued builds failed");
        }
        let grace = self
            .config
            .read()
            .map_or(Duration::from_secs(30), |c| c.builds.stop_grace());
        if self.wait_for_running_builds(grace).await {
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
            .wait_for_running_builds(trd_build::KILL_GRACE + Duration::from_secs(2))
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
