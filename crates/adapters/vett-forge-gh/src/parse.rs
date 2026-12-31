//! Decodes `gh --json` output and classifies `gh` failures.

use std::collections::HashMap;

use serde::Deserialize;
use serde::de::DeserializeOwned;
use vett_core::Timestamp;
use vett_core::ci::{Job, JobStep, WorkflowRun, plain_line};
use vett_core::error::{PortError, PortErrorKind};
use vett_core::forge::{
    Blocker, BoardInfo, BoardRef, CiCheck, CiConclusion, CiStatus, Created, Dependent, ForgeItem,
    Issue, IssueComment, IssueLinks, IssueRef, IssueRelations, ItemKind, ItemState, Label,
    LinkedPr, MergeMethod, MergeState, Milestone, MilestoneState, PrMergeInfo, PrReviewState,
    PrReviews, ProjectItem, PullRequest, ReviewDecision, SubmittedReview,
};
use vett_core::issue_graph::{GraphIssue, IssueKey};
use vett_core::project::RepoSlug;
use vett_core::project_view::{
    ContentKind, FieldDef, FieldKind, FieldValue, Iteration, ProjectEntry, ProjectSnapshot,
    ProjectView, SortDirection, SortField, ViewLayout,
};
use vett_core::review::{PostReview, ReviewRequest, Verdict};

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
struct GhCheckItem {
    /// `CheckRun` fields.
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    conclusion: Option<String>,
    #[serde(default)]
    details_url: Option<String>,
    /// `StatusContext` fields.
    #[serde(default)]
    context: Option<String>,
    #[serde(default)]
    state: Option<String>,
    #[serde(default)]
    target_url: Option<String>,
}

fn merge_state(raw: Option<&str>) -> MergeState {
    match raw {
        Some("MERGEABLE") => MergeState::Mergeable,
        Some("CONFLICTING") => MergeState::Conflicting,
        _ => MergeState::Unknown,
    }
}

fn parse_check_item(item: GhCheckItem) -> Option<CiCheck> {
    if let Some(name) = item.name {
        let status = item.status.as_deref().unwrap_or("");
        let conclusion = item.conclusion.as_deref().unwrap_or("");
        let (state, detail) = if !status.is_empty() && status != "COMPLETED" {
            (CiConclusion::Pending, status.to_string())
        } else {
            match conclusion {
                "SUCCESS" => (CiConclusion::Success, conclusion.to_string()),
                "FAILURE" | "TIMED_OUT" | "STARTUP_FAILURE" | "ACTION_REQUIRED" | "ERROR" => {
                    (CiConclusion::Failure, conclusion.to_string())
                }
                "NEUTRAL" | "SKIPPED" | "CANCELLED" => {
                    (CiConclusion::Neutral, conclusion.to_string())
                }
                "" => (CiConclusion::Pending, "PENDING".to_string()),
                other => (CiConclusion::Neutral, other.to_string()),
            }
        };
        return Some(CiCheck {
            name,
            state,
            detail,
            url: item.details_url,
        });
    }
    let context = item.context?;
    let raw_state = item.state.as_deref().unwrap_or("PENDING");
    let state = match raw_state {
        "SUCCESS" => CiConclusion::Success,
        "FAILURE" | "ERROR" => CiConclusion::Failure,
        "PENDING" | "EXPECTED" => CiConclusion::Pending,
        _ => CiConclusion::Neutral,
    };
    Some(CiCheck {
        name: context,
        state,
        detail: raw_state.to_string(),
        url: item.target_url,
    })
}

fn ci_status(rollup: Option<Vec<GhCheckItem>>) -> Option<CiStatus> {
    let checks: Vec<CiCheck> = rollup?.into_iter().filter_map(parse_check_item).collect();
    if checks.is_empty() {
        return None;
    }
    let total = u32::try_from(checks.len()).unwrap_or(u32::MAX);
    let mut failed = Vec::new();
    let mut pending = 0u32;
    let mut has_success = false;
    for c in checks {
        match c.state {
            CiConclusion::Failure => failed.push(c),
            CiConclusion::Pending => pending = pending.saturating_add(1),
            CiConclusion::Success => has_success = true,
            CiConclusion::Neutral => {}
        }
    }
    let state = if !failed.is_empty() {
        Some(CiConclusion::Failure)
    } else if pending > 0 {
        Some(CiConclusion::Pending)
    } else if has_success {
        Some(CiConclusion::Success)
    } else {
        Some(CiConclusion::Neutral)
    };
    Some(CiStatus {
        state,
        failed,
        total,
        pending,
    })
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
    is_cross_repository: bool,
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
    #[serde(default)]
    mergeable: Option<String>,
    #[serde(default)]
    status_check_rollup: Option<Vec<GhCheckItem>>,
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
    #[serde(default)]
    mergeable: Option<String>,
    #[serde(default)]
    status_check_rollup: Option<Vec<GhCheckItem>>,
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
    #[serde(default)]
    parent: Option<GhIssueRef>,
    #[serde(default)]
    blocked_by: Option<GqlNodes<GhIssueRef>>,
}

/// A linked issue in `gh issue list --json parent,blockedBy`.
#[derive(Deserialize)]
struct GhIssueRef {
    number: u64,
    #[serde(default)]
    state: Option<String>,
}

/// The numbers of the blockers that are still open: a closed one no longer blocks.
fn open_blockers(raw: Option<GqlNodes<GhIssueRef>>) -> Vec<u64> {
    raw.map(|b| b.nodes)
        .unwrap_or_default()
        .into_iter()
        .flatten()
        .filter(|i| i.state.as_deref().is_none_or(|s| s == "OPEN"))
        .map(|i| i.number)
        .collect()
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
            cross_repository: p.is_cross_repository,
            base_ref: p.base_ref_name,
            milestone: milestone_title(p.milestone),
            labels: label_names(p.labels),
            updated_at: p.updated_at,
            board_status: None,
            reviews: pr_reviews(p.review_requests, p.reviews),
            mergeable: merge_state(p.mergeable.as_deref()),
            ci_status: ci_status(p.status_check_rollup),
            unresolved_threads: None,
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
            parent: i.parent.map(|p| p.number),
            blocked_by: open_blockers(i.blocked_by),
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
        mergeable: merge_state(p.mergeable.as_deref()),
        ci_status: ci_status(p.status_check_rollup),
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

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GhMergeInfo {
    number: u64,
    state: String,
    #[serde(default)]
    is_draft: bool,
    head_ref_name: String,
    head_ref_oid: String,
    #[serde(default)]
    mergeable: Option<String>,
    #[serde(default)]
    status_check_rollup: Option<Vec<GhCheckItem>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GhMergeMethods {
    #[serde(default)]
    merge_commit_allowed: bool,
    #[serde(default)]
    squash_merge_allowed: bool,
    #[serde(default)]
    rebase_merge_allowed: bool,
}

/// Output of [`crate::args::pr_merge_info_args`] and [`crate::args::repo_merge_methods_args`].
/// Outputs of [`crate::args::pr_merge_info_args`], [`crate::args::repo_merge_methods_args`]
/// and [`crate::args::pr_graph_args`].
pub fn parse_pr_merge_info(
    pr_json: &str,
    repo_json: &str,
    graph_json: &str,
    repo: &RepoSlug,
) -> Result<PrMergeInfo, PortError> {
    let pr: GhMergeInfo = decode(pr_json)?;
    let graph = decode::<MgData<MgPrRepo>>(graph_json)?
        .data
        .and_then(|d| d.repository)
        .and_then(|r| r.pull_request)
        .ok_or_else(|| {
            PortError::new(
                PortErrorKind::NotFound,
                format!("no pull request {repo}#{}", pr.number),
            )
        })?;
    let allowed: GhMergeMethods = decode(repo_json)?;
    let methods = [
        (allowed.merge_commit_allowed, MergeMethod::Merge),
        (allowed.squash_merge_allowed, MergeMethod::Squash),
        (allowed.rebase_merge_allowed, MergeMethod::Rebase),
    ]
    .into_iter()
    .filter_map(|(ok, m)| ok.then_some(m))
    .collect();
    Ok(PrMergeInfo {
        number: pr.number,
        state: state(&pr.state),
        is_draft: pr.is_draft,
        head_ref: pr.head_ref_name,
        head_sha: pr.head_ref_oid,
        mergeable: merge_state(pr.mergeable.as_deref()),
        checks: pr
            .status_check_rollup
            .unwrap_or_default()
            .into_iter()
            .filter_map(parse_check_item)
            .collect(),
        methods,
        base_ref: graph.base_ref_name,
        review_decision: match graph.review_decision.as_deref() {
            Some("APPROVED") => Some(ReviewDecision::Approved),
            Some("CHANGES_REQUESTED") => Some(ReviewDecision::ChangesRequested),
            Some("REVIEW_REQUIRED") => Some(ReviewDecision::ReviewRequired),
            _ => None,
        },
        closing_issues: graph
            .closing_issues_references
            .nodes
            .into_iter()
            .filter(|i| i.repository.name_with_owner == repo.to_string())
            .map(|i| i.number)
            .collect(),
        unresolved_threads: u32::try_from(
            graph
                .review_threads
                .nodes
                .iter()
                .filter(|t| !t.is_resolved)
                .count(),
        )
        .unwrap_or(u32::MAX),
    })
}

#[derive(Deserialize)]
struct MgData<T> {
    data: Option<MgRepoWrap<T>>,
}

#[derive(Deserialize)]
struct MgRepoWrap<T> {
    repository: Option<T>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MgPrRepo {
    pull_request: Option<MgPrGraph>,
}

#[derive(Deserialize)]
struct MgNodes<T> {
    #[serde(default = "Vec::new")]
    nodes: Vec<T>,
}

impl<T> Default for MgNodes<T> {
    fn default() -> Self {
        Self { nodes: Vec::new() }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MgPrGraph {
    base_ref_name: String,
    #[serde(default)]
    review_decision: Option<String>,
    #[serde(default)]
    review_threads: MgNodes<MgThread>,
    #[serde(default)]
    closing_issues_references: MgNodes<MgClosing>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MgThread {
    is_resolved: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MgRepoName {
    name_with_owner: String,
}

#[derive(Deserialize)]
struct MgClosing {
    number: u64,
    repository: MgRepoName,
}

#[derive(Deserialize)]
struct MgIssueRepo {
    issue: Option<MgIssue>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MgIssue {
    number: u64,
    title: String,
    state: String,
    url: String,
    repository: MgRepoName,
    #[serde(default)]
    blocked_by: MgNodes<MgIssue>,
    #[serde(default)]
    sub_issues: MgNodes<MgIssue>,
    #[serde(default)]
    blocking: MgNodes<MgIssue>,
    #[serde(default)]
    closed_by_pull_requests_references: MgNodes<MgPrState>,
}

#[derive(Deserialize)]
struct MgPrState {
    number: u64,
    state: String,
}

impl MgIssue {
    fn to_ref(&self) -> Result<IssueRef, PortError> {
        Ok(IssueRef {
            repo: self.repository.name_with_owner.parse().map_err(|_| {
                PortError::internal(format!(
                    "unexpected repository from gh: {}",
                    self.repository.name_with_owner
                ))
            })?,
            number: self.number,
            title: self.title.clone(),
            state: state(&self.state),
            url: self.url.clone(),
        })
    }
}

/// Output of [`crate::args::issue_links_args`]. `NotFound` when there is no such issue.
pub fn parse_issue_links(
    json: &str,
    repo: &RepoSlug,
    number: u64,
) -> Result<IssueLinks, PortError> {
    let issue = decode::<MgData<MgIssueRepo>>(json)?
        .data
        .and_then(|d| d.repository)
        .and_then(|r| r.issue)
        .ok_or_else(|| {
            PortError::new(PortErrorKind::NotFound, format!("no issue {repo}#{number}"))
        })?;
    let refs = |list: &MgNodes<MgIssue>| {
        list.nodes
            .iter()
            .map(MgIssue::to_ref)
            .collect::<Result<Vec<_>, _>>()
    };
    Ok(IssueLinks {
        issue: issue.to_ref()?,
        blocked_by: issue
            .blocked_by
            .nodes
            .iter()
            .map(|b| {
                Ok(Blocker {
                    issue: b.to_ref()?,
                    prs: b
                        .closed_by_pull_requests_references
                        .nodes
                        .iter()
                        .map(|p| (p.number, state(&p.state)))
                        .collect(),
                })
            })
            .collect::<Result<_, PortError>>()?,
        sub_issues: refs(&issue.sub_issues)?,
        blocking: issue
            .blocking
            .nodes
            .iter()
            .map(|d| {
                Ok(Dependent {
                    issue: d.to_ref()?,
                    blocked_by: refs(&d.blocked_by)?,
                })
            })
            .collect::<Result<_, PortError>>()?,
    })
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
struct GhListedReview {
    id: u64,
    #[serde(default)]
    login: Option<String>,
    #[serde(default)]
    commit_id: Option<String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    state: String,
    html_url: String,
}

/// A submitted review that may be the one about to be posted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FoundReview {
    pub id: u64,
    pub url: String,
}

/// Text as GitHub may hand it back: line endings and surrounding blanks changed.
fn normalized(s: &str) -> String {
    s.replace("\r\n", "\n").trim().to_string()
}

/// Output of [`crate::args::list_reviews_args`]: the reviews by `login` on the commit of
/// `review` with its verdict and body. A dismissed review, or one with another verdict (a
/// reply to a thread makes an empty `COMMENTED` one), is not it.
pub fn parse_found_reviews(
    out: &str,
    login: &str,
    review: &PostReview,
) -> Result<Vec<FoundReview>, PortError> {
    let state = match review.event {
        Verdict::Approve => "APPROVED",
        Verdict::RequestChanges => "CHANGES_REQUESTED",
        Verdict::Comment => "COMMENTED",
    };
    let want = normalized(&review.body);
    let mut found = Vec::new();
    for line in out.lines().filter(|l| !l.trim().is_empty()) {
        let r: GhListedReview = decode(line)?;
        if r.login
            .as_deref()
            .is_some_and(|l| l.eq_ignore_ascii_case(login))
            && r.commit_id.as_deref() == Some(review.commit_id.as_str())
            && r.state == state
            && normalized(r.body.as_deref().unwrap_or("")) == want
        {
            found.push(FoundReview {
                id: r.id,
                url: r.html_url,
            });
        }
    }
    Ok(found)
}

#[derive(Deserialize)]
struct GhListedComment {
    path: String,
    #[serde(default)]
    body: String,
}

/// Output of [`crate::args::review_comments_args`]: whether those are the inline comments of
/// `review` (by file and text; GitHub moves their lines as the pull request changes).
pub fn parse_same_comments(out: &str, review: &PostReview) -> Result<bool, PortError> {
    let mut found = Vec::new();
    for line in out.lines().filter(|l| !l.trim().is_empty()) {
        let c: GhListedComment = decode(line)?;
        found.push((c.path, normalized(&c.body)));
    }
    let mut want: Vec<(String, String)> = review
        .comments
        .iter()
        .map(|c| (c.path.clone(), normalized(&c.body)))
        .collect();
    found.sort();
    want.sort();
    Ok(found == want)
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
    Ok(raw.into_iter().map(|m| milestone(repo, m)).collect())
}

/// One milestone, as creating or updating it answers.
pub fn parse_milestone(repo: &RepoSlug, json: &str) -> Result<Milestone, PortError> {
    Ok(milestone(repo, decode(json)?))
}

fn milestone(repo: &RepoSlug, m: GhMilestone) -> Milestone {
    {
        Milestone {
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
        }
    }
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
    pull_request: Option<GhPrLink>,
}

#[derive(Deserialize)]
struct GhPrLink {
    #[serde(default)]
    merged_at: Option<String>,
}

/// Output of the same listing as [`parse_milestone_items`], keeping only the pull
/// requests (merged ones `Merged`).
pub fn parse_milestone_pull_requests(
    repo: &RepoSlug,
    json: &str,
) -> Result<Vec<ForgeItem>, PortError> {
    let pages: Vec<Vec<GhRestIssue>> = decode(json)?;
    Ok(pages
        .into_iter()
        .flatten()
        .filter_map(|mut i| {
            let merged = i.pull_request.take()?.merged_at.is_some();
            let mut item = rest_issue(repo, i);
            item.kind = ItemKind::Pr;
            if merged {
                item.state = ItemState::Merged;
            }
            Some(item)
        })
        .collect())
}

#[derive(Deserialize)]
struct GhRelease {
    tag_name: String,
    html_url: String,
    #[serde(default)]
    draft: bool,
}

/// Output of `POST repos/{o}/{r}/releases`.
pub fn parse_release(json: &str) -> Result<vett_core::forge::Release, PortError> {
    let r: GhRelease = decode(json)?;
    Ok(vett_core::forge::Release {
        tag: r.tag_name,
        url: r.html_url,
        draft: r.draft,
    })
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
        parent: None,
        blocked_by: Vec::new(),
    }
}

#[derive(Deserialize)]
struct GhIssueComment {
    user: Option<GhUser>,
    body: Option<String>,
}

/// Output of [`crate::args::issue_comments_args`]: the slurped pages of comments.
pub fn parse_issue_comments(json: &str) -> Result<Vec<IssueComment>, PortError> {
    let pages: Vec<Vec<GhIssueComment>> = decode(json)?;
    Ok(pages
        .into_iter()
        .flatten()
        .map(|c| IssueComment {
            author: login(c.user),
            body: c.body.unwrap_or_default(),
        })
        .collect())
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

/// A linked issue in GraphQL, with its repository.
#[derive(Deserialize)]
struct GqlLinkedIssue {
    number: u64,
    #[serde(default)]
    state: Option<String>,
    repository: GqlNameWithOwner,
}

/// The parent's number when it is in `repo`.
fn same_repo_parent(repo: &RepoSlug, parent: Option<GqlLinkedIssue>) -> Option<u64> {
    parent
        .filter(|p| p.repository.name_with_owner == repo.to_string())
        .map(|p| p.number)
}

/// The open blockers in `repo`: a closed one no longer blocks, and links within one
/// repository are all vett edits.
fn same_repo_blockers(repo: &RepoSlug, raw: Option<GqlNodes<GqlLinkedIssue>>) -> Vec<u64> {
    nodes(raw)
        .filter(|i| i.repository.name_with_owner == repo.to_string())
        .filter(|i| i.state.as_deref().is_none_or(|s| s == "OPEN"))
        .map(|i| i.number)
        .collect()
}

#[derive(Deserialize)]
struct GqlLinksResponse {
    data: GqlLinksData,
}

#[derive(Deserialize)]
struct GqlLinksData {
    /// Alias `i<N>` to the issue (`null` when there is none or it is a pull request).
    repository: Option<HashMap<String, Option<GqlLinks>>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GqlLinks {
    #[serde(default)]
    parent: Option<GqlLinkedIssue>,
    #[serde(default)]
    blocked_by: Option<GqlNodes<GqlLinkedIssue>>,
}

/// Output of `gh api graphql` with [`issue_relations_query`](crate::args::issue_relations_query):
/// issue number to its parent and open blockers in `repo`. Issues with neither are left
/// out. `NotFound` when the repository does not exist.
pub fn parse_issue_relations(
    repo: &RepoSlug,
    json: &str,
) -> Result<HashMap<u64, IssueRelations>, PortError> {
    let response: GqlLinksResponse = decode(json)?;
    let Some(repository) = response.data.repository else {
        return Err(PortError::new(
            PortErrorKind::NotFound,
            "repository not found",
        ));
    };
    Ok(repository
        .into_iter()
        .filter_map(|(alias, links)| {
            let number = alias.strip_prefix('i')?.parse().ok()?;
            let links = links?;
            let links = IssueRelations {
                parent: same_repo_parent(repo, links.parent),
                blocked_by: same_repo_blockers(repo, links.blocked_by),
            };
            (links != IssueRelations::default()).then_some((number, links))
        })
        .collect())
}

#[derive(Deserialize)]
struct GqlGraphPage {
    data: GqlGraphData,
}

#[derive(Deserialize)]
struct GqlGraphData {
    repository: Option<GqlGraphRepository>,
}

#[derive(Deserialize)]
struct GqlGraphRepository {
    issues: GqlNodes<GqlGraphIssue>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GqlGraphIssue {
    number: u64,
    title: String,
    state: String,
    url: String,
    author: Option<GhUser>,
    assignees: Option<GqlNodes<GhUser>>,
    labels: Option<GqlNodes<GhLabel>>,
    milestone: Option<GhMilestoneRef>,
    parent: Option<GqlIssueRef>,
    blocked_by: Option<GqlNodes<GqlIssueRef>>,
    closed_by_pull_requests_references: Option<GqlNodes<GqlPr>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GqlIssueRef {
    number: u64,
    title: String,
    state: String,
    url: String,
    repository: GqlRepoName,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GqlRepoName {
    name_with_owner: String,
}

impl GqlIssueRef {
    fn key(&self, fallback: &RepoSlug) -> IssueKey {
        let repo = self
            .repository
            .name_with_owner
            .parse()
            .unwrap_or_else(|_| fallback.clone());
        IssueKey::new(repo, self.number)
    }

    fn stub(self, fallback: &RepoSlug) -> GraphIssue {
        GraphIssue::stub(self.key(fallback), self.title, state(&self.state), self.url)
    }
}

/// Output of `gh api graphql --paginate --slurp` with
/// [`issue_graph_query`](crate::args::issue_graph_query): every issue, and a stub of each
/// parent and blocker (which may be closed, or in another repository). `NotFound` when the
/// repository does not exist.
pub fn parse_issue_graph(repo: &RepoSlug, json: &str) -> Result<Vec<GraphIssue>, PortError> {
    let pages: Vec<GqlGraphPage> = decode(json)?;
    let mut out = Vec::new();
    for page in pages {
        let Some(repository) = page.data.repository else {
            return Err(PortError::new(
                PortErrorKind::NotFound,
                "repository not found",
            ));
        };
        for issue in repository.issues.nodes.into_iter().flatten() {
            let parent = issue.parent.map(|p| p.stub(repo));
            let blockers: Vec<GraphIssue> = nodes(issue.blocked_by).map(|b| b.stub(repo)).collect();
            out.push(GraphIssue {
                key: IssueKey::new(repo.clone(), issue.number),
                title: issue.title,
                state: state(&issue.state),
                url: issue.url,
                author: login(issue.author),
                assignees: nodes(issue.assignees).map(|u| u.login).collect(),
                labels: nodes(issue.labels).map(|l| l.name).collect(),
                milestone: issue.milestone.map(|m| m.title),
                board_status: None,
                parent: parent.as_ref().map(|p| p.key.clone()),
                blocked_by: blockers.iter().map(|b| b.key.clone()).collect(),
                closing_prs: nodes(issue.closed_by_pull_requests_references)
                    .map(linked_pr)
                    .collect(),
                stub: false,
            });
            out.extend(parent);
            out.extend(blockers);
        }
    }
    Ok(out)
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
struct GqlThreadsResponse {
    data: GqlThreadsData,
}

#[derive(Deserialize)]
struct GqlThreadsData {
    /// Alias `p<N>` to the pull request (`null` when there is none).
    repository: Option<HashMap<String, Option<GqlThreadsPr>>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GqlThreadsPr {
    #[serde(default)]
    review_threads: Option<GqlNodes<GqlThread>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GqlThread {
    #[serde(default)]
    is_resolved: bool,
    #[serde(default)]
    is_outdated: bool,
}

/// Output of `gh api graphql` with [`review_threads_query`](crate::args::review_threads_query):
/// pull request number to its count of review threads that are neither resolved nor outdated.
/// Numbers that are not pull requests are left out. `NotFound` when the repository does not
/// exist.
pub fn parse_unresolved_threads(json: &str) -> Result<HashMap<u64, u32>, PortError> {
    let response: GqlThreadsResponse = decode(json)?;
    let Some(repository) = response.data.repository else {
        return Err(PortError::new(
            PortErrorKind::NotFound,
            "repository not found",
        ));
    };
    let mut found = HashMap::new();
    for (alias, pr) in repository {
        let Some(number) = alias.strip_prefix('p').and_then(|n| n.parse::<u64>().ok()) else {
            continue;
        };
        let Some(pr) = pr else { continue };
        let open = pr
            .review_threads
            .map(|t| t.nodes)
            .unwrap_or_default()
            .into_iter()
            .flatten()
            .filter(|t| !t.is_resolved && !t.is_outdated)
            .count();
        found.insert(number, u32::try_from(open).unwrap_or(u32::MAX));
    }
    Ok(found)
}

/// Output of `gh api graphql` with [`pr_feedback_args`](crate::args::pr_feedback_args).
/// `NotFound` when there is no such pull request.
pub fn parse_pr_feedback(json: &str) -> Result<vett_core::forge::PrFeedback, PortError> {
    use vett_core::forge::{IssueComment, PrFeedback, ReviewText, ReviewThread};
    let doc: serde_json::Value = decode(json)?;
    let pr = &doc["data"]["repository"]["pullRequest"];
    if !pr.is_object() {
        return Err(PortError::new(
            PortErrorKind::NotFound,
            "pull request not found",
        ));
    }
    let nodes = |of: &serde_json::Value| of["nodes"].as_array().cloned().unwrap_or_default();
    let text = |v: &serde_json::Value| v.as_str().unwrap_or_default().trim().to_owned();
    // A deleted account has no author.
    let author = |v: &serde_json::Value| match text(&v["author"]["login"]) {
        a if a.is_empty() => "ghost".to_owned(),
        a => a,
    };
    let reviews = nodes(&pr["reviews"]);
    let reviews = reviews.iter().map(|r| ReviewText {
        author: author(r),
        state: text(&r["state"]),
        body: text(&r["body"]),
    });
    let open = nodes(&pr["reviewThreads"]);
    let open = open.iter().filter(|t| t["isResolved"] == false);
    let more = |of: &str| pr[of]["pageInfo"]["hasPreviousPage"] == true;
    Ok(PrFeedback {
        reviews: reviews.filter(|r| !r.body.is_empty()).collect(),
        unresolved: open
            .map(|t| ReviewThread {
                path: text(&t["path"]),
                line: t["line"].as_u64(),
                comments: nodes(&t["comments"])
                    .iter()
                    .map(|c| IssueComment {
                        author: author(c),
                        body: text(&c["body"]),
                    })
                    .collect(),
            })
            .collect(),
        more: more("reviews") || more("reviewThreads"),
    })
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

#[derive(Deserialize)]
struct GhItemLabels {
    labels: Vec<GhLabel>,
}

/// Output of `gh issue|pr view N --json labels`: the item's label names.
pub fn parse_item_labels(json: &str) -> Result<Vec<String>, PortError> {
    let raw: GhItemLabels = decode(json)?;
    Ok(label_names(raw.labels))
}

/// Maps a failed `gh` run's stderr to a `PortError`. Matching is case-insensitive.
pub fn classify_failure(stderr: &str) -> PortError {
    let text = stderr.trim();
    let lower = text.to_lowercase();
    let has = |needles: &[&str]| needles.iter().any(|n| lower.contains(n));
    if has(&[
        "insufficient_scopes",
        "has not been granted the required scopes",
    ]) {
        PortError::new(
            PortErrorKind::Auth,
            "GitHub token is missing a required scope",
        )
        .with_hint("run `gh auth refresh -s project`")
    } else if has(&["gh auth login", "authentication", "not logged in"]) {
        PortError::new(PortErrorKind::Auth, "GitHub CLI is not authenticated")
            .with_hint("run `gh auth login`")
    } else if has(&[
        "could not resolve to a repository",
        "could not resolve to a pullrequest",
        "could not resolve to an issue",
        "http 404",
    ]) {
        PortError::new(PortErrorKind::NotFound, first_line(text))
            .with_hint("check the repository exists and you have access")
    } else if has(&[
        "secondary rate limit",
        "submitted too quickly",
        "abuse detection",
    ]) {
        PortError::new(
            PortErrorKind::RateLimited,
            "GitHub secondary rate limit hit (too many requests at once)",
        )
        .with_hint("wait a minute and retry")
    } else if has(&["rate limit"]) {
        // `gh` leaves out the error's code; only GraphQL says "already".
        let api = if has(&["graphql", "rate limit already exceeded"]) {
            "GraphQL"
        } else {
            "REST"
        };
        PortError::new(
            PortErrorKind::RateLimited,
            format!("GitHub {api} API rate limit exceeded"),
        )
        .with_hint("wait for the budget to reset (`vett gh limits`)")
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
    #[serde(default, rename = "isCrossRepository")]
    cross_repository: bool,
}

/// Output of [`crate::args::pr_for_head_args`]: the open pull request whose head is that
/// branch of this repository, if any. A fork's branch of the same name is not it.
pub fn parse_pr_for_head(json: &str) -> Result<Option<Created>, PortError> {
    let found: Vec<GhCreatedRef> = decode(json)?;
    Ok(found
        .into_iter()
        .find(|p| !p.cross_repository)
        .map(|p| Created {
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
    /// Whether the board's owner is an organization (else a user).
    pub owner_is_org: bool,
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
    #[serde(default, rename = "__typename")]
    typename: Option<String>,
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
    if let Some(b) = find_project(nodes, board, |b| b.number, |b| &b.title) {
        let owner_is_org =
            b.owner.as_ref().and_then(|o| o.typename.as_deref()) == Some("Organization");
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
            owner_is_org,
        });
    }
    Err(board_not_found(repo, board))
}

/// Where to look when a board cannot be found.
const BOARD_HINT: &str = "check `board` under [projects] in the vett config (gh needs the `read:project` scope: `gh auth refresh -s project`)";

/// The `NotFound` error for a board no query result matches.
fn board_not_found(repo: &RepoSlug, board: &BoardRef) -> PortError {
    let name = match board {
        BoardRef::Number(n) => format!("#{n}"),
        BoardRef::Title(t) => format!("`{t}`"),
    };
    PortError::new(
        PortErrorKind::NotFound,
        format!("no GitHub Projects board {name} for {repo}"),
    )
    .with_hint(BOARD_HINT)
}

/// The first of `nodes` that `board` names: by number, or by title ignoring case.
fn find_project<T>(
    nodes: impl IntoIterator<Item = T>,
    board: &BoardRef,
    number: impl Fn(&T) -> u64,
    title: impl Fn(&T) -> &str,
) -> Option<T> {
    nodes.into_iter().find(|b| match board {
        BoardRef::Number(n) => number(b) == *n,
        BoardRef::Title(t) => title(b).eq_ignore_ascii_case(t),
    })
}

#[derive(Deserialize)]
struct GhProjectItem {
    id: String,
}

/// Output of `gh project item-add --format json`: the new item's id.
pub fn parse_item_add(json: &str) -> Result<String, PortError> {
    Ok(decode::<GhProjectItem>(json)?.id)
}

/// Output of [`crate::args::boards_args`]: the boards linked to the repository itself
/// (number, title), not those of its owner.
pub fn parse_linked_boards(json: &str) -> Result<Vec<(u64, String)>, PortError> {
    let raw: GqlBoards = decode(json)?;
    let data = raw
        .data
        .ok_or_else(|| PortError::internal("GitHub returned no board data"))?;
    Ok(data
        .repository
        .and_then(|p| p.projects_v2)
        .map(|n| n.nodes)
        .unwrap_or_default()
        .into_iter()
        .flatten()
        .map(|b| (b.number, b.title))
        .collect())
}

#[derive(Deserialize)]
struct GqlViewsResponse {
    data: Option<GqlViewsData>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GqlViewsData {
    repository: Option<GqlViewProjects>,
    repository_owner: Option<GqlViewProjects>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GqlViewProjects {
    #[serde(default)]
    projects_v2: Option<GqlNodes<GqlViewBoard>>,
}

#[derive(Deserialize)]
struct GqlViewBoard {
    number: u64,
    title: String,
    #[serde(default)]
    views: Option<GqlNodes<GqlView>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GqlView {
    number: u64,
    name: String,
    layout: String,
    #[serde(default)]
    filter: Option<String>,
    #[serde(default)]
    sort_by_fields: Option<GqlNodes<GqlSortBy>>,
}

#[derive(Deserialize)]
struct GqlSortBy {
    direction: String,
    #[serde(default)]
    field: Option<GqlNamed>,
}

#[derive(Deserialize)]
struct GqlNamed {
    #[serde(default)]
    name: Option<String>,
}

fn view_layout(raw: &str) -> ViewLayout {
    match raw {
        "TABLE_LAYOUT" => ViewLayout::Table,
        "ROADMAP_LAYOUT" => ViewLayout::Roadmap,
        _ => ViewLayout::Board,
    }
}

/// Output of [`crate::args::project_views_args`]: the views of the board `board` names,
/// matched as [`parse_board`] does. `NotFound` when none matches.
pub fn parse_project_views(
    json: &str,
    repo: &RepoSlug,
    board: &BoardRef,
) -> Result<Vec<ProjectView>, PortError> {
    let raw: GqlViewsResponse = decode(json)?;
    let data = raw
        .data
        .ok_or_else(|| PortError::internal("GitHub returned no board data"))?;
    let nodes = [data.repository, data.repository_owner]
        .into_iter()
        .flatten()
        .filter_map(|p| p.projects_v2)
        .flat_map(|n| n.nodes)
        .flatten();
    let b = find_project(nodes, board, |b| b.number, |b| &b.title)
        .ok_or_else(|| board_not_found(repo, board))?;
    Ok(b.views
        .map(|v| v.nodes)
        .unwrap_or_default()
        .into_iter()
        .flatten()
        .map(|v| ProjectView {
            number: v.number,
            name: v.name,
            layout: view_layout(&v.layout),
            filter: v.filter.filter(|f| !f.trim().is_empty()),
            sort: v
                .sort_by_fields
                .map(|s| s.nodes)
                .unwrap_or_default()
                .into_iter()
                .flatten()
                .filter_map(|s| {
                    Some(SortField {
                        field: s.field?.name?,
                        direction: if s.direction == "DESC" {
                            SortDirection::Desc
                        } else {
                            SortDirection::Asc
                        },
                    })
                })
                .collect(),
        })
        .collect())
}

#[derive(Deserialize)]
struct GqlSnapshotPage {
    data: Option<GqlSnapshotData>,
}

#[derive(Deserialize)]
struct GqlSnapshotData {
    #[serde(default)]
    organization: Option<GqlSnapshotOwner>,
    #[serde(default)]
    user: Option<GqlSnapshotOwner>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GqlSnapshotOwner {
    project_v2: Option<GqlSnapshotProject>,
}

#[derive(Deserialize)]
struct GqlSnapshotProject {
    number: u64,
    title: String,
    #[serde(default)]
    fields: Option<GqlNodes<GqlFieldDef>>,
    items: GqlNodes<GqlItem>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GqlFieldDef {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    data_type: Option<String>,
    #[serde(default)]
    options: Vec<GqlNamed>,
    #[serde(default)]
    configuration: Option<GqlIterationConfig>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GqlIterationConfig {
    #[serde(default)]
    iterations: Vec<GqlIteration>,
    #[serde(default)]
    completed_iterations: Vec<GqlIteration>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GqlIteration {
    id: String,
    title: String,
    start_date: jiff::civil::Date,
    duration: u32,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GqlItem {
    #[serde(default)]
    is_archived: bool,
    #[serde(default)]
    field_values: Option<GqlNodes<GqlFieldValue>>,
    #[serde(default)]
    content: Option<GqlContent>,
}

#[derive(Deserialize)]
#[serde(tag = "__typename")]
enum GqlFieldValue {
    #[serde(rename = "ProjectV2ItemFieldTextValue")]
    Text {
        text: Option<String>,
        field: Option<GqlNamed>,
    },
    #[serde(rename = "ProjectV2ItemFieldNumberValue")]
    Number {
        number: Option<f64>,
        field: Option<GqlNamed>,
    },
    #[serde(rename = "ProjectV2ItemFieldDateValue")]
    Date {
        date: Option<jiff::civil::Date>,
        field: Option<GqlNamed>,
    },
    #[serde(rename = "ProjectV2ItemFieldSingleSelectValue")]
    SingleSelect {
        name: Option<String>,
        color: Option<String>,
        field: Option<GqlNamed>,
    },
    #[serde(rename = "ProjectV2ItemFieldIterationValue")]
    Iteration {
        title: Option<String>,
        #[serde(rename = "iterationId")]
        iteration_id: Option<String>,
        field: Option<GqlNamed>,
    },
    #[serde(other)]
    Other,
}

impl GqlFieldValue {
    /// The field's name and value; `None` for value kinds vett does not read.
    fn into_pair(self) -> Option<(String, FieldValue)> {
        let name = |f: Option<GqlNamed>| f.and_then(|f| f.name);
        Some(match self {
            Self::Text { text, field } => (name(field)?, FieldValue::Text(text?)),
            Self::Number { number, field } => (name(field)?, FieldValue::Number(number?)),
            Self::Date { date, field } => (name(field)?, FieldValue::Date(date?)),
            Self::SingleSelect {
                name: n,
                color,
                field,
            } => (
                name(field)?,
                FieldValue::SingleSelect {
                    name: n?,
                    color: color.unwrap_or_default(),
                },
            ),
            Self::Iteration {
                title,
                iteration_id,
                field,
            } => (
                name(field)?,
                FieldValue::Iteration {
                    title: title?,
                    id: iteration_id.unwrap_or_default(),
                },
            ),
            Self::Other => return None,
        })
    }
}

#[derive(Deserialize)]
struct GqlNameWithOwner {
    #[serde(rename = "nameWithOwner")]
    name_with_owner: String,
}

#[derive(Deserialize)]
struct GqlParent {
    number: u64,
    repository: GqlNameWithOwner,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GqlContentCommon {
    #[serde(default)]
    number: u64,
    title: String,
    #[serde(default)]
    url: String,
    #[serde(default)]
    state: Option<String>,
    #[serde(default)]
    state_reason: Option<String>,
    #[serde(default)]
    is_draft: bool,
    created_at: Timestamp,
    updated_at: Timestamp,
    #[serde(default)]
    closed_at: Option<Timestamp>,
    #[serde(default)]
    repository: Option<GqlNameWithOwner>,
    #[serde(default)]
    author: Option<GhUser>,
    #[serde(default)]
    assignees: Option<GqlNodes<GhUser>>,
    #[serde(default)]
    labels: Option<GqlNodes<GhLabel>>,
    #[serde(default)]
    milestone: Option<GhMilestoneRef>,
    #[serde(default)]
    issue_type: Option<GqlNamed>,
    #[serde(default)]
    parent: Option<GqlParent>,
    #[serde(default)]
    blocked_by: Option<GqlNodes<GqlLinkedIssue>>,
    #[serde(default)]
    closed_by_pull_requests_references: Option<GqlNodes<GqlPr>>,
}

#[derive(Deserialize)]
#[serde(tag = "__typename")]
enum GqlContent {
    Issue(GqlContentCommon),
    PullRequest(GqlContentCommon),
    DraftIssue(GqlContentCommon),
    #[serde(other)]
    Other,
}

fn field_kind(f: GqlFieldDef) -> FieldKind {
    match f.data_type.as_deref() {
        Some("TEXT") => FieldKind::Text,
        Some("NUMBER") => FieldKind::Number,
        Some("DATE") => FieldKind::Date,
        Some("SINGLE_SELECT") => FieldKind::SingleSelect {
            options: f.options.into_iter().filter_map(|o| o.name).collect(),
        },
        Some("ITERATION") => FieldKind::Iteration {
            iterations: f
                .configuration
                .map(|c| {
                    c.iterations
                        .into_iter()
                        .chain(c.completed_iterations)
                        .map(|i| Iteration {
                            id: i.id,
                            title: i.title,
                            start: i.start_date,
                            days: i.duration,
                        })
                        .collect()
                })
                .unwrap_or_default(),
        },
        _ => FieldKind::Builtin,
    }
}

fn nodes<T>(n: Option<GqlNodes<T>>) -> impl Iterator<Item = T> {
    n.map(|n| n.nodes).unwrap_or_default().into_iter().flatten()
}

fn linked_pr(p: GqlPr) -> LinkedPr {
    LinkedPr {
        number: p.number,
        title: p.title,
        author: login(p.author),
        state: state(&p.state),
        url: p.url,
        base_ref: p.base_ref_name,
        board_status: None,
    }
}

fn entry(item: GqlItem) -> Option<ProjectEntry> {
    let (kind, c) = match item.content? {
        GqlContent::Issue(c) => (ContentKind::Issue, c),
        GqlContent::PullRequest(c) => (ContentKind::Pr, c),
        GqlContent::DraftIssue(c) => (ContentKind::Draft, c),
        GqlContent::Other => return None,
    };
    let repo = c
        .repository
        .and_then(|r| r.name_with_owner.parse::<RepoSlug>().ok());
    let blocked_by = repo
        .as_ref()
        .map(|r| same_repo_blockers(r, c.blocked_by))
        .unwrap_or_default();
    Some(ProjectEntry {
        kind,
        repo,
        number: c.number,
        title: c.title,
        url: c.url,
        state: c.state.as_deref().map_or(ItemState::Open, state),
        state_reason: c
            .state_reason
            .map(|r| r.to_ascii_lowercase())
            .unwrap_or_default(),
        issue_type: c.issue_type.and_then(|t| t.name),
        parent: c
            .parent
            .map(|p| format!("{}#{}", p.repository.name_with_owner, p.number)),
        blocked_by,
        labels: nodes(c.labels).map(|l| l.name).collect(),
        assignees: nodes(c.assignees).map(|u| u.login).collect(),
        author: login(c.author),
        milestone: milestone_title(c.milestone),
        created_at: c.created_at,
        updated_at: c.updated_at,
        closed_at: c.closed_at,
        is_draft_pr: kind == ContentKind::Pr && c.is_draft,
        linked_prs: nodes(c.closed_by_pull_requests_references)
            .map(linked_pr)
            .collect(),
        fields: nodes(item.field_values)
            .filter_map(GqlFieldValue::into_pair)
            .collect(),
    })
}

/// Output of [`crate::args::project_snapshot_args`]: the slurped pages of one board.
/// Fields come from the first page; archived items are left out.
pub fn parse_project_snapshot(json: &str) -> Result<ProjectSnapshot, PortError> {
    let pages: Vec<GqlSnapshotPage> = decode(json)?;
    let mut snapshot: Option<ProjectSnapshot> = None;
    for page in pages {
        let Some(project) = page
            .data
            .and_then(|d| d.organization.or(d.user))
            .and_then(|o| o.project_v2)
        else {
            return Err(
                PortError::new(PortErrorKind::NotFound, "GitHub Projects board not found")
                    .with_hint(BOARD_HINT),
            );
        };
        let first = snapshot.is_none();
        let s = snapshot.get_or_insert_with(|| ProjectSnapshot {
            number: project.number,
            title: project.title.clone(),
            fields: Vec::new(),
            entries: Vec::new(),
        });
        if first {
            s.fields = nodes(project.fields)
                .filter_map(|f| {
                    Some(FieldDef {
                        name: f.name.clone()?,
                        kind: field_kind(f),
                    })
                })
                .collect();
        }
        s.entries.extend(
            project
                .items
                .nodes
                .into_iter()
                .flatten()
                .filter(|i| !i.is_archived)
                .filter_map(entry),
        );
    }
    snapshot.ok_or_else(|| PortError::internal("gh returned no pages"))
}

/// The label `POST repos/{o}/{r}/labels` answered with.
pub fn parse_created_label(repo: &RepoSlug, json: &str) -> Result<Label, PortError> {
    let l: GhRepoLabel = decode(json)?;
    Ok(Label {
        repo: repo.clone(),
        name: l.name,
        color: l.color,
        description: l.description.unwrap_or_default(),
    })
}

/// Whether a failed label creation failed because the label exists.
pub fn label_exists(stdout: &str) -> bool {
    stdout.contains("already_exists")
}

/// Node ids from [`crate::args::issue_ids_query`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssueIds {
    pub a: String,
    pub a_parent: Option<String>,
    pub b: Option<String>,
}

#[derive(Deserialize)]
struct GhIdsData {
    data: Option<GhIdsRepoWrap>,
}

#[derive(Deserialize)]
struct GhIdsRepoWrap {
    repository: Option<GhIdsRepo>,
}

#[derive(Deserialize)]
struct GhIdsRepo {
    a: Option<GhIdNode>,
    #[serde(default)]
    b: Option<GhIdNode>,
}

#[derive(Deserialize)]
struct GhIdNode {
    id: String,
    #[serde(default)]
    parent: Option<GhId>,
}

#[derive(Deserialize)]
struct GhId {
    id: String,
}

/// `NotFound` when issue `a` (or, when `b` was asked for, issue `b`) does not exist.
pub fn parse_issue_ids(json: &str, a: u64, b: Option<u64>) -> Result<IssueIds, PortError> {
    let raw: GhIdsData = decode(json)?;
    let repo = raw.data.and_then(|d| d.repository).ok_or_else(|| {
        PortError::new(PortErrorKind::NotFound, "repository not found")
            .with_hint("check the repository exists and you have access")
    })?;
    let missing = |n: u64| PortError::new(PortErrorKind::NotFound, format!("no issue #{n}"));
    let node = repo.a.ok_or_else(|| missing(a))?;
    let b_id = match b {
        Some(n) => Some(repo.b.ok_or_else(|| missing(n))?.id),
        None => None,
    };
    Ok(IssueIds {
        a: node.id,
        a_parent: node.parent.map(|p| p.id),
        b: b_id,
    })
}

#[derive(Deserialize, Clone, Copy)]
struct GhRateResource {
    limit: u64,
    remaining: u64,
    #[serde(default)]
    used: u64,
    /// Epoch seconds.
    reset: i64,
}

#[derive(Deserialize, Clone, Copy)]
struct GhRateResources {
    core: GhRateResource,
    graphql: GhRateResource,
}

#[derive(Deserialize)]
struct GhRateLimit {
    resources: GhRateResources,
}

fn budget(r: GhRateResource) -> Result<vett_core::ratelimit::Budget, PortError> {
    let reset = Timestamp::from_second(r.reset)
        .map_err(|e| PortError::internal(format!("unexpected rate limit reset from gh: {e}")))?;
    Ok(vett_core::ratelimit::Budget {
        limit: r.limit,
        remaining: r.remaining,
        used: r.used,
        reset,
    })
}

/// Output of `gh api rate_limit`: the REST (`core`) and GraphQL budgets.
pub fn parse_rate_limit(
    json: &str,
    fetched_at: Timestamp,
) -> Result<vett_core::ratelimit::RateLimits, PortError> {
    let raw: GhRateLimit = decode(json)?;
    Ok(vett_core::ratelimit::RateLimits {
        rest: budget(raw.resources.core)?,
        graphql: budget(raw.resources.graphql)?,
        fetched_at,
    })
}

#[derive(Deserialize)]
struct RestRef {
    #[serde(rename = "ref")]
    name: String,
    /// The repository the branch is in; `null` once a fork is deleted.
    #[serde(default)]
    repo: Option<RestRepo>,
}

#[derive(Deserialize)]
struct RestRepo {
    full_name: String,
}

#[derive(Deserialize)]
struct RestPull {
    number: u64,
    title: String,
    user: Option<GhUser>,
    state: String,
    #[serde(default)]
    merged_at: Option<Timestamp>,
    #[serde(default)]
    draft: bool,
    html_url: String,
    head: RestRef,
    base: RestRef,
    #[serde(default)]
    milestone: Option<GhMilestoneRef>,
    #[serde(default)]
    labels: Vec<GhLabel>,
    updated_at: Timestamp,
    #[serde(default)]
    requested_reviewers: Vec<GhRequestedReviewer>,
    #[serde(default)]
    requested_teams: Vec<GhRequestedReviewer>,
}

/// A page of `GET /repos/{repo}/pulls`. REST lists carry no reviews, mergeability or
/// checks: those stay unknown.
pub fn parse_rest_pulls(repo: &RepoSlug, json: &str) -> Result<Vec<PullRequest>, PortError> {
    let raw: Vec<RestPull> = decode(json)?;
    Ok(raw
        .into_iter()
        .map(|p| {
            let state = match (p.state.as_str(), p.merged_at) {
                ("open", _) => ItemState::Open,
                (_, Some(_)) => ItemState::Merged,
                _ => ItemState::Closed,
            };
            let mut requested = p.requested_reviewers;
            requested.extend(p.requested_teams);
            PullRequest {
                repo: repo.clone(),
                number: p.number,
                title: p.title,
                author: login(p.user),
                state,
                is_draft: p.draft,
                url: p.html_url,
                cross_repository: p
                    .head
                    .repo
                    .is_none_or(|r| !r.full_name.eq_ignore_ascii_case(&repo.to_string())),
                head_ref: p.head.name,
                base_ref: p.base.name,
                milestone: milestone_title(p.milestone),
                labels: label_names(p.labels),
                updated_at: p.updated_at,
                board_status: None,
                reviews: pr_reviews(requested, Vec::new()),
                mergeable: MergeState::Unknown,
                ci_status: None,
                unresolved_threads: None,
            }
        })
        .collect())
}

#[derive(Deserialize)]
struct RestIssue {
    number: u64,
    title: String,
    user: Option<GhUser>,
    #[serde(default)]
    assignees: Vec<GhUser>,
    state: String,
    #[serde(default)]
    labels: Vec<GhLabel>,
    #[serde(default)]
    milestone: Option<GhMilestoneRef>,
    html_url: String,
    updated_at: Timestamp,
    /// Set on pull requests, which the issues endpoint lists too.
    #[serde(default)]
    pull_request: Option<serde_json::Value>,
}

/// A page of `GET /repos/{repo}/issues`, without the pull requests it also lists. The
/// second value is how many entries the page had (to tell a short last page).
pub fn parse_rest_issues(repo: &RepoSlug, json: &str) -> Result<(Vec<Issue>, usize), PortError> {
    let raw: Vec<RestIssue> = decode(json)?;
    let count = raw.len();
    let issues = raw
        .into_iter()
        .filter(|i| i.pull_request.is_none())
        .map(|i| Issue {
            repo: repo.clone(),
            number: i.number,
            title: i.title,
            author: login(i.user),
            assignees: i.assignees.into_iter().map(|u| u.login).collect(),
            state: if i.state == "open" {
                ItemState::Open
            } else {
                ItemState::Closed
            },
            labels: label_names(i.labels),
            milestone: milestone_title(i.milestone),
            url: i.html_url,
            updated_at: i.updated_at,
            board_status: None,
            parent: None,
            blocked_by: Vec::new(),
        })
        .collect();
    Ok((issues, count))
}

#[derive(Deserialize)]
struct GhRuns {
    workflow_runs: Vec<GhRun>,
}

#[derive(Deserialize)]
struct GhRun {
    id: u64,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    path: String,
    #[serde(default)]
    display_title: Option<String>,
    #[serde(default)]
    head_branch: Option<String>,
    #[serde(default)]
    head_sha: String,
    event: String,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    conclusion: Option<String>,
    #[serde(default)]
    run_attempt: Option<u32>,
    #[serde(default)]
    pull_requests: Option<Vec<GhRunPr>>,
    html_url: String,
    created_at: Timestamp,
    #[serde(default)]
    run_started_at: Option<Timestamp>,
    updated_at: Timestamp,
}

#[derive(Deserialize)]
struct GhRunPr {
    number: u64,
    base: GhRunPrBase,
}

#[derive(Deserialize)]
struct GhRunPrBase {
    repo: GhRunPrRepo,
}

#[derive(Deserialize)]
struct GhRunPrRepo {
    /// `https://api.github.com/repos/owner/name`.
    url: String,
}

/// Output of `gh api repos/{repo}/actions/runs`. Names and titles are written by whoever
/// opened the pull request: they come as plain lines.
pub fn parse_workflow_runs(repo: &RepoSlug, json: &str) -> Result<Vec<WorkflowRun>, PortError> {
    let raw: GhRuns = decode(json)?;
    // The branch may also have pull requests in other repositories (a fork's).
    let here = format!("/repos/{repo}").to_lowercase();
    Ok(raw
        .workflow_runs
        .into_iter()
        .map(|r| {
            let workflow = r.name.as_deref().map(plain_line).filter(|n| !n.is_empty());
            let file = r.path.rsplit('/').next().unwrap_or_default();
            WorkflowRun {
                repo: repo.clone(),
                id: r.id,
                workflow: workflow.unwrap_or_else(|| plain_line(file)),
                title: plain_line(r.display_title.as_deref().unwrap_or_default()),
                branch: r
                    .head_branch
                    .as_deref()
                    .map(plain_line)
                    .filter(|b| !b.is_empty()),
                event: r.event,
                head_sha: r.head_sha,
                status: r.status.unwrap_or_default(),
                conclusion: r.conclusion,
                attempt: r.run_attempt.unwrap_or(1),
                pr: r
                    .pull_requests
                    .unwrap_or_default()
                    .into_iter()
                    .find(|p| p.base.repo.url.to_lowercase().ends_with(&here))
                    .map(|p| p.number),
                url: r.html_url,
                created_at: r.created_at,
                started_at: r.run_started_at.unwrap_or(r.created_at),
                updated_at: r.updated_at,
            }
        })
        .collect())
}

#[derive(Deserialize)]
struct GhJobs {
    jobs: Vec<GhJob>,
}

#[derive(Deserialize)]
struct GhJob {
    id: u64,
    name: String,
    status: String,
    #[serde(default)]
    conclusion: Option<String>,
    #[serde(default)]
    started_at: Option<Timestamp>,
    #[serde(default)]
    completed_at: Option<Timestamp>,
    #[serde(default)]
    html_url: Option<String>,
    #[serde(default)]
    steps: Option<Vec<GhStep>>,
}

#[derive(Deserialize)]
struct GhStep {
    number: u32,
    name: String,
    status: String,
    #[serde(default)]
    conclusion: Option<String>,
}

/// A page of `gh api repos/{repo}/actions/runs/{run}/jobs`.
pub fn parse_run_jobs(json: &str) -> Result<Vec<Job>, PortError> {
    let raw: GhJobs = decode(json)?;
    Ok(raw
        .jobs
        .into_iter()
        .map(|j| Job {
            id: j.id,
            name: plain_line(&j.name),
            status: j.status,
            conclusion: j.conclusion,
            started_at: j.started_at,
            completed_at: j.completed_at,
            url: j.html_url.unwrap_or_default(),
            steps: j
                .steps
                .unwrap_or_default()
                .into_iter()
                .map(|s| JobStep {
                    number: s.number,
                    name: plain_line(&s.name),
                    status: s.status,
                    conclusion: s.conclusion,
                })
                .collect(),
        })
        .collect())
}

/// Why a job's log could not be read: GitHub has none while the job runs, and deletes it
/// after a while (`410 Gone`).
pub fn classify_log_failure(stderr: &str, stdout: &str) -> PortError {
    let lower = stderr.to_lowercase();
    if lower.contains("http 404") || lower.contains("http 410") {
        return PortError::new(
            PortErrorKind::NotFound,
            "GitHub has no log for this job: it still runs, or its log has expired",
        );
    }
    classify_output_failure(stderr, stdout)
}

/// Why failed jobs could not be run again: GitHub refuses a run that is still going or too
/// old with `403` and an explanation.
pub fn classify_rerun_failure(stderr: &str, stdout: &str) -> PortError {
    let err = classify_output_failure(stderr, stdout);
    if err.kind == PortErrorKind::Internal
        && stderr.to_lowercase().contains("http 403")
        && let Some(detail) = github_error_detail(stdout)
    {
        return PortError::new(
            PortErrorKind::Invalid,
            format!("GitHub will not run it again: {detail}"),
        );
    }
    err
}

#[cfg(test)]
mod found_review_tests {
    use super::{parse_found_reviews, parse_same_comments};
    use vett_core::review::{PostComment, PostReview};
    use vett_core::review::{Side, Verdict};

    fn review(event: Verdict, body: &str) -> PostReview {
        PostReview {
            commit_id: "abc".into(),
            event,
            body: body.into(),
            comments: Vec::new(),
        }
    }

    fn line(id: u64, login: &str, commit: &str, body: &str, state: &str) -> String {
        format!(
            r#"{{"id":{id},"login":"{login}","commit_id":"{commit}","body":"{body}","state":"{state}","html_url":"u{id}"}}"#
        )
    }

    fn ids(out: &str, review: &PostReview) -> Vec<u64> {
        let found = parse_found_reviews(out, "me", review).unwrap();
        found.iter().map(|f| f.id).collect()
    }

    #[test]
    fn finds_only_the_users_review_on_that_commit_with_that_body() {
        let out = [
            line(1, "other", "abc", "Two problems.", "COMMENTED"),
            line(2, "me", "old", "Two problems.", "COMMENTED"),
            line(3, "Me", "abc", "Two problems.\\r\\n", "COMMENTED"),
        ]
        .join("\n");
        assert_eq!(ids(&out, &review(Verdict::Comment, "Two problems.")), [3]);
        assert_eq!(ids(&out, &review(Verdict::Comment, "Other.")), [0_u64; 0]);
        assert_eq!(ids("", &review(Verdict::Comment, "x")), [0_u64; 0]);
        assert!(parse_found_reviews("not json", "me", &review(Verdict::Comment, "x")).is_err());
    }

    #[test]
    fn an_empty_review_of_another_verdict_is_not_the_approval() {
        let out = [
            line(1, "me", "abc", "", "COMMENTED"),
            line(2, "me", "abc", "", "DISMISSED"),
        ]
        .join("\n");
        assert_eq!(ids(&out, &review(Verdict::Approve, "")), [0_u64; 0]);
        let out = line(3, "me", "abc", "", "APPROVED");
        assert_eq!(ids(&out, &review(Verdict::Approve, "")), [3]);
    }

    #[test]
    fn compares_inline_comments_by_file_and_text() {
        let mut wanted = review(Verdict::Approve, "");
        wanted.comments.push(PostComment {
            path: "a.rs".into(),
            line: 3,
            side: Side::Right,
            body: "nit".into(),
        });
        assert!(parse_same_comments(r#"{"path":"a.rs","body":"nit\r\n"}"#, &wanted).unwrap());
        assert!(!parse_same_comments("", &wanted).unwrap());
        assert!(!parse_same_comments(r#"{"path":"b.rs","body":"nit"}"#, &wanted).unwrap());
    }
}
