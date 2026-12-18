//! `vett capture`: find and open the bug bundles written by `!` in the TUI/GUI.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{Value, json};
use vett_api::{ErrorBody, ErrorCode};

use super::CmdResult;
use crate::cli::CaptureCommand;
use crate::ctx::Ctx;
use crate::output;

use vett_client::trace::{CaptureSummary as Entry, human_size, human_time, scan_captures};

/// All readable bundles in `dir`, newest first. Unreadable files warn on stderr.
fn scan(dir: &Path) -> Vec<Entry> {
    let (entries, skipped) = scan_captures(dir);
    for (path, why) in skipped {
        eprintln!("warning: skipping {}: {why}", path.display());
    }
    entries
}

fn not_found(dir: &Path) -> ErrorBody {
    ErrorBody::new(
        ErrorCode::NotFound,
        format!("no captures in {}", dir.display()),
    )
    .with_hint("press `!` in the TUI or GUI to capture a bug bundle")
}

/// Resolves a file name, `capture-<ms>` stem, or 1-based index to a bundle path.
fn resolve(dir: &Path, target: Option<&str>) -> Result<PathBuf, ErrorBody> {
    let Some(target) = target else {
        return scan(dir)
            .into_iter()
            .next()
            .map(|e| e.path)
            .ok_or_else(|| not_found(dir));
    };
    if let Ok(index) = target.parse::<usize>() {
        let entries = scan(dir);
        return index
            .checked_sub(1)
            .and_then(|i| entries.into_iter().nth(i))
            .map(|e| e.path)
            .ok_or_else(|| {
                ErrorBody::new(
                    ErrorCode::NotFound,
                    format!("no capture at index {index} (see `vett capture list`)"),
                )
            });
    }
    if target.contains('/') || target.contains('\\') || target.contains("..") {
        return Err(ErrorBody::new(
            ErrorCode::Usage,
            format!("`{target}` must be a capture file name, not a path"),
        ));
    }
    let name = if Path::new(target).extension().is_some_and(|e| e == "json") {
        target.to_string()
    } else {
        format!("{target}.json")
    };
    let path = dir.join(&name);
    if path.is_file() {
        Ok(path)
    } else {
        Err(ErrorBody::new(
            ErrorCode::NotFound,
            format!("no capture named `{name}` in {}", dir.display()),
        ))
    }
}

fn list(ctx: &Ctx, dir: &Path, limit: usize) {
    let entries: Vec<Entry> = scan(dir).into_iter().take(limit).collect();
    if ctx.json {
        output::print_json(&entries);
        return;
    }
    if entries.is_empty() {
        out!("No captures yet in {}.", dir.display());
        return;
    }
    let mut table = output::table(&[
        "#", "FILE", "CREATED", "SURFACE", "NOTE", "TAB", "EVENTS", "SIZE",
    ]);
    for (i, e) in entries.iter().enumerate() {
        table.add_row(vec![
            (i + 1).to_string(),
            e.name.clone(),
            e.created.clone(),
            e.surface.clone(),
            output::truncate(e.note.as_deref().unwrap_or("-"), 40),
            e.active_tab.clone().unwrap_or_else(|| "-".into()),
            e.events.to_string(),
            human_size(e.size_bytes),
        ]);
    }
    out!("{table}");
}

fn last(ctx: &Ctx, dir: &Path, path_only: bool) -> CmdResult {
    let path = resolve(dir, None)?;
    if path_only {
        out!("{}", path.display());
        return Ok(());
    }
    let text = std::fs::read_to_string(&path)
        .map_err(|e| ErrorBody::internal(format!("cannot read {}: {e}", path.display())))?;
    let v: Value = serde_json::from_str(&text).map_err(|e| {
        ErrorBody::new(
            ErrorCode::Invalid,
            format!("{} is not valid JSON: {e}", path.display()),
        )
    })?;
    let mut kinds: BTreeMap<String, usize> = BTreeMap::new();
    for ev in v["events"].as_array().into_iter().flatten() {
        let kind = ev["kind"].as_str().unwrap_or("unknown");
        *kinds.entry(kind.to_string()).or_default() += 1;
    }
    let created_ms = v["created_at_ms"].as_u64().unwrap_or(0);
    let summary = json!({
        "path": path,
        "created_at_ms": created_ms,
        "created": human_time(created_ms),
        "note": v["note"],
        "surface": v["surface"],
        "active_tab": v["active_tab"],
        "event_counts": kinds,
        "state_summary": v["state_summary"],
    });
    if ctx.json {
        output::print_json(&summary);
        return Ok(());
    }
    let s = |k: &str| v[k].as_str().unwrap_or("-").to_string();
    out!("path:       {}", path.display());
    out!("created:    {}", human_time(created_ms));
    out!("note:       {}", s("note"));
    out!("surface:    {}", s("surface"));
    out!("active tab: {}", s("active_tab"));
    let counts: Vec<String> = kinds.iter().map(|(k, n)| format!("{k}={n}")).collect();
    out!("events:     {}", counts.join(" "));
    if !v["state_summary"].is_null() {
        out!(
            "state:      {}",
            serde_json::to_string(&v["state_summary"]).unwrap_or_default()
        );
    }
    Ok(())
}

fn open(ctx: &Ctx, dir: &Path, target: Option<&str>, reveal: bool, dry_run: bool) -> CmdResult {
    let path = resolve(dir, target)?;
    let mut argv: Vec<String> = vec![vett_launch::apps::default_browser().to_string()];
    if reveal && cfg!(target_os = "macos") {
        argv.push("-R".into());
    }
    argv.push(path.to_string_lossy().into_owned());
    if dry_run {
        out!("{}", argv.join(" "));
        return Ok(());
    }
    let status = Command::new(&argv[0]).args(&argv[1..]).status();
    match status {
        Ok(s) if s.success() => {}
        Ok(s) => eprintln!("warning: `{}` exited with {s}", argv[0]),
        Err(e) => eprintln!("warning: cannot run `{}`: {e}", argv[0]),
    }
    if ctx.json {
        output::print_json(&json!({ "path": path }));
    } else {
        out!("{}", path.display());
    }
    Ok(())
}

/// A bundle path for `repro`: an existing file, `last`, or anything [`resolve`] accepts.
fn resolve_repro(dir: &Path, target: &str) -> Result<PathBuf, ErrorBody> {
    let as_path = Path::new(target);
    if as_path.is_file() {
        return Ok(as_path.to_path_buf());
    }
    resolve(dir, (target != "last").then_some(target))
}

fn step_lines(steps: &[vett_api::trace::steps::ReproStep]) -> Vec<String> {
    use vett_api::trace::steps::ReproStep as S;
    steps
        .iter()
        .map(|s| match s {
            S::OpenTab { id, .. } => format!("open tab {id}"),
            S::Key(k) => format!("press {k}"),
            S::Text { field, shape } => format!("type into {field}: {shape}"),
            S::Unreplayable(w) => format!("({w})"),
        })
        .collect()
}

fn repro(ctx: &Ctx, dir: &Path, target: &str, expect: Option<&str>, minimize: bool) -> CmdResult {
    use vett_tui::repro::{load_bundle, minimize as shrink, plan_from_bundle, replay, to_script};
    let path = resolve_repro(dir, target)?;
    let bundle = load_bundle(&path).map_err(|e| ErrorBody::new(ErrorCode::Invalid, e))?;
    let plan = plan_from_bundle(&bundle);
    let verdict = replay(&plan.tabs, &plan.steps, expect);
    let minimal = match (&verdict, minimize) {
        (Some(v), true) => Some(shrink(&plan.tabs, &plan.steps, expect, &v.oracle)),
        _ => None,
    };
    let shown = minimal.as_deref().unwrap_or(&plan.steps);
    let script = to_script(shown, expect);
    if ctx.json {
        output::print_json(&json!({
            "path": path,
            "reported_steps": bundle.steps,
            "replayed_steps": step_lines(&plan.steps),
            "skipped": plan.skipped,
            "oracle": verdict.as_ref().map(|v| json!({
                "name": v.oracle.name(), "detail": v.detail, "at_step": v.at_step,
            })),
            "minimal_steps": minimal.as_ref().map(|m| step_lines(m)),
            "script": script,
        }));
        return Ok(());
    }
    out!("bundle: {}", path.display());
    if !bundle.steps.is_empty() {
        out!("steps recorded in the bundle:");
        for (i, s) in bundle.steps.iter().enumerate() {
            out!("  {}. {s}", i + 1);
        }
    }
    out!(
        "replaying {} step(s) on synthetic fixture data (no real PR/worktree data is in a bundle)",
        plan.steps.len()
    );
    // Collapse runs of the same reason (an old bundle has one per keystroke).
    let mut i = 0;
    while i < plan.skipped.len() {
        let s = &plan.skipped[i];
        let n = plan.skipped[i..].iter().take_while(|x| *x == s).count();
        if n > 1 {
            out!("  skipped (cannot replay): {s} x{n}");
        } else {
            out!("  skipped (cannot replay): {s}");
        }
        i += n;
    }
    match &verdict {
        None => {
            out!("no oracle fired (panic, script error, invariants, --expect).");
            out!(
                "This only means the replay did not fail on fixture data; it does not prove the bug is gone."
            );
            if minimize {
                out!("nothing to minimize.");
            }
        }
        Some(v) => {
            out!("oracle fired: {} - {}", v.oracle.name(), v.detail);
            if let Some(m) = &minimal {
                out!(
                    "minimal failing steps ({} of {}):",
                    m.len(),
                    plan.steps.len()
                );
                for (i, s) in step_lines(m).iter().enumerate() {
                    out!("  {}. {s}", i + 1);
                }
            }
            out!("script:");
            out!(
                "{}",
                serde_json::to_string_pretty(&script).unwrap_or_default()
            );
        }
    }
    Ok(())
}

pub fn run(ctx: &Ctx, command: CaptureCommand) -> CmdResult {
    let dir = ctx.paths.captures_dir();
    match command {
        CaptureCommand::List { limit } => {
            list(ctx, &dir, limit);
            Ok(())
        }
        CaptureCommand::Last { path_only } => last(ctx, &dir, path_only),
        CaptureCommand::Open {
            target,
            reveal,
            dry_run,
        } => open(ctx, &dir, target.as_deref(), reveal, dry_run),
        CaptureCommand::Repro {
            target,
            expect,
            minimize,
        } => repro(ctx, &dir, &target, expect.as_deref(), minimize),
        CaptureCommand::Dir => {
            if ctx.json {
                output::print_json(&json!({ "path": dir }));
            } else {
                out!("{}", dir.display());
            }
            Ok(())
        }
    }
}
