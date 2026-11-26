//! Decodes `gh --json` output and classifies `gh` failures.

use serde::Deserialize;
use serde::de::DeserializeOwned;
use trd_core::Timestamp;
use trd_core::error::{PortError, PortErrorKind};
use trd_core::forge::{Issue, ItemState, PullRequest};
use trd_core::project::RepoSlug;
use trd_core::review::ReviewRequest;

#[derive(Deserialize)]
struct GhUser {
    login: String,
}

#[derive(Deserialize)]
struct GhLabel {
    name: String,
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
    updated_at: Timestamp,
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
            updated_at: p.updated_at,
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
            labels: i.labels.into_iter().map(|l| l.name).collect(),
            url: i.url,
            updated_at: i.updated_at,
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

fn first_line(text: &str) -> String {
    text.lines()
        .next()
        .filter(|l| !l.is_empty())
        .unwrap_or("no error output")
        .to_string()
}
