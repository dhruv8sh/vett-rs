//! `vett worktree`: which agents run in which worktrees, and acting on them. Open and launch
//! run here (this process has the desktop session's environment); the daemon maps, measures,
//! prunes and cleans up.

use std::io::IsTerminal;
use std::path::{Path, PathBuf};

use vett_api::{
    AgentDto, ErrorBody, ErrorCode, GcReportDto, GcReq, PruneReportDto, PruneReq, ScopeParam,
    ScopeParams, TaskDto, TaskQuery, WorktreeMapDto, WorktreeRowDto, routes,
};
use vett_daemon::config::Config;
use vett_launch::Mode;
use vett_launch::launcher::LaunchInput;

use super::{CmdResult, apps, cwd};
use crate::cli::{LaunchArgs, WorktreeCommand};
use crate::ctx::Ctx;
use crate::output;

pub async fn run(ctx: &Ctx, command: WorktreeCommand) -> CmdResult {
    match command {
        WorktreeCommand::List {
            idle,
            suggested,
            current,
            project,
        } => list(ctx, idle, suggested, current, &project).await,
        WorktreeCommand::Open { target } => open(ctx, &target).await,
        WorktreeCommand::Launch { target, via, yes } => launch(ctx, &target, via, yes).await,
        WorktreeCommand::Du { current, project } => du(ctx, current, &project).await,
        WorktreeCommand::Gc {
            dry_run,
            yes,
            current,
        } => gc(ctx, dry_run, yes, current).await,
        WorktreeCommand::Prune {
            force,
            suggested,
            delete_branch,
            yes,
            dry_run,
            current,
        } => prune(ctx, force, suggested, delete_branch, yes, dry_run, current).await,
    }
}

fn scope(current: bool) -> Result<ScopeParams, ErrorBody> {
    Ok(ScopeParams {
        scope: if current {
            ScopeParam::Current
        } else {
            ScopeParam::All
        },
        cwd: Some(cwd()?.display().to_string()),
        projects: None,
    })
}

fn is_idle(row: &WorktreeRowDto) -> bool {
    row.agents
        .as_ref()
        .is_some_and(|a| !a.iter().any(AgentDto::is_active_agent))
}

async fn list(
    ctx: &Ctx,
    idle: bool,
    suggested: bool,
    current: bool,
    project: &[String],
) -> CmdResult {
    let projects = super::find_projects(ctx, project).await?;
    let mut map = ctx
        .client
        .worktree_map(&ScopeParams {
            projects: super::project_ids(&projects),
            ..scope(current)?
        })
        .await?;
    if idle {
        map.items.retain(is_idle);
    }
    if suggested {
        map.items
            .retain(|r| r.suggestion.as_deref() == Some("removable"));
    }
    output::worktree_map(ctx.json, &map);
    Ok(())
}

/// The row `target` names: an existing path that is a worktree, else a task slug.
fn resolve<'a>(map: &'a WorktreeMapDto, target: &str) -> Result<&'a WorktreeRowDto, ErrorBody> {
    if let Ok(path) = std::fs::canonicalize(target) {
        let found = map.items.iter().find(|r| {
            std::fs::canonicalize(&r.path).unwrap_or_else(|_| PathBuf::from(&r.path)) == path
        });
        if let Some(row) = found {
            return Ok(row);
        }
    }
    let mut by_slug = map
        .items
        .iter()
        .filter(|r| r.task.as_deref() == Some(target));
    match (by_slug.next(), by_slug.next()) {
        (Some(row), None) => Ok(row),
        (Some(_), Some(_)) => Err(ErrorBody::new(
            ErrorCode::Usage,
            format!("task `{target}` is in more than one project; use the worktree path"),
        )),
        _ => Err(ErrorBody::new(
            ErrorCode::NotFound,
            format!("`{target}` is neither a worktree path nor a task of a registered project"),
        )
        .with_hint("see `vett worktree list`")),
    }
}

async fn target_row(ctx: &Ctx, target: &str) -> Result<WorktreeRowDto, ErrorBody> {
    // Everywhere, so a path outside the current project works too.
    let map = ctx.client.worktree_map(&scope(false)?).await?;
    let row = resolve(&map, target)?.clone();
    if row.missing || !Path::new(&row.path).is_dir() {
        return Err(ErrorBody::new(
            ErrorCode::NotFound,
            format!("the worktree is missing: {}", row.path),
        )
        .with_hint("`vett worktree prune` cleans up missing worktrees"));
    }
    Ok(row)
}

async fn open(ctx: &Ctx, target: &str) -> CmdResult {
    let row = target_row(ctx, target).await?;
    let config = Config::load_user(&ctx.paths)
        .map_err(|e| ErrorBody::new(ErrorCode::Invalid, format!("{e:#}")))?;
    let settings = apps::settings(ctx, Some(&row.project)).await;
    let term = super::launch::choose_terminal(settings.as_ref(), &config)?;
    let shell = apps::shell(settings.as_ref())?;
    let name = dir_name(&row.path);
    let plan = vett_launch::shell_plan(Path::new(&row.path), &name, &shell, &term);
    spawn(&plan)?;
    if ctx.json {
        output::print_json(&serde_json::json!({ "path": row.path, "terminal": term.kind.name() }));
    } else {
        out!("Opened a {} window in {}", term.kind.name(), row.path);
    }
    Ok(())
}

fn dir_name(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map_or_else(|| path.to_string(), |n| n.to_string_lossy().into_owned())
}

fn spawn(plan: &vett_launch::Plan) -> Result<u32, ErrorBody> {
    vett_launch::spawn(plan).map_err(|e| {
        ErrorBody::new(
            ErrorCode::DependencyMissing,
            format!("cannot start {}: {e}", plan.terminal.program.display()),
        )
        .with_hint(vett_launch::terminal::TerminalError::NoneFound.hint())
    })
}

pub(super) fn confirm(question: &str, default: bool) -> bool {
    dialoguer::Confirm::new()
        .with_prompt(question)
        .default(default)
        .interact_opt()
        .ok()
        .flatten()
        .unwrap_or(false)
}

pub(super) fn has_tty() -> bool {
    std::io::stdin().is_terminal() && std::io::stderr().is_terminal()
}

async fn launch(ctx: &Ctx, target: &str, via: Option<String>, yes: bool) -> CmdResult {
    let row = target_row(ctx, target).await?;
    let busy = row
        .agents
        .as_ref()
        .is_some_and(|a| a.iter().any(AgentDto::is_active_agent));
    if busy {
        if yes || !has_tty() {
            return Err(ErrorBody::new(
                ErrorCode::Refused,
                format!("an agent is already running in {}", row.path),
            )
            .with_hint("open a shell there with `vett worktree open`"));
        }
        if !confirm(
            &format!(
                "An agent is already running in {}. Launch another?",
                row.path
            ),
            false,
        ) {
            return Err(ErrorBody::new(ErrorCode::Interrupted, "not launched"));
        }
    }
    if let Some(slug) = &row.task {
        let task: TaskDto = ctx
            .client
            .get_query(
                &routes::task(slug),
                &TaskQuery {
                    project: Some(row.project.clone()),
                },
            )
            .await?;
        let opts = LaunchArgs {
            yes: yes || busy,
            via,
            ..LaunchArgs::default()
        };
        return super::launch::run(ctx, &task, Some(row.project.clone()), opts).await;
    }
    launch_plain(ctx, &row, via, yes || busy).await
}

/// Opens a launcher without a prompt in a worktree that belongs to no task.
async fn launch_plain(
    ctx: &Ctx,
    row: &WorktreeRowDto,
    via: Option<String>,
    yes: bool,
) -> CmdResult {
    let config = Config::load_user(&ctx.paths)
        .map_err(|e| ErrorBody::new(ErrorCode::Invalid, format!("{e:#}")))?;
    let settings = apps::settings(ctx, Some(&row.project)).await;
    let launcher_id = super::launch::resolve_launcher_id(
        &LaunchArgs {
            via,
            ..LaunchArgs::default()
        },
        settings.as_ref(),
    )?;
    let registry = vett_launch::launchers::default_registry();
    let launcher = registry
        .get(&launcher_id)
        .map_err(|e| super::launch::launch_error(&e))?;
    let env = super::launch::build_env(settings.as_ref(), &config);

    let name = dir_name(&row.path);
    let mode = Mode::Default;
    let input = LaunchInput {
        task: name,
        worktree: PathBuf::from(&row.path),
        workspace: None,
        prompt: String::new(),
        attached: Vec::new(),
        mode,
        effort: None,
        model: None,
        persona: None,
        note: None,
        env,
    };
    let prepared = launcher
        .prepare(&input)
        .map_err(|e| super::launch::launch_error(&e))?;

    vett_launch::confirmations(mode, has_tty(), yes, false)
        .map_err(|m| ErrorBody::new(ErrorCode::Usage, m))
        .and_then(|asks| {
            if asks.launch && !confirm(&format!("Open {} in {}?", launcher.id(), row.path), true) {
                Err(ErrorBody::new(ErrorCode::Interrupted, "not launched"))
            } else {
                Ok(())
            }
        })?;

    let to = vett_view::Hosting {
        sessions: ctx.client.sessions(),
        title: dir_name(&row.path),
        task: None,
        project: Some(row.project.clone()),
        windows: true,
    };
    let (outcome, session) = super::launch::execute_prepared(ctx, prepared, to).await?;
    if ctx.json {
        output::print_json(&serde_json::json!({
            "path": row.path,
            "launcher": outcome.launcher,
            "target": outcome.target,
            "terminal": outcome.target,
            "pid": outcome.pid,
            "session": session,
        }));
    } else {
        out!(
            "Launched {} in {}: {}",
            outcome.launcher,
            outcome.target,
            row.path
        );
    }
    Ok(())
}

#[allow(clippy::fn_params_excessive_bools)]
async fn prune(
    ctx: &Ctx,
    force: bool,
    suggested: bool,
    mut delete_branch: bool,
    yes: bool,
    dry_run: bool,
    current: bool,
) -> CmdResult {
    let ScopeParams { scope, cwd, .. } = scope(current)?;
    let mut req = PruneReq {
        scope,
        cwd,
        force,
        dry_run: true,
        only: None,
        suggested,
        delete_branch,
    };
    let preview = ctx.client.worktree_prune(&req).await?;
    if dry_run {
        report(ctx.json, &preview, true, suggested);
        return Ok(());
    }
    if preview.removed.is_empty() {
        report(ctx.json, &preview, false, suggested);
        return Ok(());
    }
    if !yes {
        if ctx.json || !has_tty() {
            return Err(ErrorBody::new(
                ErrorCode::Refused,
                "nothing removed: the removal was not confirmed",
            )
            .with_hint("pass --yes, or --dry-run to only list"));
        }
        report(false, &preview, true, suggested);
        let what = if suggested {
            "suggested worktree(s)"
        } else {
            "worktree(s)"
        };
        if !confirm(&format!("Remove {} {what}?", preview.removed.len()), false) {
            return Err(ErrorBody::new(ErrorCode::Interrupted, "nothing removed"));
        }
        if suggested
            && !delete_branch
            && preview.items.iter().any(|i| i.branch.is_some())
            && confirm("Also delete their local branch(es)?", false)
        {
            delete_branch = true;
        }
    }
    req.dry_run = false;
    req.delete_branch = delete_branch;
    req.only = Some(preview.removed.clone());
    let done = ctx.client.worktree_prune(&req).await?;
    report(ctx.json, &done, false, suggested);
    if !done.failed.is_empty() {
        output::set_exit_code(ErrorCode::Internal.exit_code());
    }
    Ok(())
}

fn report(json: bool, r: &PruneReportDto, would: bool, suggested: bool) {
    if json {
        return output::print_json(r);
    }
    let verb = if would { "would remove" } else { "removed" };
    if r.items.is_empty() {
        for p in &r.removed {
            out!("{verb}  {p}");
        }
    } else {
        for item in &r.items {
            match &item.reason {
                Some(reason) => out!("{verb}  {} ({reason})", item.path),
                None => out!("{verb}  {}", item.path),
            }
        }
    }
    for s in &r.skipped {
        out!("skipped  {} ({})", s.path, s.reason);
    }
    for f in &r.failed {
        out!("failed   {}: {}", f.path, f.error.message);
    }
    if !r.branches_deleted.is_empty() {
        out!(
            "Deleted local branch(es): {}",
            r.branches_deleted.join(", ")
        );
    }
    if !r.tasks_done.is_empty() {
        out!("Marked task(s) done: {}", r.tasks_done.join(", "));
    }
    if r.removed.is_empty() && r.skipped.is_empty() && r.failed.is_empty() {
        if suggested {
            out!("No suggested worktrees to remove.");
        } else {
            out!("No idle worktrees to remove.");
        }
    } else if !suggested && !r.skipped.is_empty() {
        out!("Worktrees with local changes are kept; --force removes them too.");
    }
}

async fn du(ctx: &Ctx, current: bool, project: &[String]) -> CmdResult {
    let projects = super::find_projects(ctx, project).await?;
    let list = ctx
        .client
        .worktree_du(&ScopeParams {
            projects: super::project_ids(&projects),
            ..scope(current)?
        })
        .await?;
    output::worktree_du(ctx.json, &list);
    Ok(())
}

async fn gc(ctx: &Ctx, dry_run: bool, yes: bool, current: bool) -> CmdResult {
    let ScopeParams { scope, cwd, .. } = scope(current)?;
    let mut req = GcReq {
        scope,
        cwd,
        dry_run: true,
        only: None,
    };
    let preview = ctx.client.worktree_gc(&req).await?;
    if dry_run || preview.actions.is_empty() {
        gc_report(ctx.json, &preview, true);
        return Ok(());
    }
    if !yes {
        if ctx.json || !has_tty() {
            return Err(ErrorBody::new(
                ErrorCode::Refused,
                "nothing changed: the cleanup was not confirmed",
            )
            .with_hint("pass --yes, or --dry-run to only list"));
        }
        gc_report(false, &preview, true);
        if !confirm(
            &format!("Clean up {} worktree(s)?", preview.actions.len()),
            false,
        ) {
            return Err(ErrorBody::new(ErrorCode::Interrupted, "nothing changed"));
        }
    }
    req.dry_run = false;
    req.only = Some(preview.actions.iter().map(|a| a.path.clone()).collect());
    let done = ctx.client.worktree_gc(&req).await?;
    gc_report(ctx.json, &done, false);
    if !done.failed.is_empty() {
        output::set_exit_code(ErrorCode::Internal.exit_code());
    }
    Ok(())
}

fn gc_report(json: bool, r: &GcReportDto, would: bool) {
    use vett_api::units::human_bytes;
    if json {
        return output::print_json(r);
    }
    let mut freed = 0u64;
    for a in &r.actions {
        let verb = match (a.action.as_str(), would) {
            ("remove", true) => "would remove     ",
            ("remove", false) => "removed          ",
            (_, true) => "would clean build",
            (_, false) => "cleaned build    ",
        };
        freed = freed.saturating_add(a.bytes);
        out!(
            "{verb}  {}  ({}; {})",
            a.path,
            human_bytes(a.bytes),
            a.reason
        );
    }
    for k in &r.kept {
        out!("kept               {}  ({})", k.path, k.reason);
    }
    for f in &r.failed {
        out!("failed             {}: {}", f.path, f.error.message);
    }
    if r.actions.is_empty() && r.kept.is_empty() && r.failed.is_empty() {
        out!(
            "Nothing to clean up. The policy is set with `vett config set worktree.gc.remove_after_days <days>` and `worktree.gc.clean_build_after_days`."
        );
    } else if !r.actions.is_empty() {
        let verb = if would { "would free" } else { "freed" };
        out!("{} {verb}.", human_bytes(freed));
    }
}
