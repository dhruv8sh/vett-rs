use std::time::{Duration, Instant};

use vett_api::{ErrorBody, ErrorCode, HealthDto, StopDto, routes};
use vett_client::ClientError;
use vett_daemon::{RunOptions, lock};

use super::CmdResult;
use crate::cli::{DaemonArgs, DaemonCommand};
use crate::ctx::Ctx;
use crate::output;

pub async fn run(ctx: &Ctx, args: DaemonArgs) -> CmdResult {
    match (args.command, args.detach) {
        (Some(DaemonCommand::Stop), _) => stop(ctx).await,
        (None, true) => {
            let health: HealthDto = ctx.client.get(routes::HEALTH).await?;
            if ctx.json {
                output::print_json(&health);
            } else {
                out!("vett daemon running (pid {})", health.pid);
            }
            Ok(())
        }
        (None, false) => foreground(ctx).await,
    }
}

async fn foreground(ctx: &Ctx) -> CmdResult {
    let filter = tracing_subscriber::EnvFilter::try_from_env("VETT_LOG")
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .try_init();
    vett_daemon::run(RunOptions {
        paths: ctx.paths.clone(),
    })
    .await
    .map_err(|e| vett_daemon::startup_error_body(&e))
}

/// How long `daemon stop` waits for the shutdown request to be answered.
pub const STOP_REQUEST_TIMEOUT: Duration = Duration::from_secs(2);
/// How long it waits for the daemon to exit, after asking and again after SIGTERM. The daemon
/// gives running builds `[builds] stop_grace_secs` (default 30) to stop, then kills them
/// (5 s) and finishes up (2 s): 37 s worst case with the default. This covers that plus
/// margin; the CLI does not read the daemon's config.
const STOP_WAIT: Duration = Duration::from_secs(45);

/// Asks the daemon to shut down. If it does not answer or does not exit, and it still holds
/// the instance lock, sends it SIGTERM (and SIGCONT). "Stopped" means the process released
/// the lock, which it does only by exiting.
async fn stop(ctx: &Ctx) -> CmdResult {
    let pid_file = ctx.paths.pid_file();
    let client = ctx
        .plain_client
        .clone()
        .with_timeouts(STOP_REQUEST_TIMEOUT, STOP_REQUEST_TIMEOUT);
    let asked = match client
        .post_empty::<serde_json::Value>(routes::SHUTDOWN)
        .await
    {
        Ok(_) => true,
        Err(ClientError::DaemonUnavailable { .. }) => false,
        Err(e) => return Err(e.into()),
    };
    let stopped = if asked && exited(&pid_file).await {
        true
    } else if let Some(pid) = lock::holder_pid(&pid_file) {
        lock::terminate(pid).map_err(|e| {
            ErrorBody::internal(format!("cannot signal the vett daemon (pid {pid}): {e}"))
        })?;
        if !exited(&pid_file).await {
            return Err(ErrorBody::new(
                ErrorCode::Unavailable,
                format!(
                    "the vett daemon (pid {pid}) did not stop within {}s",
                    STOP_WAIT.as_secs()
                ),
            )
            .with_hint(format!("kill it with `kill -9 {pid}`")));
        }
        true
    } else {
        // Nothing holds the lock: either no daemon was running, or it exited just now.
        asked
    };
    if ctx.json {
        output::print_json(&StopDto { stopped });
    } else if stopped {
        out!("vett daemon stopped");
    } else {
        out!("vett daemon was not running");
    }
    Ok(())
}

/// Waits up to [`STOP_WAIT`] for the daemon to release its instance lock.
async fn exited(pid_file: &std::path::Path) -> bool {
    wait_for_exit(pid_file, STOP_WAIT).await
}

/// Waits up to `limit` for the daemon to release its instance lock (i.e. to have exited).
pub async fn wait_for_exit(pid_file: &std::path::Path, limit: Duration) -> bool {
    let deadline = Instant::now() + limit;
    loop {
        if lock::holder_pid(pid_file).is_none() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}
