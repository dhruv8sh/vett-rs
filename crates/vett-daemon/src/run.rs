use std::fs::{self, Permissions};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Context;
use serde_json::json;
use tokio::net::UnixListener;
use tokio::signal::unix::{SignalKind, signal};
use vett_api::ErrorBody;
use vett_core::event::{EventKind, NewEvent};
use vett_forge_gh::GhForge;
use vett_paths::Paths;
use vett_store_sqlite::SqliteStore;
use vett_system::{SystemClock, UuidV7Ids};
use vett_vcs_git::{GitReleases, GitVcs};

use crate::agent::InstalledAgents;
use crate::config::{Config, ConfigError};
use crate::devices::{DeviceService, device_app};
use crate::error::startup_error_body;
use crate::listener::PeerCheckedListener;
use crate::lock::{InstanceLock, LockError};
use crate::packages::{PackageHost, PackageRuntime};
use crate::state::{AppState, Ports};

pub struct RunOptions {
    pub paths: Paths,
    /// Where packages come from ([`crate::packages::NoPackages`] for none).
    pub packages: Arc<dyn PackageHost>,
}

/// Removes the socket file when dropped, so no exit path after binding leaves it behind.
struct SocketFile(PathBuf);

impl Drop for SocketFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

struct Started {
    _lock: InstanceLock,
    listener: UnixListener,
    socket: SocketFile,
    _models_socket: SocketFile,
    _sessions_socket: SocketFile,
    state: AppState,
}

pub async fn run(opts: RunOptions) -> anyhow::Result<()> {
    let paths = opts.paths;
    let started = match start(&paths, opts.packages).await {
        Ok(started) => started,
        Err(e) => {
            record_startup_error(&paths, &e);
            return Err(e);
        }
    };
    let Started {
        _lock,
        listener,
        socket,
        _models_socket,
        _sessions_socket,
        state,
    } = started;
    tracing::info!(socket = %socket.0.display(), pid = std::process::id(), "vett daemon listening");

    let mut sigterm = signal(SignalKind::terminate())?;
    let requested = state.shutdown_requested();
    let shutdown_state = state.clone();
    let shutdown = async move {
        tokio::select! {
            _ = sigterm.recv() => {}
            _ = tokio::signal::ctrl_c() => {}
            () = requested => {}
        }
        // Ends open SSE streams so graceful shutdown can finish.
        shutdown_state.request_shutdown();
        tracing::info!("vett daemon shutting down");
        // Requests keep being served meanwhile, so clients can follow running builds and reviews.
        shutdown_state.stop_work().await;
        if let Some(s) = shutdown_state.packages.get() {
            s.stop().await;
        }
        let sessions = shutdown_state.sessions.clone();
        let _ = tokio::task::spawn_blocking(move || sessions.stop_all()).await;
    };

    let devices = DeviceService::new(
        state.paths.data_dir.join("devices"),
        device_app(state.clone()),
    );
    devices.start_if_enabled().await;
    let app = crate::app(state).merge(devices.admin_routes());
    let served = axum::serve(PeerCheckedListener::new(listener), app)
        .with_graceful_shutdown(shutdown)
        .await;
    drop(socket);
    served.context("server error")
}

/// What a daemon from this build would refuse at startup, checked without starting one or
/// changing anything: the config file, and a database schema newer than this build supports.
/// `daemon restart` runs it before it stops the running daemon.
pub fn preflight(paths: &Paths) -> Result<(), ErrorBody> {
    Config::load_user(paths)
        .map_err(|e| startup_error_body(&ConfigError(format!("{e:#}")).into()))?;
    vett_store_sqlite::check_schema(&paths.db_file()).map_err(crate::error::port_body)
}

/// Serves the agent sessions' socket.
fn start_sessions(state: &AppState, paths: &Paths) -> anyhow::Result<SocketFile> {
    let path = paths.sessions_socket();
    let listener = crate::models_server::bind(&path)
        .with_context(|| format!("cannot bind {}", path.display()))?;
    let (host, shutdown) = (state.sessions.clone(), state.shutdown.subscribe());
    tokio::spawn(crate::sessions::serve(listener, host, shutdown));
    Ok(SocketFile(path))
}

/// Loads the packages and serves the tab-model socket.
async fn start_packages(
    state: &AppState,
    paths: &Paths,
    host: Arc<dyn PackageHost>,
) -> anyhow::Result<SocketFile> {
    let path = paths.models_socket();
    let listener = crate::models_server::bind(&path)
        .with_context(|| format!("cannot bind {}", path.display()))?;
    let socket = SocketFile(path);
    let runtime = PackageRuntime::start(state, host).await;
    tokio::spawn(crate::models_server::serve(
        listener,
        runtime,
        state.shutdown.subscribe(),
    ));
    Ok(socket)
}

/// Migrates `config.toml`, creates the config files that are missing, and loads the settings.
fn prepare_config(paths: &Paths) -> anyhow::Result<Config> {
    if let Some(backup) = crate::config::migrate(paths)? {
        tracing::info!(backup = %backup.display(), "migrated config.toml to config.ron");
    }
    vett_host::files::scaffold(paths)?;
    Config::load_user(paths)
}

/// Everything that can fail before the daemon serves: the lock first, then config and
/// database, and only then the socket, so a daemon that cannot start never leaves a socket.
async fn start(paths: &Paths, packages: Arc<dyn PackageHost>) -> anyhow::Result<Started> {
    paths.check_socket_len()?;
    // The runtime dir must exist (privately) before the lock file is created inside it.
    vett_paths::ensure_private_dir(&paths.runtime_dir)?;
    for dir in [
        &paths.data_dir,
        &paths.config_dir,
        &paths.log_dir(),
        &paths.log_dir().join("builds"),
        &paths.log_dir().join("reviews"),
        &paths.data_dir.join("reviews"),
    ] {
        fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
    }

    let lock = InstanceLock::acquire(&paths.pid_file())?;
    // The previous start's error is stale now. Removed before the socket appears, so a
    // client that sees the socket never reads it; a failure below records a new one.
    let _ = fs::remove_file(paths.startup_error_file());

    let config = prepare_config(paths).map_err(|e| ConfigError(format!("{e:#}")))?;
    let store = Arc::new(SqliteStore::open(&paths.db_file())?);
    let ports = Ports {
        store: store.clone(),
        tasks: store.clone(),
        builds: store.clone(),
        reviews: store.clone(),
        state: store.clone(),
        costs: store.clone(),
        workflows: store,
        steps: None,
        agent: Arc::new(InstalledAgents(config.agents.clone())),
        runner: Arc::new(runner()),
        load: Arc::new(vett_system::SysinfoLoad::new()),
        forge: Arc::new(GhForge::new(config.tools.gh.clone())),
        vcs: Arc::new(GitVcs::new(config.tools.git.clone())),
        clock: Arc::new(SystemClock),
        ids: Arc::new(UuidV7Ids),
        inhibitor: Arc::from(vett_system::inhibit::system_inhibitor()),
        processes: Arc::new(vett_system::SysProcesses),
        notifier: Arc::from(vett_system::notify::system_notifier()),
        remotes: ssh_remotes(paths.runtime_dir.join("ssh")),
        releases: Arc::new(GitReleases::new(
            config.tools.git.clone(),
            format!("https://github.com/{}.git", vett_core::update::RELEASE_REPO),
        )),
    };
    // Before binding: an invalid `[builds]` section must not leave a socket behind.
    // `Config::load` validated it already; a `ConfigError` here still reports as `invalid`.
    let state = AppState::new(ports, paths.clone(), config)?;

    let path = paths.socket();
    if fs::symlink_metadata(&path).is_ok() {
        fs::remove_file(&path)
            .with_context(|| format!("cannot remove stale socket {}", path.display()))?;
    }
    let listener =
        UnixListener::bind(&path).with_context(|| format!("cannot bind {}", path.display()))?;
    let socket = SocketFile(path);
    fs::set_permissions(&socket.0, Permissions::from_mode(0o600))?;

    state
        .events
        .emit(NewEvent {
            kind: EventKind::DaemonStarted,
            project: None,
            payload: json!({ "version": vett_api::VERSION, "pid": std::process::id() }),
        })
        .await?;
    let leftover = state.start_builds().await?;
    if leftover > 0 {
        tracing::info!(
            leftover,
            "cancelled builds left over by the previous daemon"
        );
    }
    let recovered = state.start_reviews().await?;
    if recovered != vett_core::services::reviews::Recovered::default() {
        tracing::info!(
            requeued = recovered.requeued,
            failed = recovered.failed,
            agents_stopped = recovered.agents_stopped,
            "recovered reviews left running by the previous daemon"
        );
    }
    state.start_workflows().await?;
    state.start_keep_awake();
    state.start_notifications();
    state.start_task_sync();
    state.start_worktree_eval();
    state.start_worktree_gc();
    state.enable_self_restart();
    state.start_updates();
    let sessions_socket = start_sessions(&state, paths)?;
    let models_socket = start_packages(&state, paths, packages).await?;
    if let Err(e) = state.agent.reviewer(vett_core::agents::DEFAULT) {
        tracing::info!(%e, "agent reviews are unavailable until the agent is installed");
    }
    Ok(Started {
        _lock: lock,
        listener,
        socket,
        _models_socket: models_socket,
        _sessions_socket: sessions_socket,
        state,
    })
}

/// Leaves the reason for a failed start where an autostarting client can read it. Losing the
/// lock to a running daemon is not a failure worth reporting, so it is not recorded.
fn record_startup_error(paths: &Paths, e: &anyhow::Error) {
    if matches!(
        e.downcast_ref::<LockError>(),
        Some(LockError::AlreadyRunning { .. })
    ) {
        return;
    }
    // Only write into a runtime dir verified private (ours, 0700, not a symlink): a refused or
    // foreign dir could redirect the write through a planted symlink or spoof the message.
    if !matches!(vett_paths::check_private_dir(&paths.runtime_dir), Ok(true)) {
        return;
    }
    let body: ErrorBody = startup_error_body(e);
    let file = paths.startup_error_file();
    let tmp = file.with_extension("json.tmp");
    let Ok(text) = serde_json::to_vec(&body) else {
        return;
    };
    let _ = fs::remove_file(&tmp);
    // `create_new` refuses to follow or reuse anything already at `tmp`.
    let written = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)
        .and_then(|mut f| std::io::Write::write_all(&mut f, &text));
    if written.is_ok() {
        let _ = fs::rename(&tmp, &file);
    } else {
        let _ = fs::remove_file(&tmp);
    }
}

/// Runs builds here. A `vett` they call is this one, not another build of it.
fn runner() -> vett_build::LocalRunner {
    let exe = std::env::current_exe().ok();
    match exe.as_deref().and_then(std::path::Path::parent) {
        Some(dir) => vett_build::LocalRunner::finding(dir),
        None => vett_build::LocalRunner::new(),
    }
}

/// Remote runners over SSH, their control sockets in `control_dir`.
fn ssh_remotes(control_dir: std::path::PathBuf) -> crate::state::RemoteFactory {
    Arc::new(move |name, remote| {
        let runner = vett_build::SshRemoteRunner::new(remote.ssh_host(name, &control_dir))?;
        Ok(Arc::new(runner) as Arc<dyn vett_core::ports::RemoteBuildRunner>)
    })
}
