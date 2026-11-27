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
    /// Where the item sits on its project board; `None` when on none (or not fetched).
    #[serde(default)]
    pub board_status: Option<BoardStatus>,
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
