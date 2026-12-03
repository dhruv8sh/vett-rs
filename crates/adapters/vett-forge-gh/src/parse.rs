//! Decodes `gh --json` output and classifies `gh` failures.

use std::collections::HashMap;

use serde::Deserialize;
use serde::de::DeserializeOwned;
use vett_core::Timestamp;
use vett_core::error::{PortError, PortErrorKind};
use vett_core::forge::{
    BoardInfo, BoardRef, Created, ForgeItem, Issue, ItemKind, ItemState, Label, LinkedPr,
    Milestone, MilestoneState, PrReviewState, PrReviews, ProjectItem, PullRequest, SubmittedReview,
};
use vett_core::project::RepoSlug;
use vett_core::review::ReviewRequest;

#[derive(Deserialize)]
struct GhUser {
    login: String,
}

#[derive(Deserialize)]
struct GhLabel {
    name: String,
}

#[derive(Deserialize)]
struct GhMilestoneRef {
    title: String,
}

fn milestone_title(m: Option<GhMilestoneRef>) -> Option<String> {
    m.map(|m| m.title)
}

fn label_names(labels: Vec<GhLabel>) -> Vec<String> {
    labels.into_iter().map(|l| l.name).collect()
}

/// A requested reviewer: a user (`login`) or a team (`slug`, else `name`).
#[derive(Deserialize)]
struct GhRequestedReviewer {
    #[serde(default)]
    login: Option<String>,
    #[serde(default)]
    slug: Option<String>,
    #[serde(default)]
    name: Option<String>,
}

#[derive(Deserialize)]
struct GhPrReview {
    author: Option<GhUser>,
    state: String,
}

fn pr_review_state(raw: &str) -> Option<PrReviewState> {
    Some(match raw {
        "APPROVED" => PrReviewState::Approved,
        "CHANGES_REQUESTED" => PrReviewState::ChangesRequested,
        "COMMENTED" => PrReviewState::Commented,
        "DISMISSED" => PrReviewState::Dismissed,
        "PENDING" => PrReviewState::Pending,
        _ => return None,
    })
}

/// `reviewRequests` and `reviews` (oldest first, as gh lists them); unknown states are skipped.
fn pr_reviews(requests: Vec<GhRequestedReviewer>, reviews: Vec<GhPrReview>) -> PrReviews {
    PrReviews {
        requested: requests
            .into_iter()
            .filter_map(|r| r.login.or(r.slug).or(r.name))
            .collect(),
        reviews: reviews
            .into_iter()
            .filter_map(|r| {
                Some(SubmittedReview {
                    state: pr_review_state(&r.state)?,
                    author: login(r.author),
                })
            })
            .collect(),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GhPr {
    number: u64,
    title: String,
    author: Option<GhUser>,
    state: String,
    is_draft: bool,
    url: String,
    head_ref_name: String,
    #[serde(default)]
    base_ref_name: String,
    #[serde(default)]
    milestone: Option<GhMilestoneRef>,
    #[serde(default)]
    labels: Vec<GhLabel>,
    updated_at: Timestamp,
    #[serde(default)]
    review_requests: Vec<GhRequestedReviewer>,
    #[serde(default)]
    reviews: Vec<GhPrReview>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GhReviewRequest {
    number: u64,
    title: String,
    author: Option<GhUser>,
    url: String,
    base_ref_name: String,
    head_ref_name: String,
    head_ref_oid: String,
    updated_at: Timestamp,
    #[serde(default)]
    is_draft: bool,
    #[serde(default)]
    milestone: Option<GhMilestoneRef>,
    #[serde(default)]
    labels: Vec<GhLabel>,
    #[serde(default)]
    review_requests: Vec<GhRequestedReviewer>,
    #[serde(default)]
    reviews: Vec<GhPrReview>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GhHead {
    head_ref_oid: String,
}

#[derive(Deserialize)]
struct GhReview {
    html_url: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GhIssue {
    number: u64,
    title: String,
    author: Option<GhUser>,
    #[serde(default)]
    assignees: Vec<GhUser>,
    state: String,
    #[serde(default)]
    labels: Vec<GhLabel>,
    #[serde(default)]
    milestone: Option<GhMilestoneRef>,
    url: String,
    updated_at: Timestamp,
}

fn state(raw: &str) -> ItemState {
    match raw {
        "OPEN" => ItemState::Open,
        "MERGED" => ItemState::Merged,
        _ => ItemState::Closed,
    }
}

/// A deleted account has a `null` author; show it the way GitHub does.
fn login(user: Option<GhUser>) -> String {
    user.map_or_else(|| "ghost".to_string(), |u| u.login)
}

fn decode<T: DeserializeOwned>(json: &str) -> Result<T, PortError> {
    serde_json::from_str(json)
        .map_err(|e| PortError::internal(format!("unexpected output from gh: {e}")))
}

pub fn parse_prs(repo: &RepoSlug, json: &str) -> Result<Vec<PullRequest>, PortError> {
    let raw: Vec<GhPr> = decode(json)?;
    Ok(raw
        .into_iter()
        .map(|p| PullRequest {
            repo: repo.clone(),
            number: p.number,
            title: p.title,
            author: login(p.author),
            state: state(&p.state),
            is_draft: p.is_draft,
            url: p.url,
            head_ref: p.head_ref_name,
            base_ref: p.base_ref_name,
            milestone: milestone_title(p.milestone),
            labels: label_names(p.labels),
            updated_at: p.updated_at,
            board_status: None,
            reviews: pr_reviews(p.review_requests, p.reviews),
        })
        .collect())
}

pub fn parse_issues(repo: &RepoSlug, json: &str) -> Result<Vec<Issue>, PortError> {
    let raw: Vec<GhIssue> = decode(json)?;
    Ok(raw
        .into_iter()
        .map(|i| Issue {
            repo: repo.clone(),
            number: i.number,
            title: i.title,
            author: login(i.author),
            assignees: i.assignees.into_iter().map(|u| u.login).collect(),
            state: state(&i.state),
            labels: label_names(i.labels),
            milestone: milestone_title(i.milestone),
            url: i.url,
            updated_at: i.updated_at,
            board_status: None,
        })
        .collect())
}

fn review_request(repo: &RepoSlug, p: GhReviewRequest) -> ReviewRequest {
    ReviewRequest {
        repo: repo.clone(),
        number: p.number,
        title: p.title,
        author: login(p.author),
        url: p.url,
        base_ref: p.base_ref_name,
        head_ref: p.head_ref_name,
        head_sha: p.head_ref_oid,
        updated_at: p.updated_at,
        is_draft: p.is_draft,
        milestone: milestone_title(p.milestone),
        labels: label_names(p.labels),
        board_status: None,
        reviews: pr_reviews(p.review_requests, p.reviews),
    }
}

/// Output of `gh pr list --json ...` for review requests.
pub fn parse_review_requests(repo: &RepoSlug, json: &str) -> Result<Vec<ReviewRequest>, PortError> {
    let raw: Vec<GhReviewRequest> = decode(json)?;
    Ok(raw.into_iter().map(|p| review_request(repo, p)).collect())
}

/// Output of `gh pr view --json ...`.
pub fn parse_pull_info(repo: &RepoSlug, json: &str) -> Result<ReviewRequest, PortError> {
    Ok(review_request(repo, decode(json)?))
}

/// Output of `gh pr view --json headRefOid`.
pub fn parse_pr_head(json: &str) -> Result<String, PortError> {
    Ok(decode::<GhHead>(json)?.head_ref_oid)
}

/// Response of the create-review endpoint: the review's web URL.
pub fn parse_review_url(json: &str) -> Result<String, PortError> {
    Ok(decode::<GhReview>(json)?.html_url)
}

#[derive(Deserialize)]
struct GhMilestone {
    number: u64,
    title: String,
    #[serde(default)]
    description: Option<String>,
    state: String,
    #[serde(default)]
    due_on: Option<Timestamp>,
    open_issues: u64,
    closed_issues: u64,
    html_url: String,
}

/// Output of `gh api repos/{o}/{r}/milestones`.
pub fn parse_milestones(repo: &RepoSlug, json: &str) -> Result<Vec<Milestone>, PortError> {
    let raw: Vec<GhMilestone> = decode(json)?;
    Ok(raw
        .into_iter()
        .map(|m| Milestone {
            repo: repo.clone(),
            number: m.number,
            title: m.title,
            description: m.description.unwrap_or_default(),
            state: if m.state == "open" {
                MilestoneState::Open
            } else {
                MilestoneState::Closed
            },
            due_on: m.due_on,
            open_issues: m.open_issues,
            closed_issues: m.closed_issues,
            url: m.html_url,
        })
        .collect())
}

#[derive(Deserialize)]
struct GhRestIssue {
    number: u64,
    title: String,
    user: Option<GhUser>,
    state: String,
    html_url: String,
    #[serde(default)]
    labels: Vec<GhLabel>,
    #[serde(default)]
    milestone: Option<GhMilestoneRef>,
    updated_at: Timestamp,
    #[serde(default)]
    body: Option<String>,
    /// Present on pull requests only.
    #[serde(default)]
    pull_request: Option<serde::de::IgnoredAny>,
}

/// Output of `gh api repos/{o}/{r}/issues?milestone=N --paginate --slurp`: an array of
/// pages. The issues endpoint also lists pull requests (they carry a `pull_request`
/// object); those are left out: a milestone's items are its issues.
pub fn parse_milestone_items(repo: &RepoSlug, json: &str) -> Result<Vec<ForgeItem>, PortError> {
    let pages: Vec<Vec<GhRestIssue>> = decode(json)?;
    Ok(pages
        .into_iter()
        .flatten()
        .filter(|i| i.pull_request.is_none())
        .map(|i| rest_issue(repo, i))
        .collect())
}

fn rest_issue(repo: &RepoSlug, i: GhRestIssue) -> ForgeItem {
    ForgeItem {
        repo: repo.clone(),
        kind: ItemKind::Issue,
        number: i.number,
        title: i.title,
        author: login(i.user),
        state: match i.state.as_str() {
            "open" => ItemState::Open,
            _ => ItemState::Closed,
        },
        url: i.html_url,
        milestone: milestone_title(i.milestone),
        labels: label_names(i.labels),
        updated_at: i.updated_at,
        body: i.body.unwrap_or_default(),
        linked_prs: Vec::new(),
        board_status: None,
    }
}

/// Output of `gh api repos/{o}/{r}/issues/N`. `Invalid` for a pull request.
pub fn parse_issue(repo: &RepoSlug, json: &str) -> Result<ForgeItem, PortError> {
    let issue: GhRestIssue = decode(json)?;
    if issue.pull_request.is_some() {
        return Err(PortError::new(
            PortErrorKind::Invalid,
            format!("{repo}#{} is a pull request, not an issue", issue.number),
        ));
    }
    Ok(rest_issue(repo, issue))
}

#[derive(Deserialize)]
struct GqlPage {
    data: GqlData,
}

#[derive(Deserialize)]
struct GqlData {
    repository: Option<GqlRepository>,
}

#[derive(Deserialize)]
struct GqlRepository {
    milestone: Option<GqlMilestone>,
}

#[derive(Deserialize)]
struct GqlMilestone {
    issues: GqlNodes<GqlIssue>,
}

#[derive(Deserialize)]
struct GqlNodes<T> {
    #[serde(default = "Vec::new")]
    nodes: Vec<Option<T>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GqlIssue {
    number: u64,
    closed_by_pull_requests_references: Option<GqlNodes<GqlPr>>,
}

#[derive(Deserialize)]
struct GqlPr {
    number: u64,
    title: String,
    state: String,
    url: String,
    #[serde(default, rename = "baseRefName")]
    base_ref_name: String,
    author: Option<GhUser>,
}

/// Output of `gh api graphql --paginate --slurp` with
/// [`LINKED_PRS_QUERY`](crate::args::LINKED_PRS_QUERY): an array of pages. Issues without
/// linked PRs are left out. `NotFound` when the repository or milestone does not exist.
pub fn parse_linked_prs(json: &str) -> Result<HashMap<u64, Vec<LinkedPr>>, PortError> {
    let pages: Vec<GqlPage> = decode(json)?;
    let mut linked = HashMap::new();
    for page in pages {
        let Some(milestone) = page.data.repository.and_then(|r| r.milestone) else {
            return Err(PortError::new(
                PortErrorKind::NotFound,
                "repository or milestone not found",
            ));
        };
        for issue in milestone.issues.nodes.into_iter().flatten() {
            let prs: Vec<LinkedPr> = issue
                .closed_by_pull_requests_references
                .map(|r| r.nodes)
                .unwrap_or_default()
                .into_iter()
                .flatten()
                .map(|p| LinkedPr {
                    number: p.number,
                    title: p.title,
                    author: login(p.author),
                    state: match p.state.as_str() {
                        "MERGED" => ItemState::Merged,
                        "OPEN" => ItemState::Open,
                        _ => ItemState::Closed,
                    },
                    url: p.url,
                    base_ref: p.base_ref_name,
                    board_status: None,
                })
                .collect();
            if !prs.is_empty() {
                linked.insert(issue.number, prs);
            }
        }
    }
    Ok(linked)
}

#[derive(Deserialize)]
struct GqlBoardResponse {
    data: GqlBoardData,
}

#[derive(Deserialize)]
struct GqlBoardData {
    /// Alias `i<N>` to the item (`null` when there is none).
    repository: Option<HashMap<String, Option<GqlBoardItem>>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GqlBoardItem {
    #[serde(default)]
    project_items: Option<GqlNodes<GqlProjectItem>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GqlProjectItem {
    project: Option<GqlProject>,
    /// `null` when the project has no Status field or the item no value in it; `{}` when
    /// the field is not a single select.
    #[serde(default)]
    field_value_by_name: Option<GqlStatusValue>,
}

#[derive(Deserialize)]
struct GqlProject {
    title: String,
    number: u64,
}

#[derive(Deserialize)]
struct GqlStatusValue {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    color: Option<String>,
}

/// Output of `gh api graphql` with [`project_items_query`](crate::args::project_items_query):
/// item number to its project items, in GitHub's order. Items on no project are left out.
/// `NotFound` when the repository does not exist.
pub fn parse_project_items(json: &str) -> Result<HashMap<u64, Vec<ProjectItem>>, PortError> {
    let response: GqlBoardResponse = decode(json)?;
    let Some(repository) = response.data.repository else {
        return Err(PortError::new(
            PortErrorKind::NotFound,
            "repository not found",
        ));
    };
    let mut found = HashMap::new();
    for (alias, item) in repository {
        let Some(number) = alias.strip_prefix('i').and_then(|n| n.parse::<u64>().ok()) else {
            continue;
        };
        let items: Vec<ProjectItem> = item
            .and_then(|i| i.project_items)
            .map(|n| n.nodes)
            .unwrap_or_default()
            .into_iter()
            .flatten()
            .filter_map(|p| {
                let project = p.project?;
                let status = p
                    .field_value_by_name
                    .and_then(|v| Some((v.name?, v.color.unwrap_or_default())));
                Some(ProjectItem {
                    project_title: project.title,
                    project_number: project.number,
                    status,
                })
            })
            .collect();
        if !items.is_empty() {
            found.insert(number, items);
        }
    }
    Ok(found)
}

#[derive(Deserialize)]
struct GhRepoLabel {
    name: String,
    #[serde(default)]
    color: String,
    #[serde(default)]
    description: Option<String>,
}

/// Output of `gh label list --json name,color,description`.
pub fn parse_labels(repo: &RepoSlug, json: &str) -> Result<Vec<Label>, PortError> {
    let raw: Vec<GhRepoLabel> = decode(json)?;
    Ok(raw
        .into_iter()
        .map(|l| Label {
            repo: repo.clone(),
            name: l.name,
            color: l.color,
            description: l.description.unwrap_or_default(),
        })
        .collect())
}

/// Maps a failed `gh` run's stderr to a `PortError`. Matching is case-insensitive.
pub fn classify_failure(stderr: &str) -> PortError {
    let text = stderr.trim();
    let lower = text.to_lowercase();
    let has = |needles: &[&str]| needles.iter().any(|n| lower.contains(n));
    if has(&["gh auth login", "authentication", "not logged in"]) {
        PortError::new(PortErrorKind::Auth, "GitHub CLI is not authenticated")
            .with_hint("run `gh auth login`")
    } else if has(&[
        "could not resolve to a repository",
        "could not resolve to a pullrequest",
        "http 404",
    ]) {
        PortError::new(PortErrorKind::NotFound, first_line(text))
            .with_hint("check the repository exists and you have access")
    } else if has(&["rate limit"]) {
        PortError::new(PortErrorKind::RateLimited, "GitHub API rate limit exceeded")
            .with_hint("wait a few minutes and retry")
    } else if has(&[
        "could not resolve host",
        "connection refused",
        "timeout",
        "network is unreachable",
    ]) {
        PortError::new(PortErrorKind::Unavailable, "cannot reach GitHub")
            .with_hint("check your network connection")
    } else {
        PortError::internal(format!("gh failed: {}", first_line(text)))
    }
}

/// Like [`classify_failure`], but also reads GitHub's JSON error body from `stdout`, which
/// `gh api` prints on failure: HTTP 422 (validation failed, e.g. a comment on a line that
/// is not part of the diff) becomes `Invalid` carrying GitHub's explanation.
pub fn classify_output_failure(stderr: &str, stdout: &str) -> PortError {
    if stderr.to_lowercase().contains("http 422") {
        let detail = github_error_detail(stdout).unwrap_or_else(|| first_line(stderr.trim()));
        return PortError::new(
            PortErrorKind::Invalid,
            format!("GitHub rejected the request: {detail}"),
        )
        .with_hint(
            "fix the draft (a comment's line must be part of the pull request diff) and try again",
        );
    }
    classify_failure(stderr)
}

/// `message` plus each entry of `errors` (strings or objects with a `message`) of GitHub's
/// error JSON.
fn github_error_detail(body: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(body.trim()).ok()?;
    let mut parts = Vec::new();
    if let Some(message) = value.get("message").and_then(|m| m.as_str()) {
        parts.push(message.to_string());
    }
    if let Some(errors) = value.get("errors").and_then(|e| e.as_array()) {
        for error in errors {
            let text = error.as_str().map(str::to_string).or_else(|| {
                error
                    .get("message")
                    .and_then(|m| m.as_str())
                    .map(str::to_string)
            });
            parts.extend(text);
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("; "))
    }
}

/// Whether a failed `gh api` POST may nevertheless have created the resource: the server
/// failed after (or while) handling it, or the connection broke mid-request. Definite
/// refusals (4xx, DNS failure, connection refused) are not ambiguous.
pub fn post_may_have_succeeded(stderr: &str) -> bool {
    let lower = stderr.to_lowercase();
    let server_error = ["http 500", "http 502", "http 503", "http 504", "http 52"]
        .iter()
        .any(|n| lower.contains(n));
    server_error
        || [
            "timeout",
            "timed out",
            "connection reset",
            "broken pipe",
            "unexpected eof",
            "tls",
            "i/o",
        ]
        .iter()
        .any(|n| lower.contains(n))
}

fn first_line(text: &str) -> String {
    text.lines()
        .next()
        .filter(|l| !l.is_empty())
        .unwrap_or("no error output")
        .to_string()
}

#[derive(Deserialize)]
struct GhCreatedRef {
    number: u64,
    url: String,
}

/// Output of [`crate::args::pr_for_head_args`]: the open pull request, if any.
pub fn parse_pr_for_head(json: &str) -> Result<Option<Created>, PortError> {
    let found: Vec<GhCreatedRef> = decode(json)?;
    Ok(found.into_iter().next().map(|p| Created {
        number: p.number,
        url: p.url,
    }))
}

/// The last `https://github.com/.../pull/N` (or `/issues/N`) URL `gh pr|issue create`
/// printed, and its number.
pub fn parse_created(stdout: &str, kind: ItemKind) -> Result<Created, PortError> {
    let segment = match kind {
        ItemKind::Pr => "/pull/",
        ItemKind::Issue => "/issues/",
    };
    stdout
        .lines()
        .rev()
        .map(str::trim)
        .find_map(|line| {
            let (_, tail) = line.rsplit_once(segment)?;
            let number = tail.trim_end_matches('/').parse().ok()?;
            line.starts_with("https://").then(|| Created {
                number,
                url: line.to_string(),
            })
        })
        .ok_or_else(|| {
            PortError::internal(format!(
                "gh did not print the new {}'s URL: {}",
                kind.as_str(),
                first_line(stdout.trim())
            ))
        })
}

/// The URL of the open pull request `gh pr create` names when one already exists for the
/// head (`a pull request for branch "x" into branch "y" already exists:` then the URL).
pub fn already_exists_url(stderr: &str) -> Option<String> {
    let lower = stderr.to_lowercase();
    if !lower.contains("already exists") {
        return None;
    }
    stderr
        .split_whitespace()
        .find(|w| w.starts_with("https://") && w.contains("/pull/"))
        .map(|w| w.trim_end_matches(['.', ',']).to_string())
}

/// A board as the GraphQL query returns it, with the ids `gh project item-edit` needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoardDetail {
    pub id: String,
    pub info: BoardInfo,
    /// The Status field's id and options (id, name), if the board has one.
    pub status_field: Option<(String, Vec<(String, String)>)>,
}

#[derive(Deserialize)]
struct GqlBoards {
    data: Option<GqlBoardsData>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GqlBoardsData {
    repository: Option<GqlProjects>,
    repository_owner: Option<GqlProjects>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GqlProjects {
    #[serde(default)]
    projects_v2: Option<GqlBoardNodes>,
}

#[derive(Deserialize)]
struct GqlBoardNodes {
    #[serde(default)]
    nodes: Vec<Option<GqlBoard>>,
}

#[derive(Deserialize)]
struct GqlBoard {
    id: String,
    number: u64,
    title: String,
    #[serde(default)]
    owner: Option<GqlLogin>,
    #[serde(default)]
    field: Option<GqlField>,
}

#[derive(Deserialize)]
struct GqlLogin {
    #[serde(default)]
    login: Option<String>,
}

#[derive(Deserialize)]
struct GqlField {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    options: Vec<GqlOption>,
}

#[derive(Deserialize)]
struct GqlOption {
    id: String,
    name: String,
}

/// Output of [`crate::args::boards_args`]: the board `board` names (by number, or by title
/// ignoring case; the repository's linked boards first). `NotFound` when none matches.
pub fn parse_board(
    json: &str,
    repo: &RepoSlug,
    board: &BoardRef,
) -> Result<BoardDetail, PortError> {
    let raw: GqlBoards = decode(json)?;
    let data = raw
        .data
        .ok_or_else(|| PortError::internal("GitHub returned no board data"))?;
    let nodes = [data.repository, data.repository_owner]
        .into_iter()
        .flatten()
        .filter_map(|p| p.projects_v2)
        .flat_map(|n| n.nodes)
        .flatten();
    for b in nodes {
        let hit = match board {
            BoardRef::Number(n) => b.number == *n,
            BoardRef::Title(t) => b.title.eq_ignore_ascii_case(t),
        };
        if !hit {
            continue;
        }
        let status_field = b.field.and_then(|f| {
            let id = f.id?;
            Some((
                id,
                f.options
                    .into_iter()
                    .map(|o| (o.id, o.name))
                    .collect::<Vec<_>>(),
            ))
        });
        return Ok(BoardDetail {
            id: b.id,
            info: BoardInfo {
                number: b.number,
                title: b.title,
                owner: b
                    .owner
                    .and_then(|o| o.login)
                    .unwrap_or_else(|| repo.owner.clone()),
                statuses: status_field
                    .as_ref()
                    .map(|(_, o)| o.iter().map(|(_, n)| n.clone()).collect())
                    .unwrap_or_default(),
            },
            status_field,
        });
    }
    let name = match board {
        BoardRef::Number(n) => format!("#{n}"),
        BoardRef::Title(t) => format!("`{t}`"),
    };
    Err(PortError::new(
        PortErrorKind::NotFound,
        format!("no GitHub Projects board {name} for {repo}"),
    )
    .with_hint("check `board` under [projects] in the vett config (gh needs the `read:project` scope: `gh auth refresh -s project`)"))
}

#[derive(Deserialize)]
struct GhProjectItem {
    id: String,
}

/// Output of `gh project item-add --format json`: the new item's id.
pub fn parse_item_add(json: &str) -> Result<String, PortError> {
    Ok(decode::<GhProjectItem>(json)?.id)
}
