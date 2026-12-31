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
        (Some(DaemonCommand::Stop { force }), _) => {
            let stopped = stop(ctx, force).await?;
            if ctx.json {
                output::print_json(&StopDto { stopped });
            } else if stopped {
                out!("vett daemon stopped");
            } else {
                out!("vett daemon was not running");
            }
            Ok(())
        }
        (Some(DaemonCommand::Restart { force }), _) => {
            if !force {
                vett_daemon::preflight(&ctx.paths).map_err(refuse_restart)?;
            }
            let stopped = stop(ctx, force).await?;
            // The client starts a daemon when none is running.
            let health: HealthDto = ctx.client.get(routes::HEALTH).await?;
            if ctx.json {
                output::print_json(&serde_json::json!({
                    "stopped": stopped,
                    "pid": health.pid,
                }));
            } else {
                out!("vett daemon restarted (pid {})", health.pid);
            }
            Ok(())
        }
        (
            Some(DaemonCommand::Logs {
                lines,
                follow,
                path,
            }),
            _,
        ) => logs(ctx, lines, follow, path).await,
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
    let mut packages = vett_daemon::executables::ExecutableHost::new(ctx.paths.clone());
    if let Some(shipped) = crate::first_party::shipped() {
        packages = packages.with_first_party(shipped);
    }
    vett_daemon::run(RunOptions {
        paths: ctx.paths.clone(),
        packages: std::sync::Arc::new(packages),
    })
    .await
    .map_err(|e| vett_daemon::startup_error_body(&e))
}

/// Why this build cannot replace the running daemon, said as a refusal to: the daemon is
/// left running.
fn refuse_restart(mut body: ErrorBody) -> ErrorBody {
    let left = "the running daemon was left running; `vett daemon restart --force` stops it anyway";
    body.hint = Some(match body.hint {
        Some(hint) => format!("{hint}; {left}"),
        None => left.to_string(),
    });
    body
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
/// the lock, which it does only by exiting. A daemon with agents running in it refuses, unless
/// `force`.
async fn stop(ctx: &Ctx, force: bool) -> Result<bool, ErrorBody> {
    let pid_file = ctx.paths.pid_file();
    let client = ctx
        .plain_client
        .clone()
        .with_timeouts(STOP_REQUEST_TIMEOUT, STOP_REQUEST_TIMEOUT);
    let route = if force {
        routes::SHUTDOWN
    } else {
        routes::SHUTDOWN_UNLESS_AGENTS
    };
    let asked = match client.post_empty::<serde_json::Value>(route).await {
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
    Ok(stopped)
}

/// `vett daemon logs`: the last `lines` lines of the daemon log, then (with `follow`) what
/// is appended, until Ctrl-C. Reads the file directly: it works when the daemon is down.
async fn logs(ctx: &Ctx, lines: usize, follow: bool, path_only: bool) -> CmdResult {
    let path = ctx.paths.daemon_log();
    if path_only {
        if ctx.json {
            output::print_json(&serde_json::json!({ "path": path }));
        } else {
            out!("{}", path.display());
        }
        return Ok(());
    }
    if follow && ctx.json {
        return Err(ErrorBody::new(
            ErrorCode::Usage,
            "`--follow` prints lines as they come; it cannot be one JSON document",
        ));
    }
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && follow => Vec::new(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(ErrorBody::new(
                ErrorCode::NotFound,
                format!("no daemon log at {}", path.display()),
            )
            .with_hint("the daemon writes it once it has started in the background"));
        }
        Err(e) => {
            return Err(ErrorBody::internal(format!(
                "cannot read {}: {e}",
                path.display()
            )));
        }
    };
    let text = String::from_utf8_lossy(&bytes);
    let tail = last_lines(&text, lines);
    if ctx.json {
        output::print_json(&serde_json::json!({
            "path": path,
            "lines": tail.lines().collect::<Vec<_>>(),
        }));
        return Ok(());
    }
    output::emit_raw(tail);
    if !follow {
        return Ok(());
    }
    // In file bytes: the lossy text can be longer than the file.
    let mut offset = bytes.len();
    let ctrl_c = tokio::signal::ctrl_c();
    tokio::pin!(ctrl_c);
    loop {
        tokio::select! {
            _ = &mut ctrl_c => return Ok(()),
            () = tokio::time::sleep(Duration::from_millis(250)) => {}
        }
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        let len = bytes.len();
        // Truncated or replaced: start over from its beginning.
        if len < offset {
            offset = 0;
        }
        if len > offset {
            output::emit_raw(&String::from_utf8_lossy(&bytes[offset..]));
            offset = len;
        }
    }
}

/// The last `n` lines of `text` (all of it when it has fewer).
fn last_lines(text: &str, n: usize) -> &str {
    if n == 0 {
        return "";
    }
    let body = text.strip_suffix('\n').unwrap_or(text);
    match body.rmatch_indices('\n').nth(n - 1) {
        Some((i, _)) => &text[i + 1..],
        None => text,
    }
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

#[cfg(test)]
mod tests {
    use super::last_lines;

    #[test]
    fn last_lines_keeps_the_tail() {
        assert_eq!(last_lines("a\nb\nc\n", 2), "b\nc\n");
        assert_eq!(last_lines("a\nb\nc", 2), "b\nc");
        assert_eq!(last_lines("a\nb\n", 5), "a\nb\n");
        assert_eq!(last_lines("a\n", 0), "");
        assert_eq!(last_lines("", 3), "");
    }
}
