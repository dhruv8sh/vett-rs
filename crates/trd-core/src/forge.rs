use serde::{Deserialize, Serialize};

use crate::Timestamp;
use crate::project::RepoSlug;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemState {
    Open,
    Closed,
    Merged,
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
    /// Title of the milestone, if any.
    pub milestone: Option<String>,
    pub labels: Vec<String>,
    pub updated_at: Timestamp,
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
}

/// A pull request linked to an issue (one that closes it).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkedPr {
    pub number: u64,
    pub title: String,
    pub author: String,
    pub state: ItemState,
    pub url: String,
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
