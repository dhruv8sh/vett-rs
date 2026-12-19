//! The daemon's Luau side: the package host, plugins, tab models, and what drives them.
//!
//! - Packages load from three layers: first-party (compiled in), the person's
//!   `<config>/lua`, and each registered project's `.vett/` when `vett trust` covers it
//!   unchanged. Plugins packages declare start here; their methods become `plugin.*`
//!   primitives.
//! - Daemon events run the packages' hooks (`vett.hook.on`) and refresh the tabs that
//!   listen for them; bursts are coalesced. `refresh_every` timers refresh the rest.
//! - Registering or removing a project, or `vett trust`, reloads everything: the new host
//!   and models replace the old ones in one step, and model clients are told.

use std::collections::HashSet;
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use tokio::sync::{broadcast, watch};
use tokio::task::JoinHandle;
use vett_engine::{Caps, Journal, Registry, Services};
use vett_lua::{Host, TrustStore};
use vett_model::Models;
use vett_protocol::{Diagnostic, ServerMsg, Severity, TabId};

use crate::state::{AppState, WeakState};

/// How long a refresh waits for more triggers of the same tab before running.
pub const COALESCE: Duration = Duration::from_millis(200);
/// Journal entries kept (mutating calls and previews).
pub const JOURNAL_CAP: usize = 10_000;

/// One generation of the host and its models.
pub struct Loaded {
    pub host: Arc<Host>,
    pub models: Arc<Models>,
    pub generation: u64,
}

pub struct Scripting {
    state: WeakState,
    pub journal: Arc<Journal>,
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

fn lua_diag(d: &vett_lua::Diagnostic) -> Diagnostic {
    let mut message = d.message.clone();
    if let Some(tb) = &d.traceback {
        message = format!("{message}\n{tb}");
    }
    Diagnostic {
        source: "loader".into(),
        package: Some(d.package.clone()),
        file: d.file.clone(),
        line: d.line,
        message,
        severity: match d.severity {
            vett_lua::Severity::Error => Severity::Error,
            vett_lua::Severity::Warning => Severity::Warning,
        },
    }
}

impl Scripting {
    /// Loads everything, installs itself in the state, and starts the event bridge.
    pub async fn start(state: &AppState) -> Arc<Scripting> {
        let (generation, _) = watch::channel(0);
        let (events, _) = broadcast::channel(256);
        let journal = Arc::new(Journal::new(JOURNAL_CAP));
        let plugins = vett_plugin::PluginHost::new(env!("CARGO_PKG_VERSION"));
        let first = Self::build(state, &journal, &plugins, 1).await;
        let s = Arc::new(Scripting {
            state: state.downgrade(),
            journal,
            plugins,
            loaded: RwLock::new(Arc::new(first)),
            reload_lock: tokio::sync::Mutex::new(()),
            generation,
            events,
            scheduled: Mutex::new(HashSet::new()),
            timers: Mutex::new(Vec::new()),
        });
        if state.scripting.set(s.clone()).is_err() {
            tracing::error!("scripting started twice");
        }
        s.arm_timers();
        tokio::spawn(s.clone().bridge_events(state.bus.subscribe()));
        tokio::spawn(s.clone().bridge_plugins());
        s
    }

    async fn build(
        state: &AppState,
        journal: &Arc<Journal>,
        plugins: &vett_plugin::PluginHost,
        generation: u64,
    ) -> Loaded {
        let base = crate::prims::registry().expect("daemon primitives are sound (tested)");
        let host = Self::host(state, journal, base.clone()).await;
        // Plugins packages declare: start them and load again with their methods.
        let host = match Self::start_plugins(state, plugins, &host).await {
            Some(extra) if !extra.is_empty() => match base.with_dynamic(extra) {
                Ok(reg) => Self::host(state, journal, reg).await,
                Err(e) => {
                    tracing::error!(error = %e, "plugin methods clash with primitives");
                    host
                }
            },
            _ => host,
        };
        let models = Models::load(host.clone(), journal.clone(), state.clock.now());
        Loaded {
            host,
            models: Arc::new(models),
            generation,
        }
    }

    async fn host(state: &AppState, journal: &Arc<Journal>, registry: Registry) -> Arc<Host> {
        let services = Services::new()
            .with(Arc::new(state.downgrade()))
            .with(Arc::new(crate::prims::local::Notifier(
                state.notifier.clone(),
            )));
        let mut b = Host::builder(registry)
            .services(Arc::new(services))
            .journal(journal.clone())
            .embedded(vett_packages::first_party())
            .user_dir(&state.paths.lua_dir());
        match TrustStore::load(state.paths.trust_file()) {
            Ok(trust) => match state.projects.list().await {
                Ok(projects) => {
                    for p in projects {
                        b = b.project(std::path::Path::new(&p.root), &trust);
                    }
                }
                Err(e) => tracing::warn!(error = %e, "cannot list projects for their packages"),
            },
            Err(e) => tracing::warn!(error = %e, "trust file unreadable: no project packages load"),
        }
        Arc::new(b.build().await)
    }

    async fn start_plugins(
        state: &AppState,
        plugins: &vett_plugin::PluginHost,
        host: &Host,
    ) -> Option<Vec<vett_engine::DynPrimitive>> {
        plugins.stop_all().await;
        let mut out = Vec::new();
        for pkg in host.packages() {
            for (name, spec) in &pkg.plugins {
                if !pkg.granted.contains(Caps::PLUGIN) {
                    tracing::warn!(package = %pkg.name, plugin = %name, "plugin needs the `plugin` cap; not started");
                    continue;
                }
                let cwd = std::path::PathBuf::from(&pkg.location);
                let cwd = if cwd.is_dir() {
                    cwd
                } else {
                    state.paths.data_dir.clone()
                };
                let mut ps = vett_plugin::PluginSpec::new(name.clone(), spec.cmd.clone(), cwd);
                ps.max_caps = pkg.granted;
                match plugins.start(ps).await {
                    Ok(methods) => out.extend(methods),
                    Err(e) => {
                        tracing::warn!(package = %pkg.name, plugin = %name, error = %e, "plugin failed to start");
                    }
                }
            }
        }
        Some(out)
    }

    /// The current host and models.
    pub fn loaded(&self) -> Arc<Loaded> {
        read(&self.loaded).clone()
    }

    pub fn generation(&self) -> watch::Receiver<u64> {
        self.generation.subscribe()
    }

    pub fn events(&self) -> broadcast::Receiver<ServerMsg> {
        self.events.subscribe()
    }

    /// Package and model problems, for clients and `vett lua check`.
    pub fn diagnostics(&self) -> Vec<Diagnostic> {
        let l = self.loaded();
        let mut d: Vec<Diagnostic> = l.host.diagnostics().iter().map(lua_diag).collect();
        d.extend(l.models.diagnostics().iter().cloned());
        d
    }

    /// Builds a new generation and swaps it in. Concurrent reloads run one after another.
    pub async fn reload(self: &Arc<Self>) {
        let _one = self.reload_lock.lock().await;
        let Some(state) = self.state.upgrade() else {
            return;
        };
        let generation = self.loaded().generation + 1;
        let next = Self::build(&state, &self.journal, &self.plugins, generation).await;
        *self
            .loaded
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Arc::new(next);
        self.arm_timers();
        // Sessions resubscribe on the new generation, which refreshes what they watch.
        self.generation.send_replace(generation);
        tracing::info!(generation, "scripts reloaded");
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
                        "script event bridge lagged; refreshing every tab"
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
        let host = l.host.clone();
        let kind = kind.to_owned();
        tokio::spawn(async move {
            for o in host.emit(&kind, payload).await {
                if let Err(e) = o.result {
                    tracing::warn!(package = %o.package, hook = %kind, error = %e.message, "hook failed");
                }
            }
        });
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

    /// Stops plugins (daemon shutdown).
    pub async fn stop(&self) {
        for t in lock(&self.timers).drain(..) {
            t.abort();
        }
        self.plugins.stop_all().await;
    }
}
