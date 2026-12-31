use serde::{Deserialize, Serialize};

use crate::Timestamp;
use crate::ids::ProjectId;
use crate::project::RepoSlug;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemState {
    Open,
    Closed,
    Merged,
}

impl ItemState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Closed => "closed",
            Self::Merged => "merged",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "open" => Some(Self::Open),
            "closed" => Some(Self::Closed),
            "merged" => Some(Self::Merged),
            _ => None,
        }
    }
}

/// Locally cached pull request state so offline worktree checks can consult the last known PR
/// state without making network calls.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CachedPr {
    pub project: ProjectId,
    pub number: u64,
    pub head_ref: String,
    pub state: ItemState,
    pub updated_at: Timestamp,
}

/// `Closed` means "not open": closed and merged items.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StateFilter {
    Open,
    Closed,
}

impl StateFilter {
    pub fn matches(self, state: ItemState) -> bool {
        match self {
            Self::Open => state == ItemState::Open,
            Self::Closed => state != ItemState::Open,
        }
    }
}

/// `mine` means "authored by me" for pull requests and "assigned to me" for issues.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListQuery {
    pub state: StateFilter,
    pub mine: bool,
    pub limit: u32,
}

/// Mergeability of a pull request against its base branch, as GitHub reports it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MergeState {
    #[default]
    Unknown,
    Mergeable,
    Conflicting,
}

impl MergeState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::Mergeable => "mergeable",
            Self::Conflicting => "conflicting",
        }
    }
}

/// Outcome category of one CI check or commit status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CiConclusion {
    Success,
    Failure,
    Pending,
    Neutral,
}

impl CiConclusion {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Success => "success",
            Self::Failure => "failure",
            Self::Pending => "pending",
            Self::Neutral => "neutral",
        }
    }
}

/// One CI check run or commit status on a pull request's head commit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CiCheck {
    pub name: String,
    pub state: CiConclusion,
    #[serde(default)]
    pub detail: String,
    #[serde(default)]
    pub url: Option<String>,
}

/// Summary of all CI checks on a pull request.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CiStatus {
    #[serde(default)]
    pub state: Option<CiConclusion>,
    #[serde(default)]
    pub failed: Vec<CiCheck>,
    #[serde(default)]
    pub total: u32,
    #[serde(default)]
    pub pending: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullRequest {
    pub repo: RepoSlug,
    pub number: u64,
    pub title: String,
    pub author: String,
    pub state: ItemState,
    pub is_draft: bool,
    pub url: String,
    pub head_ref: String,
    /// Whether `head_ref` is a branch of another repository (a fork), which says nothing
    /// about the branch of that name here.
    #[serde(default)]
    pub cross_repository: bool,
    /// The branch it merges into; empty when unknown.
    #[serde(default)]
    pub base_ref: String,
    /// Title of the milestone, if any.
    pub milestone: Option<String>,
    pub labels: Vec<String>,
    pub updated_at: Timestamp,
    /// Where the item sits on its project board; `None` when on none (or not fetched).
    #[serde(default)]
    pub board_status: Option<BoardStatus>,
    /// Review requests and reviews; empty when not fetched.
    #[serde(default)]
    pub reviews: PrReviews,
    /// Mergeability against `base_ref`.
    #[serde(default)]
    pub mergeable: MergeState,
    /// Rollup of CI checks on the PR head; `None` when no checks or not fetched.
    #[serde(default)]
    pub ci_status: Option<CiStatus>,
    /// Review threads neither resolved nor outdated; `None` when not fetched (only your
    /// own pull requests are asked).
    #[serde(default)]
    pub unresolved_threads: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Issue {
    pub repo: RepoSlug,
    pub number: u64,
    pub title: String,
    pub author: String,
    pub assignees: Vec<String>,
    pub state: ItemState,
    pub labels: Vec<String>,
    /// Title of the milestone, if any.
    pub milestone: Option<String>,
    pub url: String,
    pub updated_at: Timestamp,
    /// Where the item sits on its project board; `None` when on none (or not fetched).
    #[serde(default)]
    pub board_status: Option<BoardStatus>,
    /// The sub-issue parent; `None` when it has none (or not fetched).
    #[serde(default)]
    pub parent: Option<u64>,
    /// The open issues blocking it; empty when none (or not fetched).
    #[serde(default)]
    pub blocked_by: Vec<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MilestoneState {
    Open,
    Closed,
}

/// A repository milestone, as GitHub reports it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Milestone {
    pub repo: RepoSlug,
    pub number: u64,
    pub title: String,
    pub description: String,
    pub state: MilestoneState,
    pub due_on: Option<Timestamp>,
    pub open_issues: u64,
    pub closed_issues: u64,
    pub url: String,
}

impl Milestone {
    /// Closed issues (and pull requests) as a whole percentage of all of them; 0 when empty.
    pub fn percent_complete(&self) -> u8 {
        let total = self.open_issues + self.closed_issues;
        if total == 0 {
            return 0;
        }
        u8::try_from(self.closed_issues * 100 / total).unwrap_or(100)
    }
}

/// A draft release to create: tag `tag` (made when the release is published), named
/// `name`, with notes `body`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewRelease {
    pub tag: String,
    pub name: String,
    pub body: String,
}

/// A created (draft) release.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Release {
    pub tag: String,
    pub url: String,
    pub draft: bool,
}

/// A milestone to create.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewMilestone {
    pub title: String,
    pub description: String,
    pub due_on: Option<Timestamp>,
}

/// Changes to a milestone; `None` leaves a field as it is (`due_on: Some(None)` removes the
/// due date).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct MilestoneEdit {
    pub title: Option<String>,
    pub description: Option<String>,
    pub due_on: Option<Option<Timestamp>>,
    pub state: Option<MilestoneState>,
}

impl MilestoneEdit {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// A repository label.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Label {
    pub repo: RepoSlug,
    pub name: String,
    /// Six hex digits, without `#`.
    pub color: String,
    pub description: String,
}

/// Issues and pull requests are edited with different `gh` commands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemKind {
    Issue,
    Pr,
}

impl ItemKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Issue => "issue",
            Self::Pr => "pr",
        }
    }
}

/// An issue or pull request in a milestone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForgeItem {
    pub repo: RepoSlug,
    pub kind: ItemKind,
    pub number: u64,
    pub title: String,
    pub author: String,
    pub state: ItemState,
    pub url: String,
    pub milestone: Option<String>,
    pub labels: Vec<String>,
    pub updated_at: Timestamp,
    /// The description, as written (empty when none).
    #[serde(default)]
    pub body: String,
    /// Issues only: the pull requests that close this issue (`closedByPullRequestsReferences`),
    /// any state. Always empty for pull requests.
    #[serde(default)]
    pub linked_prs: Vec<LinkedPr>,
    /// Where the item sits on its project board; `None` when on none (or not fetched).
    #[serde(default)]
    pub board_status: Option<BoardStatus>,
    /// Issues only: the sub-issue parent; `None` when none (or not fetched).
    #[serde(default)]
    pub parent: Option<u64>,
    /// Issues only: the open issues blocking it; empty when none (or not fetched).
    #[serde(default)]
    pub blocked_by: Vec<u64>,
}

/// An issue's sub-issue parent and the open issues blocking it, in its own repository.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssueRelations {
    pub parent: Option<u64>,
    pub blocked_by: Vec<u64>,
}

/// A pull request linked to an issue (one that closes it).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkedPr {
    pub number: u64,
    pub title: String,
    pub author: String,
    pub state: ItemState,
    pub url: String,
    /// The branch it merges into; empty when unknown.
    #[serde(default)]
    pub base_ref: String,
    /// Where the item sits on its project board; `None` when on none (or not fetched).
    #[serde(default)]
    pub board_status: Option<BoardStatus>,
}

/// A comment on an issue (not a review comment).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssueComment {
    pub author: String,
    pub body: String,
}

/// Labels to add to and remove from an item. Never both for one name.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LabelEdit {
    pub add: Vec<String>,
    pub remove: Vec<String>,
}

impl LabelEdit {
    pub fn is_empty(&self) -> bool {
        self.add.is_empty() && self.remove.is_empty()
    }
}

/// A label to create.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewLabel {
    pub name: String,
    /// Six hex digits, without `#`; `None` lets the forge pick one.
    pub color: Option<String>,
    pub description: String,
}

/// The column (Status) an issue or pull request sits in on a GitHub Projects board.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoardStatus {
    /// The project's title.
    pub project: String,
    /// The Status option's name, e.g. `In Progress`.
    pub name: String,
    /// The option's colour as GitHub names it (`GRAY`, `BLUE`, `GREEN`, `YELLOW`, `ORANGE`,
    /// `RED`, `PINK`, `PURPLE`); empty when unknown.
    pub color: String,
}

/// One project (board) an item is on, as the forge reports it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectItem {
    pub project_title: String,
    pub project_number: u64,
    /// The item's Status option name and colour; `None` when the project has no Status
    /// field or the item has no value in it.
    pub status: Option<(String, String)>,
}

/// The board configured for a repository: a project number or title.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum BoardRef {
    Number(u64),
    Title(String),
}

impl BoardRef {
    pub fn matches(&self, item: &ProjectItem) -> bool {
        match self {
            Self::Number(n) => item.project_number == *n,
            Self::Title(t) => item.project_title.eq_ignore_ascii_case(t),
        }
    }
}

/// The board Status to show for an item on `items`: the configured board's (`preferred`)
/// when the item has a Status there, else the first project's that has one; `None` when no
/// project gives a Status.
pub fn pick_board_status(
    items: &[ProjectItem],
    preferred: Option<&BoardRef>,
) -> Option<BoardStatus> {
    let with_status = |i: &&ProjectItem| i.status.is_some();
    let chosen = preferred
        .and_then(|p| items.iter().filter(with_status).find(|i| p.matches(i)))
        .or_else(|| items.iter().find(with_status))?;
    let (name, color) = chosen.status.clone()?;
    Some(BoardStatus {
        project: chosen.project_title.clone(),
        name,
        color,
    })
}

/// A pull request to open. The head is a branch of the same repository.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewPr {
    pub base: String,
    pub head: String,
    pub title: String,
    pub body: String,
    pub draft: bool,
}

/// An issue to create. Its milestone and labels must exist in the repository.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct NewIssue {
    pub title: String,
    pub body: String,
    /// A milestone title.
    pub milestone: Option<String>,
    pub labels: Vec<String>,
}

/// An issue or pull request the forge just created.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Created {
    pub number: u64,
    pub url: String,
}

/// A GitHub Projects board and the options of its Status field.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoardInfo {
    pub number: u64,
    pub title: String,
    /// The owner (user or organization) the board belongs to.
    pub owner: String,
    /// The Status options, in the board's order (empty without a Status field).
    pub statuses: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn on(number: u64, title: &str, status: Option<&str>) -> ProjectItem {
        ProjectItem {
            project_title: title.to_string(),
            project_number: number,
            status: status.map(|s| (s.to_string(), "BLUE".to_string())),
        }
    }

    fn name(items: &[ProjectItem], preferred: Option<&BoardRef>) -> Option<String> {
        pick_board_status(items, preferred).map(|s| format!("{}: {}", s.project, s.name))
    }

    #[test]
    fn no_board_or_no_status_gives_none() {
        assert_eq!(name(&[], None), None);
        assert_eq!(name(&[on(1, "Triage", None)], None), None);
    }

    #[test]
    fn the_first_project_with_a_status_wins_without_a_preference() {
        let items = [
            on(1, "Triage", None),
            on(3, "Roadmap", Some("In Review")),
            on(7, "Sprint", Some("Done")),
        ];
        assert_eq!(name(&items, None).as_deref(), Some("Roadmap: In Review"));
    }

    #[test]
    fn the_configured_board_wins_by_number_or_title() {
        let items = [
            on(3, "Roadmap", Some("In Review")),
            on(7, "Team Sprint", Some("Done")),
        ];
        assert_eq!(
            name(&items, Some(&BoardRef::Number(7))).as_deref(),
            Some("Team Sprint: Done")
        );
        assert_eq!(
            name(&items, Some(&BoardRef::Title("team sprint".into()))).as_deref(),
            Some("Team Sprint: Done")
        );
        // Configured, but the item is not on it (or has no Status there): the first one.
        assert_eq!(
            name(&items, Some(&BoardRef::Number(9))).as_deref(),
            Some("Roadmap: In Review")
        );
        let items = [
            on(3, "Roadmap", Some("Backlog")),
            on(7, "Team Sprint", None),
        ];
        assert_eq!(
            name(&items, Some(&BoardRef::Number(7))).as_deref(),
            Some("Roadmap: Backlog")
        );
    }

    #[test]
    fn board_refs_read_a_number_or_a_title() {
        let n: BoardRef = serde_json::from_str("3").unwrap();
        assert_eq!(n, BoardRef::Number(3));
        let t: BoardRef = serde_json::from_str("\"Roadmap\"").unwrap();
        assert_eq!(t, BoardRef::Title("Roadmap".into()));
    }
}

/// The state of one submitted pull request review, as GitHub reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrReviewState {
    Approved,
    ChangesRequested,
    Commented,
    Dismissed,
    /// A review its author has not submitted yet.
    Pending,
}

/// One review of a pull request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubmittedReview {
    pub author: String,
    pub state: PrReviewState,
}

/// What reviewers wrote on a pull request, oldest first.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PrFeedback {
    /// Those with a text.
    pub reviews: Vec<ReviewText>,
    pub unresolved: Vec<ReviewThread>,
    /// There is more than was read.
    pub more: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewText {
    pub author: String,
    /// GitHub's word: `APPROVED`, `CHANGES_REQUESTED`, `COMMENTED`, ...
    pub state: String,
    pub body: String,
}

/// Comments on a line that nobody resolved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewThread {
    pub path: String,
    /// `None` when the line is gone.
    pub line: Option<u64>,
    pub comments: Vec<IssueComment>,
}

/// Who a pull request still waits on and the reviews it got, oldest first.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrReviews {
    /// Outstanding review requests: user logins and team slugs. GitHub drops a request once
    /// that reviewer submits a review, and adds it back when the review is re-requested.
    #[serde(default)]
    pub requested: Vec<String>,
    #[serde(default)]
    pub reviews: Vec<SubmittedReview>,
}

/// The overall review status of a pull request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewStatus {
    /// Nobody was asked and nobody approved or requested changes.
    None,
    /// Requested reviewers have not all reviewed yet.
    Pending,
    /// No outstanding requests and at least one approval.
    Approved,
    /// Someone's latest verdict asks for changes (and they were not asked again since).
    ChangesRequested,
}

impl ReviewStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Pending => "pending",
            Self::Approved => "approved",
            Self::ChangesRequested => "changes_requested",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewSummary {
    pub status: ReviewStatus,
    /// Submitted reviews whose state is `COMMENTED`.
    pub comments: u32,
    #[serde(default)]
    pub changes_requested_by: Vec<String>,
    #[serde(default)]
    pub approved_by: Vec<String>,
    #[serde(default)]
    pub pending_from: Vec<String>,
}

impl PrReviews {
    /// The overall status. Each author's latest approve / request-changes / dismissed review
    /// is their verdict (a later plain comment keeps it, as on GitHub; unsubmitted drafts
    /// count for nothing). In order of precedence:
    /// - changes requested by anyone not re-requested since → `ChangesRequested`;
    /// - any outstanding request (including a re-request after an approval) → `Pending`;
    /// - at least one approval → `Approved`. GitHub removes a request once its reviewer
    ///   reviews, so approvals from people who were never asked count too;
    /// - otherwise `None`.
    pub fn summary(&self) -> ReviewSummary {
        let mut verdicts: Vec<(&str, PrReviewState)> = Vec::new();
        let mut comments = 0u32;
        for r in &self.reviews {
            match r.state {
                PrReviewState::Commented => comments = comments.saturating_add(1),
                PrReviewState::Pending => {}
                state => {
                    verdicts.retain(|(a, _)| *a != r.author);
                    verdicts.push((&r.author, state));
                }
            }
        }
        let requested = |who: &str| self.requested.iter().any(|r| r == who);
        let changes_requested_by: Vec<String> = verdicts
            .iter()
            .filter(|(a, s)| *s == PrReviewState::ChangesRequested && !requested(a))
            .map(|(a, _)| (*a).to_string())
            .collect();
        let approved_by: Vec<String> = verdicts
            .iter()
            .filter(|(a, s)| *s == PrReviewState::Approved && !requested(a))
            .map(|(a, _)| (*a).to_string())
            .collect();
        let pending_from = self.requested.clone();
        let status = if !changes_requested_by.is_empty() {
            ReviewStatus::ChangesRequested
        } else if !self.requested.is_empty() {
            ReviewStatus::Pending
        } else if !approved_by.is_empty() {
            ReviewStatus::Approved
        } else {
            ReviewStatus::None
        };
        ReviewSummary {
            status,
            comments,
            changes_requested_by,
            approved_by,
            pending_from,
        }
    }
}

#[cfg(test)]
mod review_status_tests {
    use super::PrReviewState::{Approved, ChangesRequested, Commented, Dismissed, Pending};
    use super::*;

    type Case<'a> = (
        &'a str,
        &'a [&'a str],
        &'a [(&'a str, PrReviewState)],
        ReviewStatus,
        u32,
    );

    fn prs(requested: &[&str], reviews: &[(&str, PrReviewState)]) -> PrReviews {
        PrReviews {
            requested: requested.iter().map(|s| (*s).to_string()).collect(),
            reviews: reviews
                .iter()
                .map(|(a, s)| SubmittedReview {
                    author: (*a).to_string(),
                    state: *s,
                })
                .collect(),
        }
    }

    use ReviewStatus as S;

    /// (name, outstanding requests, reviews oldest first, status, comment count)
    const CASES: &[Case<'static>] = &[
        ("nothing", &[], &[], S::None, 0),
        (
            "only comments",
            &[],
            &[("a", Commented), ("b", Commented)],
            S::None,
            2,
        ),
        ("requested, none yet", &["a"], &[], S::Pending, 0),
        (
            "one of two approved",
            &["b"],
            &[("a", Approved)],
            S::Pending,
            0,
        ),
        (
            "all approved",
            &[],
            &[("a", Approved), ("b", Approved)],
            S::Approved,
            0,
        ),
        (
            "approved by someone unasked",
            &[],
            &[("x", Approved)],
            S::Approved,
            0,
        ),
        (
            "changes beat approval",
            &[],
            &[("a", Approved), ("b", ChangesRequested)],
            S::ChangesRequested,
            0,
        ),
        (
            "changes beat pending",
            &["c"],
            &[("b", ChangesRequested)],
            S::ChangesRequested,
            0,
        ),
        (
            "latest verdict: approved after changes",
            &[],
            &[("a", ChangesRequested), ("a", Approved)],
            S::Approved,
            0,
        ),
        (
            "latest verdict: changes after approval",
            &[],
            &[("a", Approved), ("a", ChangesRequested)],
            S::ChangesRequested,
            0,
        ),
        (
            "comment after approval keeps it",
            &[],
            &[("a", Approved), ("a", Commented)],
            S::Approved,
            1,
        ),
        (
            "re-requested after approval",
            &["a"],
            &[("a", Approved)],
            S::Pending,
            0,
        ),
        (
            "re-requested after changes",
            &["a"],
            &[("a", ChangesRequested)],
            S::Pending,
            0,
        ),
        (
            "dismissed changes",
            &[],
            &[("a", ChangesRequested), ("a", Dismissed)],
            S::None,
            0,
        ),
        (
            "unsubmitted draft ignored",
            &["a"],
            &[("a", Pending)],
            S::Pending,
            0,
        ),
        (
            "team request pending",
            &["core-team"],
            &[("a", Approved)],
            S::Pending,
            0,
        ),
        (
            "approved with comments",
            &[],
            &[("a", Commented), ("a", Approved), ("b", Commented)],
            S::Approved,
            2,
        ),
    ];

    #[test]
    fn summary_table() {
        for (name, requested, reviews, status, comments) in CASES {
            let got = prs(requested, reviews).summary();
            assert_eq!(got.status, *status, "{name}");
            assert_eq!(got.comments, *comments, "{name}");
        }
    }

    #[test]
    fn changes_requested_by_keeps_only_latest_unsuperseded_verdicts() {
        let superseded = prs(&[], &[("a", ChangesRequested), ("a", Approved)]).summary();
        assert_eq!(superseded.changes_requested_by, Vec::<String>::new());
        let dismissed = prs(&[], &[("a", ChangesRequested), ("a", Dismissed)]).summary();
        assert_eq!(dismissed.changes_requested_by, Vec::<String>::new());
        let open = prs(
            &[],
            &[("a", ChangesRequested), ("a", Commented), ("b", Approved)],
        )
        .summary();
        assert_eq!(open.changes_requested_by, ["a"]);
    }
}

/// How a pull request is merged.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MergeMethod {
    /// A merge commit.
    Merge,
    Squash,
    Rebase,
}

impl MergeMethod {
    /// In the order vett prefers when the caller names none.
    pub const ALL: [MergeMethod; 3] = [Self::Merge, Self::Squash, Self::Rebase];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Merge => "merge",
            Self::Squash => "squash",
            Self::Rebase => "rebase",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|m| m.as_str() == s)
    }
}

/// What deciding whether to merge a pull request needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrMergeInfo {
    pub number: u64,
    pub state: ItemState,
    pub is_draft: bool,
    pub head_ref: String,
    /// The head commit the checks ran on; the merge is refused if the head moved since.
    pub head_sha: String,
    pub mergeable: MergeState,
    /// Every check run and commit status on the head commit.
    pub checks: Vec<CiCheck>,
    /// The merge methods the repository allows.
    pub methods: Vec<MergeMethod>,
    /// The branch it merges into.
    pub base_ref: String,
    /// What its reviews add up to; `None` when the repository requires no review.
    pub review_decision: Option<ReviewDecision>,
    /// The issues of the same repository it closes when merged (`Closes #N`).
    pub closing_issues: Vec<u64>,
    /// Review threads not resolved yet.
    pub unresolved_threads: u32,
}

/// GitHub's verdict on a pull request's reviews (`reviewDecision`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewDecision {
    Approved,
    ChangesRequested,
    /// The approvals the repository requires are not met yet.
    ReviewRequired,
}

/// An issue, as the dependency graph refers to it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssueRef {
    pub repo: RepoSlug,
    pub number: u64,
    pub title: String,
    pub state: ItemState,
    pub url: String,
}

/// An issue blocking another, with the pull requests that close it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Blocker {
    pub issue: IssueRef,
    /// Pull requests of the blocker's repository that close it, any state.
    pub prs: Vec<(u64, ItemState)>,
}

/// An issue blocked by another, with everything blocking it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Dependent {
    pub issue: IssueRef,
    pub blocked_by: Vec<IssueRef>,
}

/// An issue's place in the dependency graph: what blocks it, its sub-issues, and what it
/// blocks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssueLinks {
    pub issue: IssueRef,
    pub blocked_by: Vec<Blocker>,
    pub sub_issues: Vec<IssueRef>,
    pub blocking: Vec<Dependent>,
}
