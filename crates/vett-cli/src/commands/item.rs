//! Small edits of one pull request or issue on GitHub: draft/ready, labels, milestone,
//! sub-issue parent, dependencies and board Status.

use vett_api::{ErrorBody, ErrorCode, ItemChangeDto, ItemKindDto, ItemUpdateDto};

use super::CmdResult;
use crate::cli::{
    IssueBlockArgs, IssueParentArgs, ItemLabelArgs, ItemMilestoneArgs, ItemOpenArgs, ItemRefArgs,
    ItemStatusArgs, PrMergeArgs,
};
use crate::ctx::Ctx;
use crate::output;
use crate::review_fmt::parse_pr_ref;

/// `owner/repo` and number of `N` (in `--project`, else the current directory's project) or
/// `owner/repo#N`.
pub(super) async fn resolve(
    ctx: &Ctx,
    item: &ItemRefArgs,
    kind: ItemKindDto,
) -> Result<(String, u64), ErrorBody> {
    let noun = match kind {
        ItemKindDto::Pr => "a pull request",
        ItemKindDto::Issue => "an issue",
    };
    let parsed = parse_pr_ref(&item.item).map_err(|_| {
        ErrorBody::new(
            ErrorCode::Usage,
            format!(
                "`{}` is not an {noun}: use `N` or `owner/repo#N`",
                item.item
            )
            .replace("an pull", "a pull"),
        )
    })?;
    let repo = match (parsed.repo, &item.project) {
        (Some(repo), _) => repo,
        (None, Some(project)) => super::review::find_project(ctx, project).await?.repo,
        (None, None) => {
            let id = super::review::current_project(ctx).await?;
            super::review::find_project(ctx, &id).await?.repo
        }
    };
    Ok((repo, parsed.number))
}

fn report(ctx: &Ctx, update: &ItemUpdateDto) {
    if ctx.json {
        output::print_json(update);
        return;
    }
    let what = match &update.change {
        ItemChangeDto::Draft { draft: true } => "is now a draft".to_string(),
        ItemChangeDto::Draft { draft: false } => "is ready for review".to_string(),
        ItemChangeDto::Milestone { milestone: Some(m) } => format!("is in milestone {m}"),
        ItemChangeDto::Milestone { milestone: None } => "is in no milestone".to_string(),
        ItemChangeDto::Labels { add, remove, .. } => {
            let parts: Vec<String> = add
                .iter()
                .map(|l| format!("+{l}"))
                .chain(remove.iter().map(|l| format!("-{l}")))
                .collect();
            format!("labels {}", parts.join(" "))
        }
        ItemChangeDto::Parent { parent: Some(p) } => format!("is a sub-issue of #{p}"),
        ItemChangeDto::Parent { parent: None } => "has no parent".to_string(),
        ItemChangeDto::BlockedBy { by, blocked: true } => format!("is blocked by #{by}"),
        ItemChangeDto::BlockedBy { by, blocked: false } => {
            format!("is no longer blocked by #{by}")
        }
        ItemChangeDto::Status { board, status } => format!("is {status} on {board}"),
        ItemChangeDto::Assignees { add } => format!("is assigned to {}", add.join(", ")),
    };
    out!("{}#{} {what}", update.repo, update.number);
}

/// `vett pr ready` (`draft == false`) and `vett pr draft`.
pub async fn set_draft(ctx: &Ctx, item: ItemRefArgs, draft: bool) -> CmdResult {
    let (repo, number) = resolve(ctx, &item, ItemKindDto::Pr).await?;
    let update = ctx.client.set_pr_draft(&repo, number, draft).await?;
    report(ctx, &update);
    Ok(())
}

pub async fn labels(ctx: &Ctx, kind: ItemKindDto, args: ItemLabelArgs) -> CmdResult {
    if args.add.is_empty() && args.remove.is_empty() {
        return Err(ErrorBody::new(
            ErrorCode::Usage,
            "nothing to change: pass --add or --remove",
        ));
    }
    let (repo, number) = resolve(ctx, &args.item, kind).await?;
    let update = ctx
        .client
        .edit_labels(&repo, kind, number, &args.add, &args.remove)
        .await?;
    report(ctx, &update);
    Ok(())
}

pub async fn milestone(ctx: &Ctx, kind: ItemKindDto, args: ItemMilestoneArgs) -> CmdResult {
    let (repo, number) = resolve(ctx, &args.item, kind).await?;
    let update = ctx
        .client
        .set_milestone(&repo, kind, number, args.milestone.as_deref())
        .await?;
    report(ctx, &update);
    Ok(())
}

/// `vett pr merge`: merges a pull request (or a task's), settles its task and offers to
/// remove the task's worktree.
pub async fn merge(ctx: &Ctx, args: PrMergeArgs) -> CmdResult {
    let (repo, number) = merge_target(ctx, &args).await?;
    let method = if args.merge {
        Some("merge")
    } else if args.squash {
        Some("squash")
    } else if args.rebase {
        Some("rebase")
    } else {
        None
    };
    let merged = ctx
        .client
        .merge_pr(
            &repo,
            number,
            &vett_api::MergePrReq {
                method: method.map(str::to_string),
                force: args.force,
                dry_run: args.dry_run,
                stack: args.stack,
            },
        )
        .await?;
    if merged.dry_run {
        if ctx.json {
            output::print_json(&serde_json::json!({ "merged": merged }));
        } else {
            print_checks(&merged.checks);
            let blocked = merged.checks.iter().any(|c| c.status == "blocked");
            print_unblocked(&merged.unblocked, "would unblock");
            if blocked {
                out!("dry run: {repo}#{number} would be refused (--force merges anyway)");
            } else {
                out!("dry run: {repo}#{number} would merge");
            }
        }
        return Ok(());
    }
    if !ctx.json {
        print_checks(&merged.checks);
        if merged.forced {
            out!("forced past the blocked checks (recorded on the merge event)");
        }
        for below in &merged.stack {
            match &below.method {
                Some(m) => out!("merged {repo}#{} ({m})", below.number),
                None => out!("{repo}#{} was already merged", below.number),
            }
            if let Some(task) = below.task.as_ref().filter(|_| below.settled) {
                out!("task {} is done", task.slug);
            }
        }
        if let Some(base) = &merged.retargeted {
            out!("retargeted {repo}#{number} onto {base}");
        }
        match &merged.method {
            Some(m) => out!("merged {repo}#{number} ({m})"),
            None => out!("{repo}#{number} was already merged"),
        }
        if let Some(task) = &merged.task {
            if merged.settled {
                out!("task {} is done", task.slug);
            } else {
                out!("task {} is {}", task.slug, task.status);
            }
        }
        print_unblocked(&merged.unblocked, "unblocked");
    }
    let worktree = match &merged.task {
        Some(task) if std::path::Path::new(&task.worktree).exists() => {
            remove_worktree(ctx, &args, task).await?
        }
        _ => None,
    };
    if ctx.json {
        output::print_json(&serde_json::json!({ "merged": merged, "worktree": worktree }));
    }
    Ok(())
}

/// One line per check: `ok`/`warn`/`blocked`, the pull request, what, why, and a link.
fn print_checks(checks: &[vett_api::MergeCheckDto]) {
    let many = checks
        .iter()
        .map(|c| c.pr)
        .collect::<std::collections::BTreeSet<_>>()
        .len()
        > 1;
    for c in checks {
        let pr = if many {
            format!("#{} ", c.pr)
        } else {
            String::new()
        };
        let url = c
            .url
            .as_deref()
            .map(|u| format!("  {u}"))
            .unwrap_or_default();
        out!("{:<7} {pr}{}: {}{url}", c.status, c.name, c.detail);
    }
}

fn print_unblocked(issues: &[vett_api::UnblockedIssueDto], verb: &str) {
    for i in issues {
        out!("{verb} {}#{} {}  {}", i.repo, i.number, i.title, i.url);
    }
}

/// The repository and number `args.target` names: a pull request, or a task's.
async fn merge_target(ctx: &Ctx, args: &PrMergeArgs) -> Result<(String, u64), ErrorBody> {
    if parse_pr_ref(&args.target).is_ok() {
        let item = ItemRefArgs {
            item: args.target.clone(),
            project: args.project.clone(),
        };
        return resolve(ctx, &item, ItemKindDto::Pr).await;
    }
    let task: vett_api::TaskDto = ctx
        .client
        .get_query(
            &vett_api::routes::task(&args.target),
            &vett_api::TaskQuery {
                project: args.project.clone(),
            },
        )
        .await?;
    let Some(number) = task.pr_number else {
        return Err(ErrorBody::new(
            ErrorCode::Usage,
            format!("task {} has no pull request", task.slug),
        )
        .with_hint(format!("open one with `vett pr create {}`", task.slug)));
    };
    Ok((task.repo, number))
}

/// Removes `task`'s worktree when asked to (`--remove-worktree`) or the user agrees.
async fn remove_worktree(
    ctx: &Ctx,
    args: &PrMergeArgs,
    task: &vett_api::TaskDto,
) -> Result<Option<vett_api::PruneReportDto>, ErrorBody> {
    use std::io::IsTerminal;
    let remove = if args.remove_worktree {
        true
    } else if args.keep_worktree || ctx.json {
        false
    } else if std::io::stdin().is_terminal() && std::io::stdout().is_terminal() {
        let branch = if args.delete_branch {
            format!(" and branch {}", task.branch)
        } else {
            String::new()
        };
        super::launch::confirm(&format!("Remove worktree {}{branch}?", task.worktree))
    } else {
        false
    };
    if !remove {
        return Ok(None);
    }
    let report = ctx
        .client
        .worktree_prune(&vett_api::PruneReq {
            scope: vett_api::ScopeParam::All,
            only: Some(vec![task.worktree.clone()]),
            delete_branch: args.delete_branch,
            ..vett_api::PruneReq::default()
        })
        .await?;
    if !ctx.json {
        for path in &report.removed {
            out!("removed worktree {path}");
        }
        for branch in &report.branches_deleted {
            out!("deleted branch {branch}");
        }
        for s in &report.skipped {
            out!("kept worktree {} ({})", s.path, s.reason);
        }
        for f in &report.failed {
            out!("failed {}: {}", f.path, f.error.message);
        }
    }
    Ok(Some(report))
}

/// `vett issue parent`.
pub async fn parent(ctx: &Ctx, args: IssueParentArgs) -> CmdResult {
    let (repo, number) = resolve(ctx, &args.item, ItemKindDto::Issue).await?;
    let update = ctx.client.set_parent(&repo, number, args.parent).await?;
    report(ctx, &update);
    Ok(())
}

/// `vett issue block`.
pub async fn block(ctx: &Ctx, args: IssueBlockArgs) -> CmdResult {
    let (repo, number) = resolve(ctx, &args.item, ItemKindDto::Issue).await?;
    let update = ctx
        .client
        .set_blocked_by(&repo, number, args.by, !args.unblock)
        .await?;
    report(ctx, &update);
    Ok(())
}

/// `vett pr status` and `vett issue status`.
pub async fn status(ctx: &Ctx, kind: ItemKindDto, args: ItemStatusArgs) -> CmdResult {
    let (repo, number) = resolve(ctx, &args.item, kind).await?;
    let update = ctx
        .client
        .set_status(&repo, kind, number, &args.status)
        .await?;
    report(ctx, &update);
    Ok(())
}

/// `vett pr open` and `vett issue open`.
pub async fn open(ctx: &Ctx, kind: ItemKindDto, args: ItemOpenArgs) -> CmdResult {
    let (repo, number) = resolve(ctx, &args.item, kind).await?;
    let path = match kind {
        ItemKindDto::Pr => "pull",
        ItemKindDto::Issue => "issues",
    };
    let url = format!("https://github.com/{repo}/{path}/{number}");
    // The settings of the item's project (`apps.browser` may be set per project).
    let project = args.item.project.clone().unwrap_or_else(|| repo.clone());
    open_or_print(ctx, Some(&project), &url, args.print).await
}

/// Opens `url` with `apps.browser` (of `project`, else the global setting) unless `print`;
/// always reports it.
pub async fn open_or_print(ctx: &Ctx, project: Option<&str>, url: &str, print: bool) -> CmdResult {
    let opened = if print {
        false
    } else {
        let settings = super::apps::settings(ctx, project).await;
        super::apps::open_url(settings.as_ref(), url)
            .map_err(|e| ErrorBody::internal(e).with_hint("set apps.browser, or use --print"))?;
        true
    };
    if ctx.json {
        output::print_json(&serde_json::json!({ "url": url, "opened": opened }));
    } else if opened {
        out!("Opened {url}");
    } else {
        out!("{url}");
    }
    Ok(())
}
