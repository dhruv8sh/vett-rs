//! `vett api stubs`: Luau type declarations for every primitive.

use std::path::PathBuf;

use serde::Serialize;
use vett_api::ErrorBody;

use super::CmdResult;
use crate::cli::ApiCommand;
use crate::ctx::Ctx;
use crate::output;

pub fn run(ctx: &Ctx, command: ApiCommand) -> CmdResult {
    match command {
        ApiCommand::Stubs { output } => stubs(ctx, output),
    }
}

/// The declarations, built from this binary's registry: no daemon needed.
pub fn declarations() -> Result<String, ErrorBody> {
    let reg = vett_daemon::prims::registry()
        .map_err(|e| ErrorBody::internal(format!("the primitive registry is invalid: {e}")))?;
    Ok(vett_engine::stubs::luau_declarations(&reg))
}

#[derive(Serialize)]
struct Written {
    path: String,
    bytes: usize,
}

fn stubs(ctx: &Ctx, path: Option<PathBuf>) -> CmdResult {
    let text = declarations()?;
    let Some(path) = path else {
        if ctx.json {
            output::print_json(&serde_json::json!({ "stubs": text }));
        } else {
            output::emit_raw(&text);
        }
        return Ok(());
    };
    std::fs::write(&path, &text)
        .map_err(|e| ErrorBody::internal(format!("cannot write {}: {e}", path.display())))?;
    let w = Written {
        path: path.display().to_string(),
        bytes: text.len(),
    };
    if ctx.json {
        output::print_json(&w);
    } else {
        out!("Wrote {} ({} bytes).", w.path, w.bytes);
    }
    Ok(())
}
