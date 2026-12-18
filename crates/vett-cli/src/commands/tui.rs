use std::io::IsTerminal;

use vett_api::{ErrorBody, ErrorCode, StatusDto, routes};
use vett_client::TraceTap;

use super::CmdResult;
use crate::cli::LaunchUiArgs;
use crate::ctx::Ctx;
use crate::output;

/// `vett tui` (and bare `vett` on a terminal). Starts the daemon once, the way every command
/// does, then hands the TUI a client that never starts it: a daemon the user stops from
/// another terminal stays stopped, and the TUI shows it as disconnected.
pub async fn run(ctx: &Ctx, args: LaunchUiArgs) -> CmdResult {
    let is_script = args.script.is_some();
    if ctx.json && !is_script {
        return Err(ErrorBody::new(
            ErrorCode::Usage,
            "`vett tui` is interactive and has no --json output (pass --script for automated output)",
        )
        .with_hint("use `vett status --json`, `vett review list --json` and the like in scripts"));
    }
    if !(is_script || std::io::stdin().is_terminal() && std::io::stdout().is_terminal()) {
        return Err(ErrorBody::new(
            ErrorCode::Usage,
            "`vett tui` needs a terminal: stdin and stdout must be TTYs",
        )
        .with_hint(
            "run it in an interactive terminal, or pass `--script <FILE>` to run headlessly",
        ));
    }

    let tap = TraceTap::default();
    if let Some(trace_path) = &args.trace_out {
        tap.enable_jsonl(trace_path)
            .map_err(|e| ErrorBody::internal(format!("cannot open trace file: {e}")))?;
    }
    let startup_client = ctx.client.clone().with_trace(tap.clone());
    let tui_client = ctx.plain_client.clone().with_trace(tap);

    startup_client.get::<StatusDto>(routes::STATUS).await?;
    // Replace a daemon left by an older vett now, not after the TUI closes; then start the
    // matching one if it was stopped.
    crate::version::check(ctx).await;
    startup_client.get::<StatusDto>(routes::STATUS).await?;
    // The launch form opens windows from here; a broken config file only disables that.
    let config = vett_daemon::config::Config::load(&ctx.paths.config_file()).unwrap_or_default();
    let options = vett_tui::Options {
        terminal: config.terminal.command,
        claude: config.agents.claude,
        codex: config.agents.codex,
        launchers: ctx.paths.data_dir.join("launchers"),
        embed: None,
        tabs_file: Some(ctx.paths.tabs_file()),
        captures_dir: Some(ctx.paths.captures_dir()),
        open: args.open,
        script: args.script.clone(),
    };

    if let Some(script_path) = args.script {
        let report = vett_tui::runtime::run_script(tui_client, options, &script_path)
            .await
            .map_err(|e| ErrorBody::internal(format!("the TUI script failed: {e:#}")))?;
        if ctx.json {
            output::print_json(&report);
            if !report.passed {
                output::set_exit_code(ErrorCode::Invalid.exit_code());
            }
            return Ok(());
        }
        for o in &report.outcomes {
            let mark = if o.ok { "PASS" } else { "FAIL" };
            let detail = o
                .detail
                .as_deref()
                .map_or(String::new(), |d| format!(" ({d})"));
            out!("[{mark}] #{}: {}{}", o.index, o.step, detail);
        }
        if let Some(bundle) = &report.failure_bundle {
            out!("Failure bundle saved to: {bundle}");
        }
        if !report.passed {
            return Err(ErrorBody::new(
                ErrorCode::Invalid,
                "UI script assertion failed",
            ));
        }
        return Ok(());
    }

    vett_tui::run(tui_client, options)
        .await
        .map_err(|e| ErrorBody::internal(format!("the terminal UI failed: {e:#}")))
}
