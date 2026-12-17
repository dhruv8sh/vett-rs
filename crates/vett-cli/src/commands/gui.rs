use std::path::PathBuf;
use std::process::{Command, Stdio};

use vett_api::{ErrorBody, ErrorCode, StatusDto, routes};

use super::CmdResult;
use crate::cli::LaunchUiArgs;
use crate::ctx::Ctx;

/// `vett gui`: starts the daemon if needed, then opens `vett-gui`.
pub async fn run(ctx: &Ctx, args: LaunchUiArgs) -> CmdResult {
    if ctx.json {
        return Err(ErrorBody::new(
            ErrorCode::Usage,
            "`vett gui` opens a window and has no --json output",
        ));
    }
    ctx.client.get::<StatusDto>(routes::STATUS).await?;
    let program = find().ok_or_else(|| {
        ErrorBody::new(ErrorCode::Usage, "vett-gui is not installed")
            .with_hint("build it with `cargo build -p vett-gui` and put it beside vett or on PATH")
    })?;
    let mut cmd = Command::new(&program);
    if let Some(open) = &args.open {
        cmd.arg("--open").arg(open);
    }
    if let Some(script) = &args.script {
        cmd.arg("--script").arg(script);
    }
    if let Some(trace_out) = &args.trace_out {
        cmd.arg("--trace-out").arg(trace_out);
    }
    if args.script.is_some() {
        let status = cmd
            .status()
            .map_err(|e| ErrorBody::internal(format!("cannot run {}: {e}", program.display())))?;
        if !status.success() {
            return Err(ErrorBody::new(
                ErrorCode::Invalid,
                format!("GUI script exited with {status}"),
            ));
        }
        return Ok(());
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| ErrorBody::internal(format!("cannot start {}: {e}", program.display())))?;
    Ok(())
}

/// `vett-gui` beside this binary, else on PATH.
fn find() -> Option<PathBuf> {
    let beside = std::env::current_exe().ok()?.with_file_name("vett-gui");
    if beside.is_file() {
        return Some(beside);
    }
    which::which("vett-gui").ok()
}
