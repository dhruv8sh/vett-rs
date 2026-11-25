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
    pub url: String,
    pub updated_at: Timestamp,
}
