use std::fs::{self, DirBuilder, Permissions};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::Path;
use std::sync::Arc;

use anyhow::Context;
use serde_json::json;
use tokio::net::UnixListener;
use tokio::signal::unix::{SignalKind, signal};
use trd_core::event::{EventKind, NewEvent};
use trd_forge_gh::GhForge;
use trd_paths::Paths;
use trd_store_sqlite::SqliteStore;
use trd_system::{SystemClock, UuidV7Ids};
use trd_vcs_git::GitVcs;

use crate::config::Config;
use crate::listener::PeerCheckedListener;
use crate::lock::InstanceLock;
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

pub async fn run(opts: RunOptions) -> anyhow::Result<()> {
    let paths = opts.paths;
    paths
        .check_socket_len()
        .map_err(|e| anyhow::anyhow!("{e}; {}", e.hint()))?;
    // The runtime dir must exist (privately) before the lock file is created inside it.
    private_dir(&paths.runtime_dir)?;
    for dir in [&paths.data_dir, &paths.config_dir, &paths.log_dir()] {
        fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
    }

    let _lock = InstanceLock::acquire(&paths.pid_file())?;

    let socket = paths.socket();
    if socket.exists() {
        fs::remove_file(&socket)
            .with_context(|| format!("cannot remove stale socket {}", socket.display()))?;
    }
    let listener =
        UnixListener::bind(&socket).with_context(|| format!("cannot bind {}", socket.display()))?;
    fs::set_permissions(&socket, Permissions::from_mode(0o600))?;

    let config = Config::load(&paths.config_file())?;
    let ports = Ports {
        store: Arc::new(SqliteStore::open(&paths.db_file())?),
        forge: Arc::new(GhForge::new(config.tools.gh.clone())),
        vcs: Arc::new(GitVcs::new(config.tools.git.clone())),
        clock: Arc::new(SystemClock),
        ids: Arc::new(UuidV7Ids),
    };
    let state = AppState::new(ports, paths.clone(), config);
    state
        .events
        .emit(NewEvent {
            kind: EventKind::DaemonStarted,
            project: None,
            payload: json!({ "version": trd_api::VERSION, "pid": std::process::id() }),
        })
        .await?;
    tracing::info!(socket = %socket.display(), pid = std::process::id(), "trd daemon listening");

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
    let _ = fs::remove_file(&socket);
    served.context("server error")
}
