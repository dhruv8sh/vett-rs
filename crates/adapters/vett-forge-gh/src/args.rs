//! Argument vectors for the `gh` subcommands the adapter runs.

use vett_core::forge::{
    ItemKind, LabelEdit, ListQuery, MilestoneEdit, MilestoneState, NewIssue, NewLabel,
    NewMilestone, NewPr, StateFilter,
};
use vett_core::project::RepoSlug;
use vett_core::review::PostReview;

pub const PR_FIELDS: &str = "number,title,author,state,isDraft,url,headRefName,isCrossRepository,baseRefName,milestone,labels,updatedAt,reviewRequests,reviews,mergeable,statusCheckRollup";
pub const ISSUE_FIELDS: &str =
    "number,title,author,assignees,state,labels,milestone,url,updatedAt,parent,blockedBy";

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

pub const REVIEW_FIELDS: &str = "number,title,author,url,baseRefName,headRefName,headRefOid,updatedAt,isDraft,milestone,labels,reviewRequests,reviews,mergeable,statusCheckRollup";

/// Open PRs that request the current user's review.
pub fn review_requests_args(repo: &RepoSlug) -> Vec<String> {
    review_requests_args_with_limit(repo, 100)
}

/// Open PRs that request the current user's review, up to `limit` (not capped here: callers
/// ask for one more than they keep to learn whether there are more).
pub fn review_requests_args_with_limit(repo: &RepoSlug, limit: u32) -> Vec<String> {
    let mut args = base("pr", repo, limit.max(1), REVIEW_FIELDS);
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

/// `gh pr view`: what deciding to merge needs.
pub fn pr_merge_info_args(repo: &RepoSlug, number: u64) -> Vec<String> {
    vec![
        "pr".into(),
        "view".into(),
        number.to_string(),
        "--repo".into(),
        repo.to_string(),
        "--json".into(),
        "number,state,isDraft,headRefName,headRefOid,mergeable,statusCheckRollup".into(),
    ]
}

/// `gh repo view`: the merge methods the repository allows.
pub fn repo_merge_methods_args(repo: &RepoSlug) -> Vec<String> {
    vec![
        "repo".into(),
        "view".into(),
        repo.to_string(),
        "--json".into(),
        "mergeCommitAllowed,squashMergeAllowed,rebaseMergeAllowed".into(),
    ]
}

/// `gh pr merge`, only while the head is still `head_sha`. Branches are kept: the local
/// one goes with its worktree, and GitHub deletes the remote one when the repository says so.
pub fn merge_pr_args(
    repo: &RepoSlug,
    number: u64,
    method: vett_core::forge::MergeMethod,
    head_sha: &str,
) -> Vec<String> {
    vec![
        "pr".into(),
        "merge".into(),
        number.to_string(),
        "--repo".into(),
        repo.to_string(),
        format!("--{}", method.as_str()),
        "--match-head-commit".into(),
        head_sha.into(),
    ]
}

/// What [`pr_merge_info_args`] cannot tell: base branch, review decision, review threads
/// and the issues the pull request closes.
pub const PR_GRAPH_QUERY: &str = "query($owner: String!, $name: String!, $n: Int!) { repository(owner: $owner, name: $name) { pullRequest(number: $n) { baseRefName reviewDecision reviewThreads(first: 100) { nodes { isResolved } } closingIssuesReferences(first: 25) { nodes { number repository { nameWithOwner } } } } } }";

pub fn pr_graph_args(repo: &RepoSlug, number: u64) -> Vec<String> {
    graphql_args(PR_GRAPH_QUERY, repo, number)
}

/// An issue's blockers (with the pull requests closing them), sub-issues and dependents
/// (with what blocks them).
pub const ISSUE_LINKS_QUERY: &str = "query($owner: String!, $name: String!, $n: Int!) { repository(owner: $owner, name: $name) { issue(number: $n) { ...I blockedBy(first: 50) { nodes { ...I closedByPullRequestsReferences(first: 10, includeClosedPrs: true) { nodes { number state } } } } subIssues(first: 50) { nodes { ...I } } blocking(first: 50) { nodes { ...I blockedBy(first: 50) { nodes { ...I } } } } } } } fragment I on Issue { number title state url repository { nameWithOwner } }";

pub fn issue_links_args(repo: &RepoSlug, number: u64) -> Vec<String> {
    graphql_args(ISSUE_LINKS_QUERY, repo, number)
}

fn graphql_args(query: &str, repo: &RepoSlug, number: u64) -> Vec<String> {
    vec![
        "api".into(),
        "graphql".into(),
        "-f".into(),
        format!("query={query}"),
        "-f".into(),
        format!("owner={}", repo.owner),
        "-f".into(),
        format!("name={}", repo.name),
        "-F".into(),
        format!("n={number}"),
    ]
}

/// `gh pr edit N --base B`.
pub fn set_pr_base_args(repo: &RepoSlug, number: u64, base: &str) -> Vec<String> {
    vec![
        "pr".into(),
        "edit".into(),
        number.to_string(),
        "--repo".into(),
        repo.to_string(),
        format!("--base={base}"),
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

/// Every review of a pull request, one compact JSON object per line with the fields
/// [`crate::parse::parse_found_review`] needs.
pub fn list_reviews_args(repo: &RepoSlug, number: u64) -> Vec<String> {
    vec![
        "api".into(),
        format!(
            "repos/{}/{}/pulls/{number}/reviews?per_page=100",
            repo.owner, repo.name
        ),
        "--paginate".into(),
        "--jq".into(),
        ".[] | {id, login: .user.login, commit_id, body, state, html_url}".into(),
    ]
}

/// The inline comments of one review, one compact JSON object per line.
pub fn review_comments_args(repo: &RepoSlug, number: u64, review: u64) -> Vec<String> {
    vec![
        "api".into(),
        format!(
            "repos/{}/{}/pulls/{number}/reviews/{review}/comments?per_page=100",
            repo.owner, repo.name
        ),
        "--paginate".into(),
        "--jq".into(),
        ".[] | {path, body}".into(),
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

/// Every milestone, open and closed (GitHub's maximum page; repos rarely have more).
pub fn milestones_args(repo: &RepoSlug) -> Vec<String> {
    vec![
        "api".into(),
        format!(
            "repos/{}/{}/milestones?state=all&per_page=100",
            repo.owner, repo.name
        ),
    ]
}

/// `gh api` writing milestones: `POST .../milestones` (`number` `None`), else `PATCH` or
/// `DELETE .../milestones/N`. A request body (`--input -`) goes with POST and PATCH.
pub fn milestone_write_args(repo: &RepoSlug, method: &str, number: Option<u64>) -> Vec<String> {
    let path = match number {
        Some(n) => format!("repos/{}/{}/milestones/{n}", repo.owner, repo.name),
        None => format!("repos/{}/{}/milestones", repo.owner, repo.name),
    };
    let mut args = vec!["api".into(), path, "--method".into(), method.into()];
    if method != "DELETE" {
        args.extend(["--input".into(), "-".into()]);
    }
    args
}

/// The JSON body creating a milestone (no due date: no `due_on`).
pub fn new_milestone_body(m: &NewMilestone) -> String {
    let mut body = serde_json::json!({ "title": m.title, "description": m.description });
    if let Some(due) = m.due_on {
        body["due_on"] = serde_json::json!(due.to_string());
    }
    body.to_string()
}

/// The JSON body of a milestone edit: only the fields it changes (`due_on: null` removes
/// the due date).
pub fn milestone_edit_body(edit: &MilestoneEdit) -> String {
    let mut body = serde_json::Map::new();
    if let Some(title) = &edit.title {
        body.insert("title".into(), serde_json::json!(title));
    }
    if let Some(description) = &edit.description {
        body.insert("description".into(), serde_json::json!(description));
    }
    if let Some(due) = edit.due_on {
        body.insert(
            "due_on".into(),
            serde_json::json!(due.map(|d| d.to_string())),
        );
    }
    if let Some(state) = edit.state {
        let state = match state {
            MilestoneState::Open => "open",
            MilestoneState::Closed => "closed",
        };
        body.insert("state".into(), serde_json::json!(state));
    }
    serde_json::Value::Object(body).to_string()
}

/// Issues and pull requests of milestone `number`, every page (`--slurp`: one array of
/// pages).
pub fn milestone_items_args(repo: &RepoSlug, number: u64) -> Vec<String> {
    vec![
        "api".into(),
        format!(
            "repos/{}/{}/issues?milestone={number}&state=all&per_page=100",
            repo.owner, repo.name
        ),
        "--paginate".into(),
        "--slurp".into(),
    ]
}

/// `POST repos/{o}/{r}/releases`, the body on stdin.
pub fn release_create_args(repo: &RepoSlug) -> Vec<String> {
    vec![
        "api".into(),
        format!("repos/{}/{}/releases", repo.owner, repo.name),
        "--method".into(),
        "POST".into(),
        "--input".into(),
        "-".into(),
    ]
}

/// The JSON body creating a draft release.
pub fn new_release_body(r: &vett_core::forge::NewRelease) -> String {
    serde_json::json!({
        "tag_name": r.tag,
        "name": r.name,
        "body": r.body,
        "draft": true,
    })
    .to_string()
}

pub fn issue_args(repo: &RepoSlug, number: u64) -> Vec<String> {
    vec![
        "api".into(),
        format!("repos/{}/{}/issues/{number}", repo.owner, repo.name),
    ]
}

/// Every comment of issue `number`, oldest first (`--slurp`: one array of pages).
pub fn issue_comments_args(repo: &RepoSlug, number: u64) -> Vec<String> {
    vec![
        "api".into(),
        format!(
            "repos/{}/{}/issues/{number}/comments?per_page=100",
            repo.owner, repo.name
        ),
        "--paginate".into(),
        "--slurp".into(),
    ]
}

/// The GraphQL query of [`milestone_linked_prs_args`]: each issue of the milestone with
/// the pull requests that close it (any state), 100 issues a page.
pub const LINKED_PRS_QUERY: &str = "query($owner: String!, $name: String!, $number: Int!, $endCursor: String) { repository(owner: $owner, name: $name) { milestone(number: $number) { issues(first: 100, after: $endCursor) { pageInfo { hasNextPage endCursor } nodes { number closedByPullRequestsReferences(first: 20, includeClosedPrs: true) { nodes { number title state url baseRefName author { login } } } } } } } }";

/// The pull requests linked to every issue of milestone `number`: one GraphQL query per
/// milestone (every page, `--slurp`: one array of pages).
pub fn milestone_linked_prs_args(repo: &RepoSlug, number: u64) -> Vec<String> {
    vec![
        "api".into(),
        "graphql".into(),
        "--paginate".into(),
        "--slurp".into(),
        "-f".into(),
        format!("query={LINKED_PRS_QUERY}"),
        "-f".into(),
        format!("owner={}", repo.owner),
        "-f".into(),
        format!("name={}", repo.name),
        "-F".into(),
        format!("number={number}"),
    ]
}

/// The fields [`issue_graph_query`] asks about one issue it links to (a parent or a
/// blocker).
const GRAPH_REF: &str = "number title state url repository { nameWithOwner }";

/// The GraphQL query of [`issue_graph_args`]: a repository's issues (open ones, or all with
/// `closed`) with their parent, blockers and closing pull requests, 50 a page.
pub fn issue_graph_query(closed: bool) -> String {
    let states = if closed { "[OPEN, CLOSED]" } else { "[OPEN]" };
    format!(
        "query($owner: String!, $name: String!, $endCursor: String) {{ repository(owner: $owner, name: $name) {{ issues(first: 50, after: $endCursor, states: {states}) {{ pageInfo {{ hasNextPage endCursor }} nodes {{ number title state url author {{ login }} assignees(first: 10) {{ nodes {{ login }} }} labels(first: 30) {{ nodes {{ name }} }} milestone {{ title }} parent {{ {GRAPH_REF} }} blockedBy(first: 50) {{ nodes {{ {GRAPH_REF} }} }} closedByPullRequestsReferences(first: 10, includeClosedPrs: true) {{ nodes {{ number title state url baseRefName author {{ login }} }} }} }} }} }} }}"
    )
}

/// Every issue of `repo` with its links (open ones, or all with `closed`): one paginated
/// GraphQL query (`--slurp`: one array of pages).
pub fn issue_graph_args(repo: &RepoSlug, closed: bool) -> Vec<String> {
    vec![
        "api".into(),
        "graphql".into(),
        "--paginate".into(),
        "--slurp".into(),
        "-f".into(),
        format!("query={}", issue_graph_query(closed)),
        "-f".into(),
        format!("owner={}", repo.owner),
        "-f".into(),
        format!("name={}", repo.name),
    ]
}

/// Most items one [`project_items_args`] query asks about (kept small to avoid GitHub
/// GraphQL 502s when multiple repositories are queried concurrently).
pub const PROJECT_ITEMS_BATCH: usize = 25;

/// The fragments of [`project_items_query`]: an issue's or pull request's first 10 project
/// items, each with its project and Status option (name and colour).
pub const PROJECT_ITEM_FRAGMENTS: &str = "fragment B on IssueOrPullRequest { ... on Issue { projectItems(first: 10) { nodes { ...P } } } ... on PullRequest { projectItems(first: 10) { nodes { ...P } } } } fragment P on ProjectV2Item { project { title number } fieldValueByName(name: \"Status\") { ... on ProjectV2ItemFieldSingleSelectValue { name color } } }";

/// One GraphQL query for the project items of every one of `numbers`: an alias `i<N>` per
/// item (numbers are integers, so inlining them is safe).
pub fn project_items_query(numbers: &[u64]) -> String {
    let aliases: Vec<String> = numbers
        .iter()
        .map(|n| format!("i{n}: issueOrPullRequest(number: {n}) {{ ...B }}"))
        .collect();
    format!(
        "query($owner: String!, $name: String!) {{ repository(owner: $owner, name: $name) {{ {} }} }} {PROJECT_ITEM_FRAGMENTS}",
        aliases.join(" ")
    )
}

/// The board Status of `numbers` (at most [`PROJECT_ITEMS_BATCH`]) of `repo`: one query.
pub fn project_items_args(repo: &RepoSlug, numbers: &[u64]) -> Vec<String> {
    vec![
        "api".into(),
        "graphql".into(),
        "-f".into(),
        format!("query={}", project_items_query(numbers)),
        "-f".into(),
        format!("owner={}", repo.owner),
        "-f".into(),
        format!("name={}", repo.name),
    ]
}

/// One GraphQL query for the sub-issue parent and blockers of every one of `numbers`
/// (issues; at most [`PROJECT_ITEMS_BATCH`]): an alias `i<N>` per issue.
pub fn issue_relations_query(numbers: &[u64]) -> String {
    let aliases: Vec<String> = numbers
        .iter()
        .map(|n| format!("i{n}: issue(number: {n}) {{ ...L }}"))
        .collect();
    format!(
        "query($owner: String!, $name: String!) {{ repository(owner: $owner, name: $name) {{ {} }} }} \
fragment L on Issue {{ parent {{ number repository {{ nameWithOwner }} }} \
blockedBy(first: 50) {{ nodes {{ number state repository {{ nameWithOwner }} }} }} }}",
        aliases.join(" ")
    )
}

/// The sub-issue parents and blockers of `numbers` (at most [`PROJECT_ITEMS_BATCH`]).
pub fn issue_relations_args(repo: &RepoSlug, numbers: &[u64]) -> Vec<String> {
    vec![
        "api".into(),
        "graphql".into(),
        "-f".into(),
        format!("query={}", issue_relations_query(numbers)),
        "-f".into(),
        format!("owner={}", repo.owner),
        "-f".into(),
        format!("name={}", repo.name),
    ]
}

/// The fragment of [`review_threads_query`]: a pull request's first 100 review threads,
/// each resolved or not and outdated or not.
pub const REVIEW_THREADS_FRAGMENT: &str =
    "fragment T on PullRequest { reviewThreads(first: 100) { nodes { isResolved isOutdated } } }";

/// One GraphQL query for the review threads of every one of `numbers`: an alias `p<N>` per
/// pull request (numbers are integers, so inlining them is safe).
pub fn review_threads_query(numbers: &[u64]) -> String {
    let aliases: Vec<String> = numbers
        .iter()
        .map(|n| format!("p{n}: pullRequest(number: {n}) {{ ...T }}"))
        .collect();
    format!(
        "query($owner: String!, $name: String!) {{ repository(owner: $owner, name: $name) {{ {} }} }} {REVIEW_THREADS_FRAGMENT}",
        aliases.join(" ")
    )
}

/// The review threads of pull requests `numbers` (at most [`PROJECT_ITEMS_BATCH`]) of
/// `repo`: one query.
pub fn review_threads_args(repo: &RepoSlug, numbers: &[u64]) -> Vec<String> {
    vec![
        "api".into(),
        "graphql".into(),
        "-f".into(),
        format!("query={}", review_threads_query(numbers)),
        "-f".into(),
        format!("owner={}", repo.owner),
        "-f".into(),
        format!("name={}", repo.name),
    ]
}

/// The reviews of pull request `number` and its review threads with their comments.
pub fn pr_feedback_args(repo: &RepoSlug, number: u64) -> Vec<String> {
    let query = "query($owner: String!, $name: String!, $number: Int!) { \
        repository(owner: $owner, name: $name) { pullRequest(number: $number) { \
        reviews(last: 30) { pageInfo { hasPreviousPage } nodes { author { login } state body } } \
        reviewThreads(last: 100) { pageInfo { hasPreviousPage } nodes { isResolved path line \
        comments(first: 20) { nodes { author { login } body } } } } } } }";
    vec![
        "api".into(),
        "graphql".into(),
        "-f".into(),
        format!("query={query}"),
        "-f".into(),
        format!("owner={}", repo.owner),
        "-f".into(),
        format!("name={}", repo.name),
        "-F".into(),
        format!("number={number}"),
    ]
}

pub fn labels_args(repo: &RepoSlug) -> Vec<String> {
    vec![
        "label".into(),
        "list".into(),
        "--repo".into(),
        repo.to_string(),
        "--json".into(),
        "name,color,description".into(),
        "--limit".into(),
        "500".into(),
    ]
}

fn edit_base(repo: &RepoSlug, kind: ItemKind, number: u64) -> Vec<String> {
    vec![
        kind.as_str().into(),
        "edit".into(),
        number.to_string(),
        "--repo".into(),
        repo.to_string(),
    ]
}

/// `POST` a comment on issue or pull request `number` (pull requests are issues to this
/// endpoint); the body is sent on stdin (see [`comment_body`]) and the comment's URL printed.
pub fn add_comment_args(repo: &RepoSlug, number: u64) -> Vec<String> {
    vec![
        "api".into(),
        format!(
            "repos/{}/{}/issues/{number}/comments",
            repo.owner, repo.name
        ),
        "--method".into(),
        "POST".into(),
        "--input".into(),
        "-".into(),
        "--jq".into(),
        ".html_url".into(),
    ]
}

/// The JSON request body of [`add_comment_args`].
pub fn comment_body(body: &str) -> String {
    serde_json::json!({ "body": body }).to_string()
}

/// `gh issue edit N --add-assignee a,b`.
pub fn add_assignees_args(repo: &RepoSlug, number: u64, logins: &[String]) -> Vec<String> {
    let mut args = edit_base(repo, ItemKind::Issue, number);
    args.extend(["--add-assignee".into(), logins.join(",")]);
    args
}

/// `gh issue|pr edit N --milestone T`, or `--remove-milestone` for `None`.
pub fn set_milestone_args(
    repo: &RepoSlug,
    kind: ItemKind,
    number: u64,
    milestone: Option<&str>,
) -> Vec<String> {
    let mut args = edit_base(repo, kind, number);
    match milestone {
        Some(title) => args.extend(["--milestone".into(), title.into()]),
        None => args.push("--remove-milestone".into()),
    }
    args
}

/// `gh pr ready N` (ready for review), or `gh pr ready N --undo` (back to draft).
pub fn set_pr_draft_args(repo: &RepoSlug, number: u64, draft: bool) -> Vec<String> {
    let mut args: Vec<String> = vec![
        "pr".into(),
        "ready".into(),
        number.to_string(),
        "--repo".into(),
        repo.to_string(),
    ];
    if draft {
        args.push("--undo".into());
    }
    args
}

/// `gh issue|pr edit N --add-label A --remove-label B ...`, one flag per label. `gh` splits
/// flag values on commas, so callers must refuse label names containing one.
pub fn edit_labels_args(
    repo: &RepoSlug,
    kind: ItemKind,
    number: u64,
    edit: &LabelEdit,
) -> Vec<String> {
    let mut args = edit_base(repo, kind, number);
    for name in &edit.add {
        args.extend(["--add-label".into(), name.clone()]);
    }
    for name in &edit.remove {
        args.extend(["--remove-label".into(), name.clone()]);
    }
    args
}

/// `gh issue|pr view N --json labels`: the labels an item has.
pub fn item_labels_args(repo: &RepoSlug, kind: ItemKind, number: u64) -> Vec<String> {
    vec![
        kind.as_str().into(),
        "view".into(),
        number.to_string(),
        "--repo".into(),
        repo.to_string(),
        "--json".into(),
        "labels".into(),
    ]
}

/// The open pull requests whose head branch is named `head`. `gh` matches the name alone,
/// forks included, so the parser drops the cross-repository ones; the limit leaves room for
/// forks using the same name.
pub fn pr_for_head_args(repo: &RepoSlug, head: &str) -> Vec<String> {
    vec![
        "pr".into(),
        "list".into(),
        "--repo".into(),
        repo.to_string(),
        format!("--head={head}"),
        "--state".into(),
        "open".into(),
        "--json".into(),
        "number,url,isCrossRepository".into(),
        "--limit".into(),
        "100".into(),
    ]
}

/// `gh pr create`; the body is sent on stdin (`--body-file -`). Values are joined to their
/// flags (`--title=…`), so one starting with `-` is never read as a flag.
pub fn create_pr_args(repo: &RepoSlug, pr: &NewPr) -> Vec<String> {
    let mut args = vec![
        "pr".into(),
        "create".into(),
        "--repo".into(),
        repo.to_string(),
        format!("--base={}", pr.base),
        format!("--head={}", pr.head),
        format!("--title={}", pr.title),
        "--body-file".into(),
        "-".into(),
    ];
    if pr.draft {
        args.push("--draft".into());
    }
    args
}

/// `gh issue create`; the body is sent on stdin. `gh` splits `--label` values on commas,
/// so callers must refuse label names containing one.
pub fn create_issue_args(repo: &RepoSlug, issue: &NewIssue) -> Vec<String> {
    let mut args = vec![
        "issue".into(),
        "create".into(),
        "--repo".into(),
        repo.to_string(),
        format!("--title={}", issue.title),
        "--body-file".into(),
        "-".into(),
    ];
    if let Some(m) = &issue.milestone {
        args.push(format!("--milestone={m}"));
    }
    for l in &issue.labels {
        args.push(format!("--label={l}"));
    }
    args
}

/// The fragment of [`BOARDS_QUERY`]: a board with its id, owner and Status field options.
pub const BOARD_FRAGMENT: &str = "fragment F on ProjectV2 { id number title owner { __typename ... on Organization { login } ... on User { login } } field(name: \"Status\") { ... on ProjectV2SingleSelectField { id options { id name } } } }";

/// The boards linked to the repository and those of its owner, each with its Status field.
pub fn boards_query() -> String {
    format!(
        "query($owner: String!, $name: String!) {{ repository(owner: $owner, name: $name) {{ projectsV2(first: 50) {{ nodes {{ ...F }} }} }} repositoryOwner(login: $owner) {{ ... on ProjectV2Owner {{ projectsV2(first: 100) {{ nodes {{ ...F }} }} }} }} }} {BOARD_FRAGMENT}"
    )
}

/// One GraphQL query for the boards [`boards_query`] lists.
pub fn boards_args(repo: &RepoSlug) -> Vec<String> {
    vec![
        "api".into(),
        "graphql".into(),
        "-f".into(),
        format!("query={}", boards_query()),
        "-f".into(),
        format!("owner={}", repo.owner),
        "-f".into(),
        format!("name={}", repo.name),
    ]
}

/// Adds the item at `url` to board `number` of `owner`; prints the new item as JSON.
pub fn item_add_args(number: u64, owner: &str, url: &str) -> Vec<String> {
    vec![
        "project".into(),
        "item-add".into(),
        number.to_string(),
        format!("--owner={owner}"),
        format!("--url={url}"),
        "--format".into(),
        "json".into(),
    ]
}

/// Sets the single-select field `field` of board item `item` to option `option`.
pub fn item_edit_args(item: &str, project: &str, field: &str, option: &str) -> Vec<String> {
    vec![
        "project".into(),
        "item-edit".into(),
        format!("--id={item}"),
        format!("--project-id={project}"),
        format!("--field-id={field}"),
        format!("--single-select-option-id={option}"),
    ]
}

/// The fragment of [`project_views_args`]: a board with its saved views.
pub const VIEWS_FRAGMENT: &str = "fragment V on ProjectV2 { number title views(first: 50) { nodes { number name layout filter sortByFields(first: 10) { nodes { direction field { ... on ProjectV2FieldCommon { name } } } } } } }";

/// The repository's linked boards and its owner's, each with its views.
pub fn project_views_args(repo: &RepoSlug) -> Vec<String> {
    let q = format!(
        "query($owner: String!, $name: String!) {{ repository(owner: $owner, name: $name) {{ projectsV2(first: 50) {{ nodes {{ ...V }} }} }} repositoryOwner(login: $owner) {{ ... on ProjectV2Owner {{ projectsV2(first: 100) {{ nodes {{ ...V }} }} }} }} }} {VIEWS_FRAGMENT}"
    );
    vec![
        "api".into(),
        "graphql".into(),
        "-f".into(),
        format!("query={q}"),
        "-f".into(),
        format!("owner={}", repo.owner),
        "-f".into(),
        format!("name={}", repo.name),
    ]
}

/// A board's fields and its items (those matching `$q`, a view filter, when given) with
/// their field values, paginated over items.
pub fn project_snapshot_query(org: bool) -> String {
    let owner = if org { "organization" } else { "user" };
    format!(
        "query($login: String!, $number: Int!, $endCursor: String, $q: String) {{ {owner}(login: $login) {{ projectV2(number: $number) {{ number title \
fields(first: 50) {{ nodes {{ __typename ... on ProjectV2FieldCommon {{ name dataType }} ... on ProjectV2SingleSelectField {{ options {{ name }} }} \
... on ProjectV2IterationField {{ configuration {{ iterations {{ id title startDate duration }} completedIterations {{ id title startDate duration }} }} }} }} }} \
items(first: 100, after: $endCursor, query: $q) {{ pageInfo {{ hasNextPage endCursor }} nodes {{ isArchived \
fieldValues(first: 50) {{ nodes {{ __typename \
... on ProjectV2ItemFieldTextValue {{ text field {{ ... on ProjectV2FieldCommon {{ name }} }} }} \
... on ProjectV2ItemFieldNumberValue {{ number field {{ ... on ProjectV2FieldCommon {{ name }} }} }} \
... on ProjectV2ItemFieldDateValue {{ date field {{ ... on ProjectV2FieldCommon {{ name }} }} }} \
... on ProjectV2ItemFieldSingleSelectValue {{ name color field {{ ... on ProjectV2FieldCommon {{ name }} }} }} \
... on ProjectV2ItemFieldIterationValue {{ title iterationId field {{ ... on ProjectV2FieldCommon {{ name }} }} }} }} }} \
content {{ __typename \
... on DraftIssue {{ title createdAt updatedAt author: creator {{ login }} }} \
... on Issue {{ number title url state stateReason createdAt updatedAt closedAt repository {{ nameWithOwner }} author {{ login }} \
  assignees(first: 10) {{ nodes {{ login }} }} labels(first: 50) {{ nodes {{ name }} }} milestone {{ title }} issueType {{ name }} \
  parent {{ number repository {{ nameWithOwner }} }} \
  blockedBy(first: 50) {{ nodes {{ number state repository {{ nameWithOwner }} }} }} \
  closedByPullRequestsReferences(first: 20, includeClosedPrs: true) {{ nodes {{ number title state url baseRefName author {{ login }} }} }} }} \
... on PullRequest {{ number title url state isDraft createdAt updatedAt closedAt repository {{ nameWithOwner }} author {{ login }} \
  assignees(first: 10) {{ nodes {{ login }} }} labels(first: 50) {{ nodes {{ name }} }} milestone {{ title }} }} }} }} }} }} }} }}"
    )
}

/// `--paginate --slurp` over [`project_snapshot_query`] for board `number` of `login`;
/// GitHub applies `filter` (view filter syntax) when given.
pub fn project_snapshot_args(
    login: &str,
    org: bool,
    number: u64,
    filter: Option<&str>,
) -> Vec<String> {
    let mut args: Vec<String> = vec![
        "api".into(),
        "graphql".into(),
        "--paginate".into(),
        "--slurp".into(),
        "-f".into(),
        format!("query={}", project_snapshot_query(org)),
        "-f".into(),
        format!("login={login}"),
        "-F".into(),
        format!("number={number}"),
    ];
    if let Some(q) = filter.filter(|q| !q.trim().is_empty()) {
        args.extend(["-f".into(), format!("q={q}")]);
    }
    args
}

/// `gh api -X POST repos/{o}/{r}/labels`: answers with the label as GitHub stored it.
pub fn create_label_args(repo: &RepoSlug, label: &NewLabel) -> Vec<String> {
    let mut args: Vec<String> = vec![
        "api".into(),
        "-X".into(),
        "POST".into(),
        format!("repos/{repo}/labels"),
        "-f".into(),
        format!("name={}", label.name),
    ];
    if let Some(color) = &label.color {
        args.extend(["-f".into(), format!("color={color}")]);
    }
    args.extend(["-f".into(), format!("description={}", label.description)]);
    args
}

/// The node ids of issue `a` (with its parent's) and, when given, of issue `b`.
pub fn issue_ids_query(with_b: bool) -> String {
    if with_b {
        "query($owner: String!, $name: String!, $a: Int!, $b: Int!) { repository(owner: $owner, name: $name) { a: issue(number: $a) { id parent { id } } b: issue(number: $b) { id } } }".to_string()
    } else {
        "query($owner: String!, $name: String!, $a: Int!) { repository(owner: $owner, name: $name) { a: issue(number: $a) { id parent { id } } } }".to_string()
    }
}

pub fn issue_ids_args(repo: &RepoSlug, a: u64, b: Option<u64>) -> Vec<String> {
    let mut args: Vec<String> = vec![
        "api".into(),
        "graphql".into(),
        "-f".into(),
        format!("query={}", issue_ids_query(b.is_some())),
        "-f".into(),
        format!("owner={}", repo.owner),
        "-f".into(),
        format!("name={}", repo.name),
        "-F".into(),
        format!("a={a}"),
    ];
    if let Some(b) = b {
        args.extend(["-F".into(), format!("b={b}")]);
    }
    args
}

pub const ADD_SUB_ISSUE: &str = "mutation($issue: ID!, $sub: ID!) { addSubIssue(input: {issueId: $issue, subIssueId: $sub, replaceParent: true}) { clientMutationId } }";
pub const REMOVE_SUB_ISSUE: &str = "mutation($issue: ID!, $sub: ID!) { removeSubIssue(input: {issueId: $issue, subIssueId: $sub}) { clientMutationId } }";
pub const ADD_BLOCKED_BY: &str = "mutation($issue: ID!, $by: ID!) { addBlockedBy(input: {issueId: $issue, blockingIssueId: $by}) { clientMutationId } }";
pub const REMOVE_BLOCKED_BY: &str = "mutation($issue: ID!, $by: ID!) { removeBlockedBy(input: {issueId: $issue, blockingIssueId: $by}) { clientMutationId } }";

/// `gh api graphql` running `mutation` with string variables `vars`.
pub fn mutation_args(mutation: &str, vars: &[(&str, &str)]) -> Vec<String> {
    let mut args: Vec<String> = vec![
        "api".into(),
        "graphql".into(),
        "-f".into(),
        format!("query={mutation}"),
    ];
    for (k, v) in vars {
        args.extend(["-f".into(), format!("{k}={v}")]);
    }
    args
}

/// GitHub's largest REST page.
pub const REST_PAGE: u32 = 100;

/// `GET /rate_limit`: both budgets. Free: it does not count against either.
pub fn rate_limit_args() -> Vec<String> {
    vec!["api".into(), "rate_limit".into()]
}

fn rest_state(state: StateFilter) -> &'static str {
    match state {
        StateFilter::Open => "open",
        StateFilter::Closed => "closed",
    }
}

/// Page `page` (from 1) of a repository's pull requests over REST, newest update first:
/// the fallback for `gh pr list` (GraphQL) while the GraphQL budget is low.
pub fn rest_pulls_args(
    repo: &RepoSlug,
    state: StateFilter,
    page: u32,
    per_page: u32,
) -> Vec<String> {
    vec![
        "api".into(),
        format!(
            "repos/{}/{}/pulls?state={}&sort=updated&direction=desc&per_page={per_page}&page={page}",
            repo.owner,
            repo.name,
            rest_state(state)
        ),
    ]
}

/// Page `page` (from 1) of a repository's issues over REST (pull requests included; the
/// parser drops them), newest update first, assigned to `assignee` when given.
pub fn rest_issues_args(
    repo: &RepoSlug,
    state: StateFilter,
    assignee: Option<&str>,
    page: u32,
    per_page: u32,
) -> Vec<String> {
    let mut path = format!(
        "repos/{}/{}/issues?state={}&sort=updated&direction=desc&per_page={per_page}&page={page}",
        repo.owner,
        repo.name,
        rest_state(state)
    );
    if let Some(login) = assignee {
        path.push_str("&assignee=");
        path.push_str(login);
    }
    vec!["api".into(), path]
}

fn actions(repo: &RepoSlug, path: &str) -> String {
    format!("repos/{}/{}/actions/{path}", repo.owner, repo.name)
}

/// The newest workflow runs, at most `limit` (GitHub gives up to 100).
pub fn workflow_runs_args(repo: &RepoSlug, limit: u32) -> Vec<String> {
    let limit = limit.clamp(1, 100);
    vec![
        "api".into(),
        actions(repo, &format!("runs?per_page={limit}")),
    ]
}

/// Jobs in a page of [`run_jobs_args`].
pub const JOBS_PAGE: usize = 100;

/// Page `page` (from 1) of the jobs of a run's latest attempt.
pub fn run_jobs_args(repo: &RepoSlug, run: u64, page: u32) -> Vec<String> {
    vec![
        "api".into(),
        actions(
            repo,
            &format!("runs/{run}/jobs?per_page={JOBS_PAGE}&page={page}"),
        ),
    ]
}

/// Newer `gh` refuses to print a response with escape sequences, as most logs have, without
/// this flag; older ones do not know it.
pub const ALLOW_ESCAPES: &str = "--allow-escape-sequences";

/// The log of a finished job.
pub fn job_log_args(repo: &RepoSlug, job: u64, allow_escapes: bool) -> Vec<String> {
    let mut args = vec!["api".into(), actions(repo, &format!("jobs/{job}/logs"))];
    if allow_escapes {
        args.push(ALLOW_ESCAPES.into());
    }
    args
}

pub fn rerun_failed_jobs_args(repo: &RepoSlug, run: u64) -> Vec<String> {
    vec![
        "api".into(),
        actions(repo, &format!("runs/{run}/rerun-failed-jobs")),
        "--method".into(),
        "POST".into(),
    ]
}
