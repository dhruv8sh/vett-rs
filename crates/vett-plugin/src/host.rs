//! The plugin supervisor: starts plugin processes, hands their methods to the registry as
//! dynamic primitives, restarts them when they crash, and stops them on request.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::process::{ExitStatus, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock};
use std::time::Duration;

use serde::Serialize;
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::process::{Child, ChildStderr, Command};
use tokio::sync::{broadcast, watch};
use tokio::task::JoinHandle;
use tokio::time::Instant;
use vett_engine::registry::BoxFuture;
use vett_engine::{Caps, Cx, DynHandler, DynPrimitive, PrimError};

use crate::codec::DEFAULT_MAX_MESSAGE;
use crate::conn::{Connection, RpcFailure};
use crate::protocol::{
    CallParams, CallerInfo, HandshakeError, InitializeParams, Method, PROTOCOL_VERSION,
    error_to_prim, valid_ident, validate,
};

/// The longest stderr line kept; longer lines are split.
const MAX_STDERR_LINE: u64 = 4096;

/// When and how often a crashed plugin is restarted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RestartPolicy {
    /// The delay before the first restart; doubles with each crash in the window.
    pub base_backoff: Duration,
    /// The longest delay between restarts.
    pub max_backoff: Duration,
    /// Crashes tolerated within `window`; one more marks the plugin failed.
    pub max_restarts: u32,
    pub window: Duration,
}

impl Default for RestartPolicy {
    fn default() -> Self {
        RestartPolicy {
            base_backoff: Duration::from_millis(250),
            max_backoff: Duration::from_secs(30),
            max_restarts: 5,
            window: Duration::from_secs(300),
        }
    }
}

impl RestartPolicy {
    /// The delay before restart number `attempt` (1-based) within the window.
    pub fn backoff(&self, attempt: u32) -> Duration {
        let factor = 1u32 << attempt.saturating_sub(1).min(20);
        self.base_backoff
            .checked_mul(factor)
            .unwrap_or(self.max_backoff)
            .min(self.max_backoff)
    }
}

/// Limits and timings for one plugin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PluginConfig {
    /// The longest a `call` may take. The caller's own `Cx` timeout applies as well.
    pub call_timeout: Duration,
    /// The longest `initialize` may take.
    pub init_timeout: Duration,
    /// How long a stopping plugin gets to exit before it is killed.
    pub shutdown_timeout: Duration,
    /// The largest message either way, in bytes.
    pub max_message: usize,
    pub restart: RestartPolicy,
    /// Lines of standard error kept for diagnostics.
    pub stderr_lines: usize,
}

impl Default for PluginConfig {
    fn default() -> Self {
        PluginConfig {
            call_timeout: Duration::from_secs(60),
            init_timeout: Duration::from_secs(10),
            shutdown_timeout: Duration::from_secs(5),
            max_message: DEFAULT_MAX_MESSAGE,
            restart: RestartPolicy::default(),
            stderr_lines: 200,
        }
    }
}

/// How to run a plugin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginSpec {
    /// The name methods are registered under: `plugin.<name>.<method>`.
    pub name: String,
    /// The program and its arguments. Run directly, never through a shell.
    pub argv: Vec<String>,
    pub cwd: PathBuf,
    /// Variables passed through from vett's environment when set. Nothing else is.
    pub env_allow: Vec<String>,
    /// Variables set explicitly (applied after `env_allow`).
    pub env: Vec<(String, String)>,
    /// The declaring package's grant: must include `plugin`, and bounds the caps methods may
    /// declare.
    pub max_caps: Caps,
    pub config: PluginConfig,
}

impl PluginSpec {
    /// A spec with an empty environment, only the `plugin` cap, and default limits.
    pub fn new(name: impl Into<String>, argv: Vec<String>, cwd: impl Into<PathBuf>) -> Self {
        PluginSpec {
            name: name.into(),
            argv,
            cwd: cwd.into(),
            env_allow: Vec::new(),
            env: Vec::new(),
            max_caps: Caps::PLUGIN,
            config: PluginConfig::default(),
        }
    }
}

/// Why starting or stopping a plugin failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PluginError {
    #[error("plugin name `{0}` is invalid: use `[a-z][a-z0-9_]*`")]
    BadName(String),
    #[error("plugin `{0}` has an empty command")]
    EmptyCommand(String),
    #[error("plugin `{0}` needs the `plugin` capability, which its package was not granted")]
    Denied(String),
    #[error("plugin `{0}` is already running")]
    AlreadyRunning(String),
    #[error("no plugin `{0}`")]
    NotFound(String),
    #[error("plugin `{plugin}` could not run `{program}`: {error}")]
    Spawn {
        plugin: String,
        program: String,
        error: String,
    },
    #[error("plugin `{plugin}` failed to initialize: {reason}")]
    Handshake { plugin: String, reason: String },
    #[error("plugin `{plugin}` was rejected: {error}")]
    Rejected {
        plugin: String,
        #[source]
        error: HandshakeError,
    },
}

/// Where a plugin is in its life.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum PluginState {
    Starting,
    Running,
    /// Crashed; restart number `attempt` within the window is pending or in progress.
    Restarting {
        attempt: u32,
    },
    /// Gave up: failed to start, crashed too often, or changed its methods on restart.
    Failed,
    Stopped,
}

/// A snapshot for status displays and diagnostics.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PluginStatus {
    pub name: String,
    pub state: PluginState,
    /// The version the plugin reported at its last handshake.
    pub version: Option<String>,
    pub pid: Option<u32>,
    /// Successful restarts since `start`.
    pub restarts: u32,
    pub last_error: Option<String>,
    /// The last lines the plugin wrote to standard error, oldest first.
    pub stderr_tail: Vec<String>,
}

/// A plugin's state changed. Delivered through [`PluginHost::subscribe`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PluginEvent {
    pub plugin: String,
    pub kind: PluginEventKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PluginEventKind {
    /// The handshake succeeded (first start or a restart).
    Started {
        version: String,
        pid: Option<u32>,
    },
    /// The process exited, broke the protocol, or failed to come back up.
    Crashed {
        error: String,
        stderr_tail: Vec<String>,
    },
    /// Restart number `attempt` within the window begins after `after_ms`.
    Restarting {
        attempt: u32,
        after_ms: u64,
    },
    /// Gave up; calls fail with `Unavailable` until started again.
    Failed {
        error: String,
    },
    Stopped,
}

/// Events buffered per subscriber before the slowest one starts losing the oldest.
const EVENT_BUFFER: usize = 256;

struct StatusInner {
    state: PluginState,
    version: Option<String>,
    pid: Option<u32>,
    restarts: u32,
    last_error: Option<String>,
}

/// Bounded ring of standard error lines, shared across restarts.
struct StderrRing {
    lines: Mutex<VecDeque<String>>,
    cap: usize,
}

impl StderrRing {
    fn push(&self, line: String) {
        if self.cap == 0 {
            return;
        }
        let mut l = lock(&self.lines);
        if l.len() == self.cap {
            l.pop_front();
        }
        l.push_back(line);
    }
    fn tail(&self) -> Vec<String> {
        lock(&self.lines).iter().cloned().collect()
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What the handler and the supervisor share about one plugin.
struct Shared {
    name: Arc<str>,
    conn: RwLock<Option<Arc<Connection>>>,
    status: Mutex<StatusInner>,
    stderr: StderrRing,
    call_timeout: Duration,
    events: broadcast::Sender<PluginEvent>,
}

impl Shared {
    fn connection(&self) -> Option<Arc<Connection>> {
        self.conn
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
    fn set_connection(&self, c: Option<Arc<Connection>>) {
        *self.conn.write().unwrap_or_else(PoisonError::into_inner) = c;
    }
    fn update(&self, f: impl FnOnce(&mut StatusInner)) {
        f(&mut lock(&self.status));
    }
    fn state(&self) -> PluginState {
        lock(&self.status).state
    }
    fn emit(&self, kind: PluginEventKind) {
        // No subscribers is fine.
        let _ = self.events.send(PluginEvent {
            plugin: self.name.to_string(),
            kind,
        });
    }
    fn running(&self, l: &Launched) {
        self.set_connection(Some(Arc::clone(&l.conn)));
        let pid = l.child.id();
        self.update(|s| {
            s.state = PluginState::Running;
            s.version = Some(l.version.clone());
            s.pid = pid;
        });
        self.emit(PluginEventKind::Started {
            version: l.version.clone(),
            pid,
        });
    }
    fn crashed(&self, reason: &str) {
        tracing::warn!(plugin = %self.name, "plugin crashed: {reason}");
        self.set_connection(None);
        self.update(|s| {
            s.pid = None;
            s.last_error = Some(reason.to_owned());
        });
        self.emit(PluginEventKind::Crashed {
            error: reason.to_owned(),
            stderr_tail: self.stderr.tail(),
        });
    }
    fn fail(&self, reason: String) {
        tracing::error!(plugin = %self.name, "plugin failed: {reason}");
        self.set_connection(None);
        self.update(|s| {
            s.state = PluginState::Failed;
            s.pid = None;
            s.last_error = Some(reason.clone());
        });
        self.emit(PluginEventKind::Failed { error: reason });
    }
    fn stopped(&self) {
        self.set_connection(None);
        let mut was = PluginState::Stopped;
        self.update(|s| {
            was = s.state;
            s.state = PluginState::Stopped;
            s.pid = None;
        });
        if was != PluginState::Stopped {
            self.emit(PluginEventKind::Stopped);
        }
    }
    fn status(&self) -> PluginStatus {
        let s = lock(&self.status);
        PluginStatus {
            name: self.name.to_string(),
            state: s.state,
            version: s.version.clone(),
            pid: s.pid,
            restarts: s.restarts,
            last_error: s.last_error.clone(),
            stderr_tail: self.stderr.tail(),
        }
    }
    /// The error for a call that finds no live connection.
    fn unavailable(&self, full: &str) -> PrimError {
        let s = lock(&self.status);
        match s.state {
            PluginState::Failed => PrimError::unavailable(format!(
                "{full}: plugin `{}` has failed: {}",
                self.name,
                s.last_error.as_deref().unwrap_or("unknown error")
            )),
            PluginState::Stopped => {
                PrimError::unavailable(format!("{full}: plugin `{}` is stopped", self.name))
            }
            PluginState::Starting | PluginState::Running | PluginState::Restarting { .. } => {
                PrimError::external(format!("{full}: plugin `{}` is restarting", self.name))
                    .retryable(true)
            }
        }
    }
}

/// Runs a plugin's methods: the [`DynHandler`] behind every `plugin.<name>.*` primitive.
struct PluginHandler {
    shared: Arc<Shared>,
}

impl DynHandler for PluginHandler {
    fn call(&self, cx: Cx, method: &str, args: Value, preview: bool) -> BoxFuture {
        let shared = Arc::clone(&self.shared);
        let method = method.to_owned();
        Box::pin(async move {
            let full = format!("plugin.{}.{method}", shared.name);
            let Some(conn) = shared.connection() else {
                return Err(shared.unavailable(&full));
            };
            let params = CallParams {
                method,
                args,
                preview,
                caller: CallerInfo {
                    package: cx.caller().package.to_string(),
                },
                dry_run: cx.is_dry_run(),
                trace: cx.trace(),
            };
            let params = serde_json::to_value(params)
                .map_err(|e| PrimError::internal(format!("{full}: {e}")))?;
            conn.request("call", params, shared.call_timeout)
                .await
                .map_err(|f| failure_to_prim(&full, &shared.name, f))
        })
    }
}

fn failure_to_prim(full: &str, plugin: &str, f: RpcFailure) -> PrimError {
    match f {
        RpcFailure::Error {
            code,
            message,
            data,
        } => error_to_prim(full, code, &message, data.as_ref()),
        RpcFailure::Closed(reason) => {
            PrimError::external(format!("{full}: plugin `{plugin}` went away: {reason}"))
                .retryable(true)
        }
        RpcFailure::Timeout(t) => PrimError::timeout(full, t),
        RpcFailure::Rejected(reason) => PrimError::invalid_args(format!("{full}: {reason}")),
    }
}

/// A running plugin process after a successful handshake.
struct Launched {
    child: Child,
    group: Group,
    conn: Arc<Connection>,
    version: String,
    methods: Vec<Method>,
}

fn describe_exit(status: std::io::Result<ExitStatus>) -> String {
    match status {
        Ok(s) => format!("the plugin exited ({s})"),
        Err(e) => format!("waiting for the plugin failed: {e}"),
    }
}

async fn capture_stderr(plugin: Arc<str>, err: ChildStderr, shared: Arc<Shared>) {
    let mut r = BufReader::new(err);
    let mut buf = Vec::new();
    loop {
        buf.clear();
        match (&mut r)
            .take(MAX_STDERR_LINE)
            .read_until(b'\n', &mut buf)
            .await
        {
            Ok(0) | Err(_) => return,
            Ok(_) => {
                let line = String::from_utf8_lossy(&buf);
                let line = line.trim_end_matches(['\r', '\n']);
                tracing::debug!(plugin = %plugin, "stderr: {line}");
                shared.stderr.push(line.to_owned());
            }
        }
    }
}

/// Starts the process and runs the handshake.
async fn launch(
    spec: &PluginSpec,
    vett_version: &str,
    shared: &Arc<Shared>,
) -> Result<Launched, PluginError> {
    let program = &spec.argv[0];
    let mut cmd = Command::new(program);
    cmd.args(&spec.argv[1..])
        .current_dir(&spec.cwd)
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(unix)]
    cmd.process_group(0);
    for k in &spec.env_allow {
        if let Some(v) = std::env::var_os(k) {
            cmd.env(k, v);
        }
    }
    cmd.envs(spec.env.iter().map(|(k, v)| (k, v)));
    let mut child = cmd.spawn().map_err(|e| PluginError::Spawn {
        plugin: spec.name.clone(),
        program: program.clone(),
        error: e.to_string(),
    })?;
    let group = Group::of(&child);
    let (Some(stdin), Some(stdout), Some(stderr)) =
        (child.stdin.take(), child.stdout.take(), child.stderr.take())
    else {
        unreachable!("all three streams were requested as pipes");
    };
    tokio::spawn(capture_stderr(
        Arc::clone(&shared.name),
        stderr,
        Arc::clone(shared),
    ));
    let conn = Arc::new(Connection::spawn(
        Arc::clone(&shared.name),
        stdout,
        stdin,
        spec.config.max_message,
    ));
    let params = InitializeParams {
        protocol: PROTOCOL_VERSION,
        vett_version: vett_version.to_owned(),
        plugin: spec.name.clone(),
    };
    let params = serde_json::to_value(params).unwrap_or(Value::Null);
    let handshake_failed = |reason: String| PluginError::Handshake {
        plugin: spec.name.clone(),
        reason,
    };
    let res = conn
        .request("initialize", params, spec.config.init_timeout)
        .await;
    let checked = match res {
        Ok(v) => validate(v, spec.max_caps).map_err(|error| PluginError::Rejected {
            plugin: spec.name.clone(),
            error,
        }),
        Err(RpcFailure::Error { code, message, .. }) => Err(handshake_failed(format!(
            "initialize returned error {code}: {message}"
        ))),
        Err(RpcFailure::Timeout(t)) => Err(handshake_failed(format!(
            "no answer to initialize within {}ms",
            t.as_millis()
        ))),
        Err(RpcFailure::Closed(reason) | RpcFailure::Rejected(reason)) => {
            let status = tokio::time::timeout(Duration::from_millis(200), child.wait()).await;
            let exit = status.map_or_else(|_| String::new(), |s| format!("; {}", describe_exit(s)));
            Err(handshake_failed(format!("{reason}{exit}")))
        }
    };
    match checked {
        Ok((info, methods)) => {
            tracing::info!(plugin = %spec.name, version = %info.version, methods = methods.len(), "plugin started");
            Ok(Launched {
                child,
                group,
                conn,
                version: info.version,
                methods,
            })
        }
        Err(e) => {
            conn.close("handshake failed");
            group.signal(Sig::Kill);
            let _ = child.kill().await;
            Err(e)
        }
    }
}

fn same_methods(a: &[Method], b: &[Method]) -> bool {
    let key = |m: &[Method]| {
        let mut v: Vec<_> = m
            .iter()
            .map(|m| (m.name.clone(), m.effect, m.caps, m.preview))
            .collect();
        v.sort();
        v
    };
    key(a) == key(b)
}

/// How long the process group gets after SIGTERM before SIGKILL.
const TERM_GRACE: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, Copy)]
enum Sig {
    Term,
    Kill,
}

/// The plugin's process group: the plugin and everything it started. Every exit path ends
/// in a group-wide kill when this is dropped, so helpers a plugin forked do not outlive it.
struct Group {
    #[cfg(unix)]
    pgid: Option<rustix::process::Pid>,
}

impl Group {
    fn of(child: &Child) -> Group {
        // The child leads its own group (`process_group(0)`): its pid is the group id.
        #[cfg(unix)]
        {
            Group {
                pgid: child
                    .id()
                    .and_then(|id| i32::try_from(id).ok())
                    .and_then(rustix::process::Pid::from_raw),
            }
        }
        #[cfg(not(unix))]
        {
            let _ = child;
            Group {}
        }
    }

    /// Signals the whole group. Without unix process groups, killing the child is all
    /// there is, which `kill_on_drop` and the explicit kills already do.
    fn signal(&self, sig: Sig) {
        #[cfg(unix)]
        if let Some(pgid) = self.pgid {
            let sig = match sig {
                Sig::Term => rustix::process::Signal::TERM,
                Sig::Kill => rustix::process::Signal::KILL,
            };
            // The group may already be gone; nothing to do then.
            let _ = rustix::process::kill_process_group(pgid, sig);
        }
        #[cfg(not(unix))]
        let _ = sig;
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        self.signal(Sig::Kill);
    }
}

/// Shuts down politely within the deadline; then SIGTERM to the group, then SIGKILL.
async fn shutdown(
    conn: &Connection,
    child: &mut Child,
    group: &Group,
    deadline: Duration,
    plugin: &str,
) {
    let until = Instant::now() + deadline;
    let _ = conn.request("shutdown", Value::Null, deadline).await;
    let _ = conn.notify("exit", Value::Null).await;
    conn.close_input().await;
    if tokio::time::timeout_at(until, child.wait()).await.is_err() {
        tracing::warn!(
            plugin,
            "plugin did not exit within {}ms; terminating it",
            deadline.as_millis()
        );
        group.signal(Sig::Term);
        if tokio::time::timeout(TERM_GRACE, child.wait())
            .await
            .is_err()
        {
            group.signal(Sig::Kill);
            let _ = child.kill().await;
        }
    }
    // Whatever the plugin left running in its group goes too.
    group.signal(Sig::Term);
    conn.close("the plugin was stopped");
}

async fn stop_requested(stop: &mut watch::Receiver<bool>) {
    // A dropped sender (host gone) also means stop.
    let _ = stop.wait_for(|s| *s).await;
}

/// Keeps one plugin alive until it is stopped or fails for good.
async fn supervise(
    shared: Arc<Shared>,
    spec: PluginSpec,
    vett_version: String,
    first: Launched,
    mut stop: watch::Receiver<bool>,
) {
    let expected = first.methods.clone();
    let policy = spec.config.restart;
    let mut crashes: VecDeque<Instant> = VecDeque::new();
    let mut launched = first;
    loop {
        let Launched {
            mut child,
            group,
            conn,
            ..
        } = launched;
        let mut reason = tokio::select! {
            () = stop_requested(&mut stop) => {
                shared.set_connection(None);
                shutdown(&conn, &mut child, &group, spec.config.shutdown_timeout, &shared.name).await;
                shared.stopped();
                return;
            }
            () = conn.closed() => {
                let r = conn.close_reason().unwrap_or_default();
                match tokio::time::timeout(Duration::from_millis(100), child.wait()).await {
                    Ok(s) => format!("{r}; {}", describe_exit(s)),
                    Err(_) => r,
                }
            }
            s = child.wait() => describe_exit(s),
        };
        shared.set_connection(None);
        conn.close(&reason);
        group.signal(Sig::Kill);
        let _ = child.kill().await;
        drop((conn, group));
        shared.crashed(&reason);
        launched = loop {
            let now = Instant::now();
            crashes.push_back(now);
            while crashes
                .front()
                .is_some_and(|t| now.duration_since(*t) > policy.window)
            {
                crashes.pop_front();
            }
            let attempt = u32::try_from(crashes.len()).unwrap_or(u32::MAX);
            if attempt > policy.max_restarts {
                shared.fail(format!(
                    "crashed {attempt} times within {}s; last: {reason}",
                    policy.window.as_secs()
                ));
                return;
            }
            let delay = policy.backoff(attempt);
            shared.update(|s| {
                s.state = PluginState::Restarting { attempt };
                s.pid = None;
            });
            shared.emit(PluginEventKind::Restarting {
                attempt,
                after_ms: u64::try_from(delay.as_millis()).unwrap_or(u64::MAX),
            });
            let started = tokio::select! {
                () = stop_requested(&mut stop) => { shared.stopped(); return; }
                r = async {
                    tokio::time::sleep(delay).await;
                    launch(&spec, &vett_version, &shared).await
                } => r,
            };
            match started {
                Ok(l) if same_methods(&l.methods, &expected) => {
                    shared.update(|s| s.restarts += 1);
                    shared.running(&l);
                    break l;
                }
                Ok(l) => {
                    l.conn.close("methods changed");
                    drop(l);
                    shared.fail(
                        "the plugin declared different methods after restarting; \
                         start it again to register them"
                            .into(),
                    );
                    return;
                }
                Err(e) => {
                    reason = e.to_string();
                    shared.crashed(&reason);
                }
            }
        };
    }
}

struct Slot {
    shared: Arc<Shared>,
    stop: watch::Sender<bool>,
    task: Mutex<Option<JoinHandle<()>>>,
    shutdown_timeout: Duration,
}

impl Drop for Slot {
    fn drop(&mut self) {
        // Aborting drops the child and its group guard: the whole group is killed.
        if let Some(t) = lock(&self.task).take() {
            t.abort();
        }
    }
}

/// Starts, supervises and stops plugins. Dropping the host kills every plugin process.
pub struct PluginHost {
    vett_version: String,
    plugins: Mutex<HashMap<String, Arc<Slot>>>,
    events: broadcast::Sender<PluginEvent>,
}

impl Default for PluginHost {
    fn default() -> Self {
        PluginHost::new(env!("CARGO_PKG_VERSION"))
    }
}

impl std::fmt::Debug for PluginHost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PluginHost")
            .field("vett_version", &self.vett_version)
            .field("plugins", &lock(&self.plugins).keys().collect::<Vec<_>>())
            .finish_non_exhaustive()
    }
}

impl PluginHost {
    /// A host that reports `vett_version` to plugins at `initialize`.
    pub fn new(vett_version: impl Into<String>) -> Self {
        PluginHost {
            vett_version: vett_version.into(),
            plugins: Mutex::new(HashMap::new()),
            events: broadcast::channel(EVENT_BUFFER).0,
        }
    }

    /// Every state change of every plugin from now on. A subscriber that falls more than
    /// 256 events behind gets `RecvError::Lagged` and continues with newer events.
    pub fn subscribe(&self) -> broadcast::Receiver<PluginEvent> {
        self.events.subscribe()
    }

    /// Starts a plugin and returns its methods as primitives to merge with
    /// [`vett_engine::Registry::with_dynamic`]. Each requires `plugin` plus the caps the method
    /// declares. On failure the plugin is left in the `Failed` state with the reason.
    ///
    /// Must be called inside a Tokio runtime.
    pub async fn start(&self, spec: PluginSpec) -> Result<Vec<DynPrimitive>, PluginError> {
        if !valid_ident(&spec.name) {
            return Err(PluginError::BadName(spec.name));
        }
        if spec.argv.is_empty() || spec.argv[0].is_empty() {
            return Err(PluginError::EmptyCommand(spec.name));
        }
        if !spec.max_caps.contains(Caps::PLUGIN) {
            return Err(PluginError::Denied(spec.name));
        }
        let shared = Arc::new(Shared {
            name: Arc::from(spec.name.as_str()),
            conn: RwLock::new(None),
            status: Mutex::new(StatusInner {
                state: PluginState::Starting,
                version: None,
                pid: None,
                restarts: 0,
                last_error: None,
            }),
            stderr: StderrRing {
                lines: Mutex::new(VecDeque::new()),
                cap: spec.config.stderr_lines,
            },
            call_timeout: spec.config.call_timeout,
            events: self.events.clone(),
        });
        let (stop_tx, stop_rx) = watch::channel(false);
        let slot = Arc::new(Slot {
            shared: Arc::clone(&shared),
            stop: stop_tx,
            task: Mutex::new(None),
            shutdown_timeout: spec.config.shutdown_timeout,
        });
        {
            let mut plugins = lock(&self.plugins);
            if let Some(old) = plugins.get(&spec.name)
                && !matches!(
                    old.shared.state(),
                    PluginState::Failed | PluginState::Stopped
                )
            {
                return Err(PluginError::AlreadyRunning(spec.name));
            }
            plugins.insert(spec.name.clone(), Arc::clone(&slot));
        }
        let launched = match launch(&spec, &self.vett_version, &shared).await {
            Ok(l) => l,
            Err(e) => {
                shared.fail(e.to_string());
                return Err(e);
            }
        };
        let handler: Arc<dyn DynHandler> = Arc::new(PluginHandler {
            shared: Arc::clone(&shared),
        });
        let prims = launched
            .methods
            .iter()
            .map(|m| DynPrimitive {
                full: format!("plugin.{}.{}", spec.name, m.name),
                method: m.name.clone(),
                doc: m.doc.clone(),
                caps: m.caps | Caps::PLUGIN,
                effect: m.effect,
                args_type: m.args_type.clone(),
                ret_type: m.ret_type.clone(),
                handler: Arc::clone(&handler),
            })
            .collect();
        // Running before the task is spawned so the caller sees it as soon as `start` returns.
        shared.running(&launched);
        let task = tokio::spawn(supervise(
            shared,
            spec,
            self.vett_version.clone(),
            launched,
            stop_rx,
        ));
        *lock(&slot.task) = Some(task);
        Ok(prims)
    }

    /// Stops a plugin: `shutdown`, `exit`, then a kill after the deadline. Its primitives
    /// fail with `Unavailable` afterwards; drop them with
    /// [`vett_engine::Registry::without_plugin`].
    pub async fn stop(&self, name: &str) -> Result<(), PluginError> {
        let slot = lock(&self.plugins)
            .get(name)
            .cloned()
            .ok_or_else(|| PluginError::NotFound(name.to_owned()))?;
        slot.stop.send_replace(true);
        let task = lock(&slot.task).take();
        if let Some(mut t) = task {
            // The supervisor kills after `shutdown_timeout`; this bound only guards bugs.
            let bound = slot.shutdown_timeout * 2 + Duration::from_secs(1);
            if tokio::time::timeout(bound, &mut t).await.is_err() {
                t.abort();
            }
        }
        slot.shared.stopped();
        Ok(())
    }

    /// Stops every plugin.
    pub async fn stop_all(&self) {
        let names: Vec<String> = lock(&self.plugins).keys().cloned().collect();
        for n in names {
            let _ = self.stop(&n).await;
        }
    }

    pub fn status(&self, name: &str) -> Option<PluginStatus> {
        lock(&self.plugins).get(name).map(|s| s.shared.status())
    }

    /// Every known plugin, sorted by name.
    pub fn statuses(&self) -> Vec<PluginStatus> {
        let mut v: Vec<_> = lock(&self.plugins)
            .values()
            .map(|s| s.shared.status())
            .collect();
        v.sort_by(|a, b| a.name.cmp(&b.name));
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_doubles_and_caps() {
        let p = RestartPolicy {
            base_backoff: Duration::from_millis(100),
            max_backoff: Duration::from_secs(1),
            max_restarts: 10,
            window: Duration::from_secs(60),
        };
        let got: Vec<u128> = (1..=6).map(|a| p.backoff(a).as_millis()).collect();
        assert_eq!(got, [100, 200, 400, 800, 1000, 1000]);
        assert_eq!(p.backoff(0).as_millis(), 100);
        assert_eq!(p.backoff(u32::MAX), Duration::from_secs(1));
    }

    #[test]
    fn stderr_ring_keeps_the_tail() {
        let r = StderrRing {
            lines: Mutex::new(VecDeque::new()),
            cap: 3,
        };
        for i in 0..5 {
            r.push(i.to_string());
        }
        assert_eq!(r.tail(), ["2", "3", "4"]);
        let none = StderrRing {
            lines: Mutex::new(VecDeque::new()),
            cap: 0,
        };
        none.push("x".into());
        assert_eq!(none.tail(), Vec::<String>::new());
    }

    #[test]
    fn closed_connections_map_to_retryable_external() {
        let e = failure_to_prim("plugin.p.m", "p", RpcFailure::Closed("gone".into()));
        assert_eq!(e.kind, vett_engine::ErrKind::External);
        assert!(e.retryable);
        let e = failure_to_prim(
            "plugin.p.m",
            "p",
            RpcFailure::Timeout(Duration::from_secs(1)),
        );
        assert_eq!(e.kind, vett_engine::ErrKind::Timeout);
        let e = failure_to_prim("plugin.p.m", "p", RpcFailure::Rejected("big".into()));
        assert_eq!(e.kind, vett_engine::ErrKind::InvalidArgs);
    }
}
