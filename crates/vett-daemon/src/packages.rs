//! What installed packages add to the daemon, and what drives their tab models.
//!
//! - A [`PackageHost`] is where packages come from. It names the method plugins to start
//!   (their methods become `plugin.*` primitives), then loads one generation of
//!   [`Packages`]: tabs, commands, event hooks.
//! - Daemon events run the packages' hooks and refresh the tabs that listen for them;
//!   bursts are coalesced. `refresh_every` timers refresh the rest.
//! - Registering or removing a project, or `POST /v1/scripts/reload`, loads everything
//!   again: the new packages and models replace the old ones in one step, and model
//!   clients are told.

use std::collections::HashSet;
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use async_trait::async_trait;
use serde_json::Value;
use tokio::sync::{broadcast, watch};
use tokio::task::JoinHandle;
use vett_api::ScriptPackageDto;
use vett_engine::{CallOpts, ErrKind, Journal, PrimError, Registry, Services};
use vett_model::{Models, TabDecl};
use vett_plugin::PluginSpec;
use vett_protocol::{Diagnostic, ServerMsg, TabId};

use crate::state::{AppState, WeakState};

/// How long a refresh waits for more triggers of the same tab before running.
pub const COALESCE: Duration = Duration::from_millis(200);
/// Journal entries kept (mutating calls and previews).
pub const JOURNAL_CAP: usize = 10_000;

/// What a [`PackageHost`] loads packages against.
pub struct HostContext {
    /// Every primitive, plugin methods included.
    pub registry: Registry,
    /// The services primitives run over.
    pub services: Arc<Services>,
    /// Where mutating calls and previews are recorded.
    pub journal: Arc<Journal>,
}

/// Where packages come from.
#[async_trait]
pub trait PackageHost: Send + Sync {
    /// The method plugins the installed packages declare, started before [`Self::load`].
    async fn plugins(&self) -> Vec<PluginSpec> {
        Vec::new()
    }

    /// Loads the installed packages: one generation.
    async fn load(&self, context: HostContext) -> Arc<dyn Packages>;

    /// Called once, after the first generation loaded: a host that notices changes by
    /// itself asks `runtime` to reload from here.
    fn attach(self: Arc<Self>, _state: &AppState, _runtime: &Arc<PackageRuntime>) {}

    /// Stops whatever the host runs (daemon shutdown).
    async fn stop(&self) {}
}

/// One loaded generation of packages. Problems loading them are diagnostics, not errors:
/// one broken package never stops the others.
#[async_trait]
pub trait Packages: Send + Sync {
    /// What loaded.
    fn list(&self) -> Vec<ScriptPackageDto>;

    /// The tabs the packages declare.
    fn tabs(&self) -> Vec<TabDecl>;

    /// The person's choice and order of tabs; `None` shows them all.
    fn tab_order(&self) -> Option<Vec<String>>;

    /// Problems found loading or running packages.
    fn diagnostics(&self) -> Vec<Diagnostic>;

    /// Runs the command `name` under `opts`, which its primitive calls must honor.
    async fn run_command(
        &self,
        name: &str,
        args: Value,
        opts: CallOpts,
    ) -> Result<Value, PrimError>;

    /// Runs the hooks listening for the daemon event `kind`.
    async fn on_event(&self, kind: &str, payload: Value);
}

/// The host of a daemon with no packages installed: no tabs, commands or hooks.
pub struct NoPackages;

#[async_trait]
impl PackageHost for NoPackages {
    async fn load(&self, _context: HostContext) -> Arc<dyn Packages> {
        Arc::new(NoPackages)
    }
}

#[async_trait]
impl Packages for NoPackages {
    fn list(&self) -> Vec<ScriptPackageDto> {
        Vec::new()
    }

    fn tabs(&self) -> Vec<TabDecl> {
        Vec::new()
    }

    fn tab_order(&self) -> Option<Vec<String>> {
        None
    }

    fn diagnostics(&self) -> Vec<Diagnostic> {
        Vec::new()
    }

    async fn run_command(
        &self,
        name: &str,
        _args: Value,
        _opts: CallOpts,
    ) -> Result<Value, PrimError> {
        Err(PrimError::new(
            ErrKind::NotFound,
            format!("no command `{name}`: no packages are installed"),
        ))
    }

    async fn on_event(&self, _kind: &str, _payload: Value) {}
}

/// One generation of the packages and their models.
pub struct Loaded {
    pub packages: Arc<dyn Packages>,
    pub models: Arc<Models>,
    pub generation: u64,
}

pub struct PackageRuntime {
    state: WeakState,
    pub journal: Arc<Journal>,
    host: Arc<dyn PackageHost>,
    plugins: vett_plugin::PluginHost,
    loaded: RwLock<Arc<Loaded>>,
    reload_lock: tokio::sync::Mutex<()>,
    /// Bumped on every reload; model sessions resend the catalogue and resubscribe.
    generation: watch::Sender<u64>,
    /// Daemon and plugin events for model clients.
    events: broadcast::Sender<ServerMsg>,
    /// Tabs with a refresh scheduled.
    scheduled: Mutex<HashSet<(u64, TabId)>>,
    /// The current generation's `refresh_every` timers.
    timers: Mutex<Vec<JoinHandle<()>>>,
}

fn read<T>(l: &RwLock<T>) -> std::sync::RwLockReadGuard<'_, T> {
    l.read().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl PackageRuntime {
    /// Loads everything, installs itself in the state, and starts the event bridge.
    pub async fn start(state: &AppState, host: Arc<dyn PackageHost>) -> Arc<PackageRuntime> {
        let (generation, _) = watch::channel(0);
        let (events, _) = broadcast::channel(256);
        let journal = Arc::new(Journal::new(JOURNAL_CAP));
        let plugins = vett_plugin::PluginHost::new(env!("CARGO_PKG_VERSION"));
        let first = Self::build(state, host.as_ref(), &journal, &plugins, None).await;
        let s = Arc::new(PackageRuntime {
            state: state.downgrade(),
            journal,
            host,
            plugins,
            loaded: RwLock::new(Arc::new(first)),
            reload_lock: tokio::sync::Mutex::new(()),
            generation,
            events,
            scheduled: Mutex::new(HashSet::new()),
            timers: Mutex::new(Vec::new()),
        });
        if state.packages.set(s.clone()).is_err() {
            tracing::error!("the package runtime started twice");
        }
        s.arm_timers();
        s.host.clone().attach(state, &s);
        tokio::spawn(s.clone().bridge_events(state.bus.subscribe()));
        tokio::spawn(s.clone().bridge_plugins());
        s
    }

    async fn build(
        state: &AppState,
        host: &dyn PackageHost,
        journal: &Arc<Journal>,
        plugins: &vett_plugin::PluginHost,
        old: Option<&Loaded>,
    ) -> Loaded {
        let base = crate::prims::registry().expect("daemon primitives are sound (tested)");
        let methods = Self::start_plugins(plugins, host.plugins().await).await;
        let registry = match base.with_dynamic(methods) {
            Ok(registry) => registry,
            Err(e) => {
                tracing::error!(error = %e, "plugin methods clash with primitives");
                base
            }
        };
        let services = Services::new()
            .with(Arc::new(state.downgrade()))
            .with(Arc::new(crate::prims::local::Notifier(
                state.notifier.clone(),
            )));
        let packages = host
            .load(HostContext {
                registry,
                services: Arc::new(services),
                journal: journal.clone(),
            })
            .await;
        let mut models = Models::load(
            packages.tabs(),
            packages.tab_order().as_deref(),
            journal.clone(),
            state.clock.now(),
        );
        if let Some(old) = old {
            models = models.with_rows_of(&old.models);
        }
        Loaded {
            packages,
            models: Arc::new(models),
            generation: old.map_or(1, |old| old.generation + 1),
        }
    }

    async fn start_plugins(
        plugins: &vett_plugin::PluginHost,
        specs: Vec<PluginSpec>,
    ) -> Vec<vett_engine::DynPrimitive> {
        plugins.stop_all().await;
        let mut out = Vec::new();
        for spec in specs {
            let name = spec.name.clone();
            match plugins.start(spec).await {
                Ok(methods) => out.extend(methods),
                Err(e) => tracing::warn!(plugin = %name, error = %e, "plugin failed to start"),
            }
        }
        out
    }

    /// The current packages and models.
    pub fn loaded(&self) -> Arc<Loaded> {
        read(&self.loaded).clone()
    }

    pub fn generation(&self) -> watch::Receiver<u64> {
        self.generation.subscribe()
    }

    pub fn events(&self) -> broadcast::Receiver<ServerMsg> {
        self.events.subscribe()
    }

    /// Package and model problems, for clients.
    pub fn diagnostics(&self) -> Vec<Diagnostic> {
        let l = self.loaded();
        let mut d = l.packages.diagnostics();
        d.extend(l.models.diagnostics().iter().cloned());
        d
    }

    /// Builds a new generation and swaps it in. Concurrent reloads run one after another.
    pub async fn reload(self: &Arc<Self>) {
        let _one = self.reload_lock.lock().await;
        let Some(state) = self.state.upgrade() else {
            return;
        };
        let old = self.loaded();
        let next = Self::build(
            &state,
            self.host.as_ref(),
            &self.journal,
            &self.plugins,
            Some(&old),
        )
        .await;
        let generation = next.generation;
        *self
            .loaded
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Arc::new(next);
        self.arm_timers();
        // Sessions resubscribe on the new generation, which refreshes what they watch.
        self.generation.send_replace(generation);
        tracing::info!(generation, "packages reloaded");
    }

    fn arm_timers(self: &Arc<Self>) {
        let l = self.loaded();
        let mut timers = Vec::new();
        for (tab, every) in l.models.timers() {
            let me = Arc::downgrade(self);
            timers.push(tokio::spawn(async move {
                let mut tick = tokio::time::interval(every);
                tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                tick.tick().await;
                loop {
                    tick.tick().await;
                    let Some(me) = me.upgrade() else { return };
                    me.schedule(tab.clone());
                }
            }));
        }
        for old in std::mem::replace(&mut *lock(&self.timers), timers) {
            old.abort();
        }
    }

    /// Refreshes every watched tab.
    fn refresh_all(self: &Arc<Self>) {
        for t in self.loaded().models.catalogue().tabs {
            self.schedule(t.id);
        }
    }

    /// Refreshes `tab` soon if anyone watches it; triggers within [`COALESCE`] of each
    /// other run it once. A tab nobody subscribes to is left alone: subscribing refreshes it.
    pub fn schedule(self: &Arc<Self>, tab: TabId) {
        let l = self.loaded();
        if !l.models.is_watched(&tab) {
            return;
        }
        if !lock(&self.scheduled).insert((l.generation, tab.clone())) {
            return;
        }
        let me = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(COALESCE).await;
            lock(&me.scheduled).remove(&(l.generation, tab.clone()));
            if let Err(e) = l.models.refresh(&tab).await {
                tracing::warn!(%tab, error = %e.message, "tab refresh failed");
            }
        });
    }

    async fn bridge_events(self: Arc<Self>, mut rx: broadcast::Receiver<vett_core::event::Event>) {
        loop {
            match rx.recv().await {
                Ok(e) => self.on_event(&e),
                Err(broadcast::error::RecvError::Lagged(n)) => {
                    tracing::warn!(
                        missed = n,
                        "package event bridge lagged; refreshing every tab"
                    );
                    self.refresh_all();
                }
                Err(broadcast::error::RecvError::Closed) => return,
            }
        }
    }

    fn on_event(self: &Arc<Self>, e: &vett_core::event::Event) {
        let kind = e.kind.as_str();
        let payload = serde_json::json!({
            "seq": e.seq,
            "at": e.at.to_string(),
            "kind": kind,
            "project": e.project.as_ref().map(ToString::to_string),
            "payload": e.payload,
        });
        let _ = self.events.send(ServerMsg::Event {
            kind: kind.to_owned(),
            payload: payload.clone(),
        });
        if matches!(kind, "project.registered" | "project.removed") {
            let me = self.clone();
            tokio::spawn(async move { me.reload().await });
            return;
        }
        let l = self.loaded();
        for tab in l.models.tabs_for_event(kind) {
            self.schedule(tab);
        }
        // Hooks run apart from the bus so a slow hook never delays events.
        let packages = l.packages.clone();
        let kind = kind.to_owned();
        tokio::spawn(async move { packages.on_event(&kind, payload).await });
    }

    async fn bridge_plugins(self: Arc<Self>) {
        let mut rx = self.plugins.subscribe();
        loop {
            match rx.recv().await {
                Ok(ev) => {
                    let payload = serde_json::to_value(&ev.kind).unwrap_or_default();
                    let _ = self.events.send(ServerMsg::Event {
                        kind: format!("plugin.{}", ev.plugin),
                        payload,
                    });
                }
                Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => return,
            }
        }
    }

    /// Stops the packages and plugins (daemon shutdown).
    pub async fn stop(&self) {
        for t in lock(&self.timers).drain(..) {
            t.abort();
        }
        self.host.stop().await;
        self.plugins.stop_all().await;
    }
}
