use trd_api::{AbandonTaskReq, CreateTaskReq, TaskDto, TaskQuery, routes};

use super::{CmdResult, cwd};
use crate::cli::TaskCommand;
use crate::ctx::Ctx;
use crate::output;

pub async fn run(ctx: &Ctx, command: TaskCommand) -> CmdResult {
    match command {
        TaskCommand::New(args) => {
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
        }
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
