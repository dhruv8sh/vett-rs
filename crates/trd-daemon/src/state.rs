use std::future::Future;
use std::ops::Deref;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};

use tokio::sync::{broadcast, watch};
use trd_core::Timestamp;
use trd_core::event::Event;
use trd_core::ports::{Clock, Forge, IdGen, Store, Vcs};
use trd_core::services::events::EventLog;
use trd_core::services::forge_query::ForgeQueryService;
use trd_core::services::projects::ProjectService;
use trd_core::services::worktrees::WorktreeService;
use trd_paths::Paths;

use crate::bus::BroadcastPublisher;
use crate::config::Config;

pub struct Ports {
    pub store: Arc<dyn Store>,
    pub forge: Arc<dyn Forge>,
    pub vcs: Arc<dyn Vcs>,
    pub clock: Arc<dyn Clock>,
    pub ids: Arc<dyn IdGen>,
}

pub struct Inner {
    pub projects: ProjectService,
    pub forge_query: ForgeQueryService,
    pub worktrees: WorktreeService,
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
    pub fn new(ports: Ports, paths: Paths, config: Config) -> Self {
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
        let worktrees = WorktreeService::new(
            ports.store.clone(),
            ports.vcs.clone(),
            paths.managed_worktrees(),
        );
        let (shutdown, _) = watch::channel(false);
        Self(Arc::new(Inner {
            projects,
            forge_query,
            worktrees,
            events,
            bus,
            last_seq,
            forge: ports.forge,
            started_at: ports.clock.now(),
            clock: ports.clock,
            config: RwLock::new(config),
            paths,
            shutdown,
        }))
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
}
