use vett_api::{
    ErrorBody, ErrorCode, ForgeMetaParams, IssueDto, ListDto, ListParams, PullRequestDto,
    ScopeParam, ScopeParams, StateParam, WorktreeDto, routes,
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
    // Resolved here: a path like `.` works, and an unknown project fails before any listing.
    let projects = super::find_projects(ctx, &args.project).await?;
    let projects = super::project_ids(&projects);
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
        projects: projects.clone(),
        ..Default::default()
    };
    let meta = matches!(args.what, ListWhat::Milestones | ListWhat::Labels);
    if meta && args.closed {
        return Err(ErrorBody::new(
            ErrorCode::Usage,
            "--closed does not apply to milestones and labels (milestones lists both)",
        ));
    }
    let meta_params = ForgeMetaParams {
        scope,
        cwd: cwd.clone(),
        project: None,
        repo: None,
        projects: projects.clone(),
    };
    match args.what {
        ListWhat::Milestones => {
            let list = ctx.client.milestones(&meta_params).await?;
            output::milestones(ctx.json, &list);
        }
        ListWhat::Labels => {
            let list = ctx.client.labels(&meta_params).await?;
            output::labels(ctx.json, &list);
        }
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
                        projects: projects.clone(),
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
