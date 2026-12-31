//! Package executables as the daemon's [`PackageHost`]: `vett-host` runs them, their tabs
//! feed the tab models, their exported functions are commands, and daemon events reach
//! them. See `docs/packages.md`.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError, RwLock, Weak};
use std::time::Duration;

use async_trait::async_trait;
use serde_json::{Value, json};
use tokio::sync::{OnceCell, broadcast};
use vett_api::{PackageDto, PackageNotice, PackageState, PackagesDto, ScriptPackageDto};
use vett_engine::{CallOpts, Caller as EngineCaller, Cx, ErrKind, Mode, PrimError, Source};
use vett_host::{Backend, Caller, Context, Error, Host, Options, ProjectRef};
use vett_model::{CodeFuture, HookFuture, TabCode, TabDecl};
use vett_paths::Paths;
use vett_plugin::PluginSpec;
use vett_protocol::{Diagnostic, Severity, TabId};

use crate::packages::{HostContext, PackageHost, PackageRuntime, Packages};
use crate::state::{AppState, WeakState};

/// Notices a slow frontend may fall behind by.
const NOTICE_BACKLOG: usize = 256;
/// How long a load waits for starting packages to declare their tabs.
const SETTLE: Duration = Duration::from_secs(5);
/// How long changes are gathered before they cause a reload.
const DEBOUNCE: Duration = Duration::from_millis(100);

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What packages reach vett through: the current generation's primitives.
struct Daemon {
    context: RwLock<Option<Arc<HostContext>>>,
    notices: broadcast::Sender<PackageNotice>,
}

impl Daemon {
    fn context(&self) -> Option<Arc<HostContext>> {
        self.context
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

fn prim_error(e: Error) -> PrimError {
    let kind = match e.code.as_str() {
        "unknown_method" => ErrKind::NotFound,
        "bad_request" => ErrKind::InvalidArgs,
        "failed" => ErrKind::External,
        "out_of_scope" => ErrKind::Denied,
        "closed" | "busy" => ErrKind::Unavailable,
        "panic" => ErrKind::Internal,
        other => serde_json::from_value(Value::String(other.to_owned())).unwrap_or(ErrKind::Other),
    };
    PrimError::new(kind, e.message)
}

#[async_trait]
impl Backend for Daemon {
    async fn primitive(
        &self,
        caller: &Caller,
        context: &Context,
        name: &str,
        args: Value,
    ) -> Result<Value, Error> {
        let Some(host) = self.context() else {
            return Err(Error::new("unavailable", "the daemon is starting"));
        };
        let exec = caller.exec.iter().map(|p| Arc::<str>::from(p.as_str()));
        // The person approved this exact binary, which runs as them anyway: the grant is
        // what they approved, with no narrower ceiling.
        let cx = Cx::new(
            host.services.clone(),
            host.journal.clone(),
            EngineCaller::new(caller.package.as_str(), Source::UserGlobal),
            caller.caps,
        )
        .with_exec_limit(exec.collect())
        .with_initiator(context.initiator())
        .with_mode(if context.dry_run() {
            Mode::DryRun
        } else {
            Mode::Live
        })
        .with_trace(context.trace())
        .with_reach(context.reach())
        .with_depth(context.depth())
        .map_err(|e| Error::new(e.kind.as_str(), e.message.to_string()))?;
        // A primitive without arguments wants `null`; packages may well send `{}`, and the
        // other way round. Decoding fails before anything runs, so trying again is safe.
        let other = match &args {
            Value::Null => Some((Value::Object(serde_json::Map::new()), "invalid type: null")),
            Value::Object(o) if o.is_empty() => Some((Value::Null, "expected unit")),
            _ => None,
        };
        let mut result = host.registry.call(cx.clone(), name, args).await;
        if let (Err(e), Some((args, reason))) = (&result, other)
            && e.message.contains(reason)
        {
            result = host.registry.call(cx, name, args).await;
        }
        result.map_err(|e| Error::new(e.kind.as_str(), e.message.to_string()))
    }

    fn notice(&self, notice: PackageNotice) {
        // An error only means nobody is listening.
        let _ = self.notices.send(notice);
    }
}

/// The daemon's package host for package executables.
pub struct ExecutableHost {
    options: Options,
    daemon: Arc<Daemon>,
    host: OnceCell<Host>,
    /// vett's own packages, installed before the first package starts.
    first_party: Option<vett_host::first_party::FirstParty>,
    installed: OnceCell<()>,
    /// What the newest generation was built from (see [`shape`]).
    loaded: Arc<Mutex<String>>,
}

impl ExecutableHost {
    pub fn new(paths: Paths) -> Self {
        Self::with_options(Options::new(paths))
    }

    pub fn with_options(options: Options) -> Self {
        let (notices, _) = broadcast::channel(NOTICE_BACKLOG);
        Self {
            options,
            daemon: Arc::new(Daemon {
                context: RwLock::new(None),
                notices,
            }),
            host: OnceCell::new(),
            first_party: None,
            installed: OnceCell::new(),
            loaded: Arc::new(Mutex::new(String::new())),
        }
    }

    /// Installs and updates `shipped` before the packages start.
    #[must_use]
    pub fn with_first_party(mut self, shipped: vett_host::first_party::FirstParty) -> Self {
        self.first_party = Some(shipped);
        self
    }

    async fn install_first_party(&self) {
        self.installed
            .get_or_init(|| async {
                let Some(shipped) = self.first_party.clone() else {
                    return;
                };
                let paths = self.options.paths.clone();
                let done = tokio::task::spawn_blocking(move || {
                    vett_host::first_party::sync(&paths, &shipped)
                })
                .await;
                match done {
                    Ok(problems) => {
                        for p in problems {
                            tracing::warn!(problem = %p, "installing a first-party package");
                        }
                    }
                    Err(e) => tracing::error!(%e, "installing the first-party packages failed"),
                }
            })
            .await;
    }

    /// The running packages, once the first generation loaded.
    pub fn host(&self) -> Option<Host> {
        self.host.get().cloned()
    }

    /// What frontends should hear about.
    pub fn notices(&self) -> broadcast::Receiver<PackageNotice> {
        self.daemon.notices.subscribe()
    }
}

/// What of the packages a generation depends on. A crash or restart does not change it, so
/// neither resets the tab models.
fn shape(status: &PackagesDto) -> String {
    let packages: Vec<_> = status
        .packages
        .iter()
        .map(|p| {
            json!({
                "name": p.name,
                "version": p.version,
                "stopped": matches!(
                    p.state,
                    PackageState::Disabled | PackageState::NeedsApproval | PackageState::Broken
                ),
                "tabs": p.tabs,
                "commands": p.commands,
                "exports": p.exports,
                "plugins": p.plugins,
            })
        })
        .collect();
    Value::Array(packages).to_string()
}

#[async_trait]
impl PackageHost for ExecutableHost {
    async fn plugins(&self) -> Vec<PluginSpec> {
        self.install_first_party().await;
        let paths = self.options.paths.clone();
        let approved =
            tokio::task::spawn_blocking(move || vett_host::install::method_plugins(&paths));
        let approved = match approved.await {
            Ok(Ok(approved)) => approved,
            Ok(Err(e)) => {
                tracing::warn!(%e, "no method plugins started");
                return Vec::new();
            }
            Err(e) => {
                tracing::error!(%e, "reading the method plugins failed");
                return Vec::new();
            }
        };
        let mut specs: Vec<PluginSpec> = Vec::new();
        for a in approved {
            let name = a.plugin.name.clone();
            if specs.iter().any(|s| s.name == name) {
                tracing::warn!(package = %a.package, plugin = %name, "another package has this plugin name");
                continue;
            }
            let mut argv = a.plugin.command.clone();
            if let Some(program) = a.plugin.local_program(&a.dir) {
                argv[0] = program.to_string_lossy().into_owned();
            }
            let mut spec = PluginSpec::new(name, argv, a.dir);
            spec.env_allow = a.plugin.env;
            spec.max_caps = a.caps;
            specs.push(spec);
        }
        specs
    }

    async fn load(&self, context: HostContext) -> Arc<dyn Packages> {
        self.install_first_party().await;
        let context = Arc::new(context);
        *self
            .daemon
            .context
            .write()
            .unwrap_or_else(PoisonError::into_inner) = Some(context.clone());
        let mut started = false;
        let host = self
            .host
            .get_or_init(|| async {
                started = true;
                Host::start(self.options.clone(), self.daemon.clone()).await
            })
            .await
            .clone();
        if !started {
            host.reload().await;
        }
        host.settle(SETTLE).await;
        *lock(&self.loaded) = shape(&host.status());
        Arc::new(Generation {
            host,
            context,
            paths: self.options.paths.clone(),
        })
    }

    fn attach(self: Arc<Self>, state: &AppState, runtime: &Arc<PackageRuntime>) {
        if state.executables.set(self.clone()).is_err() {
            tracing::error!("the package executables started twice");
            return;
        }
        let notices = self.notices();
        tokio::spawn(follow(
            Arc::downgrade(&self),
            Arc::downgrade(runtime),
            notices,
        ));
        tokio::spawn(announce(
            Arc::downgrade(&self.daemon),
            state.bus.subscribe(),
        ));
    }

    async fn stop(&self) {
        if let Some(host) = self.host() {
            host.shutdown().await;
        }
    }
}

/// Tells the apps when projects, focus groups or what they say of the daemon changed.
async fn announce(daemon: Weak<Daemon>, mut events: broadcast::Receiver<vett_core::event::Event>) {
    use vett_core::event::EventKind as K;
    loop {
        let changed: &[PackageNotice] = match events.recv().await {
            Ok(e) => match e.kind {
                K::ProjectRegistered | K::ProjectRemoved | K::FocusGroupsChanged => {
                    &[PackageNotice::Projects]
                }
                K::UpdateAvailable | K::Updated | K::KeepAwakeChanged => &[PackageNotice::Status],
                _ => continue,
            },
            Err(broadcast::error::RecvError::Lagged(_)) => {
                &[PackageNotice::Projects, PackageNotice::Status]
            }
            Err(broadcast::error::RecvError::Closed) => return,
        };
        let Some(daemon) = daemon.upgrade() else {
            return;
        };
        for notice in changed {
            let _ = daemon.notices.send(notice.clone());
        }
    }
}

/// Passes what the packages announce on to the tab models.
async fn follow(
    me: Weak<ExecutableHost>,
    runtime: Weak<PackageRuntime>,
    mut notices: broadcast::Receiver<PackageNotice>,
) {
    // Something may have changed between the first load and the subscription.
    let mut check = true;
    loop {
        if check {
            tokio::time::sleep(DEBOUNCE).await;
            let (Some(me), Some(runtime)) = (me.upgrade(), runtime.upgrade()) else {
                return;
            };
            let Some(host) = me.host() else { return };
            let changed = shape(&host.status()) != *lock(&me.loaded);
            if changed {
                runtime.reload().await;
            }
            check = false;
        }
        match notices.recv().await {
            Ok(PackageNotice::Changed { .. }) | Err(broadcast::error::RecvError::Lagged(_)) => {
                check = true;
            }
            Ok(PackageNotice::Invalidate { tab }) => {
                let Some(runtime) = runtime.upgrade() else {
                    return;
                };
                runtime.schedule(TabId::from(tab.as_str()));
            }
            Ok(_) => {}
            Err(broadcast::error::RecvError::Closed) => return,
        }
    }
}

/// One generation: the host's packages, seen through the daemon's package seam.
struct Generation {
    host: Host,
    context: Arc<HostContext>,
    paths: Paths,
}

/// How `vett-host` carries `opts`: whoever built them already did the confirming.
fn call_context(host: &HostContext, opts: CallOpts) -> Context {
    let trace = opts.trace.unwrap_or_else(|| host.journal.new_trace());
    Context::for_call(opts.initiator, opts.mode == Mode::DryRun, trace).with_reach(opts.reach)
}

impl Generation {
    /// The registered project `id`.
    async fn project(&self, id: &str) -> ProjectRef {
        let found = known_projects(&self.context)
            .await
            .into_iter()
            .find(|p| p.id == id);
        // An unknown project still scopes: only packages for every project hear of it.
        found.unwrap_or_else(|| ProjectRef {
            id: id.to_owned(),
            name: id.to_owned(),
            root: PathBuf::new(),
            repo: None,
        })
    }
}

fn running(p: &PackageDto) -> bool {
    matches!(p.state, PackageState::Running | PackageState::Starting)
}

fn diagnostic(package: Option<&str>, message: String, severity: Severity) -> Diagnostic {
    Diagnostic {
        source: "loader".into(),
        package: package.map(str::to_owned),
        file: None,
        line: None,
        message,
        severity,
    }
}

/// The registered projects, as `vett-host` matches `projects` lists against them.
async fn known_projects(context: &HostContext) -> Vec<ProjectRef> {
    let Some(state) = context
        .services
        .get::<WeakState>()
        .ok()
        .and_then(|s| s.upgrade())
    else {
        return Vec::new();
    };
    match state.projects.list().await {
        Ok(projects) => projects.into_iter().map(project_ref).collect(),
        Err(e) => {
            tracing::warn!(%e, "cannot list projects for a package");
            Vec::new()
        }
    }
}

fn project_ref(p: vett_core::project::Project) -> ProjectRef {
    ProjectRef {
        id: p.id.to_string(),
        name: p.name,
        root: p.root,
        repo: p.repo.map(|r| r.to_string()),
    }
}

/// `rows` of `tab`, limited to the projects its package is for.
async fn scoped(host: &Host, context: &HostContext, tab: &str, rows: Value) -> Value {
    let wanted = host.projects_of(tab);
    match rows {
        Value::Array(rows) if !wanted.is_empty() => Value::Array(vett_host::scope_rows(
            rows,
            &wanted,
            &known_projects(context).await,
        )),
        other => other,
    }
}

impl ExecutableHost {
    /// `rows` a package produced for `tab`, limited to the projects its package is for.
    pub(crate) async fn scoped_rows(&self, tab: &str, rows: Value) -> Value {
        match (self.host(), self.daemon.context()) {
            (Some(host), Some(context)) => scoped(&host, &context, tab, rows).await,
            _ => rows,
        }
    }
}

struct Tab {
    host: Host,
    context: Arc<HostContext>,
    id: String,
}

impl TabCode for Tab {
    fn source(&self, opts: CallOpts) -> CodeFuture<'_> {
        Box::pin(async move {
            let rows = self
                .host
                .source(&self.id, call_context(&self.context, opts))
                .await
                .map_err(prim_error)?;
            Ok(scoped(&self.host, &self.context, &self.id, rows).await)
        })
    }

    fn summary(&self, rows: Value, opts: CallOpts) -> HookFuture<'_> {
        Box::pin(async move {
            let rows = match rows {
                Value::Array(rows) => rows,
                _ => Vec::new(),
            };
            self.host
                .summary(&self.id, rows, call_context(&self.context, opts))
                .await
                .map(Some)
                .map_err(prim_error)
        })
    }

    fn action<'a>(&'a self, name: &'a str, input: Value, opts: CallOpts) -> CodeFuture<'a> {
        Box::pin(async move {
            let rows = input["rows"].as_array().cloned().unwrap_or_default();
            self.host
                .action(
                    self.id.clone(),
                    name.to_owned(),
                    rows,
                    input["args"].clone(),
                    call_context(&self.context, opts),
                )
                .await
                .map_err(prim_error)
        })
    }
}

#[async_trait]
impl Packages for Generation {
    fn list(&self) -> Vec<ScriptPackageDto> {
        self.host
            .status()
            .packages
            .into_iter()
            .filter(running)
            .map(|p| ScriptPackageDto {
                location: self
                    .paths
                    .packages_dir()
                    .join(&p.name)
                    .display()
                    .to_string(),
                layer: "user".into(),
                granted: p.permissions.clone(),
                declared: p.permissions,
                tabs: p.tabs.keys().cloned().collect(),
                commands: p
                    .exports
                    .iter()
                    .map(|e| format!("{}.{e}", p.name))
                    .collect(),
                views: Vec::new(),
                name: p.name,
                version: p.version,
            })
            .collect()
    }

    fn tabs(&self) -> Vec<TabDecl> {
        let mut out = Vec::new();
        for p in self.host.status().packages {
            for (tab, spec) in p.tabs {
                out.push(TabDecl {
                    name: tab.clone(),
                    package: p.name.clone(),
                    spec,
                    code: Arc::new(Tab {
                        host: self.host.clone(),
                        context: self.context.clone(),
                        id: tab,
                    }),
                });
            }
        }
        out
    }

    fn tab_order(&self) -> Option<Vec<String>> {
        None
    }

    fn diagnostics(&self) -> Vec<Diagnostic> {
        let status = self.host.status();
        let mut out: Vec<Diagnostic> = status
            .diagnostics
            .into_iter()
            .map(|m| diagnostic(None, m, Severity::Error))
            .collect();
        out.extend(status.packages.into_iter().filter_map(|p| {
            let severity = match p.state {
                PackageState::NeedsApproval | PackageState::Starting => Severity::Warning,
                _ => Severity::Error,
            };
            Some(diagnostic(Some(&p.name), p.error?, severity))
        }));
        out
    }

    /// A command is an exported function, `package.function`.
    async fn run_command(
        &self,
        name: &str,
        args: Value,
        opts: CallOpts,
    ) -> Result<Value, PrimError> {
        self.host
            .invoke(name, args, call_context(&self.context, opts))
            .await
            .map_err(prim_error)
    }

    async fn on_event(&self, kind: &str, payload: Value) {
        let project = match payload["project"].as_str() {
            Some(id) => Some(self.project(id).await),
            None => None,
        };
        self.host.emit(kind, &payload, project.as_ref());
    }
}
