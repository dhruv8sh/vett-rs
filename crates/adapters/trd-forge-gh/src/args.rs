//! Argument vectors for the `gh` subcommands the adapter runs.

use trd_core::forge::{ListQuery, StateFilter};
use trd_core::project::RepoSlug;

pub const PR_FIELDS: &str = "number,title,author,state,isDraft,url,headRefName,updatedAt";
pub const ISSUE_FIELDS: &str = "number,title,author,assignees,state,labels,url,updatedAt";

fn base(kind: &str, repo: &RepoSlug, limit: u32, fields: &str) -> Vec<String> {
    vec![
        kind.to_string(),
        "list".to_string(),
        "--repo".to_string(),
        repo.to_string(),
        "--limit".to_string(),
        limit.to_string(),
        "--json".to_string(),
        fields.to_string(),
    ]
}

pub fn pr_list_args(repo: &RepoSlug, query: &ListQuery) -> Vec<String> {
    let mut args = base("pr", repo, query.limit, PR_FIELDS);
    match query.state {
        StateFilter::Open => args.extend(["--state".into(), "open".into()]),
        // GitHub search reports merged PRs as closed, so use it rather than `--state closed`.
        StateFilter::Closed => args.extend([
            "--state".into(),
            "all".into(),
            "--search".into(),
            "is:closed sort:updated-desc".into(),
        ]),
    }
    if query.mine {
        args.extend(["--author".into(), "@me".into()]);
    }
    args
}

pub fn issue_list_args(repo: &RepoSlug, query: &ListQuery) -> Vec<String> {
    let mut args = base("issue", repo, query.limit, ISSUE_FIELDS);
    let state = match query.state {
        StateFilter::Open => "open",
        StateFilter::Closed => "closed",
    };
    args.extend(["--state".into(), state.into()]);
    if query.mine {
        args.extend(["--assignee".into(), "@me".into()]);
    }
    args
}
