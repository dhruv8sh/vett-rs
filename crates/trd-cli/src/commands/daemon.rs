use std::time::{Duration, Instant};

use trd_api::{HealthDto, StopDto, routes};
use trd_client::ClientError;
use trd_daemon::RunOptions;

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
                out!("trd daemon running (pid {})", health.pid);
            }
            Ok(())
        }
        (None, false) => foreground(ctx).await,
    }
}

async fn foreground(ctx: &Ctx) -> CmdResult {
    let filter = tracing_subscriber::EnvFilter::try_from_env("TRD_LOG")
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .try_init();
    trd_daemon::run(RunOptions {
        paths: ctx.paths.clone(),
    })
    .await
    .map_err(|e| trd_daemon::startup_error_body(&e))
}

async fn stop(ctx: &Ctx) -> CmdResult {
    let stopped = match ctx
        .plain_client
        .post_empty::<serde_json::Value>(routes::SHUTDOWN)
        .await
    {
        Ok(_) => true,
        Err(ClientError::DaemonUnavailable { .. }) => false,
        Err(e) => return Err(e.into()),
    };
    if stopped {
        let socket = ctx.paths.socket();
        let deadline = Instant::now() + Duration::from_secs(5);
        while socket.exists() && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
    if ctx.json {
        output::print_json(&StopDto { stopped });
    } else if stopped {
        out!("trd daemon stopped");
    } else {
        out!("trd daemon was not running");
    }
    Ok(())
}
