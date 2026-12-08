//! `vett label create` and `vett label list`.

use vett_api::CreateLabelReq;

use super::CmdResult;
use crate::cli::{LabelCommand, LabelCreateArgs, ListArgs, ListWhat};
use crate::ctx::Ctx;
use crate::output;

pub async fn run(ctx: &Ctx, command: LabelCommand) -> CmdResult {
    match command {
        LabelCommand::Create(args) => create(ctx, args).await,
        LabelCommand::List(args) => {
            super::list::run(
                ctx,
                ListArgs {
                    what: ListWhat::Labels,
                    closed: false,
                    current: args.current,
                    project: args.project,
                    limit: 30,
                },
            )
            .await
        }
    }
}

async fn create(ctx: &Ctx, args: LabelCreateArgs) -> CmdResult {
    let project = match &args.project {
        Some(p) => p.clone(),
        None => super::review::current_project(ctx).await?,
    };
    let repo = super::review::find_project(ctx, &project).await?.repo;
    let label = ctx
        .client
        .create_label(&CreateLabelReq {
            repo,
            name: args.name,
            color: args.color,
            description: args.description,
        })
        .await?;
    if ctx.json {
        output::print_json(&label);
    } else {
        out!(
            "Created label {} (#{}) in {}",
            label.name,
            label.color,
            label.repo
        );
    }
    Ok(())
}
