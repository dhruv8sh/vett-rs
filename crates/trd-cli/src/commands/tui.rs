use std::io::IsTerminal;

use trd_api::{ErrorBody, ErrorCode, StatusDto, routes};

use super::CmdResult;
use crate::ctx::Ctx;

/// `trd tui` (and bare `trd` on a terminal). Starts the daemon once, the way every command
/// does, then hands the TUI a client that never starts it: a daemon the user stops from
/// another terminal stays stopped, and the TUI shows it as disconnected.
pub async fn run(ctx: &Ctx) -> CmdResult {
    if ctx.json {
        return Err(ErrorBody::new(
            ErrorCode::Usage,
            "`trd tui` is interactive and has no --json output",
        )
        .with_hint("use `trd status --json`, `trd review list --json` and the like in scripts"));
    }
    if !(std::io::stdin().is_terminal() && std::io::stdout().is_terminal()) {
        return Err(ErrorBody::new(
            ErrorCode::Usage,
            "`trd tui` needs a terminal: stdin and stdout must be TTYs",
        )
        .with_hint("run it in an interactive terminal; scripts can use the other trd commands"));
    }
    ctx.client.get::<StatusDto>(routes::STATUS).await?;
    // Replace a daemon left by an older trd now, not after the TUI closes; then start the
    // matching one if it was stopped.
    crate::version::check(ctx).await;
    ctx.client.get::<StatusDto>(routes::STATUS).await?;
    trd_tui::run(ctx.plain_client.clone())
        .await
        .map_err(|e| ErrorBody::internal(format!("the terminal UI failed: {e:#}")))
}
