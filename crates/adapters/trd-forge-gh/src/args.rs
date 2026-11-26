//! Argument vectors for the `gh` subcommands the adapter runs.

use trd_core::forge::{ListQuery, StateFilter};
use trd_core::project::RepoSlug;
use trd_core::review::PostReview;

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

pub const REVIEW_FIELDS: &str =
    "number,title,author,url,baseRefName,headRefName,headRefOid,updatedAt,isDraft";

/// Open PRs that request the current user's review.
pub fn review_requests_args(repo: &RepoSlug) -> Vec<String> {
    let mut args = base("pr", repo, 100, REVIEW_FIELDS);
    args.extend([
        "--state".into(),
        "open".into(),
        "--search".into(),
        "review-requested:@me".into(),
    ]);
    args
}

pub fn pull_info_args(repo: &RepoSlug, number: u64) -> Vec<String> {
    vec![
        "pr".into(),
        "view".into(),
        number.to_string(),
        "--repo".into(),
        repo.to_string(),
        "--json".into(),
        REVIEW_FIELDS.into(),
    ]
}

pub fn pr_head_args(repo: &RepoSlug, number: u64) -> Vec<String> {
    vec![
        "pr".into(),
        "view".into(),
        number.to_string(),
        "--repo".into(),
        repo.to_string(),
        "--json".into(),
        "headRefOid".into(),
    ]
}

/// The review body is sent on stdin (`--input -`); see [`post_review_body`].
pub fn post_review_args(repo: &RepoSlug, number: u64) -> Vec<String> {
    vec![
        "api".into(),
        format!("repos/{}/{}/pulls/{number}/reviews", repo.owner, repo.name),
        "--method".into(),
        "POST".into(),
        "--input".into(),
        "-".into(),
    ]
}

/// The JSON request body of GitHub's "create a review" endpoint.
pub fn post_review_body(review: &PostReview) -> String {
    serde_json::json!({
        "commit_id": review.commit_id,
        "event": review.event.github_event(),
        "body": review.body,
        "comments": review.comments.iter().map(|c| serde_json::json!({
            "path": c.path,
            "line": c.line,
            "side": c.side.github(),
            "body": c.body,
        })).collect::<Vec<_>>(),
    })
    .to_string()
}
