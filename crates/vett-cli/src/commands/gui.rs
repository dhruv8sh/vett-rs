use std::path::PathBuf;
use std::process::{Command, Stdio};

use vett_api::{ErrorBody, ErrorCode, StatusDto, routes};

use super::CmdResult;
use crate::ctx::Ctx;

/// `vett gui`: starts the daemon if needed, then opens `vett-gui` and returns. The desktop UI
/// is its own binary so vett does not link a windowing stack.
pub async fn run(ctx: &Ctx) -> CmdResult {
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
    Command::new(&program)
        .stdin(Stdio::null())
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
