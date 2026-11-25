use std::fs::{self, DirBuilder, Permissions};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Context;
use serde_json::json;
use tokio::net::UnixListener;
use tokio::signal::unix::{SignalKind, signal};
use trd_api::ErrorBody;
use trd_core::event::{EventKind, NewEvent};
use trd_forge_gh::GhForge;
use trd_paths::Paths;
use trd_store_sqlite::SqliteStore;
use trd_system::{SystemClock, UuidV7Ids};
use trd_vcs_git::GitVcs;

use crate::config::{Config, ConfigError};
use crate::error::startup_error_body;
use crate::listener::PeerCheckedListener;
use crate::lock::{InstanceLock, LockError};
use crate::state::{AppState, Ports};

pub struct RunOptions {
    pub paths: Paths,
}

fn private_dir(dir: &Path) -> anyhow::Result<()> {
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .with_context(|| format!("cannot create {}", dir.display()))?;
    fs::set_permissions(dir, Permissions::from_mode(0o700))
        .with_context(|| format!("cannot chmod {}", dir.display()))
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
    state: AppState,
}

pub async fn run(opts: RunOptions) -> anyhow::Result<()> {
    let paths = opts.paths;
    let started = match start(&paths).await {
        Ok(started) => {
            let _ = fs::remove_file(paths.startup_error_file());
            started
        }
        Err(e) => {
            record_startup_error(&paths, &e);
            return Err(e);
        }
    };
    let Started {
        _lock,
        listener,
        socket,
        state,
    } = started;
    tracing::info!(socket = %socket.0.display(), pid = std::process::id(), "trd daemon listening");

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
        tracing::info!("trd daemon shutting down");
    };

    let served = axum::serve(PeerCheckedListener::new(listener), crate::app(state))
        .with_graceful_shutdown(shutdown)
        .await;
    drop(socket);
    served.context("server error")
}

/// Everything that can fail before the daemon serves: the lock first, then config and
/// database, and only then the socket, so a daemon that cannot start never leaves a socket.
async fn start(paths: &Paths) -> anyhow::Result<Started> {
    paths.check_socket_len()?;
    // The runtime dir must exist (privately) before the lock file is created inside it.
    private_dir(&paths.runtime_dir)?;
    for dir in [&paths.data_dir, &paths.config_dir, &paths.log_dir()] {
        fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
    }

    let lock = InstanceLock::acquire(&paths.pid_file())?;

    let config = Config::load(&paths.config_file()).map_err(|e| ConfigError(format!("{e:#}")))?;
    let ports = Ports {
        store: Arc::new(SqliteStore::open(&paths.db_file())?),
        forge: Arc::new(GhForge::new(config.tools.gh.clone())),
        vcs: Arc::new(GitVcs::new(config.tools.git.clone())),
        clock: Arc::new(SystemClock),
        ids: Arc::new(UuidV7Ids),
    };

    let path = paths.socket();
    if fs::symlink_metadata(&path).is_ok() {
        fs::remove_file(&path)
            .with_context(|| format!("cannot remove stale socket {}", path.display()))?;
    }
    let listener =
        UnixListener::bind(&path).with_context(|| format!("cannot bind {}", path.display()))?;
    let socket = SocketFile(path);
    fs::set_permissions(&socket.0, Permissions::from_mode(0o600))?;

    let state = AppState::new(ports, paths.clone(), config);
    state
        .events
        .emit(NewEvent {
            kind: EventKind::DaemonStarted,
            project: None,
            payload: json!({ "version": trd_api::VERSION, "pid": std::process::id() }),
        })
        .await?;
    Ok(Started {
        _lock: lock,
        listener,
        socket,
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
    let body: ErrorBody = startup_error_body(e);
    let file = paths.startup_error_file();
    let tmp = file.with_extension("json.tmp");
    let Ok(text) = serde_json::to_vec(&body) else {
        return;
    };
    if fs::write(&tmp, text).is_ok() {
        let _ = fs::rename(&tmp, &file);
    }
}
