//! `vett branch`: cleaning up local branches safely (the daemon judges and deletes).

use std::fmt::Write as _;

use vett_api::{
    BranchPruneReportDto, BranchPruneReq, BranchRefDto, ErrorBody, ErrorCode, ScopeParam,
};

use super::worktree::{confirm, has_tty};
use super::{CmdResult, cwd};
use crate::cli::BranchCommand;
use crate::ctx::Ctx;
use crate::output;

pub async fn run(ctx: &Ctx, command: BranchCommand) -> CmdResult {
    match command {
        BranchCommand::Prune {
            all,
            force,
            yes,
            dry_run,
            current,
        } => {
            let req = BranchPruneReq {
                scope: if current {
                    ScopeParam::Current
                } else {
                    ScopeParam::All
                },
                cwd: Some(cwd()?.display().to_string()),
                all,
                force,
                dry_run: true,
                only: None,
            };
            prune(ctx, req, yes, dry_run).await
        }
    }
}

async fn prune(ctx: &Ctx, mut req: BranchPruneReq, yes: bool, dry_run: bool) -> CmdResult {
    let preview = ctx.client.branch_prune(&req).await?;
    if dry_run || preview.deleted.is_empty() {
        report(ctx.json, &preview, true);
        return Ok(());
    }
    if !yes {
        if ctx.json || !has_tty() {
            return Err(ErrorBody::new(
                ErrorCode::Refused,
                "nothing deleted: the deletion was not confirmed",
            )
            .with_hint("pass --yes, or --dry-run to only list"));
        }
        report(false, &preview, true);
        if !confirm(
            &format!("Delete {} branch(es)?", preview.deleted.len()),
            false,
        ) {
            return Err(ErrorBody::new(ErrorCode::Interrupted, "nothing deleted"));
        }
    }
    req.dry_run = false;
    req.only = Some(
        preview
            .deleted
            .iter()
            .map(|d| BranchRefDto {
                project: d.project.clone(),
                branch: d.branch.clone(),
            })
            .collect(),
    );
    let done = ctx.client.branch_prune(&req).await?;
    report(ctx.json, &done, false);
    if !done.failed.is_empty() {
        output::set_exit_code(ErrorCode::Internal.exit_code());
    }
    Ok(())
}

fn report(json: bool, r: &BranchPruneReportDto, would: bool) {
    if json {
        return output::print_json(r);
    }
    let verb = if would { "would delete" } else { "deleted" };
    for d in &r.deleted {
        let mut line = format!("{verb}  {}  {} ({})", d.project, d.branch, d.reason);
        if let Some(w) = &d.worktree {
            let _ = write!(line, "; worktree {w} removed");
        }
        if let (Some(t), Some(s)) = (&d.task, &d.task_status) {
            let _ = write!(line, "; task {t} → {s}");
        }
        out!("{line}");
    }
    for s in &r.skipped {
        out!("skipped  {}  {} ({})", s.project, s.branch, s.reason);
    }
    for f in &r.failed {
        out!("failed   {}  {}: {}", f.project, f.branch, f.error.message);
    }
    for w in &r.warnings {
        out!("warning  {w}");
    }
    if r.deleted.is_empty() && r.skipped.is_empty() && r.failed.is_empty() {
        out!("No branches to delete.");
    } else if r.skipped.iter().any(|s| s.forcible) {
        out!(
            "Unpushed branches without a pull request and checked-out branches are kept; --force deletes them too."
        );
    }
}
