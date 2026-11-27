use trd_api::{AbandonTaskReq, CreateTaskReq, TaskDto, TaskQuery, routes};

use super::{CmdResult, cwd};
use crate::cli::{TaskCommand, TaskNewArgs};
use crate::ctx::Ctx;
use crate::output;

pub async fn run(ctx: &Ctx, command: TaskCommand) -> CmdResult {
    match command {
        TaskCommand::New(args) => new(ctx, args).await?,
        TaskCommand::List { project } => {
            let tasks: Vec<TaskDto> = ctx
                .client
                .get_query(routes::TASKS, &TaskQuery { project })
                .await?;
            output::tasks(ctx.json, &tasks);
        }
        TaskCommand::Show { task, project } => {
            let task: TaskDto = ctx
                .client
                .get_query(&routes::task(&task), &TaskQuery { project })
                .await?;
            output::task(ctx.json, &task);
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
        TaskCommand::Abandon {
            task,
            project,
            remove_worktree,
            force,
        } => {
            let task: TaskDto = ctx
                .client
                .post_query(
                    &routes::task_abandon(&task),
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
        }
    }
    Ok(())
}

async fn new(ctx: &Ctx, args: TaskNewArgs) -> CmdResult {
    if !args.launch && super::launch::any_set(&args.launch_opts) {
        return Err(trd_api::ErrorBody::new(
            trd_api::ErrorCode::Usage,
            "launch options need --launch",
        ));
    }
    let launch_project = args.project.clone();
    let req = CreateTaskReq {
        name: args.name,
        cwd: match args.project {
            Some(_) => None,
            None => Some(cwd()?.display().to_string()),
        },
        project: args.project,
        kind: Some(args.kind.as_str().to_string()),
        base: args.base,
        owned_paths: args.owns,
    };
    let task: TaskDto = ctx.client.post(routes::TASKS, &req).await?;
    if args.launch {
        if !ctx.json {
            out!(
                "Created task {} in {} on branch {}",
                task.slug,
                task.project,
                task.branch
            );
        }
        return super::launch::run(ctx, &task, launch_project, args.launch_opts).await;
    }
    if ctx.json {
        output::print_json(&task);
    } else {
        out!(
            "Created task {} in {} on branch {}",
            task.slug,
            task.project,
            task.branch
        );
        out!("  worktree: {}", task.worktree);
    }
    Ok(())
}
