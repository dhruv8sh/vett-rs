//! Tasks: one branch and one worktree each, moving through a small state machine.

use std::fmt;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::Timestamp;
use crate::error::{CoreError, CoreResult};
use crate::ids::{ProjectId, TaskId};

const MAX_SLUG: usize = 40;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskKind {
    #[default]
    Dev,
    Review,
    Triage,
    Custom,
}

impl TaskKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Dev => "dev",
            Self::Review => "review",
            Self::Triage => "triage",
            Self::Custom => "custom",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        [Self::Dev, Self::Review, Self::Triage, Self::Custom]
            .into_iter()
            .find(|k| k.as_str() == s)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TaskOwner {
    Human { login: String },
    Agent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    Planned,
    Claimed,
    InProgress,
    InReview,
    Done,
    Blocked,
    Abandoned,
}

impl TaskStatus {
    pub const ALL: [TaskStatus; 7] = [
        Self::Planned,
        Self::Claimed,
        Self::InProgress,
        Self::InReview,
        Self::Done,
        Self::Blocked,
        Self::Abandoned,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Planned => "planned",
            Self::Claimed => "claimed",
            Self::InProgress => "in_progress",
            Self::InReview => "in_review",
            Self::Done => "done",
            Self::Blocked => "blocked",
            Self::Abandoned => "abandoned",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|status| status.as_str() == s)
    }

    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Done | Self::Abandoned)
    }

    /// Forward along `Planned` → `Claimed` → `InProgress` → `InReview` → `Done`; `Blocked` and
    /// `Abandoned` from any non-terminal state; from `Blocked` back to `Claimed`, `InProgress` or
    /// `InReview`. Terminal states never move, and a state never "moves" to itself.
    pub fn can_move_to(self, to: Self) -> bool {
        if self.is_terminal() || self == to {
            return false;
        }
        match to {
            Self::Blocked | Self::Abandoned => true,
            Self::Claimed => matches!(self, Self::Planned | Self::Blocked),
            Self::InProgress => matches!(self, Self::Claimed | Self::Blocked),
            Self::InReview => matches!(self, Self::InProgress | Self::Blocked),
            Self::Done => self == Self::InReview,
            Self::Planned => false,
        }
    }
}

impl fmt::Display for TaskStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Task {
    pub id: TaskId,
    pub project: ProjectId,
    /// What the user typed.
    pub name: String,
    /// Unique within the project; used for the branch and the worktree directory.
    pub slug: String,
    pub kind: TaskKind,
    pub owner: Option<TaskOwner>,
    pub branch: String,
    pub base: String,
    pub worktree: PathBuf,
    /// Globs (relative to the worktree) the task is expected to change.
    pub owned_paths: Vec<String>,
    pub status: TaskStatus,
    /// The pull request vett opened for the task's branch, if any.
    #[serde(default)]
    pub pr_number: Option<u64>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

impl Task {
    pub fn move_to(&mut self, to: TaskStatus, at: Timestamp) -> CoreResult<()> {
        if !self.status.can_move_to(to) {
            return Err(CoreError::InvalidTransition {
                what: format!("task `{}`", self.slug),
                from: self.status.to_string(),
                to: to.to_string(),
            });
        }
        self.status = to;
        self.updated_at = at;
        Ok(())
    }
}

/// `Fix the Login page!` → `fix-the-login-page`: ASCII letters and digits, lowercased, runs of
/// anything else become one `-`, at most 40 characters, no leading or trailing `-`.
pub fn slugify(name: &str) -> CoreResult<String> {
    let mut slug = String::new();
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            slug.push(c.to_ascii_lowercase());
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    slug.truncate(MAX_SLUG);
    let slug = slug.trim_end_matches('-').to_string();
    if slug.is_empty() {
        return Err(CoreError::Invalid {
            message: format!("task name `{name}` has no letters or digits"),
            hint: Some("use a name like `fix-login`".to_string()),
        });
    }
    Ok(slug)
}

/// The branch a task without a ticket works on.
pub fn branch_for(slug: &str) -> String {
    format!("vett/{slug}")
}
