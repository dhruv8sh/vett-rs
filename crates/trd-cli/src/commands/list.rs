use trd_api::{
    ErrorBody, ErrorCode, IssueDto, ListDto, ListParams, PullRequestDto, ScopeParam, ScopeParams,
    StateParam, WorktreeDto, routes,
};

use super::{CmdResult, cwd};
use crate::cli::{ListArgs, ListWhat};
use crate::ctx::Ctx;
use crate::output;

pub async fn run(ctx: &Ctx, args: ListArgs) -> CmdResult {
    let scope = if args.current {
        ScopeParam::Current
    } else {
        ScopeParam::All
    };
    let cwd = Some(cwd()?.display().to_string());
    let params = |mine| ListParams {
        scope,
        cwd: cwd.clone(),
        state: if args.closed {
            StateParam::Closed
        } else {
            StateParam::Open
        },
        mine,
        limit: args.limit,
    };
    match args.what {
        ListWhat::Worktrees => {
            if args.closed {
                return Err(ErrorBody::new(
                    ErrorCode::Usage,
                    "--closed does not apply to worktrees",
                ));
            }
            let list: ListDto<WorktreeDto> = ctx
                .client
                .get_query(
                    routes::WORKTREES,
                    &ScopeParams {
                        scope,
                        cwd: cwd.clone(),
                    },
                )
                .await?;
            output::worktrees(ctx.json, &list);
        }
        ListWhat::Prs | ListWhat::MyPrs => {
            let list: ListDto<PullRequestDto> = ctx
                .client
                .get_query(
                    routes::FORGE_PRS,
                    &params(matches!(args.what, ListWhat::MyPrs)),
                )
                .await?;
            output::prs(ctx.json, &list);
        }
        ListWhat::Issues | ListWhat::MyIssues => {
            let list: ListDto<IssueDto> = ctx
                .client
                .get_query(
                    routes::FORGE_ISSUES,
                    &params(matches!(args.what, ListWhat::MyIssues)),
                )
                .await?;
            output::issues(ctx.json, &list);
        }
    }
    Ok(())
}
