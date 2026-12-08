//! `vett launcher`: list registered interactive launchers and their availability.

use serde::Serialize;
use vett_api::{ErrorBody, ErrorCode};
use vett_daemon::config::Config;
use vett_launch::launcher::{LauncherCapabilities, LauncherSource};

use super::{CmdResult, apps};
use crate::cli::LauncherCommand;
use crate::ctx::Ctx;
use crate::output;

#[derive(Debug, Serialize)]
struct LauncherInfo {
    id: String,
    source: LauncherSource,
    available: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    unavailable_reason: Option<String>,
    description: String,
    capabilities: LauncherCapabilities,
}

pub async fn run(ctx: &Ctx, command: LauncherCommand) -> CmdResult {
    match command {
        LauncherCommand::List => list(ctx).await,
    }
}

async fn list(ctx: &Ctx) -> CmdResult {
    let config = Config::load(&ctx.paths.config_file())
        .map_err(|e| ErrorBody::new(ErrorCode::Invalid, format!("{e:#}")))?;
    let settings = apps::settings(ctx, None).await;
    let env = super::launch::build_env(ctx, settings.as_ref(), &config);
    let registry = vett_launch::launchers::default_registry();
    let mut items = Vec::new();
    for launcher in registry.list() {
        let avail = launcher.availability(&env);
        items.push(LauncherInfo {
            id: launcher.id().to_string(),
            source: launcher.source(),
            available: avail.is_ok(),
            unavailable_reason: avail.err(),
            description: launcher.description().to_string(),
            capabilities: launcher.capabilities().clone(),
        });
    }

    if ctx.json {
        output::print_json(&serde_json::json!({ "launchers": items }));
        return Ok(());
    }

    let mut t = output::table(&["LAUNCHER", "SOURCE", "PROMPT", "STATUS", "DESCRIPTION"]);
    for item in &items {
        let source = match &item.source {
            LauncherSource::Builtin => "builtin".to_string(),
            LauncherSource::Lua { layer, .. } => format!("lua ({layer})"),
        };
        let status = match &item.unavailable_reason {
            None => "ready".to_string(),
            Some(reason) => format!("unavailable: {reason}"),
        };
        t.add_row(vec![
            item.id.clone(),
            source,
            item.capabilities.prompt_delivery.as_str().to_string(),
            status,
            item.description.clone(),
        ]);
    }
    out!("{t}");
    Ok(())
}
