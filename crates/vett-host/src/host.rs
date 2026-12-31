//! Every package: loading `vett.ron`, reloading what changed, and routing requests.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock, Weak};
use std::time::Duration;

use serde_json::{Map, Value, json};
use tokio::sync::{mpsc, watch};
use tokio::time::Instant;
use vett_api::{PackageDto, PackageNotice, PackageState, PackagesDto};
use vett_engine::{Caps, Reach};
use vett_paths::Paths;
use vett_sdk::protocol::{Call, Command, Declaration, Error, FrameRequest, ViewContext};

use crate::bindings::{Catalog, KeyFile, Step};
use crate::context::{Context, ProjectRef};
use crate::files::{self, MobileConfig, PackageEntry, RootConfig, TabEntry};
use crate::install::{self, Inspected};
use crate::layout::{Offered, Placed, arrange, arrange_phone};
use crate::process::{Conn, Inbound, lock};
use crate::reference;
use crate::registry::Origins;
use crate::supervisor::{Spec, Supervisor, Timings};
use crate::trust::TrustStore;

/// Events waiting for one package before new ones are dropped.
/// A component that takes longer than this for a frame shows an error instead.
const FRAME_LIMIT: Duration = Duration::from_secs(5);
const EVENT_QUEUE: usize = 256;
/// Events delivered to one package per minute, so a hook that causes its own event stops.
const EVENTS_PER_MINUTE: usize = 240;

/// A package asking for something, with what it was approved for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Caller {
    pub package: String,
    pub caps: Caps,
    /// Programs it may run through `exec.run`.
    pub exec: Vec<String>,
    /// Packages whose functions it may call.
    pub depends: Vec<String>,
}

/// What the host needs from vett itself.
#[async_trait::async_trait]
pub trait Backend: Send + Sync + 'static {
    /// Runs the primitive `name` for `caller`, checking its capabilities.
    async fn primitive(
        &self,
        caller: &Caller,
        context: &Context,
        name: &str,
        args: Value,
    ) -> Result<Value, Error>;

    /// Something frontends should hear about.
    fn notice(&self, notice: PackageNotice);
}

#[derive(Debug, Clone)]
pub struct Options {
    pub paths: Paths,
    pub timings: Timings,
}

impl Options {
    pub fn new(paths: Paths) -> Self {
        Self {
            paths,
            timings: Timings::default(),
        }
    }
}

struct Event {
    kind: String,
    payload: Value,
    project: Option<ProjectRef>,
}

struct Loaded {
    name: String,
    entry: PackageEntry,
    /// What was on disk; a reload keeps the package when this is unchanged.
    fingerprint: String,
    /// The state without a process.
    dto: PackageDto,
    timeout: Option<Duration>,
    /// What `package.ron` exports.
    actions: Vec<files::ActionEntry>,
    pages: Vec<files::PageEntry>,
    /// What it adds to the pages of others.
    adds: Vec<files::AddEntry>,
    /// What it was approved for.
    caps: Caps,
    running: Option<Running>,
}

struct Running {
    supervisor: Arc<Supervisor>,
    events: mpsc::Sender<Event>,
}

impl Loaded {
    fn declaration(&self) -> Option<Arc<Declaration>> {
        self.running.as_ref().and_then(|r| {
            r.supervisor
                .declaration
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone()
        })
    }

    /// Whether it offers `page`: its binary declares it, and its `package.ron` lists it if
    /// it lists any the binary has.
    fn has(&self, page: &str) -> bool {
        self.declaration().is_some_and(|d| {
            d.tabs.contains_key(page)
                && (!self.lists_any(&d.tabs) || self.pages.iter().any(|p| p.id == page))
        })
    }

    /// Whether `package.ron` lists a page of `declared`. When it lists pages and none is
    /// there, the binary is of another version: its own pages beat showing nothing.
    fn lists_any(&self, declared: &serde_json::Map<String, Value>) -> bool {
        self.pages.iter().any(|p| declared.contains_key(&p.id))
    }

    /// Its pages in order, each with its specification and what `package.ron` says of it.
    fn offers(
        &self,
        problems: &mut Vec<String>,
    ) -> Vec<(String, Value, Option<&files::PageEntry>)> {
        let Some(d) = self.declaration() else {
            return Vec::new();
        };
        if !self.lists_any(&d.tabs) {
            if !self.pages.is_empty() && !d.tabs.is_empty() {
                problems.push(format!(
                    "`{}`: its binary has none of the pages package.ron lists, so it is of \
                     another version: rebuild it (showing the pages it has)",
                    self.name
                ));
            }
            let mut all: Vec<_> = d
                .tabs
                .iter()
                .map(|(id, spec)| (id.clone(), spec.clone(), None))
                .collect();
            all.sort_by_key(|(_, spec, _)| spec["position"].as_i64());
            return all;
        }
        for id in d.tabs.keys().filter(|id| !self.has(id)) {
            problems.push(format!(
                "`{}`: page `{id}` is not listed in package.ron's pages",
                self.name
            ));
        }
        let mut out = Vec::new();
        for p in &self.pages {
            match d.tabs.get(&p.id) {
                Some(spec) => out.push((p.id.clone(), spec.clone(), Some(p))),
                None => problems.push(format!(
                    "`{}`: package.ron lists the page `{}`, which the binary does not declare",
                    self.name, p.id
                )),
            }
        }
        out
    }

    fn failed(&self) -> bool {
        self.running
            .as_ref()
            .is_some_and(|r| r.supervisor.status.borrow().state == PackageState::Failed)
    }

    async fn stop(&self) {
        if let Some(r) = &self.running {
            r.supervisor.stop().await;
        }
    }
}

struct Inner {
    paths: Paths,
    timings: Timings,
    backend: Arc<dyn Backend>,
    /// In `vett.ron` order.
    packages: RwLock<Vec<Arc<Loaded>>>,
    /// `tabs` of `vett.ron`.
    tabs: RwLock<Vec<TabEntry>>,
    /// `tabs` of `mobile.ron`, as last read without a mistake.
    mobile: RwLock<Option<Vec<TabEntry>>>,
    diagnostics: RwLock<Vec<String>>,
    reload_lock: tokio::sync::Mutex<()>,
    generation: AtomicU64,
    stopped: AtomicBool,
    stop: watch::Sender<bool>,
    /// Serializes additions to `keymaps.ron`.
    keymaps: Mutex<()>,
}

/// Runs the packages. Cheap to clone.
#[derive(Clone)]
pub struct Host(Arc<Inner>);

fn read<T>(l: &RwLock<T>) -> std::sync::RwLockReadGuard<'_, T> {
    l.read().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn write<T>(l: &RwLock<T>) -> std::sync::RwLockWriteGuard<'_, T> {
    l.write().unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl Host {
    /// Loads and starts everything, then watches for changes until [`Host::shutdown`].
    pub async fn start(options: Options, backend: Arc<dyn Backend>) -> Self {
        let host = Self(Arc::new(Inner {
            paths: options.paths,
            timings: options.timings,
            backend,
            packages: RwLock::new(Vec::new()),
            tabs: RwLock::new(Vec::new()),
            mobile: RwLock::new(None),
            diagnostics: RwLock::new(Vec::new()),
            reload_lock: tokio::sync::Mutex::new(()),
            generation: AtomicU64::new(0),
            stopped: AtomicBool::new(false),
            stop: watch::channel(false).0,
            keymaps: Mutex::new(()),
        }));
        // Before the first load, so a change during it is not missed.
        let stamp = host.0.stamp();
        host.reload().await;
        tokio::spawn(watch_files(
            Arc::downgrade(&host.0),
            host.0.stop.subscribe(),
            host.0.timings.watch,
            stamp,
        ));
        host
    }

    /// Reads `vett.ron`, `mobile.ron`, approvals and manifests again. Packages whose files are
    /// unchanged keep running; the rest are restarted, stopped or started.
    pub async fn reload(&self) {
        let inner = &self.0;
        let _one = inner.reload_lock.lock().await;
        if inner.stopped.load(Ordering::SeqCst) {
            return;
        }
        let paths = inner.paths.clone();
        let read_disk = move || {
            let root = RootConfig::load(&paths)?;
            let trust = TrustStore::load(paths.package_trust_file())?;
            let found: Vec<(Inspected, PackageDto, Result<Value, String>)> = root
                .packages
                .iter()
                .map(|entry| {
                    let found = install::inspect(&paths, entry);
                    let dto = found.dto(&trust);
                    let config = files::package_config(&found.dir).map_err(|e| e.to_string());
                    (found, dto, config)
                })
                .collect();
            let mobile = MobileConfig::load(&root.mobile_path(&paths));
            Ok::<_, files::FileError>((found, root.tabs.unwrap_or_default(), mobile))
        };
        let (found, tabs, mobile) = match tokio::task::spawn_blocking(read_disk).await {
            Ok(Ok(found)) => found,
            Ok(Err(e)) => {
                // Keep what runs: a typo must not stop every package.
                tracing::warn!(%e, "packages not reloaded");
                *write(&inner.diagnostics) = vec![e.to_string()];
                return;
            }
            Err(e) => {
                tracing::error!(%e, "reading the packages failed");
                return;
            }
        };
        write(&inner.diagnostics).clear();
        let mut old: HashMap<String, Arc<Loaded>> = read(&inner.packages)
            .iter()
            .map(|p| (p.name.clone(), p.clone()))
            .collect();
        let mut next = Vec::new();
        let mut changed = *read(&inner.tabs) != tabs;
        *write(&inner.tabs) = tabs;
        match mobile {
            Ok(mobile) => {
                changed |= *read(&inner.mobile) != mobile.tabs;
                *write(&inner.mobile) = mobile.tabs;
            }
            Err(e) => {
                tracing::warn!(%e, "the phone's tabs stay as they are");
                write(&inner.diagnostics).push(e.to_string());
            }
        }
        for (found, mut dto, config) in found {
            let name = found.entry.name.clone();
            if let (PackageState::Ready, Err(e)) = (dto.state, &config) {
                dto.state = PackageState::Broken;
                dto.error = Some(e.clone());
            }
            let fingerprint = format!(
                "{:?}|{:?}|{:?}|{config:?}",
                dto, found.manifest, found.entry
            );
            if let Some(kept) = old.remove(&name) {
                // One that was given up on gets another chance.
                if kept.fingerprint == fingerprint && !kept.failed() {
                    next.push(kept);
                    continue;
                }
                kept.stop().await;
            }
            changed = true;
            next.push(Arc::new(self.load(
                found,
                dto,
                config.unwrap_or_default(),
                fingerprint,
            )));
        }
        for gone in old.into_values() {
            changed = true;
            gone.stop().await;
        }
        *write(&inner.packages) = next;
        if changed {
            inner.changed();
        }
    }

    fn load(
        &self,
        found: Inspected,
        dto: PackageDto,
        config: Value,
        fingerprint: String,
    ) -> Loaded {
        let inner = &self.0;
        let name = found.entry.name.clone();
        let manifest = found.manifest.ok();
        let caps = manifest
            .as_ref()
            .and_then(|m| m.caps().ok())
            .unwrap_or_default();
        let timeout = manifest
            .as_ref()
            .and_then(|m| m.timeout_secs)
            .map(Duration::from_secs);
        let running = match (&manifest, &found.hash, dto.state) {
            (Some(manifest), Ok(hash), PackageState::Ready) => {
                let spec = Spec {
                    name: name.clone(),
                    binary: found.dir.join(&manifest.binary),
                    dir: found.dir.clone(),
                    hash: hash.clone(),
                    config,
                    cache: inner.paths.data_dir.join("package-bin").join(&name),
                    log: inner
                        .paths
                        .log_dir()
                        .join("packages")
                        .join(format!("{name}.log")),
                    timings: inner.timings,
                };
                let requests = Arc::new(Requests {
                    host: Arc::downgrade(inner),
                    caller: Caller {
                        package: name.clone(),
                        caps,
                        exec: manifest.exec.clone(),
                        depends: manifest.depends.clone(),
                    },
                });
                let weak = Arc::downgrade(inner);
                let supervisor = Arc::new(Supervisor::start(spec, requests, move || {
                    if let Some(inner) = weak.upgrade() {
                        inner.changed();
                    }
                }));
                let (events, queue) = mpsc::channel(EVENT_QUEUE);
                tokio::spawn(deliver_events(
                    name.clone(),
                    Arc::downgrade(&supervisor),
                    queue,
                    timeout.unwrap_or(inner.timings.request),
                ));
                Some(Running { supervisor, events })
            }
            _ => None,
        };
        Loaded {
            name,
            entry: found.entry,
            fingerprint,
            dto,
            timeout,
            actions: manifest
                .as_ref()
                .map(|m| m.actions.clone())
                .unwrap_or_default(),
            pages: manifest
                .as_ref()
                .map(|m| m.pages.clone())
                .unwrap_or_default(),
            adds: manifest
                .as_ref()
                .map(|m| m.adds.clone())
                .unwrap_or_default(),
            caps: manifest
                .as_ref()
                .and_then(|m| m.caps().ok())
                .unwrap_or_default(),
            running,
        }
    }

    /// Stops every package.
    pub async fn shutdown(&self) {
        self.0.stopped.store(true, Ordering::SeqCst);
        self.0.stop.send_replace(true);
        let _one = self.0.reload_lock.lock().await;
        let all = std::mem::take(&mut *write(&self.0.packages));
        let mut stopping = tokio::task::JoinSet::new();
        for p in all {
            stopping.spawn(async move { p.stop().await });
        }
        while stopping.join_next().await.is_some() {}
    }

    /// Waits (at most `limit`) until no package is still on its first start.
    pub async fn settle(&self, limit: Duration) {
        let deadline = Instant::now() + limit;
        for p in self.0.all() {
            let Some(r) = &p.running else { continue };
            let mut status = r.supervisor.status.clone();
            let ready = status.wait_for(|s| s.state != PackageState::Starting || s.error.is_some());
            let _ = tokio::time::timeout_at(deadline, ready).await;
        }
    }

    /// The pages in some tab, by `package:page`: their specifications, with their place in
    /// the bar in place of what the package wished for, and as `mobile` their place on a
    /// phone, for those that have one.
    fn pages(&self, problems: &mut Vec<String>) -> BTreeMap<String, Value> {
        let mut specs = BTreeMap::new();
        let mut offered = Vec::new();
        for p in self.0.all() {
            for (page, mut spec, entry) in p.offers(problems) {
                let o = Offered {
                    package: p.name.clone(),
                    page,
                    position: spec["position"].as_i64().unwrap_or(0),
                    shortcut: spec["shortcut"].as_str().map(str::to_owned),
                    tab: entry.and_then(|e| e.tab.clone()),
                    phone: spec["surfaces"]
                        .as_array()
                        .is_some_and(|s| s.iter().any(|s| s == "mobile")),
                };
                if let (Some(spec), Some(entry)) = (spec.as_object_mut(), entry) {
                    spec.insert("page_title".into(), entry.title.clone().into());
                }
                specs.insert(o.id(), spec);
                offered.push(o);
            }
        }
        let tabs = read(&self.0.tabs).clone();
        let (placed, wrong) = arrange(&tabs, &offered);
        problems.extend(wrong.into_iter().map(|p| format!("vett.ron: {p}")));
        let mobile = read(&self.0.mobile).clone();
        let (phone, wrong) = arrange_phone(mobile.as_deref(), &tabs, &offered);
        problems.extend(wrong.into_iter().map(|p| format!("mobile.ron: {p}")));
        let (mut placed, mut phone) = (places(&placed), places(&phone));
        specs.retain(|page, spec| {
            let (here, on_phone) = (placed.remove(page), phone.remove(page));
            if here.is_none() && on_phone.is_none() {
                return false;
            }
            let Some(spec) = spec.as_object_mut() else {
                return true;
            };
            spec.remove("mobile");
            if let Some(mut place) = on_phone {
                place.remove("shortcut");
                if here.is_none() {
                    place.insert("only".into(), true.into());
                    spec.insert("surfaces".into(), json!(["mobile"]));
                    for wish in ["shortcut", "parent", "tab_title"] {
                        spec.remove(wish);
                    }
                }
                spec.insert("mobile".into(), place.into());
            }
            if let Some(mut place) = here {
                place.remove("icon");
                spec.extend(place);
            }
            true
        });
        specs
    }

    /// Every package with its state, tabs and commands (keys from `keymaps.ron`).
    pub fn status(&self) -> PackagesDto {
        let inner = &self.0;
        let mut diagnostics = read(&inner.diagnostics).clone();
        let resolved = self.resolved(&mut diagnostics);
        let shown = self.pages(&mut diagnostics);
        let packages = inner
            .all()
            .iter()
            .map(|p| {
                let mut dto = p.dto.clone();
                if let Some(r) = &p.running {
                    let status = r.supervisor.status.borrow();
                    dto.state = status.state;
                    dto.error.clone_from(&status.error);
                }
                if let Some(d) = p.declaration() {
                    let own = |page: &str| format!("{}:{page}", p.name);
                    dto.tabs = d
                        .tabs
                        .keys()
                        .filter_map(|page| Some((own(page), shown.get(&own(page))?.clone())))
                        .collect();
                    dto.commands = d
                        .commands
                        .iter()
                        .map(|c| Command {
                            tab: own(&c.tab),
                            ..c.clone()
                        })
                        .filter(|c| dto.tabs.contains_key(&c.tab))
                        .collect();
                    dto.bindings = resolved
                        .tabs
                        .iter()
                        .filter(|(tab, _)| dto.tabs.contains_key(*tab))
                        .map(|(tab, b)| (tab.clone(), b.clone()))
                        .collect();
                }
                dto
            })
            .collect();
        PackagesDto {
            generation: inner.generation.load(Ordering::SeqCst),
            packages,
            diagnostics,
        }
    }

    /// Every action of the running packages, and what their `package.ron`s say wrong.
    fn catalog(&self) -> (Catalog, Vec<String>) {
        let mut catalog = Catalog::default();
        let mut problems = Vec::new();
        for p in self.0.all() {
            if let Some(d) = p.declaration() {
                problems.extend(catalog.add(&p.name, &d, &p.actions));
                catalog.add_to_pages(&p.name, &p.adds);
            } else if p
                .running
                .as_ref()
                .is_some_and(|r| r.supervisor.status.borrow().state == PackageState::Starting)
            {
                catalog.starting(&p.name);
            }
        }
        (catalog, problems)
    }

    /// The keys in effect: `keymaps.ron` over the running packages' defaults.
    fn resolved(&self, diagnostics: &mut Vec<String>) -> crate::bindings::Resolved {
        let (catalog, problems) = self.catalog();
        diagnostics.extend(problems);
        let mut say = |e: files::FileError| {
            let e = e.to_string();
            if !diagnostics.contains(&e) {
                diagnostics.push(e);
            }
        };
        // A mistake in vett.ron is no reason to forget the keys.
        let root = RootConfig::load(&self.0.paths).unwrap_or_else(|e| {
            say(e);
            RootConfig::default()
        });
        let file = files::keymaps(&root.keymaps_path(&self.0.paths)).unwrap_or_else(|e| {
            say(e);
            KeyFile::default()
        });
        let resolved = catalog.resolve(&file);
        diagnostics.extend(resolved.reported().map(|p| format!("keymaps.ron: {p}")));
        diagnostics.extend(resolved.not_added.iter().cloned());
        resolved
    }

    /// The list and shell keys in effect, by name.
    pub fn keys(&self) -> crate::bindings::Resolved {
        self.resolved(&mut Vec::new())
    }

    /// A bound key: `action` with `params`, pressed in `context` of the view. A command of
    /// this tab runs and answers with its effects; a model action is the effect asking for
    /// it; anything elsewhere is `{"$open": {tab, command, args}}`.
    pub async fn act(
        &self,
        action: &str,
        context: &str,
        params: &Value,
        view: ViewContext,
        calling: Context,
    ) -> Result<(Value, Value), Error> {
        let step = self.catalog().0.act(action, context, params, &view)?;
        Ok(match step {
            Step::Command { command, args } => {
                let effects = self.command(command, args.clone(), view, calling).await?;
                (effects, args)
            }
            // The frontend fills the rows, by what the action takes.
            Step::Model { action, args } => (json!({ "action": action, "args": args }), args),
            Step::Go { page, query } => (
                match query {
                    Some(query) => json!({ "open_tab": { "tab": page, "query": query } }),
                    None => json!({ "open_tab": page }),
                },
                Value::Null,
            ),
            Step::Open { tab, command, args } => (
                json!({ "$open": { "tab": tab, "command": command, "args": args } }),
                args,
            ),
        })
    }

    /// A tab's rows.
    pub async fn source(&self, tab: &str, context: Context) -> Result<Value, Error> {
        let (p, tab) = self.0.page(tab)?;
        let call = Call::Source { tab };
        self.0.request(&p, call, context, None).await
    }

    /// The data beside a tab's `rows`; `null` for a package without any.
    pub async fn summary(
        &self,
        tab: &str,
        rows: Vec<Value>,
        context: Context,
    ) -> Result<Value, Error> {
        let (p, tab) = self.0.page(tab)?;
        let call = Call::Summary { tab, rows };
        match self.0.request(&p, call, context, None).await {
            Err(e) if e.code == "unknown_method" => Ok(Value::Null),
            other => other,
        }
    }

    /// How an action the view started ended: answered with an effects object.
    pub async fn action_result(
        &self,
        view: ViewContext,
        result: Value,
        context: Context,
    ) -> Result<Value, Error> {
        let (p, view) = self.0.view(view)?;
        let call = Call::ActionResult { view, result };
        match self.0.request(&p, call, context, None).await {
            Err(e) if e.code == "unknown_method" => Ok(Value::Null),
            other => other,
        }
    }

    /// The `projects` list of the package whose tab this is; empty means every project.
    pub fn projects_of(&self, tab: &str) -> Vec<String> {
        self.0
            .page(tab)
            .map(|(p, _)| p.entry.projects.clone())
            .unwrap_or_default()
    }

    /// A tab's widget tree.
    pub async fn render(&self, view: ViewContext, context: Context) -> Result<Value, Error> {
        let (p, view) = self.0.view(view)?;
        let ui = Some(self.0.timings.ui);
        self.0.request(&p, Call::Render(view), context, ui).await
    }

    /// Draws a component: answered with a [`FrameReply`](vett_sdk::protocol::FrameReply).
    pub async fn frame(&self, mut req: FrameRequest, context: Context) -> Result<Value, Error> {
        let (p, page) = self.0.page(&req.tab)?;
        req.tab.clone_from(&page);
        if let Some(view) = &mut req.view {
            view.tab = page;
        }
        let limit = Some(self.0.timings.ui.min(FRAME_LIMIT));
        let call = Call::Frame(Box::new(req));
        self.0.request(&p, call, context, limit).await
    }

    /// A command of the view's tab: answered with an effects object.
    pub async fn command(
        &self,
        command: String,
        args: Value,
        view: ViewContext,
        context: Context,
    ) -> Result<Value, Error> {
        let (p, view) = self.0.view(view)?;
        let call = Call::Command {
            command,
            args,
            view,
        };
        self.0.request(&p, call, context, None).await
    }

    /// An action on rows.
    pub async fn action(
        &self,
        tab: String,
        action: String,
        rows: Vec<Value>,
        args: Value,
        context: Context,
    ) -> Result<Value, Error> {
        let (p, tab) = self.0.page(&tab)?;
        let call = Call::Action {
            tab,
            action,
            rows,
            args,
            dry_run: context.dry_run(),
        };
        self.0.request(&p, call, context, None).await
    }

    /// An exported function, `package.function`.
    pub async fn invoke(
        &self,
        function: &str,
        args: Value,
        context: Context,
    ) -> Result<Value, Error> {
        self.0.invoke(function, args, context).await
    }

    /// Queues an event for every package that subscribes to it and applies to its project.
    pub fn emit(&self, kind: &str, payload: &Value, project: Option<&ProjectRef>) {
        for p in self.0.all() {
            let (Some(r), Some(d)) = (&p.running, p.declaration()) else {
                continue;
            };
            if !d.events.iter().any(|e| subscribed(e, kind)) || !applies(&p.entry, project) {
                continue;
            }
            let event = Event {
                kind: kind.to_owned(),
                payload: payload.clone(),
                project: project.cloned(),
            };
            if r.events.try_send(event).is_err() {
                tracing::warn!(package = %p.name, %kind, "event dropped: the package is behind");
            }
        }
    }
}

/// What the specification of each page says of its place in `tabs`, by `package:page`.
fn places(tabs: &[Placed]) -> BTreeMap<String, Map<String, Value>> {
    let mut out = BTreeMap::new();
    for (at, tab) in tabs.iter().enumerate() {
        for (i, page) in tab.pages.iter().enumerate() {
            let first = i == 0;
            let place = [
                // Room for more pages than a tab can sensibly hold.
                ("position", json!(at * 1000 + i)),
                ("parent", json!((!first).then(|| &tab.pages[0]))),
                ("shortcut", json!(tab.shortcut.as_ref().filter(|_| first))),
                ("tab_title", json!(tab.title.as_ref().filter(|_| first))),
                ("icon", json!(tab.icon.as_ref().filter(|_| first))),
            ];
            let place = place.map(|(name, value)| (name.to_owned(), value));
            out.insert(page.clone(), Map::from_iter(place));
        }
    }
    out
}

fn subscribed(pattern: &str, kind: &str) -> bool {
    match pattern.strip_suffix('*') {
        Some(prefix) => kind.starts_with(prefix),
        None => pattern == kind,
    }
}

/// Whether the package applies to `project`; requests about no project always do.
fn applies(entry: &PackageEntry, project: Option<&ProjectRef>) -> bool {
    entry.projects.is_empty() || project.is_none_or(|p| entry.projects.iter().any(|w| p.matches(w)))
}

async fn deliver_events(
    package: String,
    supervisor: Weak<Supervisor>,
    mut queue: mpsc::Receiver<Event>,
    timeout: Duration,
) {
    let mut recent: VecDeque<Instant> = VecDeque::new();
    while let Some(event) = queue.recv().await {
        let now = Instant::now();
        while recent
            .front()
            .is_some_and(|t| now.duration_since(*t) > Duration::from_secs(60))
        {
            recent.pop_front();
        }
        if recent.len() >= EVENTS_PER_MINUTE {
            tracing::warn!(%package, kind = %event.kind, "event dropped: too many in a minute (does a hook cause its own event?)");
            continue;
        }
        recent.push_back(now);
        let Some(conn) = supervisor
            .upgrade()
            .and_then(|s| s.status.borrow().conn.clone())
        else {
            continue;
        };
        let context = Context::hook().with_project(event.project);
        let call = Call::Event {
            kind: event.kind.clone(),
            payload: event.payload,
        };
        if let Err(e) = conn.request(call, context, timeout).await {
            tracing::warn!(%package, kind = %event.kind, %e, "event handler failed");
        }
    }
}

impl Inner {
    fn all(&self) -> Vec<Arc<Loaded>> {
        read(&self.packages).clone()
    }

    fn changed(&self) {
        self.record_keys();
        let generation = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        self.backend.notice(PackageNotice::Changed { generation });
    }

    /// Gives each newly seen package its section of default keys in `keymaps.ron`.
    fn record_keys(&self) {
        let _one = lock(&self.keymaps);
        let Ok(root) = RootConfig::load(&self.paths) else {
            return;
        };
        let path = root.keymaps_path(&self.paths);
        for p in self.all() {
            let Some(d) = p.declaration() else { continue };
            if let Err(e) = files::add_package_keys(&path, &p.name, &d.commands) {
                tracing::warn!(package = %p.name, %e, "cannot record its key bindings");
            }
        }
    }

    /// The package of the page `package:page`, and what the package calls it.
    fn page(&self, id: &str) -> Result<(Arc<Loaded>, String), Error> {
        let none = || Error::new("not_found", format!("no package has a tab `{id}`"));
        let (package, page) = id.split_once(':').ok_or_else(none)?;
        let all = self.all();
        let package = reference::current(package, |name| all.iter().any(|p| p.name == name));
        all.into_iter()
            .find(|p| p.name == package && p.has(page))
            .map(|p| (p, page.to_owned()))
            .ok_or_else(none)
    }

    /// `view` as its package knows it.
    fn view(&self, mut view: ViewContext) -> Result<(Arc<Loaded>, ViewContext), Error> {
        let (p, page) = self.page(&view.tab)?;
        view.tab = page;
        Ok((p, view))
    }

    /// The page `caller` means by `tab`: `page:package:page`, or one of its own.
    fn page_of(caller: &Caller, tab: &str) -> String {
        tab.strip_prefix("page:")
            .map_or_else(|| format!("{}:{tab}", caller.package), str::to_owned)
    }

    fn named(&self, name: &str) -> Result<Arc<Loaded>, Error> {
        let all = self.all();
        let now = reference::current(name, |name| all.iter().any(|p| p.name == name));
        all.into_iter()
            .find(|p| p.name == now)
            .ok_or_else(|| Error::new("not_found", format!("no package `{name}`")))
    }

    /// The connection to a running package, waiting briefly for one that is starting.
    async fn connection(&self, p: &Loaded) -> Result<Arc<Conn>, Error> {
        let unavailable = |why: String| Error::new("unavailable", format!("`{}`: {why}", p.name));
        let Some(r) = &p.running else {
            return Err(unavailable(
                p.dto.error.clone().unwrap_or_else(|| "disabled".into()),
            ));
        };
        let mut status = r.supervisor.status.clone();
        let settled = status.wait_for(|s| s.state != PackageState::Starting);
        let _ = tokio::time::timeout(self.timings.ready, settled).await;
        let status = r.supervisor.status.borrow();
        status.conn.clone().ok_or_else(|| {
            unavailable(
                status
                    .error
                    .clone()
                    .unwrap_or_else(|| "still starting".into()),
            )
        })
    }

    async fn request(
        &self,
        p: &Loaded,
        call: Call,
        context: Context,
        timeout: Option<Duration>,
    ) -> Result<Value, Error> {
        if !applies(&p.entry, context.project()) {
            return Err(Error::new(
                "out_of_scope",
                format!("`{}` does not apply to this project", p.name),
            ));
        }
        let timeout = p.timeout.or(timeout).unwrap_or(self.timings.request);
        self.connection(p)
            .await?
            .request(call, context, timeout)
            .await
    }

    async fn invoke(&self, function: &str, args: Value, context: Context) -> Result<Value, Error> {
        let (package, name) = function.split_once('.').ok_or_else(|| {
            Error::new(
                "bad_request",
                format!("`{function}` is not `package.function`"),
            )
        })?;
        let p = self.named(package)?;
        if !p.dto.exports.iter().any(|e| e == name) {
            return Err(Error::new(
                "unknown_method",
                format!("`{package}` does not export `{name}`"),
            ));
        }
        let call = Call::Invoke {
            function: name.to_owned(),
            args,
        };
        self.request(&p, call, context, None).await
    }

    /// Whether `caller` said that it calls the package of `function`.
    fn may_call(&self, caller: &Caller, function: &str) -> Result<(), Error> {
        let package = function.split_once('.').map_or(function, |(p, _)| p);
        let all = self.all();
        let now = |p| reference::current(p, |name| all.iter().any(|p| p.name == name));
        let wanted = now(package);
        if wanted == caller.package || caller.depends.iter().any(|d| now(d) == wanted) {
            return Ok(());
        }
        Err(Error::new(
            "denied",
            format!(
                "`{}` calls `{function}` without `{package}` in the `depends` of its package.ron",
                caller.package
            ),
        ))
    }

    /// What `caller` asks while serving a request with `context`.
    async fn serve(
        &self,
        caller: &Caller,
        context: Option<Context>,
        call: Call,
    ) -> Result<Value, Error> {
        // The one thing a package may say on its own, e.g. from a background thread.
        if let Call::Invalidate { tab } = &call {
            let (owner, page) = self.page(&Self::page_of(caller, tab))?;
            if owner.name != caller.package {
                return Err(Error::new("denied", format!("`{tab}` is not your tab")));
            }
            self.backend.notice(PackageNotice::Invalidate {
                tab: format!("{}:{page}", owner.name),
            });
            return Ok(Value::Null);
        }
        let Some(context) = context else {
            return Err(Error::new(
                "denied",
                "only a request still being served may ask vett for this (pass its id as `parent`)",
            ));
        };
        let needs = |cap: Caps| {
            if caller.caps.contains(cap) {
                Ok(())
            } else {
                Err(Error::new(
                    "denied",
                    format!("`{}` needs the `{cap}` permission", caller.package),
                ))
            }
        };
        match call {
            Call::Primitive { name, args } => {
                let caller = context.limit(caller);
                self.backend.primitive(&caller, &context, &name, args).await
            }
            Call::Call { function, args } => {
                needs(Caps::PLUGIN)?;
                self.may_call(caller, &function)?;
                let nested = context.nested()?.limited(caller);
                self.invoke(&function, args, nested).await
            }
            Call::Open { tab, command, args } => {
                needs(Caps::UI)?;
                // Every window of the computer would go there and run the command as the
                // person at it.
                if context.reach() != Reach::Everything {
                    return Err(Error::new(
                        "denied",
                        "a paired device cannot open pages on the computer",
                    ));
                }
                let tab = Self::page_of(caller, &tab);
                let (owner, page) = self.page(&tab)?;
                let tab = format!("{}:{page}", owner.name);
                if let Some(command) = &command
                    && !owner.declaration().is_some_and(|d| {
                        d.commands
                            .iter()
                            .any(|c| c.tab == page && c.name == *command)
                    })
                {
                    return Err(Error::new(
                        "not_found",
                        format!("tab `{tab}` has no command `{command}`"),
                    ));
                }
                let mut args = args;
                if let Some(command) = &command {
                    // Running another package's action must not do what the caller could
                    // not have been approved to do.
                    if owner.name != caller.package && !caller.caps.contains(owner.caps) {
                        return Err(Error::new(
                            "denied",
                            format!(
                                "`{}` cannot run `{}`'s actions: that package has permissions it lacks",
                                caller.package, owner.name
                            ),
                        ));
                    }
                    let mut catalog = Catalog::default();
                    for p in self.all() {
                        if let Some(d) = p.declaration() {
                            catalog.add(&p.name, &d, &p.actions);
                        }
                    }
                    args = catalog.open_args(&caller.package, &tab, command, &args)?;
                }
                if !context.dry_run() {
                    self.backend.notice(PackageNotice::Open {
                        tab,
                        command,
                        args,
                        package: caller.package.clone(),
                    });
                }
                Ok(Value::Null)
            }
            _ => Err(Error::new("bad_request", "not a request to vett")),
        }
    }

    /// Changes when anything a reload reads has.
    fn stamp(&self) -> Vec<Option<(i64, i64, u64, u64)>> {
        let stat = |path: &Path| {
            std::fs::metadata(path)
                .ok()
                .map(|m| (m.mtime(), m.mtime_nsec(), m.len(), m.ino()))
        };
        let mut files: Vec<PathBuf> = vec![
            self.paths.root_config_file(),
            self.paths.package_trust_file(),
            Origins::file(&self.paths),
        ];
        // An invalid vett.ron still changes its own stamp when fixed.
        let root = RootConfig::load(&self.paths).unwrap_or_default();
        files.push(root.mobile_path(&self.paths));
        for entry in root.packages {
            let dir = self.paths.packages_dir().join(&entry.name);
            files.push(dir.join(files::MANIFEST_FILE));
            files.push(dir.join(files::PACKAGE_CONFIG_FILE));
            if let Ok(m) = files::Manifest::load(&dir, None) {
                files.extend(install::programs(&m).iter().map(|p| dir.join(p)));
            }
        }
        files.iter().map(|f| stat(f)).collect()
    }
}

/// Reloads once files changed and then stayed still for one interval, so a binary being
/// written is not picked up halfway.
async fn watch_files(
    inner: Weak<Inner>,
    mut stop: watch::Receiver<bool>,
    every: Duration,
    mut loaded: Vec<Option<(i64, i64, u64, u64)>>,
) {
    let mut last = loaded.clone();
    loop {
        tokio::select! {
            _ = stop.wait_for(|s| *s) => return,
            () = tokio::time::sleep(every) => {}
        }
        let Some(inner) = inner.upgrade() else { return };
        let now = inner.stamp();
        if now != loaded && now == last {
            loaded.clone_from(&now);
            Host(inner).reload().await;
        }
        last = now;
    }
}

struct Requests {
    host: Weak<Inner>,
    caller: Caller,
}

#[async_trait::async_trait]
impl Inbound for Requests {
    async fn handle(&self, context: Option<Context>, call: Call) -> Result<Value, Error> {
        let Some(host) = self.host.upgrade() else {
            return Err(Error::new("unavailable", "vett is stopping"));
        };
        host.serve(&self.caller, context, call).await
    }
}
