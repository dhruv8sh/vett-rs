use std::io::IsTerminal;

use vett_api::{
    AbandonTaskReq, CreateTaskReq, DeleteTaskQuery, DeletedTaskDto, ErrorBody, ErrorCode, IssueRef,
    SetPriorityReq, SetTaskStatusReq, SuggestBaseDto, SuggestBaseReq, TaskDto, TaskQuery,
    TaskSyncDto, routes,
};

use super::{CmdResult, cwd};
use crate::cli::{TaskCommand, TaskNewArgs, TaskSortArg, TaskStatusArg};
use crate::ctx::Ctx;
use crate::output;

async fn set_status(
    ctx: &Ctx,
    task: &str,
    status: TaskStatusArg,
    project: Option<String>,
) -> CmdResult {
    let task: TaskDto = ctx
        .client
        .put_query(
            &routes::task_status(task),
            &TaskQuery { project },
            &SetTaskStatusReq {
                status: status.as_str().to_string(),
            },
        )
        .await?;
    if ctx.json {
        output::print_json(&task);
    } else {
        out!("{} is now {}", task.slug, task.status);
    }
    Ok(())
}

async fn sync(ctx: &Ctx, project: Option<String>) -> CmdResult {
    let sync: TaskSyncDto = ctx
        .client
        .post_query(routes::TASKS_SYNC_PRS, &TaskQuery { project }, &())
        .await?;
    for w in &sync.warnings {
        eprintln!("warning: {w}");
    }
    if ctx.json {
        output::print_json(&sync);
    } else if sync.moved.is_empty() {
        out!("No task moved.");
    } else {
        for m in &sync.moved {
            let why =
                m.pr.map_or_else(|| "branch merged".to_string(), |n| format!("#{n}"));
            out!("{}: {} → {} ({why})", m.task.slug, m.from, m.task.status);
        }
    }
    Ok(())
}

/// `vett task list`: of the projects named (every project when none).
async fn list(ctx: &Ctx, project: &[String], sort: TaskSortArg) -> CmdResult {
    let projects = super::find_projects(ctx, project).await?;
    let project = match projects.as_slice() {
        [one] => Some(one.id.clone()),
        _ => None,
    };
    let mut tasks: Vec<TaskDto> = ctx
        .client
        .get_query(routes::TASKS, &TaskQuery { project })
        .await?;
    if !projects.is_empty() {
        tasks.retain(|t| projects.iter().any(|p| p.id == t.project_id));
    }
    if sort == TaskSortArg::Priority {
        output::sort_tasks_by_priority(&mut tasks);
    }
    output::tasks(ctx.json, &tasks);
    Ok(())
}

pub async fn run(ctx: &Ctx, command: TaskCommand) -> CmdResult {
    match command {
        TaskCommand::New(args) if args.launch_opts.selection.dry_run_selection => {
            new_dry_run(ctx, &args).await?;
        }
        TaskCommand::New(args) => new(ctx, *args).await?,
        TaskCommand::List { project, sort } => list(ctx, &project, sort).await?,
        TaskCommand::Priority {
            task,
            priority,
            project,
        } => {
            let task: TaskDto = ctx
                .client
                .put_query(
                    &routes::task_priority(&task),
                    &TaskQuery { project },
                    &SetPriorityReq {
                        priority: priority.as_str().to_string(),
                    },
                )
                .await?;
            if ctx.json {
                output::print_json(&task);
            } else {
                out!("{} is now {}", task.slug, task.priority);
            }
        }
        TaskCommand::Status {
            task,
            status,
            project,
        } => set_status(ctx, &task, status, project).await?,
        TaskCommand::Sync { project } => sync(ctx, project).await?,
        TaskCommand::Show { task, project } => {
            let task: TaskDto = ctx
                .client
                .get_query(&routes::task(&task), &TaskQuery { project })
                .await?;
            output::task(ctx.json, &task);
        }
        TaskCommand::Path { task, project } => {
            let task: TaskDto = ctx
                .client
                .get_query(&routes::task(&task), &TaskQuery { project })
                .await?;
            if !std::path::Path::new(&task.worktree).exists() {
                return Err(ErrorBody::new(
                    ErrorCode::NotFound,
                    format!(
                        "task {} has no worktree any more ({})",
                        task.slug, task.worktree
                    ),
                )
                .with_hint("its branch is kept; start a new task to work on it"));
            }
            if ctx.json {
                output::print_json(&serde_json::json!({ "path": task.worktree }));
            } else {
                out!("{}", task.worktree);
            }
        }
        TaskCommand::Launch(args) => {
            let task: TaskDto = ctx
                .client
                .get_query(
                    &routes::task(&args.task),
                    &TaskQuery {
                        project: args.project.clone(),
                    },
                )
                .await?;
            super::launch::run(ctx, &task, args.project, args.opts).await?;
        }
        TaskCommand::Prune {
            project,
            done,
            force,
            dry_run,
        } => prune(ctx, project, done, force, dry_run).await?,
        TaskCommand::Abandon {
            task,
            project,
            remove_worktree,
            force,
        } => abandon(ctx, &task, project, remove_worktree, force).await?,
        TaskCommand::Delete {
            task,
            project,
            keep_worktree,
            delete_branch,
            force,
        } => {
            delete(ctx, &task, project, !keep_worktree, delete_branch, force).await?;
        }
    }
    Ok(())
}

async fn delete(
    ctx: &Ctx,
    task: &str,
    project: Option<String>,
    remove_worktree: bool,
    delete_branch: bool,
    force: bool,
) -> CmdResult {
    let deleted: DeletedTaskDto = ctx
        .client
        .delete_query(
            &routes::task(task),
            &DeleteTaskQuery {
                project,
                remove_worktree,
                force,
                delete_branch,
            },
        )
        .await?;
    if ctx.json {
        output::print_json(&deleted);
    } else {
        if let Some(err) = &deleted.branch_error {
            eprintln!(
                "warning: could not delete branch {}: {err}",
                deleted.task.branch
            );
        }
        let mut details = Vec::new();
        if remove_worktree {
            details.push(format!("removed {}", deleted.task.worktree));
        } else {
            details.push("worktree kept".to_string());
        }
        if deleted.branch_deleted {
            details.push(format!("deleted branch {}", deleted.task.branch));
        } else if deleted.branch_error.is_some() {
            details.push(format!(
                "branch {} kept (delete failed)",
                deleted.task.branch
            ));
        } else {
            details.push(format!("branch {} kept", deleted.task.branch));
        }
        out!("Deleted {} ({})", deleted.task.slug, details.join(", "));
    }
    Ok(())
}

async fn abandon(
    ctx: &Ctx,
    task: &str,
    project: Option<String>,
    remove_worktree: bool,
    force: bool,
) -> CmdResult {
    let task: TaskDto = ctx
        .client
        .post_query(
            &routes::task_abandon(task),
            &TaskQuery { project },
            &AbandonTaskReq {
                remove_worktree,
                force,
            },
        )
        .await?;
    if ctx.json {
        output::print_json(&task);
    } else if remove_worktree {
        out!(
            "Abandoned {}; removed {} (branch {} kept)",
            task.slug,
            task.worktree,
            task.branch
        );
    } else {
        out!("Abandoned {} (worktree and branch kept)", task.slug);
    }
    Ok(())
}

/// One task's outcome in `vett task prune`.
#[derive(serde::Serialize)]
struct Pruned {
    task: String,
    project: String,
    worktree: String,
    /// `removed`, `would_remove`, `kept` (local changes) or `error` (both with `error`).
    outcome: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<ErrorBody>,
}

/// Removes the worktree of every abandoned task (and done task, with `done`) that still has
/// one. A worktree with local changes is kept unless `force`; the others are still removed.
async fn prune(
    ctx: &Ctx,
    project: Option<String>,
    done: bool,
    force: bool,
    dry_run: bool,
) -> CmdResult {
    let tasks: Vec<TaskDto> = ctx
        .client
        .get_query(routes::TASKS, &TaskQuery { project })
        .await?;
    let mut results = Vec::new();
    for task in tasks.into_iter().filter(|t| {
        (t.status == "abandoned" || (done && t.status == "done"))
            && std::path::Path::new(&t.worktree).exists()
    }) {
        let mut result = Pruned {
            task: task.slug.clone(),
            project: task.project.clone(),
            worktree: task.worktree.clone(),
            outcome: "would_remove",
            error: None,
        };
        if !dry_run {
            let reply: Result<TaskDto, _> = ctx
                .client
                .post_query(
                    &routes::task_abandon(&task.id),
                    &TaskQuery {
                        project: Some(task.project_id.clone()),
                    },
                    &AbandonTaskReq {
                        remove_worktree: true,
                        force,
                    },
                )
                .await;
            match reply.map_err(ErrorBody::from) {
                Ok(_) => result.outcome = "removed",
                // Local changes (and no --force): kept on purpose.
                Err(e) if e.code == ErrorCode::Conflict => {
                    result.outcome = "kept";
                    result.error = Some(e);
                }
                Err(e) => {
                    result.outcome = "error";
                    result.error = Some(e);
                }
            }
        }
        results.push(result);
    }
    if ctx.json {
        output::print_json(&serde_json::json!({ "results": results }));
    } else if results.is_empty() {
        if done {
            out!("No abandoned or done task has a worktree left.");
        } else {
            out!("No abandoned task has a worktree left.");
        }
    } else {
        for r in &results {
            match r.outcome {
                "removed" => out!("removed  {} ({})", r.worktree, r.task),
                "would_remove" => out!("would remove  {} ({})", r.worktree, r.task),
                outcome => out!(
                    "{outcome:<8} {} ({}): {}",
                    r.worktree,
                    r.task,
                    r.error.as_ref().map_or("", |e| e.message.as_str())
                ),
            }
        }
        if results.iter().any(|r| r.outcome == "kept") && !force {
            out!("Worktrees with local changes are kept; --force removes them too.");
        }
    }
    // Already reported above (one JSON document): only the exit code says it. Another
    // error wins over a kept worktree.
    if let Some(e) = results
        .iter()
        .filter(|r| r.outcome == "error")
        .find_map(|r| r.error.as_ref())
    {
        output::set_exit_code(e.code.exit_code());
    } else if results.iter().any(|r| r.outcome == "kept") {
        output::set_exit_code(ErrorCode::Conflict.exit_code());
    }
    Ok(())
}

/// `--base auto`: asks the agent for the base before anything is created.
const AUTO: &str = "auto";

/// `task new --dry-run-selection`: starts nothing, not even the task, its branch or worktree.
async fn new_dry_run(ctx: &Ctx, args: &TaskNewArgs) -> CmdResult {
    let project = match args.project.clone() {
        Some(p) => p,
        None => super::review::current_project(ctx).await?,
    };
    super::launch::dry_run(ctx, &project, &args.launch_opts).await
}

async fn new(ctx: &Ctx, mut args: TaskNewArgs) -> CmdResult {
    let auto = args.base.as_deref() == Some(AUTO);
    // With --base auto, --yes also accepts the suggestion, so it does not need --launch.
    let mut launch_only = args.launch_opts.clone();
    if auto {
        // These also steer the base pick.
        launch_only.yes = false;
        launch_only.agent = None;
        launch_only.model = None;
        launch_only.effort = None;
    }
    if !args.launch && super::launch::any_set(&launch_only) {
        return Err(ErrorBody::new(
            ErrorCode::Usage,
            "launch options need --launch",
        ));
    }
    if args.issue.is_some() && !auto {
        return Err(ErrorBody::new(
            ErrorCode::Usage,
            "--issue needs --base auto",
        ));
    }
    let from_issue = args.from_issue.as_deref().map(own_issue).transpose()?;
    let adopt_pr = args.pr.as_deref().map(pr_number).transpose()?;
    let here = match args.project {
        Some(_) => None,
        None => Some(cwd()?.display().to_string()),
    };
    let mut suggestion = None;
    if auto {
        let issue = args.issue.as_deref().map(parse_issue).transpose()?;
        let issue = issue.or_else(|| from_issue.clone());
        let suggested = ctx
            .client
            .suggest_base(&SuggestBaseReq {
                project: args.project.clone(),
                cwd: here.clone(),
                issue,
                agent: args.launch_opts.agent.clone(),
                model: args.launch_opts.model.clone(),
                effort: args.launch_opts.effort.clone(),
                force_over_cap: args.force_over_cap,
            })
            .await?;
        let base = choose(ctx.json, &suggested, args.launch_opts.yes)?;
        args.base = Some(base);
        suggestion = Some(suggested);
    }
    let launch_project = args.project.clone();
    let req = CreateTaskReq {
        name: args.name.unwrap_or_default(),
        cwd: here,
        project: args.project,
        kind: Some(args.kind.as_str().to_string()),
        base: args.base,
        owned_paths: args.owns,
        priority: Some(args.priority.as_str().to_string()),
        issue: from_issue.map(|i| i.number),
        pr: None,
        adopt_pr,
    };
    let task: TaskDto = ctx.client.post(routes::TASKS, &req).await?;
    let launched = if args.launch {
        if !ctx.json {
            out!(
                "Created task {} in {} on branch {} (from {})",
                task.slug,
                task.project,
                task.branch,
                task.base
            );
        }
        super::launch::start(ctx, &task, launch_project, args.launch_opts).await?
    } else {
        None
    };
    if ctx.json {
        let mut doc = serde_json::to_value(&task)
            .map_err(|e| ErrorBody::internal(format!("serializing the task: {e}")))?;
        if let Some(obj) = doc.as_object_mut() {
            if let Some(s) = &suggestion {
                obj.insert(
                    "suggested_base".to_string(),
                    serde_json::to_value(s).unwrap_or_default(),
                );
            }
            if let Some(l) = launched {
                obj.insert("launch".to_string(), l);
            }
        }
        output::print_json(&doc);
    } else if !args.launch {
        print_created(&task, adopt_pr);
    }
    Ok(())
}

fn print_created(task: &TaskDto, adopt_pr: Option<u64>) {
    out!(
        "Created task {} in {} on branch {} (from {})",
        task.slug,
        task.project,
        task.branch,
        task.base
    );
    out!("  worktree: {}", task.worktree);
    if let Some(n) = adopt_pr {
        out!("  pull request: #{n}; `git push` in the worktree updates it");
    }
}

/// `--pr`: `N` or `#N`, a pull request of the project's own repository.
fn pr_number(raw: &str) -> Result<u64, ErrorBody> {
    raw.trim_start_matches('#')
        .parse::<u64>()
        .ok()
        .filter(|n| *n > 0)
        .ok_or_else(|| {
            ErrorBody::new(
                ErrorCode::Usage,
                format!("--pr `{raw}`: use N or #N (a pull request of the project's repository)"),
            )
        })
}

/// `--from-issue`: `N` or `#N`, an issue of the project's own repository.
fn own_issue(raw: &str) -> Result<IssueRef, ErrorBody> {
    match parse_issue(raw) {
        Ok(i) if i.repo.is_empty() => Ok(i),
        _ => Err(ErrorBody::new(
            ErrorCode::Usage,
            format!("--from-issue `{raw}`: use N or #N (an issue of the project's repository)"),
        )),
    }
}

/// `owner/repo#N`, or `N` (`#N`) for the project's own repository.
fn parse_issue(raw: &str) -> Result<IssueRef, ErrorBody> {
    let bad = || {
        ErrorBody::new(
            ErrorCode::Usage,
            format!("--issue `{raw}`: use owner/repo#N or N"),
        )
    };
    let (repo, number) = match raw.rsplit_once('#') {
        Some((repo, n)) => (repo.trim(), n),
        None => ("", raw),
    };
    let number: u64 = number.trim().parse().map_err(|_| bad())?;
    if !repo.is_empty() && repo.split('/').filter(|p| !p.is_empty()).count() != 2 {
        return Err(bad());
    }
    Ok(IssueRef {
        repo: repo.to_string(),
        number,
    })
}

/// Shows the suggestion and returns the base to use: the suggestion with `yes`, else what
/// the user answers on a terminal. Without a terminal (and without `yes`) it refuses.
fn choose(json: bool, s: &SuggestBaseDto, yes: bool) -> Result<String, ErrorBody> {
    let line = format!("suggested base: {} ({})", s.base, s.reason);
    if json {
        eprintln!("{line}");
    } else {
        out!("{line}");
    }
    if yes {
        return Ok(s.base.clone());
    }
    let tty = std::io::stdin().is_terminal() && std::io::stderr().is_terminal();
    if !tty {
        return Err(ErrorBody::new(
            ErrorCode::Refused,
            "not created: the suggested base was not confirmed",
        )
        .with_hint(format!(
            "pass --yes to use it, or --base {} (or another branch)",
            s.base
        )));
    }
    loop {
        let answer: String = dialoguer::Input::new()
            .with_prompt("use it? [Y/n/edit]")
            .allow_empty(true)
            .interact_text()
            .map_err(|_| ErrorBody::new(ErrorCode::Interrupted, "not created"))?;
        match answer.trim().to_ascii_lowercase().as_str() {
            "" | "y" | "yes" => return Ok(s.base.clone()),
            "n" | "no" => return Err(ErrorBody::new(ErrorCode::Interrupted, "not created")),
            "e" | "edit" => {
                let base: String = dialoguer::Input::new()
                    .with_prompt("base branch")
                    .with_initial_text(s.base.clone())
                    .interact_text()
                    .map_err(|_| ErrorBody::new(ErrorCode::Interrupted, "not created"))?;
                let base = base.trim().to_string();
                if !base.is_empty() {
                    return Ok(base);
                }
            }
            _ => eprintln!("answer y, n or edit"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn issues_parse_with_or_without_a_repository() {
        let i = parse_issue("acme/widget#40").unwrap();
        assert_eq!((i.repo.as_str(), i.number), ("acme/widget", 40));
        let i = parse_issue("40").unwrap();
        assert_eq!((i.repo.as_str(), i.number), ("", 40));
        let i = parse_issue("#7").unwrap();
        assert_eq!((i.repo.as_str(), i.number), ("", 7));
        for bad in ["acme#4", "acme/widget#x", "a/b/c#1", "", "x"] {
            assert!(parse_issue(bad).is_err(), "{bad}");
        }
    }
}
