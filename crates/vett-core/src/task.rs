//! Tasks: one branch and one worktree each, moving through a small state machine.

use std::fmt;
use std::fmt::Write as _;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::Timestamp;
use crate::error::{CoreError, CoreResult};
use crate::forge::{ForgeItem, IssueComment};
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

/// How urgent a task is; also a review's place in the agent queue.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskPriority {
    Urgent,
    High,
    #[default]
    Normal,
    Low,
}

impl TaskPriority {
    /// Most urgent first.
    pub const ALL: [TaskPriority; 4] = [Self::Urgent, Self::High, Self::Normal, Self::Low];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Urgent => "urgent",
            Self::High => "high",
            Self::Normal => "normal",
            Self::Low => "low",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.as_str() == s)
    }

    /// 0 for urgent up to 3 for low: sorting by it puts the most urgent first.
    pub fn rank(self) -> u8 {
        match self {
            Self::Urgent => 0,
            Self::High => 1,
            Self::Normal => 2,
            Self::Low => 3,
        }
    }

    /// One step more urgent (urgent stays urgent).
    #[must_use]
    pub fn raised(self) -> Self {
        match self {
            Self::Urgent | Self::High => Self::Urgent,
            Self::Normal => Self::High,
            Self::Low => Self::Normal,
        }
    }

    /// One step less urgent (low stays low).
    #[must_use]
    pub fn lowered(self) -> Self {
        match self {
            Self::Urgent => Self::High,
            Self::High => Self::Normal,
            Self::Normal | Self::Low => Self::Low,
        }
    }
}

impl fmt::Display for TaskPriority {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl std::str::FromStr for TaskPriority {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s).ok_or_else(|| {
            format!("`{s}` is not a priority (expected one of: urgent, high, normal, low)")
        })
    }
}

/// Most urgent first, then most recently updated first.
pub fn sort_by_priority(tasks: &mut [Task]) {
    tasks.sort_by(|a, b| {
        (a.priority.rank(), std::cmp::Reverse(a.updated_at), &a.slug).cmp(&(
            b.priority.rank(),
            std::cmp::Reverse(b.updated_at),
            &b.slug,
        ))
    });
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

    /// Where a state sits on the way to `Done`; `Blocked` and `Abandoned` are off it.
    fn progress(self) -> Option<u8> {
        match self {
            Self::Planned => Some(0),
            Self::Claimed => Some(1),
            Self::InProgress => Some(2),
            Self::InReview => Some(3),
            Self::Done => Some(4),
            Self::Blocked | Self::Abandoned => None,
        }
    }

    /// Forward along `Planned` → `Claimed` → `InProgress` → `InReview` → `Done`, skipping
    /// steps when the work got ahead (a pull request opened or merged); `Blocked` and
    /// `Abandoned` from any non-terminal state; from `Blocked` to any state past `Planned`.
    /// `Abandoned` moves to `Done` only (its work merged anyway); otherwise terminal states
    /// never move, nothing moves back to `Planned`, and a state never "moves" to itself.
    pub fn can_move_to(self, to: Self) -> bool {
        if self == Self::Abandoned && to == Self::Done {
            return true;
        }
        if self.is_terminal() || self == to {
            return false;
        }
        match (self.progress(), to.progress()) {
            (_, Some(0)) => false,
            (_, None) | (None, Some(_)) => true,
            (Some(from), Some(to)) => to > from,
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
    /// The issue of the project's repository the task is for (`task new --from-issue`).
    #[serde(default)]
    pub issue: Option<u64>,
    #[serde(default)]
    pub priority: TaskPriority,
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
/// anything else become one `-`, at most 40 characters, no leading or trailing `-`. A longer
/// slug is cut at the last `-` within the limit, or hard at the limit when its first word is
/// longer than that.
pub fn slugify(name: &str) -> CoreResult<String> {
    let mut slug = String::new();
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            slug.push(c.to_ascii_lowercase());
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    if slug.len() > MAX_SLUG {
        // The slug is ASCII, so byte indices are character boundaries. Looking at one byte past
        // the limit keeps a word that ends exactly at it.
        let cut = slug[..=MAX_SLUG].rfind('-').unwrap_or(MAX_SLUG);
        slug.truncate(cut);
    }
    let slug = slug.trim_end_matches('-').to_string();
    if slug.is_empty() {
        return Err(CoreError::Invalid {
            message: format!("task name `{name}` has no letters or digits"),
            hint: Some("use a name like `fix-login`".to_string()),
        });
    }
    Ok(slug)
}

/// The issue a task is for, as the start of its sessions' first prompt: number, title, link,
/// labels, body and comments (oldest first).
pub fn issue_prompt(issue: &ForgeItem, comments: &[IssueComment]) -> String {
    let mut text = format!(
        "This task is for issue #{} of {}: {}\n{}\n",
        issue.number, issue.repo, issue.title, issue.url
    );
    if !issue.labels.is_empty() {
        let _ = writeln!(text, "Labels: {}", issue.labels.join(", "));
    }
    let body = issue.body.trim();
    let body = if body.is_empty() {
        "(no description)"
    } else {
        body
    };
    let _ = writeln!(text, "\n{body}");
    for c in comments {
        let _ = writeln!(text, "\n---\nComment by {}:\n\n{}", c.author, c.body.trim());
    }
    text
}

/// What a session is told about being `task`'s. It may become part of a system prompt: nothing
/// a stranger can write freely, such as an issue's title, belongs in it.
pub fn task_note(task: &Task) -> String {
    let slug = &task.slug;
    let mut text = format!(
        "You are working on the vett task `{slug}`. vett gives each task a branch and a git \
         worktree of its own: this one's are `{}` (from `{}`) and {}. Work only there. \
         `vett task show {slug}` shows the task. ",
        task.branch,
        task.base,
        task.worktree.display()
    );
    let _ = match task.pr_number {
        Some(pr) => write!(text, "Its pull request is #{pr}."),
        None => write!(
            text,
            "When asked to open its pull request, use `vett pr create {slug}`."
        ),
    };
    text
}

/// The types of conventional commits, which start the branches vett makes.
const BRANCH_TYPES: [&str; 11] = [
    "feat", "fix", "docs", "refactor", "test", "perf", "ci", "build", "chore", "style", "revert",
];

/// The branch of a new task, `<type>/<slug>`, named as conventional commits are: the type is
/// the one its name starts with (`fix(cli): …`), else what a label of its issue says, else
/// what its first word does, else `feat`.
pub fn branch_for(name: &str, labels: &[String]) -> CoreResult<String> {
    let name = name.trim();
    if let Some((kind, rest)) = conventional(name) {
        return Ok(format!("{kind}/{}", slugify(rest)?));
    }
    // `Fix login` and `fix-login` alike.
    let (first, rest) = name
        .split_once(|c: char| !c.is_alphanumeric())
        .unwrap_or((name, ""));
    let kind = labels
        .iter()
        // `kind/bug`, `type: bug`
        .find_map(|l| branch_type(l.rsplit(['/', ':']).next().unwrap_or(l)))
        .or_else(|| branch_type(first))
        .unwrap_or("feat");
    // `fix/login`, not `fix/fix-login`.
    let slug = match slugify(rest) {
        Ok(slug) if first.eq_ignore_ascii_case(kind) => slug,
        _ => slugify(name)?,
    };
    Ok(format!("{kind}/{slug}"))
}

/// `fix(cli)!: the login` → `fix` and `the login`.
fn conventional(name: &str) -> Option<(&'static str, &str)> {
    let (head, rest) = name.split_once(':')?;
    let head = head.trim_end_matches('!');
    let kind = match head.split_once('(') {
        Some((kind, scope)) => scope.ends_with(')').then_some(kind)?,
        None => head,
    };
    let known = BRANCH_TYPES
        .into_iter()
        .find(|t| t.eq_ignore_ascii_case(kind.trim()))?;
    slugify(rest).is_ok().then_some((known, rest))
}

/// The type a word stands for: a label, or the verb a task's name starts with.
fn branch_type(word: &str) -> Option<&'static str> {
    let word = word.trim().to_ascii_lowercase();
    Some(match word.as_str() {
        "bug" | "bugfix" | "regression" | "fix" | "fixes" | "correct" | "resolve" | "repair" => {
            "fix"
        }
        "feature" | "enhancement" | "feat" | "add" | "implement" | "support" => "feat",
        "doc" | "docs" | "documentation" | "document" => "docs",
        "refactor" | "refactoring" | "restructure" | "rename" | "simplify" | "extract" | "move" => {
            "refactor"
        }
        "test" | "tests" | "testing" => "test",
        "perf" | "performance" | "optimize" | "optimise" => "perf",
        "ci" => "ci",
        "build" | "dependencies" | "bump" | "upgrade" => "build",
        "chore" | "review" | "triage" | "cleanup" | "remove" | "delete" => "chore",
        "style" | "format" => "style",
        "revert" => "revert",
        _ => return None,
    })
}
